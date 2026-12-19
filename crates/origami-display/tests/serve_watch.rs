//! A host whose machine can end quietly is asked `alive` at the pace of an exit note for a while
//! after its link drops, and no more often than before at connecting, logging or later.
#![cfg(unix)]

use origami_display::v4::serve::{serve, Host};
use origami_display::v4::viewer::Viewer;
use origami_display::Interrupt;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Watched {
    began: Instant,
    ends_after: Duration,
    asked: Mutex<Vec<(Duration, u32)>>,
    quietly_asked: AtomicUsize,
}

impl Watched {
    fn new(ends_after: Duration) -> Watched {
        Watched {
            began: Instant::now(),
            ends_after,
            asked: Mutex::new(Vec::new()),
            quietly_asked: AtomicUsize::new(0),
        }
    }

    /// How many times `alive` was asked between `from` and `to` after the start.
    fn asked_between(&self, from: Duration, to: Duration) -> usize {
        let asked = self.asked.lock().unwrap();
        asked.iter().filter(|(t, _)| (from..to).contains(t)).count()
    }

    /// The most times `alive` was asked with one miss count, that is, between two connection attempts.
    fn most_asked_per_attempt(&self) -> usize {
        let asked = self.asked.lock().unwrap();
        let mut counts = std::collections::HashMap::new();
        for (_, misses) in asked.iter() {
            *counts.entry(*misses).or_insert(0) += 1;
        }
        counts.into_values().max().unwrap_or(0)
    }
}

impl Host for Watched {
    fn stopped(&self) -> bool {
        self.began.elapsed() > self.ends_after
    }
    fn set_interrupt(&self, _: Interrupt) {}
    fn wake(&self) {}
    fn alive(&self, misses: u32) -> bool {
        self.asked
            .lock()
            .unwrap()
            .push((self.began.elapsed(), misses));
        true
    }
    fn ends_quietly(&self) -> bool {
        self.quietly_asked.fetch_add(1, Ordering::SeqCst);
        true
    }
}

/// A directory for a socket, removed when the test ends, however it ends.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let base =
            std::env::var_os("CARGO_TARGET_TMPDIR").map_or_else(std::env::temp_dir, Into::into);
        let dir = base.join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_dropped_link_to_a_quietly_ending_machine_is_rechecked_at_the_note_poll() {
    let dir = Dir::new("serve-watch");
    let path = dir.0.join("d.sock");
    let listener = UnixListener::bind(&path).unwrap();
    // One session that ends at once, then no producer: the runner is quitting.
    let gone = path.clone();
    std::thread::spawn(move || {
        drop(listener.accept());
        drop(listener);
        let _ = std::fs::remove_file(&gone);
    });
    let host = Watched::new(Duration::from_millis(1500));
    serve(&path, &Viewer::new(), &host);
    // Counted per connection attempt, since a 50 ms sleep takes up to 200 ms on a CI Mac.
    let asked = host.most_asked_per_attempt();
    assert!(
        asked >= 4,
        "alive was asked at most {asked} times between two attempts"
    );
}

#[test]
fn a_producer_that_stays_gone_while_its_runner_lives_is_not_polled_fast_for_ever() {
    let dir = Dir::new("serve-watch-gone");
    let path = dir.0.join("d.sock");
    let listener = UnixListener::bind(&path).unwrap();
    // One session that ends at once, then a socket nobody listens on: a disk is folding.
    std::thread::spawn(move || drop(listener.accept()));
    let host = Watched::new(Duration::from_millis(7500));
    serve(&path, &Viewer::new(), &host);
    // Long after the drop the old pace is back: about 5 a second, not 20.
    let late = host.asked_between(Duration::from_millis(5500), Duration::from_millis(7500));
    assert!(late <= 15, "alive was asked {late} times in the last 2 s");
    assert_eq!(host.quietly_asked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_producer_that_closes_at_once_is_reconnected_at_the_old_pace() {
    let dir = Dir::new("serve-watch-closes");
    let path = dir.0.join("d.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let accepted = std::sync::Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    std::thread::spawn(move || {
        while listener.accept().is_ok() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    let host = Watched::new(Duration::from_millis(1600));
    serve(&path, &Viewer::new(), &host);
    // Once a second: two or three connections, where the note poll would make thirty.
    let n = accepted.load(Ordering::SeqCst);
    assert!(n <= 4, "the producer was connected to {n} times in 1.6 s");
}
