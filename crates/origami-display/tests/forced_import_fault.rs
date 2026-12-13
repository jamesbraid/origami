//! The viewer's test hook: an environment variable names the reason a GPU
//! slot's import reports, and the viewer answers as for a real refusal.
#![cfg(all(target_os = "linux", feature = "test-hooks"))]

mod common;

use common::*;
use origami_display::v4::gpu_buffers;
use origami_display::v4::wire::{self, ToProducer};

#[test]
fn a_forced_import_reason_is_reported_to_the_producer_as_that_reason() {
    std::env::set_var("ORIGAMI_DISPLAY_FORCE_IMPORT_FAULT", "4");
    let p = Producer::start(|_, c: &mut Conn| {
        c.path(GPU, 0, 0, "");
        c.gpu_slot(3);
        c.ready(3, 1);
        let r = c.first_request();
        c.send(frame(3, r.frame_seen + 1, 1), None);
        let (_, reason, text) = loop {
            if let Some(ToProducer::Other { ty, msg, .. }) = c.next() {
                if ty == wire::ext_type(1, gpu_buffers::IMPORT_FAILED) {
                    break gpu_buffers::decode_import_failed(&msg).unwrap();
                }
            }
        };
        c.tx.send(Note::ImportFailed(3, reason, text)).unwrap();
        c.drain();
    });
    // The importer itself imports fine: only the hook refuses.
    let a = attach(&p, None);
    let (_, reason, text) = p.import_failed();
    assert_eq!(reason, wire::import_reason::OOM);
    assert!(text.contains("forced"), "{text}");
    drop(a);
    std::env::remove_var("ORIGAMI_DISPLAY_FORCE_IMPORT_FAULT");
}
