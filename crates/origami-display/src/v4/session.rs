//! The viewer side of a version 4 session: handshake, regions, heads, and
//! frame leases that release themselves.

use super::gpu_buffers::{self, KindAnswer, Path};
use super::hardware::BufferTable;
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
    /// The producer ended the connection because a head's GPU path failed.
    /// The viewer reconnects: this is never terminal.
    GpuBuffers {
        reason: u32,
        text: String,
    },
    Closed,
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Io(e) => write!(f, "{e}"),
            SessionError::Protocol(s) => write!(f, "producer broke the protocol: {s}"),
            SessionError::Producer(e) => write!(f, "producer error {}: {}", e.code, e.text),
            SessionError::Unavailable(s) => f.write_str(s),
            SessionError::GpuBuffers { reason, text } => write!(
                f,
                "GPU buffers failed, because {} ({text})",
                gpu_buffers::reason_name(*reason)
            ),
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
    /// The latest `PATH`: every `FRAME` of the head names a region of its kind.
    path: Option<Path>,
}

pub(super) struct Shared {
    sock: Mutex<UnixStream>,
    interrupt: UnixStream,
    feedback: Mapping,
    heads: Mutex<Vec<HeadState>>,
    closed: Arc<AtomicBool>,
    closed_by_viewer: AtomicBool,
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

fn release_frame(shared: &Shared, f: &Frame, resend: bool) {
    shared.store_release(f.head, f.lease, f.lease_seq);
    if resend {
        resend_frame_request(shared, f);
    }
}

fn resend_frame_request(shared: &Shared, f: &Frame) {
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
        if shared.write(&request.encode()).is_err() {
            shared.fail();
        }
    }
}

pub enum Event {
    Frame(FrameLease),
    Head(Head),
    /// Where a head is now, and why: sent at a start point.
    Path(Path),
    /// The cause of a temporary fallback has cleared.
    PathAvailable {
        head: u32,
        kind: u32,
    },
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

    /// End the session: the thread reading events sees the stream end.
    pub fn close(&self) {
        self.0.closed_by_viewer.store(true, Ordering::Release);
        self.0.fail();
    }
}

/// What the producer answered to `qemu.gpu-buffers`: the extension's message
/// index, and per offered kind whether it can lend it.
#[derive(Debug, Clone)]
pub struct GpuAccept {
    pub index: u8,
    pub kinds: Vec<KindAnswer>,
}

/// A connected, handshaken session.
pub struct Session {
    shared: Arc<Shared>,
    sock: UnixStream,
    reader: Reader,
    pending: VecDeque<Event>,
    pub welcome: Welcome,
    pub state: Arc<StateView>,
    /// `Some` when the producer accepted `qemu.gpu-buffers`.
    pub gpu: Option<GpuAccept>,
    regions: HashMap<u32, Backing>,
    /// The storage classes `HELLO` listed: no other may arrive.
    classes: Vec<u32>,
    ports: Arc<PortTable>,
    buffers: Arc<BufferTable>,
    ready: bool,
    handles_seen_sent: u64,
    pub frames_received: u64,
}

/// How often a handshake waiting for the producer checks whether to give up.
const HANDSHAKE_SLICE: Duration = Duration::from_millis(100);

/// Wait up to `t` for `sock` to be readable. True when it is.
pub fn wait_readable(sock: &impl AsSock, t: Option<Duration>) -> io::Result<bool> {
    sys::wait_readable(sock.sock(), t)
}

/// The producer's `ERROR` as the error it ends the session with.
fn producer_error(e: ErrorMsg) -> SessionError {
    if e.code == wire::err::GPU_BUFFERS {
        SessionError::GpuBuffers {
            reason: e.reserved,
            text: e.text,
        }
    } else {
        SessionError::Producer(e)
    }
}

