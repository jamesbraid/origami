use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::{json, Value};

use crate::frame::RawStream;
use crate::http::{
    encode_component, write_chunk, write_request, write_request_head, HttpError, HttpReader,
    HttpResponse,
};
use crate::message::{ConsoleData, ErrorKind, Event, PingData, Reply, Request, Verb};
use crate::Stream;

#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    /// No reply in time. The connection is unusable afterwards, because the
    /// late reply would be taken for the next call's.
    Timeout,
    Closed,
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

fn http_err(e: HttpError) -> ClientError {
    match e {
        HttpError::Io(e) => io_err(e),
        other => ClientError::Protocol(other.to_string()),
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
    reader: HttpReader<Stream>,
    writer: Stream,
    offered: Option<Vec<Verb>>,
    default_timeout: Duration,
    poisoned: bool,
    sse_active: bool,
    sse_buf: String,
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
        let stream = connect_nonblocking(path, timeout).map_err(io_err)?;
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
            reader: HttpReader::new(s),
            writer,
            offered: None,
            default_timeout: timeout,
            poisoned: false,
            sse_active: false,
            sse_buf: String::new(),
        })
    }

    /// Allow replies `timeout`, where it differs from what connecting is allowed.
    pub fn set_reply_timeout(&mut self, timeout: Duration) {
        self.default_timeout = timeout;
    }

    /// Fetch the server's OpenAPI 3.1 schema (`GET /openapi.json`).
    pub fn openapi(&mut self) -> Result<Value, ClientError> {
        let resp = self.http_call("GET", "/openapi.json", &[], &[], self.default_timeout)?;
        if resp.status != 200 {
            return Err(parse_reply(&resp.body)
                .and_then(|r| into_data(r).map(|_| Value::Null))
                .err()
                .unwrap_or_else(|| ClientError::Protocol(format!("HTTP {}", resp.status))));
        }
        serde_json::from_slice(&resp.body)
            .map_err(|e| ClientError::Protocol(format!("bad openapi.json: {e}")))
    }

    /// Stream classic libpcap packets (`GET /v1/net/pcap`) into `out`.
    pub fn stream_pcap(&mut self, mut out: impl io::Write) -> Result<(), ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        write_request(
            &mut self.writer,
            "GET",
            "/v1/net/pcap",
            &[("Accept", "application/vnd.tcpdump.pcap")],
            &[],
        )
        .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response_head()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        if resp.status != 200 {
            let body = if resp.is_chunked() {
                let mut buf = Vec::new();
                while let Some(c) = self.reader.read_chunk().map_err(http_err)? {
                    buf.extend_from_slice(&c);
                }
                buf
            } else {
                resp.body
            };
            self.poisoned = true;
            if let Ok(reply) = parse_reply(&body) {
                return Err(into_data(reply).err().unwrap_or_else(|| {
                    ClientError::Protocol(format!("pcap stream returned HTTP {}", resp.status))
                }));
            }
            return Err(ClientError::Protocol(format!(
                "pcap stream returned HTTP {}",
                resp.status
            )));
        }
        // Clear read timeout so an idle switch waits for the next frame.
        self.reader
            .get_ref()
            .set_read_timeout(None)
            .map_err(ClientError::Io)?;
        if resp.is_chunked() {
            while let Some(chunk) = self.reader.read_chunk().map_err(http_err)? {
                out.write_all(&chunk).map_err(ClientError::Io)?;
                out.flush().map_err(ClientError::Io)?;
            }
        } else if !resp.body.is_empty() {
            out.write_all(&resp.body).map_err(ClientError::Io)?;
            out.flush().map_err(ClientError::Io)?;
        }
        Ok(())
    }

    /// Upload a tar stream via chunked `POST /v1/drive/{name}/load` for server-side
    /// ISO9660 or SIMH `.tap` imaging.
    pub fn drive_load_stream(
        &mut self,
        drive: Option<&str>,
        format: Option<&str>,
        volume_id: Option<&str>,
        data: &mut impl Read,
    ) -> Result<serde_json::Value, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        let name = drive
            .map(encode_component)
            .unwrap_or_else(|| "default".into());
        let mut qs = Vec::new();
        if let Some(fmt) = format {
            qs.push(format!("format={}", encode_component(fmt)));
        }
        if let Some(vol) = volume_id {
            qs.push(format!("volume_id={}", encode_component(vol)));
        }
        let target = if qs.is_empty() {
            format!("/v1/drive/{name}/load")
        } else {
            format!("/v1/drive/{name}/load?{}", qs.join("&"))
        };
        write_request_head(
            &mut self.writer,
            "POST",
            &target,
            &[
                ("Content-Type", "application/x-tar"),
                ("Transfer-Encoding", "chunked"),
            ],
        )
        .map_err(io_err)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = match data.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.poisoned = true;
                    return Err(ClientError::Io(e));
                }
            };
            if let Err(e) = write_chunk(&mut self.writer, &buf[..n]) {
                self.poisoned = true;
                return Err(io_err(e));
            }
        }
        self.writer
            .write_all(b"0\r\n\r\n")
            .and_then(|_| self.writer.flush())
            .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_secs(60))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        let reply = parse_reply(&resp.body)?;
        into_data(reply)
    }

    /// Eject a tape drive and stream the extracted tar body to `f`.
    pub fn drive_eject_extract_with<T>(
        &mut self,
        drive: Option<&str>,
        f: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<T, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        let name = drive
            .map(encode_component)
            .unwrap_or_else(|| "default".into());
        let target = format!("/v1/drive/{name}/eject?extract=true");
        write_request(
            &mut self.writer,
            "POST",
            &target,
            &[("Accept", "application/x-tar")],
            &[],
        )
        .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_secs(60))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response_head()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        if resp.status != 200 {
            let body = self
                .reader
                .read_body_bytes(&resp.headers)
                .map_err(http_err)?;
            self.poisoned = resp.wants_close();
            if let Ok(reply) = parse_reply(&body) {
                return Err(into_data(reply).err().unwrap_or_else(|| {
                    ClientError::Protocol(format!("drive eject returned HTTP {}", resp.status))
                }));
            }
            return Err(ClientError::Protocol(format!(
                "drive eject returned HTTP {}",
                resp.status
            )));
        }
        let mut body_reader = self.reader.body_reader(&resp.headers).map_err(http_err)?;
        let result = f(&mut body_reader).map_err(ClientError::Io);
        self.poisoned = true;
        result
    }

    /// Eject a tape drive and write the extracted tar stream into `out`.
    pub fn drive_eject_extract(
        &mut self,
        drive: Option<&str>,
        mut out: impl Write,
    ) -> Result<u64, ClientError> {
        self.drive_eject_extract_with(drive, |r| io::copy(r, &mut out))
    }

    /// Capture display `head` as raw PNG bytes (`GET /v1/screen/shot`).
    pub fn screenshot_png(&mut self, head: u32) -> Result<Vec<u8>, ClientError> {
        self.screenshot_png_opts(head, None, None)
    }

    /// Capture display `head` with optional crop (`x,y,w,h`) and max width (`GET /v1/screen/shot`).
    pub fn screenshot_png_opts(
        &mut self,
        head: u32,
        crop: Option<&str>,
        max_width: Option<u32>,
    ) -> Result<Vec<u8>, ClientError> {
        let mut qs = vec![format!("head={head}")];
        if let Some(c) = crop {
            qs.push(format!("crop={}", encode_component(c)));
        }
        if let Some(w) = max_width {
            qs.push(format!("max_width={w}"));
        }
        let target = format!("/v1/screen/shot?{}", qs.join("&"));
        let resp = self.http_call("GET", &target, &[], &[], self.default_timeout)?;
        if resp.status != 200 {
            let reply = parse_reply(&resp.body)?;
            return Err(into_data(reply).err().unwrap_or_else(|| {
                ClientError::Protocol(format!("HTTP {} on screenshot", resp.status))
            }));
        }
        Ok(resp.body)
    }

    /// Read RGB pixel and frame hash (`GET /v1/screen/pixel`).
    pub fn screen_pixel(&mut self, head: u32, x: u32, y: u32) -> Result<Value, ClientError> {
        let target = format!("/v1/screen/pixel?head={head}&x={x}&y={y}");
        let resp = self.http_call("GET", &target, &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Wait for frame stability or golden PNG match (`POST /v1/screen/wait`).
    pub fn screen_wait(&mut self, body: &Value, timeout: Duration) -> Result<Value, ClientError> {
        let raw = serde_json::to_vec(body).expect("screen wait body serializes");
        let resp = self.http_call(
            "POST",
            "/v1/screen/wait",
            &[("Content-Type", "application/json")],
            &raw,
            timeout,
        )?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Run a batched HID sequence (`POST /v1/input`).
    pub fn input(&mut self, body: &Value, timeout: Duration) -> Result<Value, ClientError> {
        let raw = serde_json::to_vec(body).expect("input body serializes");
        let resp = self.http_call(
            "POST",
            "/v1/input",
            &[("Content-Type", "application/json")],
            &raw,
            timeout,
        )?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Fetch per-vCPU debug state and GDB stub port (`GET /v1/debug/status`).
    pub fn debug_status(&mut self) -> Result<Value, ClientError> {
        let resp = self.http_call("GET", "/v1/debug/status", &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Halt guest execution (`POST /v1/debug/pause`).
    pub fn debug_pause(&mut self) -> Result<Value, ClientError> {
        let resp = self.http_call("POST", "/v1/debug/pause", &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Resume guest execution (`POST /v1/debug/resume`).
    pub fn debug_resume(&mut self) -> Result<Value, ClientError> {
        let resp = self.http_call("POST", "/v1/debug/resume", &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Read structured register groups for `cpu` (`GET /v1/debug/regs`).
    pub fn debug_regs(&mut self, cpu: u32) -> Result<Value, ClientError> {
        let target = format!("/v1/debug/regs?cpu={cpu}");
        let resp = self.http_call("GET", &target, &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Read raw virtual or physical guest memory (`GET /v1/debug/mem`).
    pub fn debug_mem(
        &mut self,
        cpu: u32,
        space: &str,
        addr: u64,
        len: usize,
    ) -> Result<Vec<u8>, ClientError> {
        let target = format!(
            "/v1/debug/mem?cpu={cpu}&space={}&addr=0x{addr:x}&len={len}",
            encode_component(space)
        );
        let resp = self.http_call(
            "GET",
            &target,
            &[("Accept", "application/octet-stream")],
            &[],
            self.default_timeout,
        )?;
        if resp.status != 200 {
            let reply = parse_reply(&resp.body)?;
            return Err(into_data(reply).err().unwrap_or_else(|| {
                ClientError::Protocol(format!("HTTP {} on debug mem", resp.status))
            }));
        }
        Ok(resp.body)
    }

    /// Translate a virtual address or dump TLB entries (`GET /v1/debug/translate`).
    pub fn debug_translate(&mut self, cpu: u32, addr: u64) -> Result<Value, ClientError> {
        let target = format!("/v1/debug/translate?cpu={cpu}&addr=0x{addr:x}");
        let resp = self.http_call("GET", &target, &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Read JIT translation health metrics (`GET /v1/debug/jit`).
    pub fn debug_jit(&mut self) -> Result<Value, ClientError> {
        let resp = self.http_call("GET", "/v1/debug/jit", &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Run a multi-sample hang/livelock probe (`POST /v1/debug/hang`).
    pub fn debug_hang(
        &mut self,
        samples: u32,
        interval_ms: u64,
        timeout: Duration,
    ) -> Result<Value, ClientError> {
        let raw = serde_json::to_vec(&json!({
            "samples": samples,
            "interval_ms": interval_ms,
        }))
        .expect("debug hang body serializes");
        let resp = self.http_call(
            "POST",
            "/v1/debug/hang",
            &[("Content-Type", "application/json")],
            &raw,
            timeout,
        )?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Execute a multiplexed raw QMP/HMP or monitor command (`POST /v1/debug/raw`).
    pub fn debug_raw(&mut self, command: &str, hmp: bool) -> Result<Value, ClientError> {
        let raw = serde_json::to_vec(&json!({
            "command": command,
            "hmp": hmp,
        }))
        .expect("debug raw body serializes");
        let resp = self.http_call(
            "POST",
            "/v1/debug/raw",
            &[("Content-Type", "application/json")],
            &raw,
            self.default_timeout,
        )?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Classify the active guest console prompt (`GET /v1/guest/state`).
    pub fn guest_state(&mut self, line: &str) -> Result<Value, ClientError> {
        let target = if line.is_empty() {
            "/v1/guest/state".to_owned()
        } else {
            format!("/v1/guest/state?line={}", encode_component(line))
        };
        let resp = self.http_call("GET", &target, &[], &[], self.default_timeout)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Drive guest boot transitions (`POST /v1/guest/boot`).
    pub fn guest_boot(&mut self, body: &Value, timeout: Duration) -> Result<Value, ClientError> {
        let raw = serde_json::to_vec(body).expect("guest boot body serializes");
        let resp = self.http_call(
            "POST",
            "/v1/guest/boot",
            &[("Content-Type", "application/json")],
            &raw,
            timeout,
        )?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Execute a command or script inside a normalized guest `/bin/sh` (`POST /v1/guest/exec`).
    pub fn guest_exec(&mut self, body: &Value, timeout: Duration) -> Result<Value, ClientError> {
        let raw = serde_json::to_vec(body).expect("guest exec body serializes");
        let resp = self.http_call(
            "POST",
            "/v1/guest/exec",
            &[("Content-Type", "application/json")],
            &raw,
            timeout,
        )?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Push raw file bytes via chunked `PUT /v1/guest/files`.
    #[allow(clippy::too_many_arguments)]
    pub fn guest_put_file(
        &mut self,
        path: &str,
        via: &str,
        line: &str,
        take_lease: bool,
        user: Option<&str>,
        password: Option<&str>,
        data: &mut impl Read,
    ) -> Result<Value, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        let target = guest_files_target(path, via, line, take_lease, user, password);
        write_request_head(
            &mut self.writer,
            "PUT",
            &target,
            &[
                ("Content-Type", "application/octet-stream"),
                ("Transfer-Encoding", "chunked"),
            ],
        )
        .map_err(io_err)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = match data.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.poisoned = true;
                    return Err(ClientError::Io(e));
                }
            };
            if let Err(e) = write_chunk(&mut self.writer, &buf[..n]) {
                self.poisoned = true;
                return Err(io_err(e));
            }
        }
        self.writer
            .write_all(b"0\r\n\r\n")
            .and_then(|_| self.writer.flush())
            .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_secs(60))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        into_data(parse_reply(&resp.body)?)
    }

    /// Pull raw file bytes via `GET /v1/guest/files`, returning `(bytes, transport, cksum)`.
    #[allow(clippy::too_many_arguments)]
    pub fn guest_get_file(
        &mut self,
        path: &str,
        via: &str,
        line: &str,
        take_lease: bool,
        user: Option<&str>,
        password: Option<&str>,
        mut out: impl Write,
    ) -> Result<(u64, String, Option<u32>), ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        let target = guest_files_target(path, via, line, take_lease, user, password);
        write_request(
            &mut self.writer,
            "GET",
            &target,
            &[("Accept", "application/octet-stream")],
            &[],
        )
        .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_secs(60))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response_head()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        if resp.status != 200 {
            let body = self
                .reader
                .read_body_bytes(&resp.headers)
                .map_err(http_err)?;
            self.poisoned = resp.wants_close();
            if let Ok(reply) = parse_reply(&body) {
                return Err(into_data(reply).err().unwrap_or_else(|| {
                    ClientError::Protocol(format!("guest get returned HTTP {}", resp.status))
                }));
            }
            return Err(ClientError::Protocol(format!(
                "guest get returned HTTP {}",
                resp.status
            )));
        }
        let transport = resp
            .header("x-origami-transport")
            .unwrap_or("unknown")
            .to_owned();
        let cksum = resp
            .header("x-origami-cksum")
            .and_then(|v| v.parse::<u32>().ok());
        let mut body_reader = self.reader.body_reader(&resp.headers).map_err(http_err)?;
        let copied = io::copy(&mut body_reader, &mut out).map_err(ClientError::Io)?;
        self.poisoned = true;
        Ok((copied, transport, cksum))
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

    /// Open the chunked SSE stream (`GET /v1/events`) on this connection.
    pub fn subscribe_events(&mut self) -> Result<(), ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        write_request(
            &mut self.writer,
            "GET",
            "/v1/events",
            &[("Accept", "text/event-stream")],
            &[],
        )
        .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response_head()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        if resp.status != 200 {
            self.poisoned = true;
            return Err(ClientError::Protocol(format!(
                "events stream returned HTTP {}",
                resp.status
            )));
        }
        self.sse_active = true;
        self.sse_buf.clear();
        Ok(())
    }

    /// Open a chunked SSE log tail stream (`GET /v1/logs?...&follow=true`).
    pub fn subscribe_logs(
        &mut self,
        stream: &str,
        since: Option<u64>,
        lines: Option<usize>,
    ) -> Result<(), ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        let mut qs = vec![
            format!("stream={}", encode_component(stream)),
            "follow=true".to_owned(),
        ];
        if let Some(s) = since {
            qs.push(format!("since={s}"));
        }
        if let Some(n) = lines {
            qs.push(format!("lines={n}"));
        }
        let target = format!("/v1/logs?{}", qs.join("&"));
        write_request(
            &mut self.writer,
            "GET",
            &target,
            &[("Accept", "text/event-stream")],
            &[],
        )
        .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response_head()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        if resp.status != 200 {
            self.poisoned = true;
            return Err(ClientError::Protocol(format!(
                "logs stream returned HTTP {}",
                resp.status
            )));
        }
        self.sse_active = true;
        self.sse_buf.clear();
        Ok(())
    }

    /// Wait up to `timeout` for the next raw SSE JSON payload (`event: log`).
    pub fn next_sse_json(&mut self, timeout: Duration) -> Result<Option<Value>, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        if !self.sse_active {
            return Err(ClientError::Protocol("SSE stream is not active".into()));
        }
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        loop {
            if let Some(data) = pop_sse_data(&mut self.sse_buf) {
                if let Ok(v) = serde_json::from_str::<Value>(&data) {
                    return Ok(Some(v));
                }
                continue;
            }
            match self.reader.read_chunk() {
                Ok(Some(chunk)) => {
                    self.sse_buf.push_str(&String::from_utf8_lossy(&chunk));
                }
                Ok(None) => {
                    self.poisoned = true;
                    return Err(ClientError::Closed);
                }
                Err(HttpError::Io(e)) => match io_err(e) {
                    ClientError::Timeout => return Ok(None),
                    other => {
                        self.poisoned = true;
                        return Err(other);
                    }
                },
                Err(e) => {
                    self.poisoned = true;
                    return Err(http_err(e));
                }
            }
        }
    }

    /// Wait up to `timeout` for the next SSE event. `Ok(None)` is a timeout;
    /// the connection stays usable.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        if !self.sse_active {
            self.subscribe_events()?;
        }
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        loop {
            if let Some(ev) = pop_sse_event(&mut self.sse_buf) {
                if ev != Event::Unknown {
                    return Ok(Some(ev));
                }
                continue;
            }
            match self.reader.read_chunk() {
                Ok(Some(chunk)) => {
                    self.sse_buf.push_str(&String::from_utf8_lossy(&chunk));
                }
                Ok(None) => {
                    self.poisoned = true;
                    return Err(ClientError::Closed);
                }
                Err(HttpError::Io(e)) => match io_err(e) {
                    ClientError::Timeout => return Ok(None),
                    other => {
                        self.poisoned = true;
                        return Err(other);
                    }
                },
                Err(e) => {
                    self.poisoned = true;
                    return Err(http_err(e));
                }
            }
        }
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

    fn http_call(
        &mut self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        timeout: Duration,
    ) -> Result<HttpResponse, ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        let res = (|| {
            write_request(&mut self.writer, method, target, headers, body).map_err(io_err)?;
            self.reader
                .get_ref()
                .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
                .map_err(ClientError::Io)?;
            self.reader
                .read_response()
                .map_err(http_err)?
                .ok_or(ClientError::Closed)
        })();
        if matches!(
            res,
            Err(ClientError::Timeout | ClientError::Io(_) | ClientError::Closed)
        ) {
            self.poisoned = true;
        }
        res
    }

    fn exchange(&mut self, req: &Request, timeout: Duration) -> Result<Reply, ClientError> {
        let (method, target, body) = encode_request(req);
        let headers: &[(&str, &str)] = if body.is_empty() {
            &[]
        } else {
            &[("Content-Type", "application/json")]
        };
        let resp = self.http_call(method, &target, headers, &body, timeout)?;
        parse_reply(&resp.body)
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

    /// Upgrade to an interactive RFC 6455 WebSocket console stream
    /// (`GET /v1/serial/{line}/ws?lease=...&from=...`).
    pub fn console(
        mut self,
        line: &str,
        lease: bool,
        from: Option<u64>,
    ) -> Result<(Value, RawStream), ClientError> {
        if self.poisoned {
            return Err(ClientError::Closed);
        }
        if !self.offers(Verb::Console) {
            return Err(ClientError::NotOffered(Verb::Console));
        }
        let seg = if line.is_empty() {
            "console".to_owned()
        } else {
            encode_component(line)
        };
        let mut target = format!("/v1/serial/{seg}/ws?lease={lease}");
        if let Some(off) = from {
            target.push_str(&format!("&from={off}"));
        }
        let key = tungstenite::handshake::client::generate_key();
        let expected = tungstenite::handshake::derive_accept_key(key.as_bytes());
        write_request(
            &mut self.writer,
            "GET",
            &target,
            &[
                ("Upgrade", "websocket"),
                ("Connection", "Upgrade"),
                ("Sec-WebSocket-Key", &key),
                ("Sec-WebSocket-Version", "13"),
            ],
            &[],
        )
        .map_err(io_err)?;
        self.reader
            .get_ref()
            .set_read_timeout(Some(self.default_timeout.max(Duration::from_millis(1))))
            .map_err(ClientError::Io)?;
        let resp = self
            .reader
            .read_response_head()
            .map_err(http_err)?
            .ok_or(ClientError::Closed)?;
        if resp.status != 101 {
            // Read the error reply body if the server refused before upgrading.
            let body = if let Some(len) = resp
                .header("content-length")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|&n| n > 0)
            {
                let mut tmp = vec![0u8; len.min(64 * 1024)];
                let (mut s, pending) = self.reader.into_parts();
                let take = pending.len().min(tmp.len());
                tmp[..take].copy_from_slice(&pending[..take]);
                let mut got = take;
                while got < tmp.len() {
                    match io::Read::read(&mut s, &mut tmp[got..]) {
                        Ok(0) => break,
                        Ok(n) => got += n,
                        Err(_) => break,
                    }
                }
                tmp.truncate(got);
                tmp
            } else {
                Vec::new()
            };
            if let Ok(reply) = parse_reply(&body) {
                into_data(reply)?;
            }
            return Err(ClientError::Protocol(format!(
                "WebSocket upgrade failed with HTTP {}",
                resp.status
            )));
        }
        let accept = resp.header("sec-websocket-accept").unwrap_or("");
        if accept != expected {
            return Err(ClientError::Protocol(
                "invalid Sec-WebSocket-Accept header".into(),
            ));
        }
        let header_u64 = |name: &str| {
            resp.header(name)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let data = ConsoleData {
            start: header_u64("x-origami-start"),
            live_from: header_u64("x-origami-live-from"),
            leased: resp
                .header("x-origami-leased")
                .is_some_and(|v| v == "true" || v == "1"),
            conn: header_u64("x-origami-conn"),
        };
        let (stream, pending) = self.reader.into_parts();
        stream.set_read_timeout(None).map_err(ClientError::Io)?;
        let ws = RawStream::new_ws(stream, pending, true).map_err(ClientError::Io)?;
        Ok((serde_json::to_value(data).unwrap(), ws))
    }
}

fn line_segment(line: &str) -> String {
    if line.is_empty() {
        "console".into()
    } else {
        encode_component(line)
    }
}

fn guest_files_target(
    path: &str,
    via: &str,
    line: &str,
    take_lease: bool,
    user: Option<&str>,
    password: Option<&str>,
) -> String {
    let mut qs = vec![
        format!("path={}", encode_component(path)),
        format!("via={}", encode_component(via)),
    ];
    if !line.is_empty() {
        qs.push(format!("line={}", encode_component(line)));
    }
    if take_lease {
        qs.push("take_lease=true".into());
    }
    if let Some(u) = user {
        qs.push(format!("user={}", encode_component(u)));
    }
    if let Some(p) = password {
        qs.push(format!("password={}", encode_component(p)));
    }
    format!("/v1/guest/files?{}", qs.join("&"))
}

fn encode_request(req: &Request) -> (&'static str, String, Vec<u8>) {
    match req {
        Request::Ping {} => ("GET", "/v1/ping".into(), Vec::new()),
        Request::Status {} => ("GET", "/v1/status".into(), Vec::new()),
        Request::Quit {} => ("POST", "/v1/lifecycle/quit".into(), Vec::new()),
        Request::Stop { clean, timeout } => (
            "POST",
            "/v1/lifecycle/stop".into(),
            serde_json::to_vec(&json!({ "clean": clean, "timeout_sec": timeout })).unwrap(),
        ),
        Request::Reset {} => ("POST", "/v1/lifecycle/reset".into(), Vec::new()),
        Request::PowerButton {} => ("POST", "/v1/lifecycle/power-button".into(), Vec::new()),
        Request::Nmi {} => ("POST", "/v1/lifecycle/nmi".into(), Vec::new()),
        Request::Pause {} => ("POST", "/v1/lifecycle/pause".into(), Vec::new()),
        Request::Resume {} => ("POST", "/v1/lifecycle/resume".into(), Vec::new()),
        Request::Cont {} => ("POST", "/v1/lifecycle/cont".into(), Vec::new()),
        Request::SetAudioMuted { muted } => (
            "POST",
            "/v1/lifecycle/audio-mute".into(),
            serde_json::to_vec(&json!({ "muted": muted })).unwrap(),
        ),
        Request::SerialList {} => ("GET", "/v1/serial".into(), Vec::new()),
        Request::SerialRead { line, since, max } => {
            let mut qs = Vec::new();
            if let Some(s) = since {
                qs.push(format!("since={s}"));
            }
            if let Some(m) = max {
                qs.push(format!("max={m}"));
            }
            let seg = line_segment(line);
            let target = if qs.is_empty() {
                format!("/v1/serial/{seg}")
            } else {
                format!("/v1/serial/{seg}?{}", qs.join("&"))
            };
            ("GET", target, Vec::new())
        }
        Request::SerialSend { line, data } => (
            "POST",
            format!("/v1/serial/{}/send", line_segment(line)),
            serde_json::to_vec(&json!({ "data": data })).unwrap(),
        ),
        Request::WaitSerial {
            line,
            pattern,
            timeout_ms,
            since,
        } => (
            "POST",
            format!("/v1/serial/{}/wait", line_segment(line)),
            serde_json::to_vec(&json!({
                "pattern": pattern,
                "timeout_ms": timeout_ms,
                "since": since,
            }))
            .unwrap(),
        ),
        Request::PortList {} => ("GET", "/v1/port".into(), Vec::new()),
        Request::PortBind {
            name,
            socket,
            protocol,
        } => (
            "POST",
            format!("/v1/port/{}/bind", encode_component(name)),
            serde_json::to_vec(&json!({ "socket": socket, "protocol": protocol })).unwrap(),
        ),
        Request::PortUnbind { name } => (
            "POST",
            format!("/v1/port/{}/unbind", encode_component(name)),
            Vec::new(),
        ),
        Request::Logs {
            stream,
            since,
            lines,
        } => {
            let mut qs = vec![format!("stream={}", encode_component(stream))];
            if let Some(s) = since {
                qs.push(format!("since={s}"));
            }
            if let Some(n) = lines {
                qs.push(format!("lines={n}"));
            }
            ("GET", format!("/v1/logs?{}", qs.join("&")), Vec::new())
        }
        Request::Lease { line } => (
            "POST",
            format!("/v1/serial/{}/lease", line_segment(line)),
            Vec::new(),
        ),
        Request::Release { line } => (
            "POST",
            format!("/v1/serial/{}/release", line_segment(line)),
            Vec::new(),
        ),
        Request::BreakLease { line } => (
            "POST",
            format!("/v1/serial/{}/break-lease", line_segment(line)),
            Vec::new(),
        ),
        Request::CdromLoad { path, drive } => {
            let name = drive
                .as_deref()
                .map(encode_component)
                .unwrap_or_else(|| "default".into());
            (
                "POST",
                format!("/v1/drive/{name}/load"),
                serde_json::to_vec(&json!({ "path": path })).unwrap(),
            )
        }
        Request::CdromEject { drive } => {
            let name = drive
                .as_deref()
                .map(encode_component)
                .unwrap_or_else(|| "default".into());
            ("POST", format!("/v1/drive/{name}/eject"), Vec::new())
        }
        Request::Screenshot { head, path } => (
            "POST",
            "/v1/screen/shot".into(),
            serde_json::to_vec(&json!({ "head": head, "path": path })).unwrap(),
        ),
        Request::Console { line, lease, from } => {
            let mut target = format!("/v1/serial/{}/ws?lease={lease}", line_segment(line));
            if let Some(f) = from {
                target.push_str(&format!("&from={f}"));
            }
            ("GET", target, Vec::new())
        }
    }
}

fn pop_sse_data(buf: &mut String) -> Option<String> {
    loop {
        let sep = buf.find("\n\n")?;
        let block = buf[..sep].to_owned();
        buf.drain(..sep + 2);
        let mut data_lines = Vec::new();
        for line in block.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.trim_start());
            }
        }
        if !data_lines.is_empty() {
            return Some(data_lines.join("\n"));
        }
    }
}

fn pop_sse_event(buf: &mut String) -> Option<Event> {
    loop {
        let payload = pop_sse_data(buf)?;
        if let Ok(ev) = serde_json::from_str::<Event>(&payload) {
            return Some(ev);
        }
    }
}

fn parse_reply(body: &[u8]) -> Result<Reply, ClientError> {
    serde_json::from_slice(body).map_err(|e| ClientError::Protocol(format!("bad reply: {e}")))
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
