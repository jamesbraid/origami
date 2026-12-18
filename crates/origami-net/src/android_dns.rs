//! Android DNS wire: BE u32 timeout_ms, BE u32 length, packet; reply u8 status, BE u32 length, payload.
//! Status 0=success, 1=offline, 2=timeout, 3=busy, 4=failed; errors have no payload.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::dns_limits::{validate_request, Admission, MAX_PACKET};

/// A bounded client for the service's app-private Unix socket.
/// A full socket backlog returns `WouldBlock` without retrying.
#[derive(Clone)]
pub struct DnsClient {
    path: PathBuf,
    timeout: Duration,
    admission: Arc<Admission>,
}

impl DnsClient {
    pub fn new(path: impl AsRef<Path>, timeout: Duration) -> io::Result<Self> {
        validate_request(&[0; 12], timeout)?;
        let path = path.as_ref();
        let bytes = path.as_os_str().as_bytes();
        if !path.is_absolute()
            || bytes.contains(&0)
            || bytes.len()
                >= unsafe { std::mem::zeroed::<libc::sockaddr_un>() }
                    .sun_path
                    .len()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid DNS socket path",
            ));
        }
        Ok(Self {
            path: path.to_owned(),
            timeout,
            admission: Arc::new(Admission::new()),
        })
    }

    /// Check that the service is listening without issuing a DNS query.
    pub fn check_ready(&self) -> io::Result<()> {
        connect(&self.path, Instant::now() + self.timeout).map(drop)
    }

    pub fn query(&self, packet: &[u8]) -> io::Result<Vec<u8>> {
        validate_request(packet, self.timeout)?;
        let _permit = self.admission.acquire()?;
        let deadline = Instant::now() + self.timeout;
        let socket = connect(&self.path, deadline)?;
        let timeout_ms = millis_left(deadline)? as u32;
        send_all(socket.as_raw_fd(), &timeout_ms.to_be_bytes(), deadline)?;
        send_all(
            socket.as_raw_fd(),
            &(packet.len() as u32).to_be_bytes(),
            deadline,
        )?;
        send_all(socket.as_raw_fd(), packet, deadline)?;
        let mut header = [0u8; 5];
        read_exact(socket.as_raw_fd(), &mut header, deadline)?;
        let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
        if header[0] != 0 {
            if len != 0 {
                return Err(invalid("DNS error response has a payload"));
            }
            let (kind, message) = match header[0] {
                1 => (io::ErrorKind::NotConnected, "no active network"),
                2 => (io::ErrorKind::TimedOut, "DNS resolver timed out"),
                3 => (io::ErrorKind::WouldBlock, "DNS resolver is busy"),
                4 => (io::ErrorKind::Other, "DNS resolver failed"),
                _ => return Err(invalid("unknown DNS response status")),
            };
            return Err(io::Error::new(kind, message));
        }
        if !(12..=MAX_PACKET).contains(&len) {
            return Err(invalid("DNS response size out of range"));
        }
        let mut response = vec![0; len];
        read_exact(socket.as_raw_fd(), &mut response, deadline)?;
        if response[..2] != packet[..2] || response[2] & 0x80 == 0 {
            return Err(invalid("DNS response does not match the query"));
        }
        Ok(response)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "DNS request timed out")
}

fn millis_left(deadline: Instant) -> io::Result<i32> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(timed_out)?;
    Ok(remaining
        .as_millis()
        .saturating_add(u128::from(remaining.subsec_nanos() % 1_000_000 != 0))
        .min(i32::MAX as u128) as i32)
}

fn wait(fd: RawFd, events: i16, deadline: Instant) -> io::Result<()> {
    loop {
        let ms = millis_left(deadline)?;
        let mut pollfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pollfd, 1, ms) };
        if rc > 0 {
            if Instant::now() >= deadline {
                return Err(timed_out());
            }
            if pollfd.revents & libc::POLLNVAL != 0 {
                return Err(invalid("invalid DNS socket"));
            }
            return Ok(());
        }
        if rc == 0 {
            return Err(timed_out());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn connect(path: &Path, deadline: Instant) -> io::Result<OwnedFd> {
    let raw = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = path.as_os_str().as_bytes();
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            addr.sun_path.as_mut_ptr().cast(),
            bytes.len(),
        );
    }
    let len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1) as libc::socklen_t;
    let rc = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&addr as *const libc::sockaddr_un).cast(),
            len,
        )
    };
    if rc == 0 {
        return Ok(fd);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::EINPROGRESS) {
        return Err(error);
    }
    wait(fd.as_raw_fd(), libc::POLLOUT, deadline)?;
    let mut code = 0i32;
    let mut size = std::mem::size_of_val(&code) as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&mut code as *mut i32).cast(),
            &mut size,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(fd)
}