/// The kind of storage behind a region, as a `PATH` names it.
fn region_kind(b: &Backing) -> Option<u32> {
    Some(match b {
        Backing::Shm(_) => gpu_buffers::KIND_SHM,
        Backing::Gpu(g) => match g.plane {
            GpuPlane::Dmabuf(_) => gpu_buffers::KIND_DMABUF,
            GpuPlane::Win32(_) => gpu_buffers::KIND_D3D12,
            GpuPlane::Iosurface(_) => gpu_buffers::KIND_IOSURFACE,
            GpuPlane::Ahb(_) => gpu_buffers::KIND_AHB,
        },
        Backing::Fence => return None,
    })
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
        let gpu_offered = p.offers.iter().any(|o| o.name == gpu_buffers::NAME);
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
            gpu_offered,
            cancelled,
        )
    }

    fn handshake(
        stream: UnixStream,
        named_prev: bool,
        classes: Vec<u32>,
        mach: Option<MachStart>,
        gpu_offered: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Session, SessionError> {
        let ports = PortTable::new(mach.as_ref().map_or(release_port as fn(u32), |m| m.1));
        let buffers = BufferTable::new();
        let mut reader = Reader::new();
        let mut welcome: Option<Welcome> = None;
        let mut gpu: Option<GpuAccept> = None;
        let mut regions: HashMap<u32, (Region, Backing)> = HashMap::new();
        let mut heads: Vec<HeadState> = vec![];
        let mut early = vec![];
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
                        if let Some(a) = w.accepts.iter().find(|a| a.name == gpu_buffers::NAME) {
                            if !gpu_offered || a.version != gpu_buffers::VERSION || a.index == 0 {
                                return Err(SessionError::Protocol(
                                    "invalid qemu.gpu-buffers accept".into(),
                                ));
                            }
                            gpu = Some(GpuAccept {
                                index: a.index,
                                kinds: gpu_buffers::decode_accept(&a.payload)?,
                            });
                        }
                        welcome = Some(w);
                    }

                    ToViewer::Orphans(o) if named_prev && o.len() <= 32 => close_orphans(&o),
                    ToViewer::Orphans(_) => {
                        return Err(SessionError::Protocol("unsolicited ORPHANS".into()))
                    }
                    ToViewer::Error(e) => return Err(producer_error(e)),
                    ToViewer::Region(r) => {
                        let m = map_region(&r, fd, &classes, &ports, &buffers)?;
                        regions.insert(r.id, (r, m));
                    }
                    ToViewer::Other { ty, .. }
                        if welcome.as_ref().is_some_and(|w| is_side_socket(ty, w)) =>
                    {
                        start_side(&buffers, &classes, fd)?;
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
                    ToViewer::CursorImage(c) => early.push(Event::CursorImage(c)),
                    ToViewer::Other { ty, msg, .. }
                        if gpu
                            .as_ref()
                            .is_some_and(|g| ty == wire::ext_type(g.index, gpu_buffers::PATH)) =>
                    {
                        let path = Path::decode(&msg)?;
                        let n = path.head as usize;
                        if n >= wire::FEEDBACK_HEADS {
                            return Err(SessionError::Protocol(
                                "PATH for a head beyond 511".into(),
                            ));
                        }
                        if heads.len() <= n {
                            heads.resize(n + 1, HeadState::default());
                        }
                        heads[n].path = Some(path.clone());
                        early.push(Event::Path(path));
                    }
                    ToViewer::Ready => {
                        let w = welcome
                            .ok_or_else(|| SessionError::Protocol("READY before WELCOME".into()))?;
                        return Session::finish(
                            stream, reader, w, gpu, regions, heads, early, classes, ports, buffers,
                        );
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
        gpu: Option<GpuAccept>,
        mut regions: HashMap<u32, (Region, Backing)>,
        heads: Vec<HeadState>,
        early: Vec<Event>,
        classes: Vec<u32>,
        ports: Arc<PortTable>,
        buffers: Arc<BufferTable>,
    ) -> Result<Session, SessionError> {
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
        });
        let mut s = Session {
            shared,
            sock: stream,
            reader,
            pending: early.into(),
            welcome,
            state,
            gpu,
            regions: regions.into_iter().map(|(k, (_, m))| (k, m)).collect(),
            classes,
            ports,
            buffers,
            ready: true,
            handles_seen_sent: 0,
            frames_received: 0,
        };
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
        let deadline = timeout.map(|t| std::time::Instant::now() + t);
        loop {
            if let Some(e) = self.pending.pop_front() {
                return Ok(Some(e));
            }
            if self.step()? {
                continue;
            }
            // A viewer-side close ends this even where `shutdown` wakes no read.
            if self.reader.at_eof() || self.shared.closed.load(Ordering::Acquire) {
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
            if wait_readable(&self.sock, left)? {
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
            ToViewer::Region(r) => {
                let m = map_region(&r, fd, &self.classes, &self.ports, &self.buffers)?;
                self.regions.insert(r.id, m);
            }
            ToViewer::RegionGone(id) => {
                self.regions.remove(&id);
                self.ports.discard(id);
                self.buffers.discard(id);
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
                return Err(producer_error(e));
            }
            ToViewer::Other { ty, msg, .. } => {
                let gpu = self.gpu.as_ref().map(|g| g.index);
                if is_side_socket(ty, &self.welcome) {
                    start_side(&self.buffers, &self.classes, fd)?;
                } else if gpu.is_some_and(|i| ty >> 8 == u16::from(i)) {
                    self.on_gpu_message((ty & 0xFF) as u8, ty, msg)?;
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

    /// A `qemu.gpu-buffers` message after `READY`.
    fn on_gpu_message(&mut self, local: u8, ty: u16, msg: Vec<u8>) -> Result<(), SessionError> {
        match local {
            gpu_buffers::PATH => {
                let path = Path::decode(&msg)?;
                let mut heads = self.shared.heads.lock().unwrap();
                let h = heads
                    .get_mut(path.head as usize)
                    .ok_or_else(|| SessionError::Protocol("PATH for an unknown head".into()))?;
                h.path = Some(path.clone());
                drop(heads);
                self.pending.push_back(Event::Path(path));
            }
            gpu_buffers::PATH_AVAILABLE => {
                let (head, kind) = gpu_buffers::decode_path_available(&msg)?;
                self.pending.push_back(Event::PathAvailable { head, kind });
            }
            _ => self.pending.push_back(Event::Ext { ty, msg }),
        }
        Ok(())
    }

    fn on_frame(&mut self, f: Frame) -> Result<(), SessionError> {
        let backing = self
            .regions
            .get(&f.region)
            .cloned()
            .ok_or_else(|| SessionError::Protocol("FRAME names an unknown region".into()))?;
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
            // Once a head has a PATH, its frames name regions of that kind.
            if let Some(path) = &h.path {
                if region_kind(&backing) != Some(path.kind) {
                    return Err(SessionError::Protocol(
                        "FRAME names a region of another kind than its head's PATH".into(),
                    ));
                }
            }
            h.frame_seen = h.frame_seen.max(f.serial);
            h.want_frame = false;
            let stale = f.mode_serial != info.mode_serial;
            (info, stale)
        };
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
        self.frames_received += 1;
        Ok(())
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }
}

fn close_orphans(orphans: &[(u64, u64)]) {
    for &(_, value) in orphans {
        sys::close_orphan(value);
    }
}

/// Whether `ty` is the message that hands over the side socket hardware buffers travel on:
/// local type 1 of `qemu.gpu-buffers`, or of QEMU's own `android.ahb`.
fn is_side_socket(ty: u16, welcome: &Welcome) -> bool {
    welcome.accepts.iter().any(|a| {
        matches!(a.name.as_str(), gpu_buffers::NAME | wire::EXT_AHB)
            && ty == wire::ext_type(a.index, gpu_buffers::SIDE_SOCKET)
    })
}

fn start_side(
    buffers: &Arc<BufferTable>,
    classes: &[u32],
    fd: Option<Passed>,
) -> Result<(), SessionError> {
    let bad = |s: &str| SessionError::Protocol(format!("side socket: {s}"));
    if !classes.contains(&wire::STORAGE_ANDROID_HARDWARE_BUFFER) {
        return Err(bad("this viewer did not list hardware buffers"));
    }
    let fd = fd.ok_or_else(|| bad("no descriptor"))?;
    buffers.start(fd).map_err(|e| bad(&e.to_string()))
}

impl Drop for Session {
    fn drop(&mut self) {
        self.buffers.close();
    }
}

/// Without a Mach registration there are no send rights to give back.
fn release_port(_: u32) {}

fn map_region(
    r: &Region,
    fd: Option<Passed>,
    classes: &[u32],
    ports: &Arc<PortTable>,
    buffers: &Arc<BufferTable>,
) -> Result<Backing, SessionError> {
    if !classes.contains(&r.storage) {
        return Err(SessionError::Protocol(
            "storage class this viewer did not list".into(),
        ));
    }
    // These two have no descriptor on the main stream: their handles come another way.
    if matches!(
        r.storage,
        wire::STORAGE_IOSURFACE | wire::STORAGE_ANDROID_HARDWARE_BUFFER
    ) {
        return gpu_region(r, None, ports, buffers);
    }
    let fd = fd.ok_or_else(|| SessionError::Protocol("REGION without a handle".into()))?;
    if r.storage != wire::STORAGE_SHM {
        return gpu_region(r, Some(fd), ports, buffers);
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
    buffers: &Arc<BufferTable>,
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
        wire::STORAGE_ANDROID_HARDWARE_BUFFER => {
            GpuPlane::Ahb(wire::GpuRegion::decode_android(&r.payload, r.id, r.size)?)
        }
        _ => GpuPlane::Win32(wire::Win32Region::decode(&r.payload)?),
    };
    if r.storage == wire::STORAGE_IOSURFACE {
        ports.expect(r.id);
    }
    if r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER {
        buffers.expect(r.id);
    }
    let slot = GpuSlot {
        handle,
        size: r.size,
        plane,
        region: r.id,
        ports: (r.storage == wire::STORAGE_IOSURFACE).then(|| ports.clone()),
        buffers: (r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER).then(|| buffers.clone()),
    };
    if !slot.fits() {
        return Err(bad("the plane lies outside its memory"));
    }
    Ok(Backing::Gpu(Arc::new(slot)))
}

#[cfg(all(test, target_os = "linux"))]
pub(super) mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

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

    fn read_hello(peer: &mut UnixStream) -> wire::Hello {
        let mut header = [0; 8];
        peer.read_exact(&mut header).unwrap();
        let parsed = wire::Header::parse(&header).unwrap();
        assert_eq!(parsed.ty, wire::ty::HELLO);
        let mut message = header.to_vec();
        message.resize(parsed.len as usize, 0);
        peer.read_exact(&mut message[header.len()..]).unwrap();
        wire::Hello::decode(&message).unwrap()
    }

    fn memfd_raw(size: u64) -> OwnedFd {
        // SAFETY: a fresh memfd, sized and owned here.
        unsafe {
            let raw =
                libc::memfd_create(c"t".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
            assert!(raw >= 0);
            assert_eq!(libc::ftruncate(raw, size as libc::off_t), 0);
            OwnedFd::from_raw_fd(raw)
        }
    }

    fn sealed(fd: &OwnedFd, future_write: bool) {
        let want = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
        let want = want
            | if future_write {
                libc::F_SEAL_FUTURE_WRITE
            } else {
                0
            };
        for seals in [want, libc::F_SEAL_SEAL] {
            // SAFETY: adding seals to a memfd owned here.
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, seals) },
                0
            );
        }
    }

    /// The producer's half of a greeting: read HELLO, answer WELCOME, the regions and READY.
    pub(in crate::v4) fn answer_hello(peer: &mut UnixStream) {
        read_hello(peer);
        let welcome = Welcome {
            major: wire::MAJOR,
            minor: wire::MINOR,
            features: 0,
            session_id: 0x1234,
            viewer_id: 1,
            state_region: 1,
            feedback_region: 2,
            credit: 1,
            max_viewers: 4,
            name: "quiet".into(),
            accepts: vec![],
        };
        send_all(peer, &welcome.encode(), None).unwrap();
        let state = memfd_raw(65536);
        let map = Mapping::map(state.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap();
        map.copy_in(0, &wire::STATE_MAGIC.to_le_bytes());
        map.copy_in(4, &wire::MAJOR.to_le_bytes());
        map.store64(8, 0x1234, Ordering::Relaxed);
        map.store32(16, 64, Ordering::Relaxed);
        map.store32(20, 64, Ordering::Relaxed);
        map.store32(24, 1, Ordering::Relaxed);
        sealed(&state, true);
        let feedback = memfd_raw(65536);
        sealed(&feedback, false);
        for (id, kind, access, fd) in [
            (1, wire::KIND_STATE, wire::ACCESS_READ, &state),
            (2, wire::KIND_FEEDBACK, wire::ACCESS_WRITE, &feedback),
        ] {
            let region = Region {
                id,
                kind,
                storage: 1,
                access,
                size: 65536,
                payload: vec![],
            };
            send_all(peer, &region.encode(), Some(fd.as_raw_fd())).unwrap();
        }
        send_all(peer, &wire::ready(), None).unwrap();
    }

    /// A session up against a producer that then says nothing.
    fn quiet_session() -> (Session, UnixStream) {
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || Session::connect(viewer, &HelloParams::default()));
        answer_hello(&mut peer);
        (thread.join().unwrap().unwrap(), peer)
    }

    /// Windows cannot wake a blocked read with `shutdown`, so `interrupt` here reaches nothing.
    #[test]
    fn closing_ends_recv_when_the_shutdown_wakes_nothing() {
        let (mut session, _peer) = quiet_session();
        let (elsewhere, _) = UnixStream::pair().unwrap();
        Arc::get_mut(&mut session.shared).unwrap().interrupt = elsewhere;
        session.handle().close();
        let ended = session.recv(Some(Duration::from_millis(300)));
        assert!(
            matches!(ended, Err(SessionError::Closed)),
            "recv did not end"
        );
    }

    #[test]
    fn hello_keeps_shm_when_the_storage_list_is_full() {
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || read_hello(&mut peer).storage);
        let p = HelloParams {
            storage: vec![7, 8, 9, 10, 11, 12, 13],
            ..Default::default()
        };
        let _ = Session::connect(viewer, &p);
        let storage = thread.join().unwrap();
        assert_eq!(&storage[..6], &[7, 8, 9, 10, 11, 12]);
        assert_eq!(storage[6], wire::STORAGE_SHM);
        assert_eq!(storage[7], 0);
    }
}
