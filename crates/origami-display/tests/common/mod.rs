//! A scripted producer that speaks `qemu.gpu-buffers`, for the viewer's tests.
#![allow(dead_code)]

use origami_display::v4::attach::Attached;
use origami_display::v4::gpu_buffers::{self, KindOffer, Path};
use origami_display::v4::regions::{Expect, GpuSlot, Mapping};
use origami_display::v4::sys::{AsSock, UnixListener, UnixStream};
use origami_display::v4::transport::{send_all, Reader};
use origami_display::v4::wire::{self, ErrorMsg, Hello, ToProducer};
use origami_display::{GpuImportError, Importer, Memory};
use origami_engine::{GpuMemory, MachineId};
use std::any::Any;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const W: u32 = 64;
pub const H: u32 = 32;
pub const PIXEL: u32 = 0x00_12_34_56;
pub const GPU: u32 = gpu_buffers::KIND_DMABUF;

pub struct Mem;
impl GpuMemory for Mem {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// An importer that can import dma-bufs, or refuses them with `refuse`.
pub struct Fake {
    pub refuse: Option<u32>,
}

impl Importer for Fake {
    fn caps(&self) -> u32 {
        0
    }
    fn device_uuid(&self) -> [u8; 16] {
        [0; 16]
    }
    fn export_uuid(&self) -> Option<[u8; 16]> {
        None
    }
    fn accepts(&self, _: &[u8; 16], _: &[u8; 16]) -> Result<(), String> {
        Err("fake".into())
    }
    fn import(
        &self,
        _: &origami_display::proto::Region,
        _: origami_display::Handle,
    ) -> std::io::Result<Arc<dyn GpuMemory>> {
        Err(std::io::Error::other("fake"))
    }
    fn wrap(
        &self,
        _: &origami_display::proto::Region,
        _: &Arc<dyn Memory>,
    ) -> Option<Arc<dyn GpuMemory>> {
        None
    }
    fn gpu_kinds(&self) -> Vec<KindOffer> {
        vec![KindOffer::new(GPU, &[wire::FOURCC_XR24])]
    }
    fn import_gpu(&self, _: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
        match self.refuse {
            Some(r) => Err(GpuImportError::new(r, "another adapter")),
            None => Ok(Arc::new(Mem)),
        }
    }
    fn name(&self) -> &'static str {
        "fake"
    }
}

/// An importer that describes each kind in its list and takes any slot.
pub struct Kinds(pub Vec<u32>);

impl Importer for Kinds {
    fn caps(&self) -> u32 {
        0
    }
    fn device_uuid(&self) -> [u8; 16] {
        [0; 16]
    }
    fn export_uuid(&self) -> Option<[u8; 16]> {
        None
    }
    fn accepts(&self, a: &[u8; 16], b: &[u8; 16]) -> Result<(), String> {
        Fake { refuse: None }.accepts(a, b)
    }
    fn import(
        &self,
        r: &origami_display::proto::Region,
        h: origami_display::Handle,
    ) -> std::io::Result<Arc<dyn GpuMemory>> {
        Fake { refuse: None }.import(r, h)
    }
    fn wrap(
        &self,
        r: &origami_display::proto::Region,
        m: &Arc<dyn Memory>,
    ) -> Option<Arc<dyn GpuMemory>> {
        Fake { refuse: None }.wrap(r, m)
    }
    fn gpu_kinds(&self) -> Vec<KindOffer> {
        self.0
            .iter()
            .map(|&k| KindOffer::new(k, &[wire::FOURCC_XR24]))
            .collect()
    }
    fn import_gpu(&self, _: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
        Ok(Arc::new(Mem))
    }
    fn name(&self) -> &'static str {
        "kinds"
    }
}

pub fn memfd(size: u64) -> OwnedFd {
    // SAFETY: a fresh memfd, sized here.
    unsafe {
        let raw = libc::memfd_create(
            c"gpu-buffers-test".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        );
        assert!(raw >= 0);
        assert_eq!(libc::ftruncate(raw, size as libc::off_t), 0);
        OwnedFd::from_raw_fd(raw)
    }
}