fn send_all(fd: RawFd, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        wait(fd, libc::POLLOUT, deadline)?;
        let n = unsafe { libc::send(fd, bytes.as_ptr().cast(), bytes.len(), libc::MSG_NOSIGNAL) };
        if n > 0 {
            bytes = &bytes[n as usize..];
            continue;
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "DNS socket closed",
            ));
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.kind(),
            io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
        ) {
            return Err(error);
        }
    }
    Ok(())
}

fn read_exact(fd: RawFd, mut bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        wait(fd, libc::POLLIN, deadline)?;
        let n = unsafe { libc::recv(fd, bytes.as_mut_ptr().cast(), bytes.len(), 0) };
        if n > 0 {
            bytes = &mut bytes[n as usize..];
            continue;
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "DNS socket closed",
            ));
        }
        let error = io::Error::last_os_error();
        if !matches!(
            error.kind(),
            io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
        ) {
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::thread;

    struct Directory {
        temp: tempfile::TempDir,
        anchor: Option<std::fs::File>,
    }

    impl Directory {
        fn socket(&self) -> PathBuf {
            match &self.anchor {
                Some(fd) => PathBuf::from(format!("/proc/self/fd/{}/dns.sock", fd.as_raw_fd())),
                None => self.temp.path().join("dns.sock"),
            }
        }
    }

    fn directory() -> Directory {
        match std::env::var_os("ORIGAMI_DNS_TEST_DIR") {
            Some(base) => Directory {
                temp: tempfile::tempdir_in(base).unwrap(),
                anchor: None,
            },
            None => {
                let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
                // The checkout path can exceed sockaddr_un's limit.
                let anchor = Some(std::fs::File::open(temp.path()).unwrap());
                Directory { temp, anchor }
            }
        }
    }

    #[test]
    fn readiness_requires_a_running_resolver_listener() {
        let dir = directory();
        let path = dir.socket();
        let listener = UnixListener::bind(&path).unwrap();
        let client = DnsClient::new(&path, Duration::from_secs(1)).unwrap();
        client.check_ready().unwrap();

        drop(listener);
        assert!(std::fs::symlink_metadata(&path).is_ok());
        assert_eq!(
            client.check_ready().unwrap_err().kind(),
            io::ErrorKind::ConnectionRefused
        );
    }

    #[test]
    fn forwards_a_dns_packet_and_its_response() {
        let dir = directory();
        let path = dir.socket();
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let limit = std::time::Instant::now() + Duration::from_secs(2);
            let (mut conn, _) = loop {
                match listener.accept() {
                    Ok(s) => break s,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < limit =>
                    {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => return,
                }
            };
            let mut header = [0u8; 8];
            conn.read_exact(&mut header).unwrap();
            let timeout_ms = u32::from_be_bytes(header[..4].try_into().unwrap());
            assert!((1..=1000).contains(&timeout_ms));
            let mut packet = vec![0; u32::from_be_bytes(header[4..].try_into().unwrap()) as usize];
            conn.read_exact(&mut packet).unwrap();
            packet[2] |= 0x80;
            conn.write_all(&[0]).unwrap();
            conn.write_all(&(packet.len() as u32).to_be_bytes())
                .unwrap();
            conn.write_all(&packet).unwrap();
        });
        let client = DnsClient::new(&path, Duration::from_secs(1)).unwrap();
        let packet = [0u8; 12];
        let result = client.query(&packet);
        server.join().unwrap();
        let mut expected = packet;
        expected[2] = 0x80;
        assert_eq!(result.unwrap(), expected);
    }

    #[test]
    fn offline_and_malformed_responses_fail_closed() {
        for (header, expected) in [
            ([1, 0, 0, 0, 0], io::ErrorKind::NotConnected),
            ([0, 0, 0, 0x10, 1], io::ErrorKind::InvalidData),
            ([1, 0, 0, 0, 1], io::ErrorKind::InvalidData),
            ([9, 0, 0, 0, 0], io::ErrorKind::InvalidData),
        ] {
            let dir = directory();
            let path = dir.socket();
            let listener = UnixListener::bind(&path).unwrap();
            let server = thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                let mut request = [0u8; 20];
                conn.read_exact(&mut request).unwrap();
                conn.write_all(&header).unwrap();
            });
            let client = DnsClient::new(&path, Duration::from_secs(1)).unwrap();
            let error = client.query(&[0u8; 12]).unwrap_err();
            server.join().unwrap();
            assert_eq!(error.kind(), expected);
        }
    }

    #[test]
    fn rejects_responses_with_wrong_identity_or_query_flag() {
        for response in [
            [0x12, 0x35, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            [0x12, 0x34, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ] {
            let dir = directory();
            let path = dir.socket();
            let listener = UnixListener::bind(&path).unwrap();
            let server = thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                let mut request = [0u8; 20];
                conn.read_exact(&mut request).unwrap();
                conn.write_all(&[0, 0, 0, 0, 12]).unwrap();
                conn.write_all(&response).unwrap();
            });
            let client = DnsClient::new(&path, Duration::from_secs(1)).unwrap();
            let query = [0x12, 0x34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let result = client.query(&query);
            server.join().unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[cfg(target_os = "android")]
    #[test]
    #[ignore = "requires an Android DNS endpoint"]
    fn connects_to_android_service() {
        let path = std::env::var_os("ORIGAMI_DNS_SERVICE").expect("DNS service socket");
        let client = DnsClient::new(path, Duration::from_secs(2)).unwrap();
        let query = [0x12, 0x34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let response = client.query(&query).unwrap();
        assert_eq!(&response[..2], &query[..2]);
        assert_ne!(response[2] & 0x80, 0);
        println!("Android DNS client and service exchanged a packet");
    }

    #[test]
    fn a_full_socket_backlog_is_backpressure() {
        let dir = directory();
        let path = dir.socket();
        let listener = UnixListener::bind(&path).unwrap();
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let _pending = std::os::unix::net::UnixStream::connect(&path).unwrap();
        let client = DnsClient::new(&path, Duration::from_secs(1)).unwrap();
        assert_eq!(
            client.query(&[0u8; 12]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn cloned_clients_share_the_inflight_limit() {
        let dir = directory();
        let path = dir.socket();
        let listener = UnixListener::bind(&path).unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let mut clients = Vec::new();
            for _ in 0..crate::dns_limits::MAX_INFLIGHT {
                let (mut conn, _) = listener.accept().unwrap();
                let mut request = [0u8; 20];
                conn.read_exact(&mut request).unwrap();
                clients.push(conn);
            }
            ready_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            for mut conn in clients {
                let mut response = [0u8; 17];
                response[4] = 12;
                response[7] = 0x80;
                conn.write_all(&response).unwrap();
            }
        });
        let client = DnsClient::new(&path, Duration::from_secs(5)).unwrap();
        let workers: Vec<_> = (0..crate::dns_limits::MAX_INFLIGHT)
            .map(|_| {
                let client = client.clone();
                thread::spawn(move || client.query(&[0u8; 12]))
            })
            .collect();
        ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(
            client.query(&[0u8; 12]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        release_tx.send(()).unwrap();
        for worker in workers {
            assert!(worker.join().unwrap().is_ok());
        }
        server.join().unwrap();
    }

    #[test]
    fn a_stalled_reply_times_out() {
        let dir = directory();
        let path = dir.socket();
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let limit = std::time::Instant::now() + Duration::from_secs(1);
            loop {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        // A starved server may write after the client's deadline closed the socket.
                        let _ = conn.write_all(&[0]);
                        // Hold the reply past the deadline, so only the deadline ends the query.
                        let _ = done_rx.recv_timeout(Duration::from_secs(10));
                        return;
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < limit =>
                    {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => return,
                }
            }
        });
        let client = DnsClient::new(&path, Duration::from_millis(50)).unwrap();
        let started = std::time::Instant::now();
        let result = client.query(&[0u8; 12]);
        let elapsed = started.elapsed();
        let _ = done_tx.send(());
        server.join().unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(
            elapsed < Duration::from_secs(5),
            "deadline took {elapsed:?}"
        );
    }
}
