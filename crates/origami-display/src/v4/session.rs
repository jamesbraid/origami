//! The viewer side of a version 4 session: handshake, regions, heads, and
//! frame leases that release themselves.

#[path = "android.rs"]
pub mod android;

use self::android::{
    android_generation, android_stream, AndroidFrameLease, AndroidGate, AndroidSlot, AndroidState,
};
use super::regions::{Expect, GpuPlane, GpuSlot, Mapping, PortTable, StateView};
use super::sys::{self, AsSock, Passed, UnixStream};
use super::transport::{send_all, Fault, Reader};
use super::wire::{self, ErrorMsg, Frame, Head, Hello, Offer, Region, ToViewer, Welcome};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug)]
pub enum SessionError {
    Io(io::Error),
    /// The producer broke the protocol.
    Protocol(String),
    /// The producer sent `ERROR` and closed.
    Producer(ErrorMsg),
    Unavailable(String),
    Closed,
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Io(e) => write!(f, "{e}"),
            SessionError::Protocol(s) => write!(f, "producer broke the protocol: {s}"),
            SessionError::Producer(e) => write!(f, "producer error {}: {}", e.code, e.text),
            SessionError::Unavailable(s) => f.write_str(s),
            SessionError::Closed => f.write_str("the producer closed the connection"),
        }
    }
}
impl std::error::Error for SessionError {}

impl From<io::Error> for SessionError {
    fn from(e: io::Error) -> Self {
        SessionError::Io(e)
    }
}
impl From<Fault> for SessionError {
    fn from(f: Fault) -> Self {
        match f {
            Fault::Io(e) => SessionError::Io(e),
            Fault::Protocol(s) => SessionError::Protocol(s.into()),
        }
    }
}
impl From<wire::WireError> for SessionError {
    fn from(e: wire::WireError) -> Self {
        SessionError::Protocol(e.0.into())
    }
}

/// macOS: registers with the producer's Mach service after `WELCOME` and
/// delivers slot ports to the table. The `fn` frees an unclaimed send right.
#[derive(Clone)]
pub struct MachStart(pub MachRegister, pub fn(u32));

pub type MachRegister = Arc<dyn Fn(&wire::MachAccept, Arc<PortTable>) + Send + Sync>;

impl std::fmt::Debug for MachStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MachStart")
    }
}

/// What the viewer tells the producer in `HELLO`.
#[derive(Debug, Clone)]
pub struct HelloParams {
    pub name: String,
    pub features: u32,
    /// Preference order; `shm` (1) is appended if missing.
    pub storage: Vec<u32>,
    pub credit: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_slot_bytes: u32,
    pub offers: Vec<Offer>,
    /// The previous connection of this process to the same producer, so the
    /// producer can name the handles it started and the viewer never took.
    pub prev: Option<Previous>,
    /// How class 5 slots reach this viewer.
    pub mach: Option<MachStart>,
}

/// How a connection ended, for the next `HELLO` (Windows orphan recovery).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Previous {
    pub viewer_id: u32,
    pub session_id: u64,
    pub handles_taken: u64,
}

impl Default for HelloParams {
    fn default() -> Self {
        HelloParams {
            name: "origami".into(),
            features: wire::feat::INPUT,
            storage: vec![wire::STORAGE_SHM],
            credit: 1,
            max_width: 16384,
            max_height: 16384,
            max_slot_bytes: 0,
            offers: vec![],
            prev: None,
            mach: None,
        }
    }
}

#[derive(Default, Clone)]
struct HeadState {
    info: Option<Head>,
    frame_seen: u64,
    /// A frame request is outstanding: the release rule re-sends it.
    want_frame: bool,
    cursor_seen: u32,
}

pub(super) struct Shared {
    sock: Mutex<UnixStream>,
    interrupt: UnixStream,
    feedback: Mapping,
    heads: Mutex<Vec<HeadState>>,
    closed: Arc<AtomicBool>,
    closed_by_viewer: AtomicBool,
    android_draining: AtomicBool,
    android_request_gate: Mutex<()>,
    android_drain: Mutex<AndroidDrain>,
    android_drain_changed: std::sync::Condvar,
    android_extension: Mutex<Option<(u64, u8)>>,
    android_gate: Mutex<Arc<AndroidGate>>,
    android_leases: Mutex<HashMap<(u32, u16), (u64, bool)>>,
}

#[derive(Default)]
struct AndroidDrain {
    serial: Option<u64>,
    acknowledged: bool,
}

impl Shared {
    pub(super) fn write(&self, m: &[u8]) -> io::Result<()> {
        let s = self.sock.lock().unwrap();
        send_all(&*s, m, None)
    }

    /// A write failed: the producer would never hear the request, so end the
    /// session. `recv` then sees the stream end.
    pub(super) fn fail(&self) {
        self.closed.store(true, Ordering::Release);
        let _ = self.interrupt.shutdown(std::net::Shutdown::Both);
        {
            let _drain = self.android_drain.lock().unwrap();
            self.android_drain_changed.notify_all();
        }
    }

    fn store_release(&self, head: u32, lease: u16, seq: u64) {
        let off = wire::feedback::HEADER
            + head as usize * wire::feedback::HEAD_STRIDE
            + lease as usize * 8;
        self.feedback.store64(off, seq, Ordering::Release);
    }
}

/// What a slot region is in the viewer: mapped shared memory, GPU memory it
/// may only import, or (Windows) a fence it does not use.
#[derive(Clone)]
pub enum Backing {
    Shm(Arc<Mapping>),
    Gpu(Arc<GpuSlot>),
    Fence,
}

impl Backing {
    fn shm(self) -> Option<Mapping> {
        match self {
            Backing::Shm(m) => Arc::try_unwrap(m).ok(),
            _ => None,
        }
    }
}

/// A slot lent to the viewer. Dropping it ends the lease: the release is
/// stored and a request still outstanding is sent again, so the last frame
/// before the screen goes still is never lost.
pub struct FrameLease {
    shared: Arc<Shared>,
    pub frame: Frame,
    pub backing: Backing,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    /// Where row 0 starts in a GPU slot; 0 for shared memory.
    pub offset: u64,
    pub fourcc: u32,
    /// The frame belongs to a mode that is no longer current: release, don't draw.
    pub stale_mode: bool,
    live: bool,
}