pub fn seal(fd: &OwnedFd, future_write: bool) {
    let mut want = 2 | 4;
    if future_write {
        want |= 16;
    }
    for s in [want, 1] {
        // SAFETY: F_ADD_SEALS on our own memfd.
        assert_eq!(
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, s) },
            0
        );
    }
}

/// What the scripted producer tells the test.
pub enum Note {
    Hello(Hello, Instant),
    ImportFailed(u32, u32, String),
    Request { sample_now: bool },
}

/// One connection, seen from the producer's side.
pub struct Conn {
    pub sock: UnixStream,
    pub reader: Reader,
    pub tx: Sender<Note>,
    pub hello: Hello,
    /// The viewer's release words, once `WELCOME` has handed over the region.
    pub feedback: Option<Arc<Mapping>>,
}

pub fn region(id: u32, storage: u32, payload: Vec<u8>) -> Vec<u8> {
    wire::Region {
        id,
        kind: wire::KIND_SLOT,
        storage,
        access: wire::ACCESS_READ,
        size: 65536,
        payload,
    }
    .encode()
}

pub fn head(slot: u32, mode_serial: u32, w: u32) -> Vec<u8> {
    wire::Head {
        head: 0,
        flags: wire::HEAD_PRESENT,
        mode_serial,
        source_index: 0,
        width: w,
        height: H,
        refresh_mhz: 60_000,
        fourcc: wire::FOURCC_XR24,
        stride: w * 4,
        slot_region: vec![slot],
        pointer_mode: wire::POINTER_ABSOLUTE,
        credit: 1,
        label: "t".into(),
    }
    .encode()
}

pub fn frame(region: u32, serial: u64, mode_serial: u32) -> Vec<u8> {
    wire::Frame {
        head: 0,
        region,
        serial,
        mode_serial,
        sample_ns: 0,
        publish_ns: 0,
        guest_ns: 0,
        lease: 0,
        frame_flags: wire::FRAME_CURSOR_EMBEDDED,
        input_seq: 0,
        lease_seq: 100 + serial,
        damage: wire::Damage::Whole,
    }
    .encode()
}

pub fn gpu_error(reason: u32, text: &str) -> Vec<u8> {
    let mut e = ErrorMsg::new(wire::err::GPU_BUFFERS, text);
    e.reserved = reason;
    e.encode()
}

impl Conn {
    pub fn send(&self, m: Vec<u8>, fd: Option<&OwnedFd>) -> bool {
        send_all(&self.sock, &m, fd.map(|f| f.as_raw_fd())).is_ok()
    }

    pub fn next(&mut self) -> Option<ToProducer> {
        loop {
            if let Some(m) = self
                .reader
                .next_with(|h, m, _| ToProducer::decode(h, m).unwrap())
                .unwrap()
            {
                return Some(m);
            }
            if !matches!(self.reader.fill(self.sock.sock()), Ok(n) if n > 0) {
                return None;
            }
        }
    }

