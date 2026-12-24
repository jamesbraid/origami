//! Counts guest resets from RESET events on a QMP endpoint only the runner uses:
//! QEMU sends events to connected monitors alone, and other QMP users connect per command.

use origami_machine::control::{self as record, Record};
use origami_protocol::Stream;
use serde_json::Value;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(250);

pub(crate) struct Watch {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// A monitor that QEMU sends events to from now on.
pub(crate) struct Events {
    reader: BufReader<Stream>,
}

/// Connect to the events endpoint and wait for QEMU to accept the monitor.
/// QEMU drops events that happen before that.
pub(crate) fn subscribe(port: u16, socket: Option<&Path>) -> Option<Events> {
    let events = open(port, socket, Instant::now() + Duration::from_secs(10));
    if events.is_none() {
        eprintln!("origami: cannot read QEMU's events; guest resets are not counted");
    }
    events
}

fn open(port: u16, socket: Option<&Path>, deadline: Instant) -> Option<Events> {
    let stream = connect(port, socket, deadline)?;
    let mut writer = stream.try_clone().ok()?;
    let mut reader = BufReader::new(stream);
    read_line(&mut reader, deadline)?;
    writer
        .write_all(b"{\"execute\":\"qmp_capabilities\"}\n")
        .ok()?;
    read_line(&mut reader, deadline)?;
    Some(Events { reader })
}

fn read_line(reader: &mut BufReader<Stream>, deadline: Instant) -> Option<String> {
    let mut line = String::new();
    while Instant::now() < deadline {
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => return Some(line),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return None,
        }
    }
    None
}

impl Watch {
    /// Count resets into the run record, and call `on_reset` after each.
    pub(crate) fn start(
        dir: &Path,
        events: Events,
        rec: Record,
        on_reset: impl Fn() + Send + 'static,
    ) -> Option<Watch> {
        let stop = Arc::new(AtomicBool::new(false));
        let (dir, flag) = (dir.to_path_buf(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("origami-resets".into())
            .spawn(move || run(&dir, events.reader, rec, &flag, on_reset))
            .ok()?;
        Some(Watch { stop, thread })
    }

    /// Stop counting; none is written after this returns.
    pub(crate) fn finish(self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

fn run(
    dir: &Path,
    mut reader: BufReader<Stream>,
    mut rec: Record,
    stop: &AtomicBool,
    on_reset: impl Fn(),
) {
    let mut line = String::new();
    while !stop.load(Ordering::Acquire) {
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {
                if is_reset(&line) {
                    on_reset();
                    rec.resets += 1;
                    if let Err(e) = record::write(dir, &rec) {
                        eprintln!("origami: cannot record a guest reset: {e}");
                    }
                }
                line.clear();
            }
            // A partial line stays in `line` for the next read.
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
}

fn connect(port: u16, socket: Option<&Path>, deadline: Instant) -> Option<Stream> {
    while Instant::now() < deadline {
        let connected = match socket {
            Some(path) => Stream::connect_unix(path, Duration::from_secs(2)),
            None => TcpStream::connect(("127.0.0.1", port)).map(Stream::Tcp),
        };
        if let Ok(s) = connected {
            s.set_read_timeout(Some(TICK)).ok()?;
            return Some(s);
        }
        std::thread::sleep(TICK);
    }
    None
}

fn is_reset(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v["event"] == "RESET")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// QEMU's side of a subscription: greet, take the command, answer it.
    fn accept_monitor(mut qemu: Stream) -> Stream {
        qemu.write_all(b"{\"QMP\": {\"version\": {}, \"capabilities\": []}}\n")
            .unwrap();
        let mut ask = String::new();
        BufReader::new(qemu.try_clone().unwrap())
            .read_line(&mut ask)
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&ask).unwrap()["execute"],
            "qmp_capabilities"
        );
        qemu.write_all(b"{\"return\": {}}\n").unwrap();
        qemu
    }

    fn machine() -> (tempfile::TempDir, Record) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let rec = Record {
            name: "m".into(),
            ..Default::default()
        };
        record::write(dir.path(), &rec).unwrap();
        (dir, rec)
    }

    fn wait_for_resets(dir: &Path, want: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while u64::from(want) > record::read(dir).unwrap().resets.into() {
            assert!(Instant::now() < deadline, "{want} resets are counted");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn qmp_reset_events_arrive_over_a_unix_socket() {
        let (dir, rec) = machine();
        let path = dir.path().join("events.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let qemu =
            std::thread::spawn(move || accept_monitor(Stream::Unix(listener.accept().unwrap().0)));
        let events = subscribe(0, Some(&path)).unwrap();
        let mut qemu = qemu.join().unwrap();
        // Sent before the count starts: it waits in the socket.
        qemu.write_all(b"{\"event\":\"RESET\"}\n").unwrap();
        let watch = Watch::start(dir.path(), events, rec, || {}).unwrap();
        wait_for_resets(dir.path(), 1);
        watch.finish();
    }

    #[test]
    fn each_reset_event_is_counted_into_the_run_record() {
        let (dir, rec) = machine();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let qemu =
            std::thread::spawn(move || accept_monitor(Stream::Tcp(listener.accept().unwrap().0)));
        let events = subscribe(port, None).unwrap();
        let mut qemu = qemu.join().unwrap();
        let (called, calls) = std::sync::mpsc::channel();
        let on_reset = move || called.send(()).unwrap();
        let watch = Watch::start(dir.path(), events, rec, on_reset).unwrap();
        let reset = br#"{"event": "RESET", "data": {"guest": true, "reason": "guest-reset"}}"#;
        // One line arrives in two writes: it counts once, when complete.
        qemu.write_all(&reset[..20]).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        qemu.write_all(&reset[20..]).unwrap();
        qemu.write_all(b"\n{\"event\": \"STOP\"}\n").unwrap();
        qemu.write_all(reset).unwrap();
        qemu.write_all(b"\n").unwrap();
        wait_for_resets(dir.path(), 2);
        watch.finish();
        assert_eq!(record::read(dir.path()).unwrap().resets, 2);
        assert_eq!(calls.iter().count(), 2);
    }
}