impl FrameLease {
    /// The slot's pixels, `stride * height` bytes, or nothing for a GPU slot,
    /// which is never mapped. The producer never writes a lent slot.
    pub fn pixels(&self) -> &[u8] {
        let Backing::Shm(slot) = &self.backing else {
            return &[];
        };
        // SAFETY: the lease is the producer's promise not to write this slot.
        unsafe { slot.bytes(0, self.stride as usize * self.height as usize) }
    }

    /// The slot's mapping, if it is shared memory.
    pub fn shm(&self) -> Option<&Arc<Mapping>> {
        match &self.backing {
            Backing::Shm(m) => Some(m),
            _ => None,
        }
    }

    /// End the lease and re-send an outstanding request.
    pub fn release(mut self) {
        self.end(true);
    }

    /// End the lease without the release rule's re-sent request.
    pub fn release_quiet(mut self) {
        self.end(false);
    }

    fn end(&mut self, resend: bool) {
        if !std::mem::replace(&mut self.live, false) {
            return;
        }
        release_frame(&self.shared, &self.frame, resend);
    }
}

impl Drop for FrameLease {
    fn drop(&mut self) {
        self.end(true);
    }
}

pub(super) fn release_android_frame(shared: &Shared, f: &Frame, resend: bool) {
    let mut leases = shared.android_leases.lock().unwrap();
    if shared.closed.load(Ordering::Acquire) {
        return;
    }
    if let Some((seq, active)) = leases.get_mut(&(f.head, f.lease)) {
        if *seq == f.lease_seq {
            *active = false;
        }
    }
    shared.store_release(f.head, f.lease, f.lease_seq);
    drop(leases);
    if resend {
        resend_frame_request(
            shared,
            f,
            Some(std::time::Instant::now() + Duration::from_millis(250)),
        );
    }
}

fn release_frame(shared: &Shared, f: &Frame, resend: bool) {
    shared.store_release(f.head, f.lease, f.lease_seq);
    if resend {
        resend_frame_request(shared, f, None);
    }
}

fn resend_frame_request(shared: &Shared, f: &Frame, deadline: Option<std::time::Instant>) {
    let _gate = match deadline {
        Some(deadline) => match android::request_gate_until(shared, deadline) {
            Ok(gate) => gate,
            Err(_) => return shared.fail(),
        },
        None => shared.android_request_gate.lock().unwrap(),
    };
    if shared.android_draining.load(Ordering::Acquire) {
        return;
    }
    let req = {
        let heads = shared.heads.lock().unwrap();
        heads
            .get(f.head as usize)
            .filter(|h| h.want_frame)
            .map(|h| wire::Request {
                head: f.head,
                kinds: wire::REQ_FRAME,
                frame_seen: h.frame_seen,
                cursor_seen: h.cursor_seen,
                flags: 0,
            })
    };
    if let Some(request) = req {
        let msg = request.encode();
        let result = match deadline {
            Some(deadline) => android::write_drain(shared, &msg, deadline),
            None => shared.write(&msg),
        };
        if result.is_err() {
            shared.fail();
        }
    }
}

pub enum Event {
    Frame(FrameLease),
    AndroidFrame(AndroidFrameLease),
    AndroidRegion(Arc<AndroidSlot>),
    Head(Head),
    CursorNotify {
        head: u32,
        cursor_seq: u32,
    },
    CursorImage(wire::CursorImage),
    InputAck(u32),
    InputState {
        flags: u32,
        leds: u32,
    },
    RegionGone(u32),
    /// An extension message, whole, header included.
    Ext {
        ty: u16,
        msg: Vec<u8>,
    },
    /// A core message the producer sent that this version does not know.
    Unknown {
        ty: u16,
    },
}

/// The part of a session other threads use: requests and encoded messages go
/// out on the shared socket while one thread reads events.
#[derive(Clone)]
pub struct SessionHandle(Arc<Shared>);

impl SessionHandle {
    /// The latest description of a head.
    pub fn head(&self, head: u32) -> Option<Head> {
        self.0
            .heads
            .lock()
            .unwrap()
            .get(head as usize)?
            .info
            .clone()
    }

    pub fn head_count(&self) -> usize {
        self.0.heads.lock().unwrap().len()
    }

