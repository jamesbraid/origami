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

impl Watch {
    pub(crate) fn start(
        dir: &Path,
        port: u16,
        socket: Option<std::path::PathBuf>,
        rec: Record,
    ) -> Option<Watch> {
        let stop = Arc::new(AtomicBool::new(false));
        let (dir, flag) = (dir.to_path_buf(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("origami-resets".into())
            .spawn(move || run(&dir, port, socket.as_deref(), rec, &flag))
            .ok()?;
        Some(Watch { stop, thread })
    }

    /// Stop counting; none is written after this returns.
    pub(crate) fn finish(self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.join();
    }
}

fn run(dir: &Path, port: u16, socket: Option<&Path>, mut rec: Record, stop: &AtomicBool) {
    let Some(stream) = connect(port, socket, stop) else {
        eprintln!("origami: cannot read QEMU's events; guest resets are not counted");
        return;
    };
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut greeted = false;
    while !stop.load(Ordering::Acquire) {
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {
                if !greeted {
                    greeted = true;
                    if writer
                        .write_all(b"{\"execute\":\"qmp_capabilities\"}\n")
                        .is_err()
                    {
                        return;
                    }
                } else if is_reset(&line) {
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

fn connect(port: u16, socket: Option<&Path>, stop: &AtomicBool) -> Option<Stream> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
        let connected = match socket {
            #[cfg(unix)]
            Some(path) => std::os::unix::net::UnixStream::connect(path).map(Stream::Unix),
            #[cfg(not(unix))]
            Some(_) => return None,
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
    use std::io::Read;
    use std::net::TcpListener;

    #[cfg(unix)]
    #[test]
    fn qmp_reset_events_arrive_over_a_unix_socket() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let path = dir.path().join("events.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let rec = Record {
            name: "m".into(),
            ..Default::default()
        };
        record::write(dir.path(), &rec).unwrap();
        let watch = Watch::start(dir.path(), 0, Some(path), rec).unwrap();
        let (mut qemu, _) = listener.accept().unwrap();
        qemu.write_all(b"{\"QMP\":{}}\n").unwrap();
        let mut ask = String::new();
        assert!(BufReader::new(&qemu).read_line(&mut ask).unwrap() > 0);
        assert_eq!(
            serde_json::from_str::<Value>(&ask).unwrap()["execute"],
            "qmp_capabilities"
        );
        qemu.write_all(b"{\"event\":\"RESET\"}\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while record::read(dir.path()).unwrap().resets < 1 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        watch.finish();
    }

    #[test]
    fn each_reset_event_is_counted_into_the_run_record() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let rec = Record {
            name: "m".into(),
            ..Default::default()
        };
        record::write(dir.path(), &rec).unwrap();
        let watch = Watch::start(dir.path(), port, None, rec).unwrap();
        let (mut qemu, _) = listener.accept().unwrap();
        qemu.write_all(b"{\"QMP\": {\"version\": {}, \"capabilities\": []}}\n")
            .unwrap();
        let mut ask = [0u8; 64];
        let n = qemu.read(&mut ask).unwrap();
        assert!(String::from_utf8_lossy(&ask[..n]).contains("qmp_capabilities"));
        let reset = br#"{"event": "RESET", "data": {"guest": true, "reason": "guest-reset"}}"#;
        // One line arrives in two writes: it counts once, when complete.
        qemu.write_all(&reset[..20]).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        qemu.write_all(&reset[20..]).unwrap();
        qemu.write_all(b"\n{\"event\": \"STOP\"}\n").unwrap();
        qemu.write_all(reset).unwrap();
        qemu.write_all(b"\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while record::read(dir.path()).unwrap().resets < 2 {
            assert!(Instant::now() < deadline, "two resets are counted");
            std::thread::sleep(Duration::from_millis(50));
        }
        watch.finish();
        assert_eq!(record::read(dir.path()).unwrap().resets, 2);
    }
}
