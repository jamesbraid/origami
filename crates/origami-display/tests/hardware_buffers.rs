//! Hardware buffers through the viewer against a scripted producer: the side
//! socket, a buffer that arrives before or after its `REGION`, and one that is
//! not what its region says. The "buffer" is a memfd on one byte, the stand-in
//! the producer crate also uses off Android.
#![cfg(target_os = "linux")]

mod common;

use common::*;
use origami_display::v4::gpu_buffers::{self, KindOffer};
use origami_display::v4::hardware::USAGE_GPU_SAMPLED;
use origami_display::v4::regions::GpuSlot;
use origami_display::v4::sys::UnixStream;
use origami_display::v4::transport::send_all;
use origami_display::v4::wire;
use origami_display::{GpuImportError, Importer, Memory};
use origami_engine::{Frame, FrameSource, GpuMemory, MachineId};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const AHB: u32 = gpu_buffers::KIND_AHB;
const REGION: u32 = 3;

/// An importer that describes the hardware-buffer kind and takes each slot's buffer.
struct Hardware {
    seen: Mutex<Sender<Seen>>,
}

impl Importer for Hardware {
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
        Err("none".into())
    }
    fn import(
        &self,
        _: &origami_display::proto::Region,
        _: origami_display::Handle,
    ) -> std::io::Result<Arc<dyn GpuMemory>> {
        Err(std::io::Error::other("none"))
    }
    fn wrap(
        &self,
        _: &origami_display::proto::Region,
        _: &Arc<dyn Memory>,
    ) -> Option<Arc<dyn GpuMemory>> {
        None
    }
    fn gpu_kinds(&self) -> Vec<KindOffer> {
        let mut k = KindOffer::new(AHB, &[wire::FOURCC_AB24]);
        k.usage = USAGE_GPU_SAMPLED;
        vec![k]
    }
    fn import_gpu(&self, slot: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
        let got = slot
            .take_hardware_buffer(Duration::from_secs(2))
            .map_err(|e| GpuImportError::new(wire::import_reason::REPRESENTATION, e));
        let _ = self.seen.lock().unwrap().send(
            got.as_ref()
                .map(|_| slot.size_px())
                .map_err(|e| e.why.clone()),
        );
        got.map(|_| Arc::new(Mem) as Arc<dyn GpuMemory>)
    }
    fn name(&self) -> &'static str {
        "hardware"
    }
}

type Seen = Result<(u32, u32), String>;

fn attach_hardware(
    p: &Producer,
) -> (
    Arc<origami_display::v4::attach::Attached>,
    std::sync::mpsc::Receiver<Seen>,
) {
    let (tx, rx) = channel();
    let a = origami_display::v4::attach::Attached::connect(
        p.path.clone(),
        Some(Arc::new(Hardware {
            seen: Mutex::new(tx),
        })),
        MachineId(1),
        Arc::new(|_| {}),
        || true,
    )
    .unwrap();
    (a, rx)
}

fn plane() -> wire::GpuRegion {
    wire::GpuRegion {
        fourcc: wire::FOURCC_AB24,
        flags: wire::GPU_WRITTEN,
        modifier: 0,
        offset: 0,
        stride: W * 4,
        width: W,
        height: H,
    }
}

fn announce(c: &Conn) {
    let r = wire::Region {
        id: REGION,
        kind: wire::KIND_SLOT,
        storage: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
        access: wire::ACCESS_READ,
        size: u64::from(W * H * 4),
        payload: plane().encode(),
    };
    assert!(c.send(r.encode(), None));
}

/// The buffer on the side socket: the eight-byte header, then the stand-in handle on `flaw`.
fn send_buffer(side: &UnixStream, flaw: u8) {
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&wire::AHB_MAGIC.to_le_bytes());
    header[4..].copy_from_slice(&REGION.to_le_bytes());
    send_all(side, &header, None).unwrap();
    send_all(side, &[flaw], Some(memfd(65536).as_raw_fd())).unwrap();
}

/// `PATH`, the side socket, and a slot whose buffer comes `before` or after its `REGION`.
fn lend(c: &mut Conn, flaw: u8, buffer_first: bool) {
    c.path(AHB, 0, 0, "");
    let (mine, theirs) = UnixStream::pair().unwrap();
    let fd = std::os::fd::OwnedFd::from(theirs);
    assert!(c.send(gpu_buffers::side_socket(1), Some(&fd)));
    if buffer_first {
        send_buffer(&mine, flaw);
        std::thread::sleep(Duration::from_millis(100));
        announce(c);
    } else {
        announce(c);
        std::thread::sleep(Duration::from_millis(100));
        send_buffer(&mine, flaw);
    }
    c.ready(REGION, 1);
    let r = c.first_request();
    c.send(frame(REGION, r.frame_seen + 1, 1), None);
    c.drain();
}