    /// Ask for a frame. Records the request so a release re-sends it.
    pub fn request(&self, head: u32, sample_now: bool) -> io::Result<()> {
        let _gate = self.0.android_request_gate.lock().unwrap();
        if self.0.android_draining.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Android display is draining",
            ));
        }
        let r = {
            let mut heads = self.0.heads.lock().unwrap();
            let h = heads
                .get_mut(head as usize)
                .ok_or(io::ErrorKind::NotFound)?;
            h.want_frame = true;
            wire::Request {
                head,
                kinds: wire::REQ_FRAME,
                frame_seen: h.frame_seen,
                cursor_seen: h.cursor_seen,
                flags: if sample_now { wire::REQ_SAMPLE_NOW } else { 0 },
            }
        };
        self.0.write(&r.encode())
    }

    /// Ask to be told when the cursor differs from `cursor_seen`.
    pub fn request_cursor(&self, head: u32, cursor_seen: u32) -> io::Result<()> {
        let frame_seen = {
            let mut heads = self.0.heads.lock().unwrap();
            let h = heads
                .get_mut(head as usize)
                .ok_or(io::ErrorKind::NotFound)?;
            h.cursor_seen = cursor_seen;
            h.frame_seen
        };
        let r = wire::Request {
            head,
            kinds: wire::REQ_CURSOR,
            frame_seen,
            cursor_seen,
            flags: 0,
        };
        self.0.write(&r.encode())
    }

    /// Send any message already encoded, as one write.
    pub fn send(&self, m: &[u8]) -> io::Result<()> {
        self.0.write(m)
    }

    pub(super) fn begin_android_drain(&self) -> io::Result<()> {
        self.begin_android_drain_until(std::time::Instant::now() + Duration::from_millis(500))
    }

    fn begin_android_drain_until(&self, deadline: std::time::Instant) -> io::Result<()> {
        let _gate = loop {
            match self.0.android_request_gate.try_lock() {
                Ok(gate) => break gate,
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err(io::Error::other("display request lock poisoned"))
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        self.0.fail();
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Android drain could not stop requests",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        if self.0.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Android display already closed",
            ));
        }
        self.0.android_draining.store(true, Ordering::Release);
        for head in self.0.heads.lock().unwrap().iter_mut() {
            head.want_frame = false;
        }
        Ok(())
    }

    pub(super) fn finish_android_drain(&self, timeout: Duration) -> io::Result<()> {
        if self.0.android_drain.lock().unwrap().acknowledged {
            return Ok(());
        }
        let deadline = std::time::Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Android drain timeout too large",
                )
            })?;
        if let Err(error) = self.begin_android_drain_until(deadline) {
            // Another waiter's acknowledgement closes the session under this one.
            if self.0.android_drain.lock().unwrap().acknowledged {
                return Ok(());
            }
            return Err(error);
        }
        if self
            .0
            .android_leases
            .lock()
            .unwrap()
            .values()
            .any(|&(_, active)| active)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Android GPU leases are still active",
            ));
        }
        let extension = *self.0.android_extension.lock().unwrap();
        let Some((session, index)) = extension else {
            // With no drain message, closing the viewer retires its slot set.
            self.close();
            return Ok(());
        };
        let serial = 1u64;
        {
            let mut drain = self.0.android_drain.lock().unwrap();
            if drain.serial.is_none() {
                drain.serial = Some(serial);
                let mut msg = wire::Out::new(wire::ext_type(index, 3), wire::F_MUST);
                msg.u64(session).u64(serial);
                if let Err(error) = android::write_drain(&self.0, &msg.finish(), deadline) {
                    drop(drain);
                    self.0.fail();
                    return Err(error);
                }
            }
        }
        let mut drain = self.0.android_drain.lock().unwrap();
        loop {
            if drain.acknowledged {
                drop(drain);
                self.0.fail();
                return Ok(());
            }
            if self.0.closed.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "Android drain connection closed",
                ));
            }
            let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
                drop(drain);
                self.0.fail();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Android drain acknowledgement timed out",
                ));
            };
            let (next, _) = self
                .0
                .android_drain_changed
                .wait_timeout(drain, left)
                .unwrap();
            drain = next;
        }
    }

    /// End the session: the thread reading events sees the stream end.
    pub fn close(&self) {
        self.0.closed_by_viewer.store(true, Ordering::Release);
        self.0.fail();
    }
}

/// A connected, handshaken session.
pub struct Session {
    shared: Arc<Shared>,
    sock: UnixStream,
    reader: Reader,
    pending: VecDeque<Event>,
    pub welcome: Welcome,
    pub state: Arc<StateView>,
    regions: HashMap<u32, Backing>,
    /// The storage classes `HELLO` listed: no other may arrive.
    classes: Vec<u32>,
    ports: Arc<PortTable>,
    android: AndroidState,
    ready: bool,
    handles_seen_sent: u64,
    pub frames_received: u64,
}

/// The PowerVR phone's failure, on demand: see `crate::test_hooks`.
fn test_hook_break() -> Result<(), SessionError> {
    #[cfg(feature = "test-hooks")]
    if crate::test_hooks::BREAK_ANDROID_SESSION.load(std::sync::atomic::Ordering::Acquire) {
        return Err(SessionError::Protocol(
            "shared-memory pixel slot in Android imported session (test hook)".into(),
        ));
    }
    Ok(())
}

/// How often a handshake waiting for the producer checks whether to give up.
const HANDSHAKE_SLICE: Duration = Duration::from_millis(100);

/// Wait up to `t` for `sock` to be readable. True when it is.
pub fn wait_readable(sock: &impl AsSock, t: Option<Duration>) -> io::Result<bool> {
    sys::wait_readable(sock.sock(), t)
}

impl Session {
    /// Say `HELLO` and read until `READY`.
    pub fn connect(stream: UnixStream, p: &HelloParams) -> Result<Session, SessionError> {
        Session::connect_until(stream, p, &|| false)
    }

