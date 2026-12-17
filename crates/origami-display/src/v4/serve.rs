//! The loop that keeps a viewer connected to a producer's display socket, shared by every engine
//! that has one.

use super::session::SessionError;
use super::sys::UnixStream;
use super::viewer::Viewer;
use crate::Interrupt;
use std::net::Shutdown;
use std::path::Path;
use std::time::{Duration, Instant};

/// What the loop asks of the engine whose machine it serves.
pub trait Host {
    /// The display is being dropped, or the machine is gone.
    fn stopped(&self) -> bool;
    /// Where to ask a blocked read to end; replaces the last one.
    fn set_interrupt(&self, interrupt: Interrupt);
    /// A head has something new and the view is shown.
    fn wake(&self);
    /// Whether the machine still exists, asked between attempts; `misses` counts refused
    /// connections in a row. False only once it is gone.
    fn alive(&self, misses: u32) -> bool;
    /// The producer said it is quitting. True ends the display, as for a
    /// producer that broke the protocol; false goes on to ask `alive`.
    fn quitting(&self) -> bool {
        true
    }
    /// Whether the machine can end without the link or the producer saying so, which makes a
    /// link that was up and dropped worth asking `alive` about at the pace of an exit note.
    /// Asked once per `serve`, when a link first drops.
    fn ends_quietly(&self) -> bool {
        false
    }
    /// How long to wait for a first connection before giving up.
    fn first_connection_limit(&self) -> Option<Duration> {
        None
    }
}

/// A session shorter than this that the viewer ended itself.
const QUICK: Duration = Duration::from_secs(1);

/// The pace of a runner's exit-note poll, so a quitting machine is seen as soon as its note is.
const WATCH_POLL: Duration = Duration::from_millis(50);

/// How long after a link drops `alive` is asked at `WATCH_POLL`: a quitting runner is gone well
/// within it, and one that lives on without its producer is not polled fast for its whole life.
const WATCH_WINDOW: Duration = Duration::from_secs(5);

/// Serve the socket at `socket` until `host` stops or the machine is gone; a session that ends
/// over a GPU path reconnects at once.
pub fn serve(socket: &Path, viewer: &Viewer, host: &impl Host) {
    let started = Instant::now();
    let (mut ever, mut misses, mut quick) = (false, 0u32, 0u32);
    let (mut quiet, mut watch_until) = (None, None);
    let wake = || {
        if viewer.visible() {
            host.wake();
        }
    };
    while !host.stopped() {
        let connected = UnixStream::connect(socket).and_then(|stream| {
            // Without a second handle nothing could end a blocked read.
            let end = stream.try_clone()?;
            Ok((stream, end))
        });
        match connected {
            Ok((stream, end)) => {
                misses = 0;
                ever = true;
                host.set_interrupt(Box::new(move || drop(end.shutdown(Shutdown::Both))));
                // A drop that came before the interrupt was stored would wait forever.
                if host.stopped() {
                    return;
                }
                let began = Instant::now();
                // A stop after the checks above would otherwise leave the greeting waiting.
                if let Err(e) = viewer.run_until(stream, &wake, &|| host.stopped()) {
                    if host.stopped() {
                        return;
                    }
                    eprintln!("origami: display: {e}");
                    if ends_display(&e, host) {
                        return;
                    }
                }
                let quiet = *quiet.get_or_insert_with(|| host.ends_quietly());
                watch_until = quiet.then(|| Instant::now() + WATCH_WINDOW);
                // The viewer ended the session over a GPU path: reconnect at once,
                // but not in a spin, and not for a machine that is gone.
                if viewer.take_reconnect_now() {
                    quick = if began.elapsed() < QUICK {
                        quick + 1
                    } else {
                        0
                    };
                    if quick >= 2 {
                        if !host.alive(0) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    continue;
                }
            }
            Err(e) => {
                misses += 1;
                viewer.connect_failed(e.to_string());
            }
        }
        if host.stopped() || !host.alive(misses) {
            return;
        }
        if !ever
            && host
                .first_connection_limit()
                .is_some_and(|l| started.elapsed() > l)
        {
            eprintln!("origami: display: no connection to {}", socket.display());
            return;
        }
        // The wait before the next attempt is unchanged; a quitting runner is only looked for in it.
        let mut wait = Duration::from_millis(if misses > 0 { 200 } else { 1000 });
        let watching = watch_until.is_some_and(|until| Instant::now() < until);
        while watching && wait > WATCH_POLL {
            std::thread::sleep(WATCH_POLL);
            wait -= WATCH_POLL;
            if host.stopped() || !host.alive(misses) {
                return;
            }
        }
        std::thread::sleep(wait);
    }
}

/// Whether a session's ending is final: a producer that breaks the protocol
/// will do it again, and one that says it is quitting leaves it to the host.
fn ends_display(e: &SessionError, host: &impl Host) -> bool {
    match e {
        SessionError::Protocol(_) | SessionError::Unavailable(_) => true,
        SessionError::Producer(p) if p.code == super::wire::err::SHUTDOWN => host.quitting(),
        SessionError::Producer(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4::wire::{err, ErrorMsg};

    struct Quits(bool);
    impl Host for Quits {
        fn stopped(&self) -> bool {
            false
        }
        fn set_interrupt(&self, _: Interrupt) {}
        fn wake(&self) {}
        fn alive(&self, _: u32) -> bool {
            true
        }
        fn quitting(&self) -> bool {
            self.0
        }
    }

    fn said(code: u32) -> SessionError {
        SessionError::Producer(ErrorMsg::new(code, ""))
    }

    #[test]
    fn a_producer_that_says_it_is_quitting_ends_the_display_only_when_the_host_says_so() {
        assert!(ends_display(&said(err::SHUTDOWN), &Quits(true)));
        assert!(!ends_display(&said(err::SHUTDOWN), &Quits(false)));
        assert!(ends_display(&said(err::INTERNAL), &Quits(false)));
    }

    #[test]
    fn a_protocol_break_or_an_unavailable_display_is_final_and_a_close_is_not() {
        let h = Quits(false);
        assert!(ends_display(&SessionError::Protocol("x".into()), &h));
        assert!(ends_display(&SessionError::Unavailable("x".into()), &h));
        assert!(!ends_display(&SessionError::Closed, &h));
    }
}