#[test]
fn hello_describes_the_hardware_buffer_kind_and_keeps_the_old_extension_name() {
    let p = Producer::start(|_, c: &mut Conn| lend(c, 0, false));
    let (a, _seen) = attach_hardware(&p);
    let (h, _) = p.hello();
    assert_eq!(h.storage[0], wire::STORAGE_ANDROID_HARDWARE_BUFFER);
    let kinds = offered(&h);
    assert_eq!(kinds.len(), 1);
    assert_eq!((kinds[0].kind, kinds[0].usage), (AHB, USAGE_GPU_SAMPLED));
    assert_eq!(kinds[0].fourcc, vec![wire::FOURCC_AB24]);
    assert!(h.offers.iter().any(|o| o.name == wire::EXT_AHB));
    drop(a);
}

#[test]
fn a_buffer_sent_after_its_region_is_imported_and_the_frame_is_lent() {
    let p = Producer::start(|_, c: &mut Conn| lend(c, 0, false));
    let (a, seen) = attach_hardware(&p);
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(10)).unwrap(),
        Ok((W, H))
    );
    let mut px = Vec::new();
    until("the lent picture", || {
        matches!(a.take_frame(0, &mut px), Some(Frame::Imported(_)))
    });
    drop(a);
}

#[test]
fn a_buffer_sent_before_its_region_is_imported_too() {
    let p = Producer::start(|_, c: &mut Conn| lend(c, 0, true));
    let (a, seen) = attach_hardware(&p);
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(10)).unwrap(),
        Ok((W, H))
    );
    drop(a);
}

#[test]
fn a_buffer_that_is_not_what_its_region_says_is_refused_with_the_reason() {
    for flaw in 1..=4u8 {
        let p = Producer::start(move |i, c: &mut Conn| {
            if i == 0 {
                lend(c, flaw, false)
            } else {
                c.drain()
            }
        });
        let (a, seen) = attach_hardware(&p);
        let got = seen.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(got.is_err(), "flaw {flaw}: {got:?}");
        let (region, reason, text) = p.import_failed();
        assert_eq!(
            (region, reason),
            (REGION, wire::import_reason::REPRESENTATION),
            "flaw {flaw}: {text}"
        );
        assert!(text.contains("the buffer is"), "flaw {flaw}: {text}");
        drop(a);
    }
}

/// QEMU sgi-origami-11.1.90-10 answers every hardware-buffer failure on an
/// `android.ahb` viewer with `ERROR UNSUPPORTED "android.ahb: ..."` and closes.
fn strict_refusal(why: &str) -> Vec<u8> {
    wire::ErrorMsg::new(wire::err::UNSUPPORTED, &format!("android.ahb: {why}")).encode()
}

#[test]
fn a_strict_producers_android_ahb_error_reconnects_on_shared_memory() {
    for why in [
        "head 0 has 2 live sets; max-sets-per-head allows 2",
        "the viewer could not import region 3 (reason 6)",
    ] {
        let p = Producer::start(move |i, c: &mut Conn| {
            if i == 0 {
                c.send(strict_refusal(why), None);
            } else {
                c.path(1, gpu_buffers::reason::NONE, 0, "");
                c.shm_slot(3);
                c.ready(3, 1);
                let r = c.first_request();
                c.send(frame(3, r.frame_seen + 1, 1), None);
                c.drain();
            }
        });
        let (a, _seen) = attach_hardware(&p);
        let _ = p.hello();
        let (second, at) = p.hello();
        assert!(
            at.elapsed() < Duration::from_secs(5),
            "{why}: the second connection came late"
        );
        assert!(
            !second
                .storage
                .contains(&wire::STORAGE_ANDROID_HARDWARE_BUFFER),
            "{why}: {:?}",
            second.storage
        );
        assert!(second.offers.iter().all(|o| o.name != wire::EXT_AHB));
        let kinds = offered(&second);
        assert_eq!(kinds.len(), 1);
        assert_ne!((kinds[0].kind, kinds[0].withheld), (AHB, 0), "{why}");
        let mut px = Vec::new();
        until("the shared-memory picture", || {
            matches!(a.take_frame(0, &mut px), Some(Frame::Rows(_)))
        });
        assert_eq!(a.viewer().link_facts().gpu_failures, 1);
        drop(a);
    }
}

#[test]
fn another_unsupported_error_still_ends_the_display() {
    let p = Producer::start(|_, c: &mut Conn| {
        c.send(
            wire::ErrorMsg::new(wire::err::UNSUPPORTED, "something else").encode(),
            None,
        );
    });
    let (a, _seen) = attach_hardware(&p);
    let _ = p.hello();
    assert!(p.notes.recv_timeout(Duration::from_millis(1500)).is_err());
    drop(a);
}
