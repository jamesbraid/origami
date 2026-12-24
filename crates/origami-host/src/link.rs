//! The runner's one connection to QEMU's console chardev.
//!
//! QEMU's socket chardev serves a single client and leaves a second one
//! waiting in the backlog, so exactly one thing may connect: this link. It
//! connects when something first wants the console, not at launch, so a
//! guest that has not been looked at yet has nothing to lose: QEMU writes
//! every byte to `logs/serial.log` whether or not anyone is connected, and
//! the link feeds what the log gained meanwhile into the ring before it
//! starts reading live. iris writes no log, so for it the runner connects at
//! once and the link writes the log.

use crate::broker::{run_producer, InputSink, RingWriter};
use origami_protocol::Stream;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// How much of the serial log primes the ring before the machine starts.
pub const PRIME_BYTES: u64 = 1 << 20;

pub struct Link {
    port: AtomicU16,
    log: PathBuf,
    attached: Option<PathBuf>,
    /// Where the serial log stood when the runner began: later bytes are the
    /// guest's and reach the ring on first connect.
    log_from: u64,
    inner: Mutex<Inner>,
}

struct Inner {
    writer: Option<RingWriter>,
    stream: Option<Stream>,
    socket: Option<PathBuf>,
    /// Write the console's output to the log, for an engine that does not.
    keep_log: bool,
}

impl Link {
    /// The tail of the serial log (to prime the ring with) and a link that
    /// has not connected yet.
    pub fn new(dir: &Path) -> (Arc<Link>, Vec<u8>) {
        let log = dir.join("logs/serial.log");
        Self::new_at(dir, log, true)
    }

    /// Create a link backed by `logs/serial-<line>.log`. On Unix, the primary
    /// line keeps `logs/serial.log` symlinked to it (migrating a plain file
    /// first so prior output is preserved).
    pub fn new_for_line(dir: &Path, line: &str, primary: bool) -> (Arc<Link>, Vec<u8>) {
        let logs = dir.join("logs");
        let _ = fs::create_dir_all(&logs);
        let filename = origami_machine::serial::log_name(line);
        let log = logs.join(&filename);
        #[cfg(unix)]
        if primary {
            let alias = logs.join("serial.log");
            let is_symlink = fs::symlink_metadata(&alias).is_ok_and(|m| m.file_type().is_symlink());
            if !is_symlink && alias.is_file() && !log.exists() {
                let _ = fs::rename(&alias, &log);
            }
            if is_symlink || !alias.exists() {
                let _ = fs::remove_file(&alias);
                let _ = std::os::unix::fs::symlink(&filename, &alias);
            }
        }
        Self::new_at(dir, log, primary)
    }

    fn new_at(dir: &Path, log: PathBuf, primary: bool) -> (Arc<Link>, Vec<u8>) {
        let attached = primary.then(|| origami_machine::control::console_attached_path(dir));
        if let Some(path) = &attached {
            let _ = fs::remove_file(path);
        }
        let (tail, len) = read_tail(&log, PRIME_BYTES);
        let link = Arc::new(Link {
            port: AtomicU16::new(0),
            log,
            attached,
            log_from: len,
            inner: Mutex::new(Inner {
                writer: None,
                stream: None,
                socket: None,
                keep_log: false,
            }),
        });
        (link, tail)
    }

    pub fn log_path(&self) -> &Path {
        &self.log
    }

    /// The serial log's length when the runner began: this run's output
    /// starts there.
    pub fn serial_from(&self) -> u64 {
        self.log_from
    }

    /// The single writer end of the ring, once the broker has made it.
    pub fn set_writer(&self, writer: RingWriter) {
        self.lock().writer = Some(writer);
    }