    /// `WELCOME` accepting `qemu.gpu-buffers` when it was offered, then the
    /// state and feedback regions. The `HELLO` was read by `serve`.
    pub fn welcome(&mut self) {
        let offer = self
            .hello
            .offers
            .iter()
            .find(|o| o.name == gpu_buffers::NAME);
        let accepts = offer
            .map(|o| {
                let answers: Vec<_> = gpu_buffers::decode_offer(&o.payload)
                    .unwrap()
                    .iter()
                    .map(|k| gpu_buffers::KindAnswer {
                        kind: k.kind,
                        status: 0,
                        carriage: vec![],
                    })
                    .collect();
                wire::Accept {
                    name: gpu_buffers::NAME.into(),
                    version: 1,
                    index: 1,
                    payload: gpu_buffers::encode_accept(&answers),
                }
            })
            .into_iter()
            .collect();
        self.send(
            wire::Welcome {
                major: wire::MAJOR,
                minor: wire::MINOR,
                features: self.hello.features & 0x1f,
                session_id: 0x1234,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 4,
                name: "scripted".into(),
                accepts,
            }
            .encode(),
            None,
        );
        let state = memfd(65536);
        let sm = Mapping::map(state.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap();
        sm.copy_in(0, &wire::STATE_MAGIC.to_le_bytes());
        sm.copy_in(4, &wire::MAJOR.to_le_bytes());
        sm.store64(8, 0x1234, Ordering::Relaxed);
        sm.store32(16, 64, Ordering::Relaxed);
        sm.store32(20, 64, Ordering::Relaxed);
        sm.store32(24, 1, Ordering::Relaxed);
        seal(&state, true);
        self.send(
            wire::Region {
                id: 1,
                kind: wire::KIND_STATE,
                storage: 1,
                access: wire::ACCESS_READ,
                size: 65536,
                payload: vec![],
            }
            .encode(),
            Some(&state),
        );
        let fb = memfd(65536);
        seal(&fb, false);
        let fb_map = Mapping::map(fb.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap();
        self.feedback = Some(Arc::new(fb_map));
        self.send(
            wire::Region {
                id: 2,
                kind: wire::KIND_FEEDBACK,
                storage: 1,
                access: wire::ACCESS_WRITE,
                size: 65536,
                payload: vec![],
            }
            .encode(),
            Some(&fb),
        );
    }

    pub fn path(&self, kind: u32, reason: u32, flags: u32, text: &str) {
        self.send(
            Path {
                head: 0,
                kind,
                reason,
                flags,
                path_seq: 1,
                text: text.into(),
            }
            .encode(1),
            None,
        );
    }

    pub fn shm_slot(&self, id: u32) {
        let fd = memfd(65536);
        let m = Mapping::map(fd.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap();
        m.copy_in(0, &PIXEL.to_le_bytes().repeat((W * H) as usize));
        drop(m);
        seal(&fd, true);
        self.send(region(id, 1, vec![]), Some(&fd));
    }

    pub fn gpu_slot(&self, id: u32) {
        let plane = wire::GpuRegion {
            fourcc: wire::FOURCC_XR24,
            flags: wire::GPU_WRITTEN,
            modifier: 0,
            offset: 256,
            stride: 320,
            width: W,
            height: H,
        };
        self.send(region(id, GPU, plane.encode()), Some(&memfd(65536)));
    }

    /// Slot, `HEAD`, `READY`.
    pub fn ready(&self, slot: u32, mode_serial: u32) {
        self.send(head(slot, mode_serial, W), None);
        self.send(wire::ready(), None);
    }

    /// The first request after `READY`.
    pub fn first_request(&mut self) -> wire::Request {
        loop {
            match self.next() {
                Some(ToProducer::Request(r)) if r.kinds & wire::REQ_FRAME != 0 => {
                    self.tx
                        .send(Note::Request {
                            sample_now: r.flags & wire::REQ_SAMPLE_NOW != 0,
                        })
                        .unwrap();
                    return r;
                }
                Some(ToProducer::ImportFailed { region, reason }) => {
                    self.tx
                        .send(Note::ImportFailed(region, reason, String::new()))
                        .unwrap();
                }
                Some(_) => {}
                None => panic!("the viewer went away before it asked for a frame"),
            }
        }
    }

    /// Read until the viewer closes, reporting a text `IMPORT_FAILED`.
    pub fn drain(&mut self) {
        while let Some(m) = self.next() {
            if let ToProducer::Other { ty, msg, .. } = m {
                if ty == wire::ext_type(1, gpu_buffers::IMPORT_FAILED) {
                    let (r, why, text) = gpu_buffers::decode_import_failed(&msg).unwrap();
                    self.tx.send(Note::ImportFailed(r, why, text)).unwrap();
                }
            }
        }
    }
}

pub type Script = Arc<dyn Fn(usize, &mut Conn) + Send + Sync>;

pub struct Producer {
    pub path: PathBuf,
    pub notes: Receiver<Note>,
    pub stop: Arc<AtomicBool>,
    /// While set, the next connection's `HELLO` is read but its `WELCOME` is not sent.
    pub hold_welcome: Arc<AtomicBool>,
    pub thread: Option<std::thread::JoinHandle<()>>,
}

impl Producer {
    /// Listen at a fresh path and run `script` on each connection in turn.
    pub fn start(script: impl Fn(usize, &mut Conn) + Send + Sync + 'static) -> Producer {
        static N: AtomicU64 = AtomicU64::new(0);
        let base =
            std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(std::env::temp_dir, Into::into);
        let dir = base.join(format!(
            "gpub-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, notes) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let script: Script = Arc::new(script);
        let (stop2, tx2) = (stop.clone(), tx);
        let hold_welcome = Arc::new(AtomicBool::new(false));
        let hold = hold_welcome.clone();
        let thread = std::thread::spawn(move || {
            let mut idx = 0;
            while !stop2.load(Ordering::SeqCst) {
                let Ok((sock, _)) = listener.accept() else {
                    return;
                };
                if stop2.load(Ordering::SeqCst) {
                    return;
                }
                let mut conn = Conn {
                    sock,
                    reader: Reader::for_producer(),
                    tx: tx2.clone(),
                    hello: dummy_hello(),
                    feedback: None,
                };
                let Some(ToProducer::Hello(h)) = conn.next() else {
                    continue;
                };
                conn.hello = h.clone();
                tx2.send(Note::Hello(h, Instant::now())).unwrap();
                while hold.load(Ordering::SeqCst) && !stop2.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                conn.welcome();
                script(idx, &mut conn);
                idx += 1;
            }
        });
        Producer {
            path,
            notes,
            stop,
            hold_welcome,
            thread: Some(thread),
        }
    }

    pub fn note(&self) -> Note {
        self.notes
            .recv_timeout(Duration::from_secs(10))
            .expect("no note from the scripted producer")
    }

    /// The next connection's `HELLO` and when it arrived, skipping other notes.
    pub fn hello(&self) -> (Hello, Instant) {
        loop {
            if let Note::Hello(h, at) = self.note() {
                return (h, at);
            }
        }
    }

    pub fn import_failed(&self) -> (u32, u32, String) {
        loop {
            if let Note::ImportFailed(r, why, text) = self.note() {
                return (r, why, text);
            }
        }
    }

    pub fn sample_now(&self) -> bool {
        loop {
            if let Note::Request { sample_now } = self.note() {
                return sample_now;
            }
        }
    }
}

pub fn dummy_hello() -> Hello {
    Hello {
        major: 0,
        minor: 0,
        features: 0,
        name: String::new(),
        storage: [0; 8],
        credit: 1,
        max_width: 0,
        max_height: 0,
        prev_viewer_id: 0,
        max_slot_bytes: 0,
        prev_handles_taken: 0,
        prev_session_id: 0,
        offers: vec![],
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            for _ in 0..8 {
                if t.is_finished() {
                    break;
                }
                let _ = UnixStream::connect(&self.path);
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = t.join();
        }
        let _ = std::fs::remove_dir_all(self.path.parent().unwrap());
    }
}

pub fn attach(p: &Producer, refuse: Option<u32>) -> Arc<Attached> {
    attach_with(p, Arc::new(Fake { refuse }))
}

pub fn attach_with(p: &Producer, importer: Arc<dyn Importer>) -> Arc<Attached> {
    Attached::connect(
        p.path.clone(),
        Some(importer),
        MachineId(1),
        Arc::new(|_| {}),
        || true,
    )
    .unwrap()
}

pub fn offered(h: &Hello) -> Vec<KindOffer> {
    let o = h
        .offers
        .iter()
        .find(|o| o.name == gpu_buffers::NAME)
        .expect("qemu.gpu-buffers offered");
    gpu_buffers::decode_offer(&o.payload).unwrap()
}

pub fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Serve one connection on shared memory and end it after the first request.
pub fn lend_shm_then(
    then: impl Fn(&mut Conn) + Send + Sync + 'static,
) -> impl Fn(usize, &mut Conn) {
    let then = Mutex::new(then);
    move |_, c: &mut Conn| {
        c.path(1, gpu_buffers::reason::NONE, 0, "");
        c.shm_slot(3);
        c.ready(3, 1);
        let r = c.first_request();
        c.send(frame(3, r.frame_seen + 1, 1), None);
        (then.lock().unwrap())(c);
    }
}
