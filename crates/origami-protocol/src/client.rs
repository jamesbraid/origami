use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::Value;

use crate::frame::{write_line, FrameError, LineReader, RawStream};
use crate::message::{ErrorKind, Event, PingData, Reply, Request, Verb};
use crate::Stream;

#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    /// No reply in time. The connection is unusable afterwards, because the
    /// late reply would be taken for the next call's.
    Timeout,
    Closed,
    Frame(FrameError),
    Protocol(String),
    /// The server's `ping` did not list the verb.
    NotOffered(Verb),
    /// The server answered `ok: false`.
    Remote {
        kind: ErrorKind,
        message: String,
    },
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Io(e) => write!(f, "{e}"),
            ClientError::Timeout => write!(f, "no reply from the runner in time"),
            ClientError::Closed => write!(f, "the runner closed the connection"),
            ClientError::Frame(e) => write!(f, "{e}"),
            ClientError::Protocol(s) => write!(f, "protocol error: {s}"),
            ClientError::NotOffered(v) => write!(f, "the runner does not offer {}", v.name()),
            ClientError::Remote { message, .. } => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ClientError {}

fn io_err(e: io::Error) -> ClientError {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => ClientError::Timeout,
        _ => ClientError::Io(e),
    }
}

/// Connects without blocking in the kernel. A full listener backlog refuses
/// with `EAGAIN`, so retry until `timeout`.
#[cfg(unix)]
pub(crate) fn connect_nonblocking(
    path: &std::path::Path,
    timeout: Duration,
) -> io::Result<std::os::unix::net::UnixStream> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let name = path.as_os_str().as_bytes();
    // SAFETY: zero is a valid initial value for a Unix socket address.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if name.contains(&0) || name.len() >= addr.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid control socket path",
        ));
    }
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, src) in addr.sun_path.iter_mut().zip(name) {
        *dst = *src as libc::c_char;
    }
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len() + 1;
    #[cfg(target_os = "macos")]
    {
        addr.sun_len = len as u8;
    }
    // SAFETY: socket returns an owned file descriptor or an error.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a newly created, uniquely owned Unix stream socket.
    let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(fd) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // SAFETY: fcntl receives a valid descriptor.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        stream.set_nonblocking(true)?;
    }
    let deadline = std::time::Instant::now() + timeout;
    loop {
        // SAFETY: addr is initialized and len covers its pathname and terminator.
        let result = unsafe {
            libc::connect(
                stream.as_raw_fd(),
                (&addr as *const libc::sockaddr_un).cast(),
                len as libc::socklen_t,
            )
        };
        if result == 0 {
            return Ok(stream);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock {
            return Err(error);
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the control socket's backlog stayed full",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub struct Client {
    reader: LineReader<Stream>,
    writer: Stream,
    events: VecDeque<Event>,
    offered: Option<Vec<Verb>>,
    default_timeout: Duration,
    poisoned: bool,
}

impl Client {
    pub fn connect_endpoint(
        port: u16,
        path: Option<&std::path::Path>,
        timeout: Duration,
    ) -> Result<Client, ClientError> {
        if let Some(path) = path {
            #[cfg(unix)]
            return Self::connect_unix(path, timeout);
            #[cfg(not(unix))]
            return Err(ClientError::Io(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unix sockets are not supported",
            )));
        }
        Self::connect(port, timeout)
    }

    pub fn connect(port: u16, timeout: Duration) -> Result<Client, ClientError> {
        Self::connect_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)), timeout)
    }

    pub fn connect_addr(addr: SocketAddr, timeout: Duration) -> Result<Client, ClientError> {
        let s = TcpStream::connect_timeout(&addr, timeout).map_err(io_err)?;
        // Cloned right after connect_timeout, a Windows socket can refuse shutdown as
        // "not connected" for good. Asking for the peer first prevents it.
        #[cfg(windows)]
        s.peer_addr().map_err(io_err)?;
        let _ = s.set_nodelay(true);
        Self::from_stream(Stream::Tcp(s), timeout)
    }

    #[cfg(unix)]
    pub fn connect_unix(path: &std::path::Path, timeout: Duration) -> Result<Client, ClientError> {
        let stream = connect_nonblocking(path, timeout).map_err(io_err)?;
        stream.set_nonblocking(false).map_err(ClientError::Io)?;
        Self::from_stream(Stream::Unix(stream), timeout)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn connect_unix_peer(
        path: &std::path::Path,
        pid: u32,
        timeout: Duration,
    ) -> Result<Client, ClientError> {
        use std::os::fd::AsRawFd;
        let stream = connect_nonblocking(path, timeout).map_err(ClientError::Io)?;
        stream.set_nonblocking(false).map_err(ClientError::Io)?;
        let mut peer = std::mem::MaybeUninit::<libc::ucred>::uninit();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: peer and len point to writable storage of the specified size.
        let result = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                peer.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if result != 0 {
            return Err(ClientError::Io(io::Error::last_os_error()));
        }
        if len as usize != std::mem::size_of::<libc::ucred>() {
            return Err(ClientError::Protocol(
                "invalid private runner credentials".into(),
            ));
        }
        // SAFETY: getsockopt succeeded and returned the complete credentials.
        let peer = unsafe { peer.assume_init() };
        if pid == 0 || u32::try_from(peer.pid).ok() != Some(pid) {
            return Err(ClientError::Protocol(
                "private control socket belongs to another process".into(),
            ));
        }
        Self::from_stream(Stream::Unix(stream), timeout)
    }

    fn from_stream(s: Stream, timeout: Duration) -> Result<Client, ClientError> {
        s.set_write_timeout(Some(timeout))
            .map_err(ClientError::Io)?;
        let writer = s.try_clone().map_err(ClientError::Io)?;
        Ok(Client {
            reader: LineReader::new(s),
            writer,
            events: VecDeque::new(),
            offered: None,
            default_timeout: timeout,
            poisoned: false,
        })
    }

    /// Ask what the server offers; later calls to other verbs are refused
    /// locally if it did not list them.
    pub fn ping(&mut self) -> Result<PingData, ClientError> {
        let v = self.call_data(&Request::Ping {})?;
        let data: PingData = serde_json::from_value(v)
            .map_err(|e| ClientError::Protocol(format!("bad ping: {e}")))?;
        self.offered = Some(
            data.verbs
                .iter()
                .filter_map(|n| Verb::from_name(n))
                .collect(),
        );
        Ok(data)
    }

    pub fn offers(&self, verb: Verb) -> bool {
        self.offered.as_ref().is_none_or(|o| o.contains(&verb))
    }

    /// Wait up to `timeout` for the next pushed event. `Ok(None)` is a
    /// timeout; the connection stays usable. Meant for a connection kept
    /// only to watch events, not one that also makes calls.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, ClientError> {
        if let Some(ev) = self.events.pop_front() {
            return Ok(Some(ev));
        }
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        // On the stream that is read: Windows keeps a cloned socket's timeouts apart.
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        loop {
            let line = match self.reader.read_line() {
                Ok(Some(l)) => l,
                Ok(None) => {
                    self.poisoned = true;
                    return Err(ClientError::Closed);
                }
                Err(FrameError::Io(e)) => match io_err(e) {
                    ClientError::Timeout => return Ok(None),
                    other => return Err(other),
                },
                Err(e) => return Err(ClientError::Frame(e)),
            };
            if let Ok(ev) = serde_json::from_slice::<Event>(&line) {
                if ev != Event::Unknown {
                    return Ok(Some(ev));
                }
            }
        }
    }

    /// Events pushed since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }

    pub fn call(&mut self, req: &Request) -> Result<Reply, ClientError> {
        self.call_timeout(req, self.default_timeout)
    }

    /// For verbs that legitimately take long, like `wait-serial` and `stop`.
    pub fn call_timeout(&mut self, req: &Request, timeout: Duration) -> Result<Reply, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        if !self.offers(req.verb()) {
            return Err(ClientError::NotOffered(req.verb()));
        }
        let r = self.exchange(req, timeout);
        if matches!(
            r,
            Err(ClientError::Timeout | ClientError::Io(_) | ClientError::Closed)
        ) {
            self.poisoned = true;
        }
        r
    }

    fn exchange(&mut self, req: &Request, timeout: Duration) -> Result<Reply, ClientError> {
        write_line(&mut self.writer, &req.to_line()).map_err(io_err)?;
        // On the stream that is read: Windows keeps a cloned socket's timeouts apart.
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        loop {
            let line = match self.reader.read_line() {
                Ok(Some(l)) => l,
                Ok(None) => return Err(ClientError::Closed),
                Err(FrameError::Io(e)) => return Err(io_err(e)),
                Err(e) => return Err(ClientError::Frame(e)),
            };
            let v: Value = serde_json::from_slice(&line)
                .map_err(|e| ClientError::Protocol(format!("reply is not JSON: {e}")))?;
            if v.get("event").is_some() {
                // An event this client does not know is not an error.
                if let Ok(ev) = serde_json::from_value::<Event>(v) {
                    if ev != Event::Unknown {
                        self.events.push_back(ev);
                    }
                }
                continue;
            }
            return serde_json::from_value(v)
                .map_err(|e| ClientError::Protocol(format!("bad reply: {e}")));
        }
    }

    /// The reply's data, or the server's error as [`ClientError::Remote`].
    pub fn call_data(&mut self, req: &Request) -> Result<Value, ClientError> {
        self.call_data_timeout(req, self.default_timeout)
    }

    pub fn call_data_timeout(
        &mut self,
        req: &Request,
        timeout: Duration,
    ) -> Result<Value, ClientError> {
        let r = self.call_timeout(req, timeout)?;
        into_data(r)
    }

    /// Send a `console` request. On success the connection is raw bytes from
    /// here on and the reply's data comes back with the stream.
    pub fn console(
        mut self,
        line: &str,
        lease: bool,
        from: Option<u64>,
    ) -> Result<(Value, RawStream), ClientError> {
        let req = Request::Console {
            line: line.to_owned(),
            lease,
            from,
        };
        let data = self.call_data(&req)?;
        let (stream, pending) = self.reader.into_parts();
        // The timeout set for the reply must not apply to the byte stream.
        stream.set_read_timeout(None).map_err(ClientError::Io)?;
        Ok((data, RawStream::new(stream, pending)))
    }
}

fn into_data(r: Reply) -> Result<Value, ClientError> {
    if r.ok {
        Ok(r.data.unwrap_or(Value::Null))
    } else {
        Err(ClientError::Remote {
            kind: r.kind.unwrap_or(ErrorKind::Other),
            message: r.error.unwrap_or_else(|| "request failed".into()),
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::{Shutdown, TcpListener};

    /// About 1 connection in 300 went wrong, so this makes thousands.
    #[test]
    fn a_new_connection_can_always_be_shut_down_through_a_clone() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0]);
            }
        });
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..250 {
                        let client = Client::connect(port, Duration::from_secs(10)).unwrap();
                        let clone = client.reader.get_ref().try_clone().unwrap();
                        clone.shutdown(Shutdown::Both).unwrap();
                    }
                });
            }
        });
    }
}