    /// QEMU's chardev port, known once QEMU has been launched.
    pub fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::Release);
    }

    pub fn set_socket(&self, path: PathBuf) {
        self.lock().socket = Some(path);
    }

    /// Write the log here. Call before the first connection.
    pub fn keep_log(&self) {
        self.lock().keep_log = true;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Connect if nothing has yet. Cheap once connected.
    pub fn ensure(&self) -> io::Result<()> {
        let mut g = self.lock();
        if g.stream.is_some() {
            return Ok(());
        }
        let port = self.port.load(Ordering::Acquire);
        let socket = g.socket.clone();
        if port == 0 && socket.is_none() {
            return Err(io::Error::other("the console endpoint is not known yet"));
        }
        let Some(mut writer) = g.writer.take() else {
            return Err(io::Error::other("the console ring is closed"));
        };
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        // Read before connecting, so no byte is both here and on the socket:
        // one logged in between is lost to the ring, never to the log.
        let (missed, _) = read_range(&self.log, self.log_from);
        let connected = match socket {
            Some(path) => Stream::connect_unix(&path, Duration::from_secs(2)),
            _ => TcpStream::connect_timeout(&addr.into(), Duration::from_secs(2)).map(Stream::Tcp),
        };
        let stream = match connected {
            Ok(s) => s,
            Err(e) => {
                g.writer = Some(writer);
                return Err(e);
            }
        };
        if let Stream::Tcp(s) = &stream {
            let _ = s.set_nodelay(true);
        }
        let reader = match stream.try_clone() {
            Ok(r) => r,
            Err(e) => {
                g.writer = Some(writer);
                return Err(e);
            }
        };
        writer.append(&missed);
        if let Some(path) = &self.attached {
            let _ = fs::write(path, b"");
        }
        let log = g.keep_log.then(|| {
            if let Some(dir) = self.log.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::File::options()
                .append(true)
                .create(true)
                .open(&self.log)
        });
        let log = log.transpose().unwrap_or_else(|e| {
            eprintln!("origami: cannot write {}: {e}", self.log.display());
            None
        });
        let reader = Logged { reader, log };
        thread::Builder::new()
            .name("console-producer".into())
            .spawn(move || {
                let _ = run_producer(writer, reader);
            })?;
        // Kept only once something reads it: QEMU waits for a client that does not.
        g.stream = Some(stream);
        Ok(())
    }

    /// End the console's output, for an engine whose sockets outlive its machine.
    pub fn close(&self) {
        if let Some(stream) = &self.lock().stream {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Send `data` to the guest; connects first if need be.
    fn write(&self, data: &[u8], timeout: Duration) -> io::Result<()> {
        self.ensure()?;
        let mut stream = match self.lock().stream.as_ref().map(Stream::try_clone) {
            Some(s) => s?,
            None => return Err(io::Error::other("the console is not connected")),
        };
        stream.write_input(data, timeout)
    }
}

/// A console stream that copies what it reads to the serial log.
struct Logged<R> {
    reader: R,
    log: Option<fs::File>,
}

impl<R: Read> Read for Logged<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(buf)?;
        if let Some(log) = &mut self.log {
            // A full disk must not stop the console.
            let _ = log.write_all(&buf[..n]);
        }
        Ok(n)
    }
}

/// The broker's input sink: the link, connecting on first use.
pub struct LinkSink(pub Arc<Link>);

impl InputSink for LinkSink {
    fn write_input(&mut self, data: &[u8], timeout: Duration) -> io::Result<()> {
        self.0.write(data, timeout)
    }
}

/// The last `max` bytes of the file and its length; nothing if it is absent.
fn read_tail(path: &Path, max: u64) -> (Vec<u8>, u64) {
    let Ok(mut f) = fs::File::open(path) else {
        return (Vec::new(), 0);
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let from = len.saturating_sub(max);
    let mut out = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_ok() {
        let _ = f.take(max).read_to_end(&mut out);
    }
    (out, len)
}

/// The file's bytes from `from` on, capped at the priming size.
fn read_range(path: &Path, from: u64) -> (Vec<u8>, u64) {
    let Ok(mut f) = fs::File::open(path) else {
        return (Vec::new(), from);
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let start = from.max(len.saturating_sub(PRIME_BYTES));
    let mut out = Vec::new();
    if len > start && f.seek(SeekFrom::Start(start)).is_ok() {
        let _ = f.take(PRIME_BYTES).read_to_end(&mut out);
    }
    (out, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_unix_console_carries_input_and_output() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("state")).unwrap();
        let path = dir.path().join("serial.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (link, _) = Link::new(dir.path());
        link.set_socket(path);
        let (writer, ring) = crate::broker::ring::new(1024);
        link.set_writer(writer);
        link.keep_log();
        link.ensure().unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        link.write(b"input", Duration::from_secs(1)).unwrap();
        let mut bytes = [0; 5];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"input");
        peer.write_all(b"output").unwrap();
        let mut reader = ring.reader_at(0);
        let mut out = [0; 6];
        let got = reader.read_wait(&mut out, Some(Duration::from_secs(1)));
        assert_eq!(got.n, 6);
        assert_eq!(&out, b"output");
        assert_eq!(fs::read(link.log_path()).unwrap(), b"output");
    }

    #[test]
    fn the_attached_marker_is_cleared_at_start_and_written_on_connect() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("state")).unwrap();
        fs::create_dir_all(dir.path().join("logs")).unwrap();
        let marker = origami_machine::control::console_attached_path(dir.path());
        fs::write(&marker, b"").unwrap();
        let (link, _) = Link::new(dir.path());
        assert!(!marker.exists(), "a new run starts without the marker");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        link.set_port(listener.local_addr().unwrap().port());
        let (writer, _ring) = crate::broker::ring::new(1024);
        link.set_writer(writer);
        link.ensure().unwrap();
        assert!(marker.exists(), "the first connect leaves the marker");
    }
}
