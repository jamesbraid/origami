//! GPU slots against a scripted producer. The "dma-buf" is a memfd the
//! viewer must never map.
#![cfg(target_os = "linux")]

use origami_display::v4::gpu_buffers::KindOffer;
use origami_display::v4::regions::{Expect, GpuSlot, Mapping};
use origami_display::v4::sys::{UnixListener, UnixStream};
use origami_display::v4::transport::{send_all, Reader};
use origami_display::v4::viewer::Viewer;
use origami_display::v4::wire::{self, import_reason, Hello, ToProducer};
use origami_display::{GpuImportError, Importer, Memory, Taken};
use origami_engine::GpuMemory;
use std::any::Any;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

const W: u32 = 64;
const H: u32 = 32;
const OFFSET: u32 = 256;
const STRIDE: u32 = 320;

struct Mem;
impl GpuMemory for Mem {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// An importer that takes GPU slots or refuses them, and nothing else.
struct Fake {
    class: Option<u32>,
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
        self.class
            .map(|c| KindOffer::new(c, &[wire::FOURCC_XR24]))
            .into_iter()
            .collect()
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
            c"gpu-test".as_ptr(),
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

enum Note {
    Hello(Hello),
    ImportFailed,
    Feedback(Arc<Mapping>),
}

/// What the scripted producer lends: GPU slots when the viewer offers both
/// halves, else (or after `IMPORT_FAILED`) shared memory with a known pixel.
struct Producer {
    path: std::path::PathBuf,
    notes: Receiver<Note>,
    thread: Option<std::thread::JoinHandle<()>>,
}

const PIXEL: u32 = 0x00_12_34_56;

fn region(id: u32, kind: u32, storage: u32, access: u32, payload: Vec<u8>) -> Vec<u8> {
    wire::Region {
        id,
        kind,
        storage,
        access,
        size: 65536,
        payload,
    }
    .encode()
}

fn head(slot: u32) -> Vec<u8> {
    wire::Head {
        head: 0,
        flags: wire::HEAD_PRESENT,
        mode_serial: 1,
        source_index: 0,
        width: W,
        height: H,
        refresh_mhz: 60_000,
        fourcc: wire::FOURCC_XR24,
        stride: W * 4,
        slot_region: vec![slot],
        pointer_mode: wire::POINTER_ABSOLUTE,
        credit: 1,
        label: "t".into(),
    }
    .encode()
}

fn frame(region: u32, serial: u64) -> Vec<u8> {
    wire::Frame {
        head: 0,
        region,
        serial,
        mode_serial: 1,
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

impl Producer {
    /// Listen at a fresh path and serve `connections` viewers in turn.
    fn start(connections: usize, force_gpu: bool) -> Producer {
        Producer::start_as(
            connections,
            force_gpu,
            wire::STORAGE_DMABUF,
            wire::FOURCC_XR24,
        )
    }

    /// As `start`, lending GPU slots of `class` (2, or 5 for an IOSurface) in
    /// pixels of `fourcc`.
    fn start_as(connections: usize, force_gpu: bool, class: u32, fourcc: u32) -> Producer {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gpu-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, notes) = channel();
        let thread = std::thread::spawn(move || {
            for _ in 0..connections {
                let (sock, _) = listener.accept().unwrap();
                serve(sock, &tx, force_gpu, class, fourcc);
            }
        });
        Producer {
            path,
            notes,
            thread: Some(thread),
        }
    }

    fn connect(&self) -> UnixStream {
        UnixStream::connect(&self.path).unwrap()
    }

    fn note(&self) -> Note {
        self.notes
            .recv_timeout(Duration::from_secs(10))
            .expect("no note")
    }

    fn hello(&self) -> Hello {
        match self.note() {
            Note::Hello(h) => h,
            _ => panic!("expected HELLO"),
        }
    }

    fn feedback(&self) -> Arc<Mapping> {
        match self.note() {
            Note::Feedback(m) => m,
            _ => panic!("expected the feedback region"),
        }
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            // A test that failed early leaves the producer waiting to accept.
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

fn shm_slot() -> OwnedFd {
    let fd = memfd(65536);
    let m = Mapping::map(fd.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap();
    m.copy_in(0, &PIXEL.to_le_bytes().repeat((W * H) as usize));
    drop(m);
    seal(&fd, true);
    fd
}

fn serve(sock: UnixStream, tx: &Sender<Note>, force_gpu: bool, class: u32, fourcc: u32) {
    let mut reader = Reader::for_producer();
    let next = |sock: &UnixStream, reader: &mut Reader| loop {
        if let Some(m) = reader
            .next_with(|h, m, _| ToProducer::decode(h, m).unwrap())
            .unwrap()
        {
            return Some(m);
        }
        if !matches!(reader.fill(sock_raw(sock)), Ok(n) if n > 0) {
            return None;
        }
    };
    let Some(ToProducer::Hello(hello)) = next(&sock, &mut reader) else {
        return;
    };
    tx.send(Note::Hello(hello.clone())).unwrap();
    let ext = if class == wire::STORAGE_IOSURFACE {
        wire::EXT_IOSURFACE
    } else {
        wire::EXT_DMABUF
    };
    let gpu =
        force_gpu || hello.storage.contains(&class) && hello.offers.iter().any(|o| o.name == ext);
    let accepts = if gpu {
        let mut payload = [2u32.to_le_bytes(), [0; 4]].concat();
        if class == wire::STORAGE_IOSURFACE {
            payload.extend(0xfeed_u64.to_le_bytes());
            payload.extend(b"org.example.display\0");
            payload.resize(80, 0);
        }
        vec![wire::Accept {
            name: ext.into(),
            version: 1,
            index: 1,
            payload,
        }]
    } else {
        vec![]
    };
    let send =
        |m: Vec<u8>, fd: Option<&OwnedFd>| send_all(&sock, &m, fd.map(|f| f.as_raw_fd())).is_ok();
    send(
        wire::Welcome {
            major: wire::MAJOR,
            minor: wire::MINOR,
            features: hello.features & 0x1f,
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
    send(
        region(1, wire::KIND_STATE, 1, wire::ACCESS_READ, vec![]),
        Some(&state),
    );
    let fb = memfd(65536);
    tx.send(Note::Feedback(Arc::new(
        Mapping::map(fb.try_clone().unwrap(), 65536, true, Expect::Nothing).unwrap(),
    )))
    .unwrap();
    seal(&fb, false);
    send(
        region(2, wire::KIND_FEEDBACK, 1, wire::ACCESS_WRITE, vec![]),
        Some(&fb),
    );
    let mut current = 3;
    if gpu {
        let plane = wire::GpuRegion {
            fourcc,
            flags: wire::GPU_WRITTEN,
            modifier: 0,
            offset: OFFSET,
            stride: STRIDE,
            width: W,
            height: H,
        };
        // An IOSurface region carries no handle: its port comes over Mach.
        let fd = memfd(65536);
        let mut msg = region(3, wire::KIND_SLOT, class, wire::ACCESS_READ, plane.encode());
        if class == wire::STORAGE_IOSURFACE {
            msg[2] &= !(wire::F_HANDLE as u8);
        }
        send(msg, (class != wire::STORAGE_IOSURFACE).then_some(&fd));
    } else {
        send(
            region(3, wire::KIND_SLOT, 1, wire::ACCESS_READ, vec![]),
            Some(&shm_slot()),
        );
    }
    send(head(3), None);
    send(wire::ready(), None);
    // A still screen: a frame goes out once, and again only after a re-home.
    let (mut serial, mut due) = (0, true);
    while let Some(m) = next(&sock, &mut reader) {
        match m {
            ToProducer::Request(_) if due => {
                due = false;
                serial += 1;
                if !send(frame(current, serial), None) {
                    return;
                }
            }
            ToProducer::ImportFailed { region: r, .. } => {
                tx.send(Note::ImportFailed).unwrap();
                // Re-home on shared memory.
                current = 4;
                due = true;
                send(
                    region(4, wire::KIND_SLOT, 1, wire::ACCESS_READ, vec![]),
                    Some(&shm_slot()),
                );
                send(wire::region_gone(r), None);
                send(head(4), None);
            }
            _ => {}
        }
    }
}

fn sock_raw(s: &UnixStream) -> origami_display::v4::sys::RawSock {
    use origami_display::v4::sys::AsSock;
    s.sock()
}

/// Run `viewer` on a connection and return its thread.
fn run(viewer: &Arc<Viewer>, stream: UnixStream) -> std::thread::JoinHandle<()> {
    let viewer = viewer.clone();
    std::thread::spawn(move || {
        let _ = viewer.run(stream, &|| {});
    })
}

/// Wait for the handshake: closing a viewer before it has a session does nothing.
fn welcomed(viewer: &Viewer) {
    let t = std::time::Instant::now();
    while !viewer.link_facts().welcomed {
        assert!(t.elapsed() < Duration::from_secs(10), "no welcome");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn viewer_with(class: Option<u32>, refuse: Option<u32>) -> Arc<Viewer> {
    let v = Arc::new(Viewer::new());
    v.set_importer(Arc::new(Fake { class, refuse }));
    v
}

#[test]
fn both_halves_of_the_offer_go_out_only_when_the_gpu_can_import() {
    let p = Producer::start(2, false);
    let capable = viewer_with(Some(wire::STORAGE_DMABUF), None);
    let t = run(&capable, p.connect());
    let h = p.hello();
    assert_eq!(
        &h.storage[..3],
        &[wire::STORAGE_DMABUF, wire::STORAGE_SHM, 0]
    );
    let offer = h
        .offers
        .iter()
        .find(|o| o.name == wire::EXT_DMABUF)
        .unwrap();
    assert_eq!(
        (offer.version_min, offer.version_max, offer.payload.clone()),
        (1, 1, vec![0; 8])
    );
    welcomed(&capable);
    capable.close();
    t.join().unwrap();
    let _ = p.feedback();

    let plain = viewer_with(None, None);
    let t = run(&plain, p.connect());
    let h = p.hello();
    assert_eq!(&h.storage[..2], &[wire::STORAGE_SHM, 0]);
    assert!(h.offers.iter().all(|o| o.name != wire::EXT_DMABUF));
    welcomed(&plain);
    plain.close();
    t.join().unwrap();
}

#[test]
fn a_gpu_slot_is_imported_with_no_cpu_copy_and_its_lease_ends_with_the_gpu() {
    let p = Producer::start(1, false);
    let v = viewer_with(Some(wire::STORAGE_DMABUF), None);
    // Before the first GPU frame there is no answer and no picture.
    assert_eq!(v.lit(0), None);
    assert!(v.heads().iter().all(|h| !h.active));
    let t = run(&v, p.connect());
    let _ = p.hello();
    let fb = p.feedback();
    let mut px = Vec::new();
    let t0 = std::time::Instant::now();
    let held = loop {
        assert!(t0.elapsed() < Duration::from_secs(10), "no imported frame");
        match v.take(0, &mut px) {
            Taken::Imported(u) => break u,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert_eq!((held.offset, held.stride), (u64::from(OFFSET), STRIDE));
    assert_eq!(v.backend().as_deref(), Some("imported, gpu (dma-buf)"));
    assert_eq!(v.stats().copied_bytes, 0);
    assert!(px.is_empty());
    // The slot is never mapped, so no answer is read from it (never "not lit"):
    // the head's having a picture decides, as for any frame the viewer cannot sample.
    assert_eq!(v.lit(0), None);
    assert!(v.heads()[0].active);
    // The lease stays out until the update (which the GPU copy holds) drops.
    let released = || fb.load64(wire::feedback::HEADER, Ordering::Acquire);
    assert_eq!(released(), 0);
    drop(held);
    assert_eq!(released(), 101);
    v.close();
    t.join().unwrap();
}

/// The viewer tells a producer that predates the contract with the core
/// `IMPORT_FAILED`; it answers by lending shared memory, and nothing stops.
#[test]
fn a_gpu_slot_that_cannot_be_imported_is_reported_and_the_session_goes_on() {
    let p = Producer::start(1, false);
    let v = viewer_with(Some(wire::STORAGE_DMABUF), Some(import_reason::ADAPTER));
    let (stream, v2) = (p.connect(), v.clone());
    let t = std::thread::spawn(move || v2.run(stream, &|| {}));
    let _ = p.hello();
    let _ = p.feedback();
    assert!(matches!(p.note(), Note::ImportFailed));
    let mut px = Vec::new();
    let t0 = std::time::Instant::now();
    loop {
        assert!(t0.elapsed() < Duration::from_secs(10), "no copied frame");
        if matches!(v.take(0, &mut px), Taken::Frame(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(&px[..4], &PIXEL.to_le_bytes());
    assert_eq!(v.gpu_fault(), None);
    v.close();
    t.join().unwrap().expect("the session ends cleanly");
}

#[test]
fn a_gpu_slot_nobody_offered_for_ends_the_session() {
    let p = Producer::start(1, true);
    let v = Arc::new(Viewer::new());
    let stream = p.connect();
    let v2 = v.clone();
    let t = std::thread::spawn(move || v2.run(stream, &|| {}));
    let _ = p.hello();
    let err = t
        .join()
        .unwrap()
        .expect_err("a class the viewer did not list");
    assert!(err.to_string().contains("did not list"), "{err}");
}

/// Class 5: the slot's Mach port arrives apart from its REGION; the importer
/// takes it from the viewer's table. A fake Mach side stands in for macOS.
#[test]
fn an_iosurface_slot_waits_for_its_port_and_hands_it_to_the_importer() {
    use origami_display::v4::regions::PortTable;
    use origami_display::v4::session::MachStart;
    use std::sync::Mutex;

    struct Taker(Mutex<Option<u32>>);
    impl Importer for Taker {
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
            vec![KindOffer::new(
                wire::STORAGE_IOSURFACE,
                &[wire::FOURCC_XR24],
            )]
        }
        fn import_gpu(&self, slot: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
            let port = slot
                .take_mach_port(Duration::from_secs(5))
                .map_err(|e| GpuImportError::new(import_reason::ADAPTER, e))?;
            *self.0.lock().unwrap() = Some(port);
            Ok(Arc::new(Mem))
        }
        fn name(&self) -> &'static str {
            "fake"
        }
    }

    let p = Producer::start_as(1, false, wire::STORAGE_IOSURFACE, wire::FOURCC_XR24);
    let taker = Arc::new(Taker(Mutex::new(None)));
    let v = Arc::new(Viewer::new());
    v.set_importer(taker.clone());
    // The "Mach side" learns the service and token from the accept, then
    // delivers region 3's port a little after the REGION.
    let seen = Arc::new(Mutex::new(None));
    let seen2 = seen.clone();
    v.set_mach(MachStart(
        Arc::new(move |a, ports: Arc<PortTable>| {
            *seen2.lock().unwrap() = Some((a.token, a.service.clone()));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                ports.deliver(3, 777);
            });
        }),
        |_| {},
    ));
    let t = run(&v, p.connect());
    let h = p.hello();
    assert_eq!(
        &h.storage[..2],
        &[wire::STORAGE_IOSURFACE, wire::STORAGE_SHM]
    );
    assert!(h.offers.iter().any(|o| o.name == wire::EXT_IOSURFACE));
    let _ = p.feedback();
    let mut px = Vec::new();
    let t0 = std::time::Instant::now();
    let held = loop {
        assert!(t0.elapsed() < Duration::from_secs(10), "no imported frame");
        match v.take(0, &mut px) {
            Taken::Imported(u) => break u,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert_eq!(*taker.0.lock().unwrap(), Some(777));
    assert_eq!(
        *seen.lock().unwrap(),
        Some((0xfeed, "org.example.display".to_string()))
    );
    assert_eq!(v.backend().as_deref(), Some("imported, gpu (iosurface)"));
    assert_eq!(v.stats().copied_bytes, 0);
    drop(held);
    v.close();
    t.join().unwrap();
}

#[test]
fn a_plane_the_importers_cannot_draw_is_refused_when_it_is_lent() {
    let p = Producer::start_as(1, false, wire::STORAGE_DMABUF, wire::FOURCC_XB24);
    let v = viewer_with(Some(wire::STORAGE_DMABUF), None);
    let (stream, v2) = (p.connect(), v.clone());
    let t = std::thread::spawn(move || v2.run(stream, &|| {}));
    let _ = p.hello();
    let _ = p.feedback();
    assert!(matches!(p.note(), Note::ImportFailed));
    assert!(
        v.backend().is_some_and(|b| b.contains("blue-first")),
        "{:?}",
        v.backend()
    );
    v.close();
    t.join().unwrap().expect("the session ends cleanly");
}

/// The host renderer's own failure is recorded for the host to act on; the
/// session itself goes on.
#[test]
fn a_gpu_failure_after_an_import_is_recorded() {
    let p = Producer::start(1, false);
    let v = viewer_with(Some(wire::STORAGE_DMABUF), None);
    assert!(!v.gpu_slots_lent());
    let (stream, v2) = (p.connect(), v.clone());
    let t = std::thread::spawn(move || v2.run(stream, &|| {}));
    let _ = p.hello();
    let _ = p.feedback();
    let mut px = Vec::new();
    let t0 = std::time::Instant::now();
    let held = loop {
        assert!(t0.elapsed() < Duration::from_secs(10), "no imported frame");
        match v.take(0, &mut px) {
            Taken::Imported(u) => break u,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert!(v.gpu_slots_lent());
    v.gpu_failed("device lost");
    assert_eq!(v.gpu_fault().as_deref(), Some("device lost"));
    drop(held);
    v.close();
    t.join().unwrap().expect("the session ends cleanly");
}
