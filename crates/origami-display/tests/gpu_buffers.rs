//! The viewer against a scripted producer that speaks `qemu.gpu-buffers`:
//! what it offers, how it answers `PATH`, `ERROR GPU_BUFFERS` and a refused
//! import, and what it keeps on screen across the reconnect. The "dma-buf" is
//! a memfd the viewer must never map.
#![cfg(target_os = "linux")]

mod common;

use common::*;
use origami_display::v4::gpu_buffers::{self, KindOffer};
use origami_display::v4::sys::UnixStream;
use origami_display::v4::viewer::Viewer;
use origami_display::v4::wire::{self, ToProducer};
use origami_engine::{Frame, FrameSource};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

#[test]
fn a_lost_device_reconnects_with_the_full_offer_and_withholds_nothing() {
    let p = Producer::start(|i, c: &mut Conn| {
        c.path(GPU, 0, 0, "");
        c.gpu_slot(3);
        c.ready(3, 1);
        if i == 0 {
            c.first_request();
        }
        c.drain();
    });
    let a = attach(&p, None);
    let _ = p.hello();
    let _ = p.sample_now();
    // The host renderer built a new device; the machine keeps running.
    a.viewer().device_lost("device lost");
    let (second, _) = p.hello();
    assert_eq!(&second.storage[..2], &[GPU, wire::STORAGE_SHM]);
    assert_eq!(offered(&second)[0].withheld, 0);
    drop(a);
}

#[test]
fn a_lost_device_drops_the_picture_lent_from_it() {
    let sent = Arc::new(AtomicBool::new(false));
    let s2 = sent.clone();
    let p = Producer::start(move |i, c: &mut Conn| {
        c.path(GPU, 0, 0, "");
        c.gpu_slot(3);
        c.ready(3, 1);
        if i == 0 {
            let r = c.first_request();
            c.send(frame(3, r.frame_seen + 1, 1), None);
            s2.store(true, Ordering::SeqCst);
        }
        c.drain();
    });
    let a = attach(&p, None);
    until("the lent frame", || sent.load(Ordering::SeqCst));
    std::thread::sleep(Duration::from_millis(200));
    // The session ends on its own thread; until it does, the old device's picture must not be taken.
    a.viewer().device_lost("device lost");
    let mut px = Vec::new();
    assert!(
        !matches!(a.take_frame(0, &mut px), Some(Frame::Imported(_))),
        "a picture from the lost device was drawn"
    );
    drop(a);
}

#[test]
fn a_lent_frame_is_released_when_the_gpu_drops_it_not_when_its_session_ends() {
    let words = Arc::new(Mutex::new(None));
    let w2 = words.clone();
    let p = Producer::start(move |i, c: &mut Conn| {
        c.path(GPU, 0, 0, "");
        c.gpu_slot(3);
        c.ready(3, 1);
        if i == 0 {
            *w2.lock().unwrap() = c.feedback.clone();
            c.first_request();
            c.send(frame(3, 7, 1), None);
        }
        c.drain();
    });
    let a = attach(&p, None);
    let mut px = Vec::new();
    let mut lent = None;
    until("the lent frame", || {
        lent = match a.take_frame(0, &mut px) {
            Some(Frame::Imported(u)) => Some(u),
            _ => None,
        };
        lent.is_some()
    });
    let released = || {
        let fb = words.lock().unwrap().clone().unwrap();
        fb.load64(wire::feedback::HEADER, Ordering::Acquire)
    };
    a.viewer().close();
    let _ = p.hello();
    let _ = p.hello();
    assert_eq!(released(), 0, "the lease ended with its session");
    drop(lent);
    assert_eq!(released(), 107, "the GPU's release was not stored");
    drop(a);
}