    /// `connect`, but gives up with `Closed` within a poll slice of `cancelled`
    /// turning true. On Windows `shutdown` from another thread does not wake a
    /// read that is already blocked.
    pub fn connect_until(
        stream: UnixStream,
        p: &HelloParams,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Session, SessionError> {
        let mut list = Vec::new();
        for &kind in &p.storage {
            if kind != 0 && !list.contains(&kind) {
                list.push(kind);
            }
        }
        list.truncate(7);
        if !list.contains(&wire::STORAGE_SHM) {
            list.truncate(6);
            list.push(wire::STORAGE_SHM);
        }
        let ahb_offers: Vec<_> = p
            .offers
            .iter()
            .filter_map(|o| {
                let valid_payload = match o.name.as_str() {
                    wire::EXT_AHB => o.payload == [0; 8],
                    wire::ANDROID_AHB_EXT => o.payload.is_empty(),
                    _ => false,
                };
                (valid_payload && o.version_min <= 1 && o.version_max >= 1)
                    .then_some(o.name.as_str())
            })
            .collect();
        if list.contains(&wire::STORAGE_ANDROID_HARDWARE_BUFFER) && ahb_offers.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Android hardware buffer extension must be offered with storage",
            )
            .into());
        }
        let mut storage = [0u32; 8];
        for (i, s) in list.iter().enumerate() {
            storage[i] = *s;
        }
        let hello = Hello {
            major: wire::MAJOR,
            minor: wire::MINOR,
            features: p.features,
            name: p.name.clone(),
            storage,
            credit: p.credit,
            max_width: p.max_width,
            max_height: p.max_height,
            prev_viewer_id: p.prev.map_or(0, |v| v.viewer_id),
            max_slot_bytes: p.max_slot_bytes,
            prev_handles_taken: p.prev.map_or(0, |v| v.handles_taken),
            prev_session_id: p.prev.map_or(0, |v| v.session_id),
            offers: p.offers.clone(),
        };
        sys::no_sigpipe(&stream)?;
        send_all(&stream, &hello.encode(), None)?;
        Session::handshake(
            stream,
            p.prev.is_some(),
            list,
            p.mach.clone(),
            &ahb_offers,
            cancelled,
        )
    }

    fn handshake(
        stream: UnixStream,
        named_prev: bool,
        classes: Vec<u32>,
        mach: Option<MachStart>,
        ahb_offers: &[&str],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Session, SessionError> {
        let ports = PortTable::new(mach.as_ref().map_or(release_port as fn(u32), |m| m.1));
        let mut reader = Reader::new();
        let mut welcome: Option<Welcome> = None;
        let ahb_offered = classes.contains(&wire::STORAGE_ANDROID_HARDWARE_BUFFER);
        let mut android_side: Option<Passed> = None;
        let mut regions: HashMap<u32, (Region, Backing)> = HashMap::new();
        let mut heads: Vec<HeadState> = vec![];
        let mut pre_cursor = vec![];
        let mut pre_android = Vec::new();
        loop {
            loop {
                let got = reader.next_with(|h, m, fd| (ToViewer::decode(h, m), fd))?;
                let Some((msg, fd)) = got else { break };
                match msg? {
                    ToViewer::Welcome(w) => {
                        let accept = w.accepts.iter().find(|a| a.name == wire::EXT_IOSURFACE);
                        if let (Some(a), Some(start)) = (accept, &mach) {
                            match wire::MachAccept::decode(&a.payload) {
                                Some(m) => (start.0)(&m, ports.clone()),
                                None => ports.fail("malformed accept".into()),
                            }
                        }
                        if ahb_offered
                            && (w.state_region == 0
                                || w.feedback_region == 0
                                || w.state_region == w.feedback_region)
                        {
                            return Err(SessionError::Protocol(
                                "invalid Android state and feedback region IDs".into(),
                            ));
                        }
                        let mut ahb = w
                            .accepts
                            .iter()
                            .filter(|a| android::is_ahb_extension(&a.name));
                        if let Some(a) = ahb.next() {
                            if !ahb_offered || !ahb_offers.contains(&a.name.as_str()) {
                                return Err(SessionError::Protocol(
                                    "unsolicited Android hardware buffer extension".into(),
                                ));
                            }
                            let valid_payload = if a.name == wire::EXT_AHB {
                                a.payload == wire::AHB_ACCEPT
                            } else {
                                a.payload.is_empty()
                            };
                            if a.version != wire::ANDROID_AHB_VERSION
                                || a.index == 0
                                || !valid_payload
                                || ahb.next().is_some()
                            {
                                return Err(SessionError::Protocol(
                                    "invalid Android hardware buffer extension".into(),
                                ));
                            }
                        } else if ahb_offered {
                            return Err(SessionError::Protocol(
                                "Android hardware buffer extension not accepted".into(),
                            ));
                        }
                        welcome = Some(w);
                    }

                    ToViewer::Orphans(o) if named_prev && o.len() <= 32 => close_orphans(&o),
                    ToViewer::Orphans(_) => {
                        return Err(SessionError::Protocol("unsolicited ORPHANS".into()))
                    }
                    ToViewer::Error(e) => return Err(SessionError::Producer(e)),
                    ToViewer::Region(r) if r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER => {
                        test_hook_break()?;
                        if android_side.is_none() || pre_android.len() >= wire::MAX_SLOTS {
                            return Err(SessionError::Protocol(
                                "unexpected or excessive Android region".into(),
                            ));
                        }
                        pre_android.push(r);
                    }
                    ToViewer::Region(r) => {
                        if ahb_offered && regions.contains_key(&r.id) {
                            return Err(SessionError::Protocol(
                                "duplicate Android session region ID".into(),
                            ));
                        }
                        if ahb_offered && r.kind == wire::KIND_SLOT {
                            return Err(SessionError::Protocol(format!(
                                "shared-memory pixel slot in Android imported session, after {} Android slots",
                                pre_android.len()
                            )));
                        }
                        let m = map_region(&r, fd, &classes, &ports)?;
                        regions.insert(r.id, (r, m));
                    }
                    ToViewer::Head(h) => {
                        let n = h.head as usize;
                        if n >= wire::FEEDBACK_HEADS {
                            return Err(SessionError::Protocol("head beyond 511".into()));
                        }
                        if heads.len() <= n {
                            heads.resize(n + 1, HeadState::default());
                        }
                        heads[n].info = Some(h);
                    }
                    ToViewer::CursorImage(c) => pre_cursor.push(c),
                    ToViewer::Other { ty, flags, msg }
                        if welcome.as_ref().is_some_and(|w| {
                            w.accepts.iter().any(|a| {
                                android::is_ahb_extension(&a.name)
                                    && ty == wire::ext_type(a.index, 1)
                            })
                        }) =>
                    {
                        if flags != wire::F_MUST | wire::F_HANDLE || fd.is_none() {
                            return Err(SessionError::Protocol(
                                "Android side channel requires a handle".into(),
                            ));
                        }
                        if msg.len() != 16 || msg[8..16] != [0; 8] || android_side.is_some() {
                            return Err(SessionError::Protocol(
                                "invalid Android side channel".into(),
                            ));
                        }
                        let side = fd.unwrap();
                        if !android_stream(&side) {
                            return Err(SessionError::Protocol(
                                "Android side channel is not a connected stream".into(),
                            ));
                        }
                        android_side = Some(side);
                    }
                    ToViewer::Ready => {
                        let w = welcome
                            .ok_or_else(|| SessionError::Protocol("READY before WELCOME".into()))?;
                        if w.accepts.iter().any(|a| android::is_ahb_extension(&a.name))
                            && android_side.is_none()
                        {
                            return Err(SessionError::Protocol(
                                "missing Android side channel".into(),
                            ));
                        }
                        let mut session = Session::finish(
                            stream,
                            reader,
                            w,
                            regions,
                            heads,
                            pre_cursor,
                            classes,
                            ports,
                            android_side,
                        )?;
                        for region in pre_android {
                            session.accept_android_region(region)?;
                        }
                        return Ok(session);
                    }
                    _ => {}
                }
            }
            if reader.at_eof() {
                return Err(SessionError::Closed);
            }
            while !wait_readable(&stream, Some(HANDSHAKE_SLICE))? {
                if cancelled() {
                    return Err(SessionError::Closed);
                }
            }
            match reader.fill(stream.sock()) {
                Ok(_) => {}
                Err(Fault::Io(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        stream: UnixStream,
        reader: Reader,
        welcome: Welcome,
        mut regions: HashMap<u32, (Region, Backing)>,
        heads: Vec<HeadState>,
        pre_cursor: Vec<wire::CursorImage>,
        classes: Vec<u32>,
        ports: Arc<PortTable>,
        android_side: Option<Passed>,
    ) -> Result<Session, SessionError> {
        #[cfg(unix)]
        if let Some(side) = &android_side {
            use std::os::fd::AsRawFd;
            // SAFETY: side is an owned descriptor; fcntl reads and updates its status flags.
            let flags = unsafe { libc::fcntl(side.as_raw_fd(), libc::F_GETFL) };
            if flags < 0
                || unsafe {
                    libc::fcntl(side.as_raw_fd(), libc::F_SETFL, flags & !libc::O_NONBLOCK)
                } < 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        if welcome
            .accepts
            .iter()
            .any(|a| android::is_ahb_extension(&a.name))
        {
            let state = regions
                .get(&welcome.state_region)
                .map(|(r, _)| (r.kind, r.access));
            let feedback = regions
                .get(&welcome.feedback_region)
                .map(|(r, _)| (r.kind, r.access));
            if state != Some((wire::KIND_STATE, wire::ACCESS_READ))
                || feedback != Some((wire::KIND_FEEDBACK, wire::ACCESS_READ | wire::ACCESS_WRITE))
            {
                return Err(SessionError::Protocol(
                    "invalid Android state and feedback regions".into(),
                ));
            }
        }
        let closed = Arc::new(AtomicBool::new(false));
        let state_map = regions
            .remove(&welcome.state_region)
            .and_then(|(_, b)| b.shm())
            .ok_or_else(|| SessionError::Protocol("no state region".into()))?;
        let fb_map = regions
            .remove(&welcome.feedback_region)
            .and_then(|(_, b)| b.shm())
            .ok_or_else(|| SessionError::Protocol("no feedback region".into()))?;
        let state = Arc::new(
            StateView::new(state_map, closed.clone(), welcome.session_id)
                .map_err(|e| SessionError::Protocol(e.into()))?,
        );
        if fb_map.len() < wire::FEEDBACK_SIZE || !fb_map.writable() {
            return Err(SessionError::Protocol("feedback region".into()));
        }
        let shared = Arc::new(Shared {
            sock: Mutex::new(stream.try_clone()?),
            interrupt: stream.try_clone()?,
            feedback: fb_map,
            heads: Mutex::new(heads),
            closed,
            closed_by_viewer: AtomicBool::new(false),
            android_draining: AtomicBool::new(false),
            android_request_gate: Mutex::new(()),
            android_drain: Mutex::new(AndroidDrain::default()),
            android_drain_changed: std::sync::Condvar::new(),
            android_extension: Mutex::new(
                welcome
                    .accepts
                    .iter()
                    .find(|a| a.name == wire::ANDROID_AHB_EXT)
                    .map(|a| (welcome.session_id, a.index)),
            ),
            android_gate: Mutex::new(Arc::new(AndroidGate::default())),
            android_leases: Mutex::new(HashMap::new()),
        });
        let published = welcome.accepts.iter().any(|a| a.name == wire::EXT_AHB);
        let mut s = Session {
            shared,
            sock: stream,
            reader,
            pending: VecDeque::new(),
            welcome,
            state,
            regions: regions.into_iter().map(|(k, (_, m))| (k, m)).collect(),
            classes,
            ports,
            android: AndroidState::new(android_side, published),
            ready: true,
            handles_seen_sent: 0,
            frames_received: 0,
        };
        for c in pre_cursor {
            s.pending.push_back(Event::CursorImage(c));
        }
        s.send_handles_seen(true)?;
        Ok(s)
    }

    fn send_handles_seen(&mut self, force: bool) -> io::Result<()> {
        let n = self.reader.handles_parsed;
        if n != self.handles_seen_sent && (force || n - self.handles_seen_sent >= 16) {
            self.handles_seen_sent = n;
            self.shared.write(&wire::handles_seen(n))?;
        }
        Ok(())
    }

    /// The latest description of a head.
    pub fn head(&self, head: u32) -> Option<Head> {
        self.handle().head(head)
    }

    pub fn head_count(&self) -> usize {
        self.handle().head_count()
    }

    /// Ask for a frame. Records the request so a release re-sends it.
    pub fn request(&self, head: u32, sample_now: bool) -> io::Result<()> {
        self.handle().request(head, sample_now)
    }

    /// Ask to be told when the cursor differs from `cursor_seen`.
    pub fn request_cursor(&self, head: u32, cursor_seen: u32) -> io::Result<()> {
        self.handle().request_cursor(head, cursor_seen)
    }

    /// Send any message already encoded.
    pub fn send(&self, m: &[u8]) -> io::Result<()> {
        self.shared.write(m)
    }

    /// A clonable end for other threads to ask and send through.
    pub fn handle(&self) -> SessionHandle {
        SessionHandle(self.shared.clone())
    }

    pub fn socket(&self) -> &UnixStream {
        &self.sock
    }

    /// `HANDLE` messages whose handle this session took so far.
    pub fn handles_taken(&self) -> u64 {
        self.reader.handles_parsed
    }

    pub fn credit(&self) -> u32 {
        self.welcome.credit
    }

    /// The next event, waiting up to `timeout` (`None`: forever). `Ok(None)` on timeout.
    pub fn recv(&mut self, timeout: Option<Duration>) -> Result<Option<Event>, SessionError> {
        let result = self.recv_inner(timeout);
        let result = if self.viewer_closed_android() {
            Err(SessionError::Closed)
        } else {
            result
        };
        if result.is_err() {
            self.abort_android();
        }
        result
    }

    fn viewer_closed_android(&self) -> bool {
        self.android.published && self.shared.closed_by_viewer.load(Ordering::Acquire)
    }

    fn recv_inner(&mut self, timeout: Option<Duration>) -> Result<Option<Event>, SessionError> {
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        loop {
            if self.viewer_closed_android() {
                return Err(SessionError::Closed);
            }
            if self
                .android
                .header_started
                .is_some_and(|start| start.elapsed() >= Duration::from_secs(2))
            {
                return Err(SessionError::Protocol(
                    "Android side channel stalled".into(),
                ));
            }
            self.finish_android_worker()?;
            if self.android.header_len == self.android.header_size()
                && self.android.worker.is_none()
            {
                self.start_android_worker()?;
            }
            if let Some(e) = self.pending.pop_front() {
                return Ok(Some(e));
            }
            if let Some((frame, started)) = &self.android.deferred {
                if self.shared.closed.load(Ordering::Acquire) {
                    return Err(SessionError::Closed);
                }
                if self.android.regions.contains_key(&frame.region) {
                    let (frame, _) = self.android.deferred.take().unwrap();
                    self.on_frame(frame)?;
                    continue;
                }
                if started.elapsed() >= Duration::from_secs(2) {
                    return Err(SessionError::Protocol(
                        "Android frame handle stalled".into(),
                    ));
                }
            } else if self.step()? {
                continue;
            }
            if self.reader.at_eof() {
                self.shared.closed.store(true, Ordering::Release);
                return Err(SessionError::Closed);
            }
            let left = match deadline {
                Some(d) => {
                    let now = std::time::Instant::now();
                    if now >= d {
                        return Ok(None);
                    }
                    Some(d - now)
                }
                None => None,
            };
            let started = self
                .android
                .header_started
                .into_iter()
                .chain(self.android.deferred.as_ref().map(|(_, started)| *started))
                .min();
            let left = if let Some(started) = started {
                let Some(remaining) = Duration::from_secs(2).checked_sub(started.elapsed()) else {
                    self.abort_android();
                    return Err(SessionError::Protocol(
                        "Android side channel stalled".into(),
                    ));
                };
                Some(left.map_or(remaining, |d| d.min(remaining)))
            } else {
                left
            };
            let left = if self.android.worker.is_some() {
                Some(left.map_or(Duration::from_millis(10), |d| {
                    d.min(Duration::from_millis(10))
                }))
            } else {
                left
            };
            let (main_ready, side_ready) = self.wait_inputs(left)?;
            if side_ready {
                if let Err(error) = self.read_android_header() {
                    if matches!(&error, SessionError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof)
                    {
                        if main_ready {
                            self.reader.fill(self.sock.sock())?;
                            while self.step()? {}
                        }
                        if self.shared.closed.load(Ordering::Acquire)
                            && self.shared.android_drain.lock().unwrap().acknowledged
                        {
                            return Err(SessionError::Closed);
                        }
                        return Err(SessionError::Protocol("Android side channel EOF".into()));
                    }
                    return Err(error);
                }
            }
            if main_ready {
                match self.reader.fill(self.sock.sock()) {
                    Ok(_) => {}
                    Err(Fault::Io(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }

    /// Process one buffered message. False when none is buffered.
    fn step(&mut self) -> Result<bool, SessionError> {
        let was = self.reader.handles_parsed;
        let got = self
            .reader
            .next_with(|h, m, fd| (ToViewer::decode(h, m), fd))?;
        let Some((msg, fd)) = got else {
            return Ok(false);
        };
        match msg? {
            ToViewer::Frame(f) => self.on_frame(f)?,
            ToViewer::Region(r) if r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER => {
                test_hook_break()?;
                self.accept_android_region(r)?;
            }
            ToViewer::Region(r) => {
                if self
                    .welcome
                    .accepts
                    .iter()
                    .any(|a| android::is_ahb_extension(&a.name))
                    && (r.id == self.welcome.state_region
                        || r.id == self.welcome.feedback_region
                        || self.regions.contains_key(&r.id))
                {
                    return Err(SessionError::Protocol(
                        "duplicate Android session region ID".into(),
                    ));
                }
                if self
                    .welcome
                    .accepts
                    .iter()
                    .any(|a| android::is_ahb_extension(&a.name))
                    && r.kind == wire::KIND_SLOT
                {
                    // No Android slots means the producer could not allocate any; some, that it could not fill them.
                    return Err(SessionError::Protocol(format!(
                        "shared-memory pixel slot in Android imported session, after {} Android slots and {} frames",
                        self.android.regions.len() + self.android.waiting.len(),
                        self.frames_received
                    )));
                }
                let m = map_region(&r, fd, &self.classes, &self.ports)?;
                self.regions.insert(r.id, m);
            }
            ToViewer::RegionGone(id) => {
                if let Some(region) = self.android.waiting.remove(&id) {
                    if self.android.retired.len() >= wire::MAX_SLOTS {
                        return Err(SessionError::Protocol(
                            "too many retired Android regions".into(),
                        ));
                    }
                    self.android
                        .retired
                        .insert(id, (android_generation(&region), region.size));
                }
                if let Some((region, slot)) = self.android.regions.remove(&id) {
                    slot.state.lock().unwrap().retired = true;
                    self.android_gate().record(region.size, &slot.buffer);
                }
                self.regions.remove(&id);
                self.ports.discard(id);
                self.pending.push_back(Event::RegionGone(id));
            }
            ToViewer::Head(h) => {
                let n = h.head as usize;
                if n >= wire::FEEDBACK_HEADS {
                    return Err(SessionError::Protocol("head beyond 511".into()));
                }
                let mut heads = self.shared.heads.lock().unwrap();
                if heads.len() <= n {
                    heads.resize(n + 1, HeadState::default());
                }
                heads[n].info = Some(h.clone());
                drop(heads);
                self.pending.push_back(Event::Head(h));
            }
            ToViewer::CursorImage(c) => self.pending.push_back(Event::CursorImage(c)),
            ToViewer::CursorNotify { head, cursor_seq } => self
                .pending
                .push_back(Event::CursorNotify { head, cursor_seq }),
            ToViewer::InputAck(s) => self.pending.push_back(Event::InputAck(s)),
            ToViewer::InputState { flags, leds } => {
                self.pending.push_back(Event::InputState { flags, leds })
            }
            ToViewer::Error(e) => {
                self.shared.closed.store(true, Ordering::Release);
                return Err(SessionError::Producer(e));
            }
            ToViewer::Other { ty, flags, msg } => {
                if self
                    .shared
                    .android_extension
                    .lock()
                    .unwrap()
                    .is_some_and(|(_, index)| ty == wire::ext_type(index, 4))
                {
                    let valid_header = flags == wire::F_MUST && msg.len() == 24;
                    let session = msg
                        .get(8..16)
                        .map(|b| u64::from_le_bytes(b.try_into().unwrap()));
                    let serial = msg
                        .get(16..24)
                        .map(|b| u64::from_le_bytes(b.try_into().unwrap()));
                    let mut drain = self.shared.android_drain.lock().unwrap();
                    let active = self
                        .shared
                        .android_leases
                        .lock()
                        .unwrap()
                        .values()
                        .any(|&(_, active)| active);
                    if !valid_header
                        || session != Some(self.welcome.session_id)
                        || serial != drain.serial
                        || drain.acknowledged
                        || active
                    {
                        return Err(SessionError::Protocol(
                            "invalid Android drain acknowledgement".into(),
                        ));
                    }
                    drain.acknowledged = true;
                    self.shared.android_drain_changed.notify_all();
                } else if ty >= 0x0100 {
                    self.pending.push_back(Event::Ext { ty, msg });
                } else {
                    self.pending.push_back(Event::Unknown { ty });
                }
            }
            ToViewer::Orphans(_) => {
                return Err(SessionError::Protocol("unsolicited ORPHANS".into()))
            }
            ToViewer::Welcome(_) | ToViewer::Ready => {}
        }
        if self.reader.handles_parsed != was {
            self.send_handles_seen(false)?;
        }
        Ok(true)
    }

    fn on_frame(&mut self, f: Frame) -> Result<(), SessionError> {
        if self.android.published && self.android.waiting.contains_key(&f.region) {
            self.android.deferred = Some((f, std::time::Instant::now()));
            return Ok(());
        }
        if self
            .welcome
            .accepts
            .iter()
            .any(|a| android::is_ahb_extension(&a.name))
            && !self.android.regions.contains_key(&f.region)
        {
            return Err(SessionError::Protocol(
                "FRAME is not an Android slot".into(),
            ));
        }
        if self.android.waiting.contains_key(&f.region) {
            return Err(SessionError::Protocol(
                "Android frame before import ready".into(),
            ));
        }
        if let Some((_, slot)) = self.android.regions.get(&f.region) {
            if !slot.state.lock().unwrap().ready {
                return Err(SessionError::Protocol(
                    "Android frame before import ready".into(),
                ));
            }
            let heads = self.shared.heads.lock().unwrap();
            if heads
                .get(f.head as usize)
                .and_then(|h| h.info.as_ref())
                .is_none()
                || f.head as usize >= wire::FEEDBACK_HEADS
                || f.lease as usize >= wire::MAX_LEASES
                || f.lease as u32 >= self.welcome.credit.max(1)
                || f.lease_seq == 0
            {
                return Err(SessionError::Protocol("invalid Android frame lease".into()));
            }
            drop(heads);
            let mut leases = self.shared.android_leases.lock().unwrap();
            if leases
                .get(&(f.head, f.lease))
                .is_some_and(|&(seq, active)| active || f.lease_seq <= seq)
            {
                return Err(SessionError::Protocol(
                    "duplicate or stale Android frame lease".into(),
                ));
            }
            leases.insert((f.head, f.lease), (f.lease_seq, true));
        }
        self.on_frame_inner(f)
    }

    fn on_frame_inner(&mut self, f: Frame) -> Result<(), SessionError> {
        let android = self.android.regions.get(&f.region).cloned();
        let backing = android
            .is_none()
            .then(|| {
                self.regions
                    .get(&f.region)
                    .cloned()
                    .ok_or_else(|| SessionError::Protocol("FRAME names an unknown region".into()))
            })
            .transpose()?;
        let (info, stale) = {
            let mut heads = self.shared.heads.lock().unwrap();
            let h = heads
                .get_mut(f.head as usize)
                .ok_or_else(|| SessionError::Protocol("FRAME for an unknown head".into()))?;
            let info = h
                .info
                .clone()
                .ok_or_else(|| SessionError::Protocol("FRAME before HEAD".into()))?;
            if f.lease as u32 >= self.welcome.credit.max(1) {
                return Err(SessionError::Protocol("lease index beyond credit".into()));
            }
            h.frame_seen = h.frame_seen.max(f.serial);
            h.want_frame = false;
            let stale = f.mode_serial != info.mode_serial;
            (info, stale)
        };
        if let Some((region, slot)) = android {
            let plane = android::plane(&region)?;
            if !stale
                && ((plane.width, plane.height) != (info.width, info.height)
                    || (!self.android.published && plane.stride != info.stride))
            {
                return Err(SessionError::Protocol(
                    "Android slot does not match its head".into(),
                ));
            }
            self.pending
                .push_back(Event::AndroidFrame(AndroidFrameLease {
                    shared: self.shared.clone(),
                    frame: f,
                    buffer: slot.buffer.clone(),
                    width: info.width,
                    height: info.height,
                    stride: plane.stride,
                    fourcc: plane.fourcc,
                    stale_mode: stale,
                    live: true,
                }));
        } else {
            let backing = backing.unwrap();
            // A GPU slot describes its own plane; HEAD's stride does not apply.
            let (stride, offset, fourcc) = match &backing {
                Backing::Shm(slot) => {
                    if !stale && slot.len() < info.stride as usize * info.height as usize {
                        return Err(SessionError::Protocol("slot smaller than its head".into()));
                    }
                    (info.stride, 0, info.fourcc)
                }
                Backing::Gpu(g) => {
                    if !stale && g.size_px() != (info.width, info.height) {
                        return Err(SessionError::Protocol(
                            "GPU slot is not its head's size".into(),
                        ));
                    }
                    (g.stride(), g.offset(), g.fourcc())
                }
                Backing::Fence => {
                    return Err(SessionError::Protocol("FRAME names a fence".into()));
                }
            };
            self.pending.push_back(Event::Frame(FrameLease {
                shared: self.shared.clone(),
                backing,
                width: info.width,
                height: info.height,
                stride,
                offset,
                fourcc,
                stale_mode: stale,
                frame: f,
                live: true,
            }));
        }
        self.frames_received += 1;
        Ok(())
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.abort_android();
    }
}

fn close_orphans(orphans: &[(u64, u64)]) {
    for &(_, value) in orphans {
        sys::close_orphan(value);
    }
}

/// Without a Mach registration there are no send rights to give back.
fn release_port(_: u32) {}

fn map_region(
    r: &Region,
    fd: Option<Passed>,
    classes: &[u32],
    ports: &Arc<PortTable>,
) -> Result<Backing, SessionError> {
    if !classes.contains(&r.storage) {
        return Err(SessionError::Protocol(
            "storage class this viewer did not list".into(),
        ));
    }
    if r.storage == wire::STORAGE_IOSURFACE {
        return gpu_region(r, None, ports);
    }
    let fd = fd.ok_or_else(|| SessionError::Protocol("REGION without a handle".into()))?;
    if r.storage != wire::STORAGE_SHM {
        return gpu_region(r, Some(fd), ports);
    }
    if r.size == 0 || !r.size.is_multiple_of(wire::REGION_ALIGN) {
        return Err(SessionError::Protocol(
            "region size is not a multiple of 64 KiB".into(),
        ));
    }
    let writable = r.access & wire::ACCESS_WRITE != 0;
    let expect = if writable {
        Expect::Writable
    } else {
        Expect::ReadOnly
    };
    Mapping::map(fd, r.size, writable, expect)
        .map(|m| Backing::Shm(Arc::new(m)))
        .map_err(|e| SessionError::Protocol(format!("region {}: {e}", r.id)))
}

/// A GPU region: its handle is kept, never mapped.
fn gpu_region(
    r: &Region,
    handle: Option<Passed>,
    ports: &Arc<PortTable>,
) -> Result<Backing, SessionError> {
    let bad = |s: &str| SessionError::Protocol(format!("region {}: {s}", r.id));
    if r.kind == wire::KIND_FENCE && r.storage == wire::STORAGE_WIN32 && r.size == 0 {
        return Ok(Backing::Fence);
    }
    if r.kind != wire::KIND_SLOT || r.size == 0 {
        return Err(bad("not a GPU slot"));
    }
    let plane = match r.storage {
        wire::STORAGE_DMABUF => GpuPlane::Dmabuf(wire::GpuRegion::decode(&r.payload)?),
        wire::STORAGE_IOSURFACE => GpuPlane::Iosurface(wire::GpuRegion::decode(&r.payload)?),
        _ => GpuPlane::Win32(wire::Win32Region::decode(&r.payload)?),
    };
    if r.storage == wire::STORAGE_IOSURFACE {
        ports.expect(r.id);
    }
    let slot = GpuSlot {
        handle,
        size: r.size,
        plane,
        region: r.id,
        ports: (r.storage == wire::STORAGE_IOSURFACE).then(|| ports.clone()),
    };
    if !slot.fits() {
        return Err(bad("the plane lies outside its memory"));
    }
    Ok(Backing::Gpu(Arc::new(slot)))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::{FromRawFd, OwnedFd};

    fn memfd(size: u64) -> Arc<Mapping> {
        // SAFETY: a fresh memfd, sized and owned here.
        let fd = unsafe {
            let raw = libc::memfd_create(c"t".as_ptr(), libc::MFD_CLOEXEC);
            assert!(raw >= 0);
            assert_eq!(libc::ftruncate(raw, size as libc::off_t), 0);
            OwnedFd::from_raw_fd(raw)
        };
        Arc::new(Mapping::map(fd, size, true, Expect::Nothing).unwrap())
    }

    fn lease(want: bool) -> (FrameLease, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        b.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let fb = Arc::try_unwrap(memfd(65536)).ok().unwrap();
        let shared = Arc::new(Shared {
            interrupt: a.try_clone().unwrap(),
            sock: Mutex::new(a),
            feedback: fb,
            heads: Mutex::new(vec![HeadState {
                want_frame: want,
                frame_seen: 5,
                ..Default::default()
            }]),
            closed: Arc::new(AtomicBool::new(false)),
            closed_by_viewer: AtomicBool::new(false),
            android_draining: AtomicBool::new(false),
            android_request_gate: Mutex::new(()),
            android_drain: Mutex::new(AndroidDrain::default()),
            android_drain_changed: std::sync::Condvar::new(),
            android_extension: Mutex::new(None),
            android_gate: Mutex::new(Arc::new(AndroidGate::default())),
            android_leases: Mutex::new(HashMap::new()),
        });
        let frame = Frame {
            head: 0,
            region: 9,
            serial: 5,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 2,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 77,
            damage: wire::Damage::Whole,
        };
        let l = FrameLease {
            shared,
            frame,
            backing: Backing::Shm(memfd(65536)),
            width: 16,
            height: 4,
            stride: 256,
            offset: 0,
            fourcc: wire::FOURCC_XR24,
            stale_mode: false,
            live: true,
        };
        (l, b)
    }

    fn released(l: &FrameLease) -> u64 {
        l.shared
            .feedback
            .load64(wire::feedback::HEADER + 2 * 8, Ordering::Acquire)
    }

    fn sent(mut peer: UnixStream) -> Vec<u8> {
        let mut v = vec![];
        let mut b = [0u8; 64];
        while let Ok(n) = peer.read(&mut b) {
            if n == 0 {
                break;
            }
            v.extend_from_slice(&b[..n]);
        }
        v
    }

    #[test]
    fn a_release_stores_the_lease_token_and_resends_an_outstanding_request() {
        let (l, peer) = lease(true);
        let shared = l.shared.clone();
        assert_eq!(released(&l), 0);
        l.release();
        assert_eq!(shared.feedback.load64(64 + 2 * 8, Ordering::Acquire), 77);
        drop(shared);
        let m = sent(peer);
        assert_eq!(m.len(), 32);
        assert_eq!(u16::from_le_bytes([m[0], m[1]]), wire::ty::REQUEST);
        assert_eq!(u64::from_le_bytes(m[16..24].try_into().unwrap()), 5);
        assert_eq!(
            u32::from_le_bytes(m[28..32].try_into().unwrap()),
            0,
            "a retry never carries SAMPLE_NOW"
        );
    }

    #[test]
    fn a_quiet_release_stores_but_sends_nothing() {
        let (l, peer) = lease(true);
        let shared = l.shared.clone();
        l.release_quiet();
        assert_eq!(shared.feedback.load64(64 + 2 * 8, Ordering::Acquire), 77);
        drop(shared);
        assert!(sent(peer).is_empty());
    }

    #[test]
    fn dropping_a_lease_releases_it_once() {
        let (l, peer) = lease(false);
        let shared = l.shared.clone();
        drop(l);
        assert_eq!(shared.feedback.load64(64 + 2 * 8, Ordering::Acquire), 77);
        drop(shared);
        assert!(
            sent(peer).is_empty(),
            "no request outstanding, none re-sent"
        );
    }

    #[test]
    fn a_failed_resend_ends_the_session() {
        let (l, peer) = lease(true);
        let shared = l.shared.clone();
        drop(peer);
        l.release();
        assert!(
            shared.closed.load(Ordering::Acquire),
            "a lost request must not leave the viewer waiting"
        );
    }
}
