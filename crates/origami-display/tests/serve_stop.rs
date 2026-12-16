//! A host that stops after `serve`'s last check ends a greeting the producer never answers.
#![cfg(target_os = "linux")]

mod common;

use common::*;
use origami_display::v4::serve::{serve, Host};
use origami_display::v4::viewer::Viewer;
use origami_display::Interrupt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

/// Not stopped for the two checks before the viewer runs, stopped for every later one.
struct StopsLate(AtomicUsize);

impl Host for StopsLate {
    fn stopped(&self) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst) >= 2
    }
    // Where a shutdown cannot wake a blocked read, as on Windows, the interrupt does nothing.
    fn set_interrupt(&self, _: Interrupt) {}
    fn wake(&self) {}
    fn alive(&self, _: u32) -> bool {
        true
    }
}

#[test]
fn a_stop_after_the_last_check_still_ends_the_greeting() {
    let producer = Producer::start(|_, _| {});
    producer.hold_welcome.store(true, Ordering::SeqCst);
    let path = producer.path.clone();
    let (done, ended) = channel();
    std::thread::spawn(move || {
        serve(&path, &Viewer::new(), &StopsLate(AtomicUsize::new(0)));
        done.send(()).unwrap();
    });
    assert!(
        ended.recv_timeout(Duration::from_secs(5)).is_ok(),
        "serve is still waiting for a WELCOME"
    );
}