#[test]
fn a_device_lost_while_the_session_is_still_greeting_reconnects_once_it_is_up() {
    // The first session is closed by the viewer as soon as it is up; the second is served.
    let p = Producer::start(|i, c: &mut Conn| {
        if i > 0 {
            c.path(1, gpu_buffers::reason::NONE, 0, "");
            c.shm_slot(3);
            c.ready(3, 1);
            c.drain();
        }
    });
    p.hold_welcome.store(true, Ordering::SeqCst);
    let a = attach(&p, None);
    let _ = p.hello();
    // The first connection has said HELLO and waits for WELCOME: it offered the lost device's kinds.
    a.viewer().device_lost("device lost");
    p.hold_welcome.store(false, Ordering::SeqCst);
    let (second, _) = p.hello();
    assert_eq!(&second.storage[..2], &[GPU, wire::STORAGE_SHM]);
    drop(a);
}

#[test]
fn a_legacy_hardware_buffer_error_withholds_only_the_hardware_buffer_kind() {
    let two = [GPU, gpu_buffers::KIND_AHB];
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            // The head is on the dma-buf kind when an older producer reports an AHB failure.
            c.path(GPU, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.first_request();
            let mut e = wire::ErrorMsg::new(
                wire::err::UNSUPPORTED,
                &format!("{} fill failed", wire::AHB_ERROR_PREFIX),
            );
            e.reserved = 0;
            c.send(e.encode(), None);
        } else {
            c.drain();
        }
    });
    let a = attach_with(&p, Arc::new(Kinds(two.to_vec())));
    let _ = p.hello();
    let (second, _) = p.hello();
    let withheld: Vec<_> = offered(&second)
        .iter()
        .map(|k| (k.kind, k.withheld != 0))
        .collect();
    assert_eq!(withheld, vec![(GPU, false), (gpu_buffers::KIND_AHB, true)]);
    drop(a);
}

#[test]
fn a_lost_device_with_no_session_leaves_nothing_to_reconnect() {
    let v = Viewer::new();
    v.device_lost("device lost");
    assert!(!v.take_reconnect_now());
}

#[test]
fn an_error_before_any_path_withholds_every_kind_offered() {
    let two = [GPU, gpu_buffers::KIND_AHB];
    let p = Producer::start(|i, c: &mut Conn| {
        if i == 0 {
            c.send(gpu_error(gpu_buffers::reason::ALLOCATE, "no memory"), None);
        } else {
            c.drain();
        }
    });
    let a = attach_with(&p, Arc::new(Kinds(two.to_vec())));
    let _ = p.hello();
    let (second, _) = p.hello();
    let withheld: Vec<_> = offered(&second).iter().map(|k| k.withheld).collect();
    assert_eq!(withheld, vec![gpu_buffers::reason::ALLOCATE; 2]);
    drop(a);
}

#[test]
fn path_available_keeps_another_kinds_permanent_failure_withheld() {
    let two = [GPU, gpu_buffers::KIND_AHB];
    let p = Producer::start(|i, c: &mut Conn| match i {
        0 => {
            c.path(gpu_buffers::KIND_AHB, 0, 0, "");
            c.gpu_slot(3);
            c.ready(3, 1);
            c.first_request();
            c.send(gpu_error(gpu_buffers::reason::FILL, "fill failed"), None);
        }
        1 => {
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
        }
        _ => c.drain(),
    });
    let a = attach_with(&p, Arc::new(Kinds(two.to_vec())));
    let _ = p.hello();
    let _ = p.hello();
    let (third, _) = p.hello();
    let by_kind: Vec<_> = offered(&third)
        .iter()
        .map(|k| (k.kind, k.withheld))
        .collect();
    assert_eq!(
        by_kind,
        vec![(GPU, 0), (gpu_buffers::KIND_AHB, gpu_buffers::reason::FILL)]
    );
    drop(a);
}

#[test]
fn a_cause_that_ends_every_session_at_once_does_not_spin() {
    let p = Producer::start(|_, c: &mut Conn| {
        c.send(
            gpu_error(gpu_buffers::reason::GPU_STARTING, "the GPU is starting"),
            None,
        );
    });
    let a = attach(&p, None);
    std::thread::sleep(Duration::from_millis(1500));
    let connects = p
        .notes
        .try_iter()
        .filter(|n| matches!(n, Note::Hello(..)))
        .count();
    assert!(
        (2..=12).contains(&connects),
        "{connects} connections in 1.5 s"
    );
    drop(a);
}
