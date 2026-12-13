//! The viewer against a scripted producer that speaks `qemu.gpu-buffers`:
//! what it offers, how it answers `PATH`, `ERROR GPU_BUFFERS` and a refused
//! import, and what it keeps on screen across the reconnect. The "dma-buf" is
//! a memfd the viewer must never map.
#![cfg(target_os = "linux")]

use origami_display::v4::attach::Attached;
use origami_display::v4::gpu_buffers::{self, KindOffer, Path};
use origami_display::v4::regions::{Expect, GpuSlot, Mapping};
use origami_display::v4::sys::{AsSock, UnixListener, UnixStream};
use origami_display::v4::transport::{send_all, Reader};
use origami_display::v4::viewer::Viewer;
use origami_display::v4::wire::{self, ErrorMsg, Hello, ToProducer};
use origami_display::{GpuImportError, Importer, Memory};
use origami_engine::{Frame, FrameSource, GpuMemory, MachineId};
use std::any::Any;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const W: u32 = 64;
const H: u32 = 32;
const PIXEL: u32 = 0x00_12_34_56;
const GPU: u32 = gpu_buffers::KIND_DMABUF;

struct Mem;
impl GpuMemory for Mem {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// An importer that can import dma-bufs, or refuses them with `refuse`.
struct Fake {
    refuse: Option<u32>,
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

fn memfd(size: u64) -> OwnedFd {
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

fn seal(fd: &OwnedFd, future_write: bool) {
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
enum Note {
    Hello(Hello, Instant),
    ImportFailed(u32, u32, String),
    Request { sample_now: bool },
}

/// One connection, seen from the producer's side.
struct Conn {
    sock: UnixStream,
    reader: Reader,
    tx: Sender<Note>,
    hello: Hello,
}

fn region(id: u32, storage: u32, payload: Vec<u8>) -> Vec<u8> {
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

fn head(slot: u32, mode_serial: u32, w: u32) -> Vec<u8> {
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

fn frame(region: u32, serial: u64, mode_serial: u32) -> Vec<u8> {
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

fn gpu_error(reason: u32, text: &str) -> Vec<u8> {
    let mut e = ErrorMsg::new(wire::err::GPU_BUFFERS, text);
    e.reserved = reason;
    e.encode()
}

impl Conn {
    fn send(&self, m: Vec<u8>, fd: Option<&OwnedFd>) -> bool {
        send_all(&self.sock, &m, fd.map(|f| f.as_raw_fd())).is_ok()
    }

    fn next(&mut self) -> Option<ToProducer> {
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
    fn welcome(&mut self) {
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

    fn path(&self, kind: u32, reason: u32, flags: u32, text: &str) {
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

    fn shm_slot(&self, id: u32) {
        let fd = memfd(65536);
        let m = Mapping::map(fd.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap();
        m.copy_in(0, &PIXEL.to_le_bytes().repeat((W * H) as usize));
        drop(m);
        seal(&fd, true);
        self.send(region(id, 1, vec![]), Some(&fd));
    }

    fn gpu_slot(&self, id: u32) {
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
    fn ready(&self, slot: u32, mode_serial: u32) {
        self.send(head(slot, mode_serial, W), None);
        self.send(wire::ready(), None);
    }

    /// The first request after `READY`.
    fn first_request(&mut self) -> wire::Request {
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
    fn drain(&mut self) {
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

type Script = Arc<dyn Fn(usize, &mut Conn) + Send + Sync>;

struct Producer {
    path: PathBuf,
    notes: Receiver<Note>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Producer {
    /// Listen at a fresh path and run `script` on each connection in turn.
    fn start(script: impl Fn(usize, &mut Conn) + Send + Sync + 'static) -> Producer {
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
                };
                let Some(ToProducer::Hello(h)) = conn.next() else {
                    continue;
                };
                conn.hello = h.clone();
                tx2.send(Note::Hello(h, Instant::now())).unwrap();
                conn.welcome();
                script(idx, &mut conn);
                idx += 1;
            }
        });
        Producer {
            path,
            notes,
            stop,
            thread: Some(thread),
        }
    }

    fn note(&self) -> Note {
        self.notes
            .recv_timeout(Duration::from_secs(10))
            .expect("no note from the scripted producer")
    }

    /// The next connection's `HELLO` and when it arrived, skipping other notes.
    fn hello(&self) -> (Hello, Instant) {
        loop {
            if let Note::Hello(h, at) = self.note() {
                return (h, at);
            }
        }
    }

    fn import_failed(&self) -> (u32, u32, String) {
        loop {
            if let Note::ImportFailed(r, why, text) = self.note() {
                return (r, why, text);
            }
        }
    }

    fn sample_now(&self) -> bool {
        loop {
            if let Note::Request { sample_now } = self.note() {
                return sample_now;
            }
        }
    }
}

fn dummy_hello() -> Hello {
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

fn attach(p: &Producer, refuse: Option<u32>) -> Arc<Attached> {
    Attached::connect(
        p.path.clone(),
        Some(Arc::new(Fake { refuse })),
        MachineId(1),
        Arc::new(|_| {}),
        || true,
    )
    .unwrap()
}

fn offered(h: &Hello) -> Vec<KindOffer> {
    let o = h
        .offers
        .iter()
        .find(|o| o.name == gpu_buffers::NAME)
        .expect("qemu.gpu-buffers offered");
    gpu_buffers::decode_offer(&o.payload).unwrap()
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Serve one connection on shared memory and end it after the first request.
fn lend_shm_then(then: impl Fn(&mut Conn) + Send + Sync + 'static) -> impl Fn(usize, &mut Conn) {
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

#[test]
fn hello_lists_the_importers_kinds_and_keeps_the_old_extension_name() {
    let p = Producer::start(lend_shm_then(|c| c.drain()));
    let a = attach(&p, None);
    let (h, _) = p.hello();
    assert_eq!(&h.storage[..3], &[GPU, wire::STORAGE_SHM, 0]);
    assert_eq!(offered(&h), vec![KindOffer::new(GPU, &[wire::FOURCC_XR24])]);
    let old = h
        .offers
        .iter()
        .find(|o| o.name == wire::EXT_DMABUF)
        .unwrap();
    assert_eq!(old.payload, vec![0; 8]);
    drop(a);
}

#[test]
fn an_error_gpu_buffers_reconnects_at_once_with_the_kind_withheld() {
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.send(
                gpu_error(gpu_buffers::reason::FILL, "fill: lock returned -22"),
                None,
            );
        } else {
            c.path(1, gpu_buffers::reason::WITHHELD, 0, "withheld (fill)");
            c.shm_slot(3);
            c.ready(3, 1);
            c.drain();
        }
    });
    let a = attach(&p, None);
    let _ = p.hello();
    let (second, at) = p.hello();
    let failed = Instant::now();
    assert!(
        failed.saturating_duration_since(at) < Duration::from_millis(500),
        "no pause before the reconnect"
    );
    // The failed kind is described, with why, and is not listed for use.
    assert_eq!(&second.storage[..2], &[wire::STORAGE_SHM, 0]);
    let kinds = offered(&second);
    assert_eq!(kinds.len(), 1);
    assert_eq!(
        (kinds[0].kind, kinds[0].withheld),
        (GPU, gpu_buffers::reason::FILL)
    );
    assert!(second.offers.iter().all(|o| o.name != wire::EXT_DMABUF));
    assert_eq!(a.viewer().link_facts().reconnects, 1);
    assert_eq!(a.viewer().link_facts().gpu_failures, 1);
    drop(a);
}

#[test]
fn a_temporary_error_reconnects_with_the_full_offer() {
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.send(
                gpu_error(
                    gpu_buffers::reason::GPU_NOT_USABLE,
                    "the board cannot compose now",
                ),
                None,
            );
        } else {
            c.path(
                1,
                gpu_buffers::reason::GPU_NOT_USABLE,
                gpu_buffers::FLAG_TEMPORARY,
                "an overlay is up",
            );
            c.shm_slot(3);
            c.ready(3, 1);
            c.drain();
        }
    });
    let a = attach(&p, None);
    let _ = p.hello();
    let (second, _) = p.hello();
    assert_eq!(&second.storage[..3], &[GPU, wire::STORAGE_SHM, 0]);
    assert_eq!(offered(&second)[0].withheld, 0);
    drop(a);
}

#[test]
fn path_available_reconnects_with_the_full_offer() {
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            c.path(
                1,
                gpu_buffers::reason::SHARED,
                gpu_buffers::FLAG_TEMPORARY,
                "another viewer has the GPU buffers",
            );
            c.shm_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.send(gpu_buffers::path_available(1, 0, GPU), None);
            c.drain();
        } else {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.drain();
        }
    });
    let a = attach(&p, None);
    let _ = p.hello();
    let (second, _) = p.hello();
    assert_eq!(&second.storage[..2], &[GPU, wire::STORAGE_SHM]);
    drop(a);
}

#[test]
fn a_mode_change_on_a_withheld_head_reconnects_with_the_full_offer() {
    let p = Producer::start(|i, c: &mut Conn| match i {
        0 => {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.send(gpu_error(gpu_buffers::reason::ALLOCATE, "no memory"), None);
        }
        1 => {
            c.path(1, gpu_buffers::reason::WITHHELD, 0, "withheld (allocate)");
            c.shm_slot(3);
            c.ready(3, 1);
            c.first_request();
            // A new mode: the next start point, where the failed kind is tried again.
            c.send(head(3, 2, W * 2), None);
            c.drain();
        }
        _ => {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.drain();
        }
    });
    let a = attach(&p, None);
    let _ = p.hello();
    let (second, _) = p.hello();
    assert_eq!(offered(&second)[0].withheld, gpu_buffers::reason::ALLOCATE);
    let (third, _) = p.hello();
    assert_eq!(&third.storage[..2], &[GPU, wire::STORAGE_SHM]);
    assert_eq!(offered(&third)[0].withheld, 0);
    drop(a);
}

#[test]
fn a_frame_of_another_kind_than_its_heads_path_is_a_protocol_error() {
    let p = Producer::start(|_, c: &mut Conn| {
        // PATH says dma-buf, the frame names a shared-memory region.
        c.path(GPU, 0, 0, "");
        c.shm_slot(3);
        c.ready(3, 1);
        let r = c.first_request();
        c.send(frame(3, r.frame_seen + 1, 1), None);
        c.drain();
    });
    let viewer = Arc::new(Viewer::new());
    viewer.set_importer(Arc::new(Fake { refuse: None }));
    let stream = UnixStream::connect(&p.path).unwrap();
    let v2 = viewer.clone();
    let t = std::thread::spawn(move || v2.run(stream, &|| {}));
    let e = t.join().unwrap().expect_err("a protocol break");
    assert!(e.to_string().contains("PATH"), "{e}");
}

#[test]
fn the_picture_stays_through_the_reconnect_until_the_new_connection_has_one() {
    let go = Arc::new(AtomicBool::new(false));
    let g2 = go.clone();
    let p = Producer::start(move |i, c: &mut Conn| {
        if i == 0 {
            c.path(1, 0, 0, "");
            c.shm_slot(3);
            c.ready(3, 1);
            let r = c.first_request();
            c.send(frame(3, r.frame_seen + 1, 1), None);
            c.drain();
        } else {
            c.path(1, 0, 0, "");
            c.shm_slot(3);
            // No READY yet: the old picture must still be the head's.
            while !g2.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            c.ready(3, 1);
            let r = c.first_request();
            c.send(frame(3, r.frame_seen + 1, 1), None);
            c.drain();
        }
    });
    let a = attach(&p, None);
    let mut px = Vec::new();
    until("the first picture", || {
        matches!(a.take_frame(0, &mut px), Some(Frame::Rows(_)))
    });
    assert_eq!(&px[..4], &PIXEL.to_le_bytes());
    // The session ends (the viewer reconnects on its own after a lost socket).
    a.viewer().close();
    let _ = p.hello();
    let _ = p.hello();
    let head = a.heads()[0];
    assert!(
        head.active && (head.width, head.height) == (W, H),
        "{head:?}"
    );
    // Nothing has arrived on the new connection, so nothing is taken.
    assert!(a.take_frame(0, &mut px).is_none());
    go.store(true, Ordering::SeqCst);
    until(
        "the picture of the new connection",
        || matches!(a.take_frame(0, &mut px), Some(Frame::Rows(u)) if u.runs == vec![(0, H)]),
    );
    drop(a);
}

#[test]
fn a_refused_import_sends_the_text_and_stops_nothing() {
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            let r = c.first_request();
            c.send(frame(3, r.frame_seen + 1, 1), None);
            // The producer answers a refused import as the contract says.
            let (region, reason, _) = loop {
                if let Some(ToProducer::Other { ty, msg, .. }) = c.next() {
                    if ty == wire::ext_type(1, gpu_buffers::IMPORT_FAILED) {
                        break gpu_buffers::decode_import_failed(&msg).unwrap();
                    }
                }
            };
            c.tx.send(Note::ImportFailed(region, reason, "seen".into()))
                .unwrap();
            c.send(
                gpu_error(
                    gpu_buffers::reason::VIEWER_IMPORT,
                    "viewer import: another adapter",
                ),
                None,
            );
        } else {
            c.path(
                1,
                gpu_buffers::reason::WITHHELD,
                0,
                "withheld (viewer import)",
            );
            c.shm_slot(3);
            c.ready(3, 1);
            c.drain();
        }
    });
    let a = attach(&p, Some(wire::import_reason::ADAPTER));
    let (region, reason, _) = p.import_failed();
    assert_eq!((region, reason), (3, wire::import_reason::ADAPTER));
    // The first HELLO went by while waiting for the note.
    let (second, _) = p.hello();
    assert_eq!(
        offered(&second)[0].withheld,
        gpu_buffers::reason::VIEWER_IMPORT
    );
    // Nothing ended the machine: the viewer carries no fault.
    assert_eq!(a.viewer().gpu_fault(), None);
    drop(a);
}

#[test]
fn the_path_and_its_reason_reach_the_link_facts() {
    let p = Producer::start(|_, c: &mut Conn| {
        c.path(
            1,
            gpu_buffers::reason::ALLOCATE,
            0,
            "hardware buffer: 1280x1024 failed: -12",
        );
        c.shm_slot(3);
        c.ready(3, 1);
        c.drain();
    });
    let a = attach(&p, None);
    until("the path", || !a.viewer().link_facts().paths.is_empty());
    let f = a.viewer().link_facts();
    let path = &f.paths[0];
    assert_eq!(
        (path.head, path.kind, path.reason, path.temporary),
        (0, 1, gpu_buffers::reason::ALLOCATE, false)
    );
    assert!(path.text.contains("-12"));
    drop(a);
}

#[test]
fn a_session_after_a_reconnect_asks_for_a_sample_at_once() {
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.send(gpu_error(gpu_buffers::reason::FILL, "x"), None);
        } else {
            c.path(1, gpu_buffers::reason::WITHHELD, 0, "");
            c.shm_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.drain();
        }
    });
    let a = attach(&p, None);
    let _ = p.hello();
    let _ = p.sample_now();
    let _ = p.hello();
    assert!(
        p.sample_now(),
        "the reconnect's first request carries SAMPLE_NOW"
    );
    drop(a);
}
