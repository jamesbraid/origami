use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use crate::frame::RawStream;
use crate::http::{
    decode_component, write_chunk, write_response, write_response_with_headers, write_sse_event,
    write_sse_head, HttpError, HttpReader, HttpRequest,
};
use crate::message::{ErrorKind, Event, Patterns, PingData, Reply, Request, Verb, PROTOCOL};
use crate::openapi;
use crate::Stream;

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const DRAIN: Duration = Duration::from_secs(2);
const SSE_KEEPALIVE: Duration = Duration::from_secs(15);
const SSE_QUEUE: usize = 256;

/// Factory producing a live classic libpcap byte stream for one HTTP subscriber.
pub type PcapSource = Arc<dyn Fn() -> Box<dyn io::Read + Send> + Send + Sync>;

/// Parameters for `POST /v1/guest/boot`.
#[derive(Clone, Debug, Deserialize)]
pub struct GuestBootParams {
    pub to: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub take_lease: bool,
}

/// Parameters for `POST /v1/guest/exec`.
#[derive(Clone, Debug, Deserialize)]
pub struct GuestExecParams {
    pub command: String,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub take_lease: bool,
}

/// Parameters for `PUT` and `GET /v1/guest/files`.
#[derive(Clone, Debug)]
pub struct GuestFileParams {
    pub path: String,
    pub via: String,
    pub line: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub take_lease: bool,
}

/// Streaming response body for `GET /v1/guest/files`.
pub struct GuestFileStream {
    pub reader: Box<dyn io::Read + Send>,
    pub len: Option<u64>,
    pub transport: String,
    pub crc: Option<u32>,
}

/// Parameters for `GET /v1/screen/shot`.
#[derive(Clone, Debug, Default)]
pub struct ScreenShotParams {
    pub head: u32,
    pub crop: Option<(u32, u32, u32, u32)>,
    pub max_width: Option<u32>,
}

/// Parameters for `GET /v1/screen/pixel`.
#[derive(Clone, Debug)]
pub struct ScreenPixelParams {
    pub head: u32,
    pub x: u32,
    pub y: u32,
}

/// Parameters for `POST /v1/screen/wait`.
#[derive(Clone, Debug, Deserialize)]
pub struct ScreenWaitParams {
    #[serde(default)]
    pub head: u32,
    #[serde(default = "default_quiet_ms")]
    pub quiet_ms: u64,
    #[serde(default = "default_wait_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub golden_png_base64: Option<String>,
    #[serde(default)]
    pub max_diff: Option<f64>,
}

fn default_quiet_ms() -> u64 {
    500
}

fn default_wait_timeout_ms() -> u64 {
    10_000
}

/// Parameters for `POST /v1/input`.
#[derive(Clone, Debug, Deserialize)]
pub struct InputRequest {
    #[serde(default)]
    pub head: u32,
    pub steps: Vec<serde_json::Value>,
}

/// Parameters for `GET /v1/debug/mem`.
#[derive(Clone, Debug)]
pub struct DebugMemParams {
    pub cpu: u32,
    pub space: String,
    pub addr: u64,
    pub len: usize,
    pub want_json: bool,
}

/// Parameters for `GET /v1/debug/translate`.
#[derive(Clone, Debug)]
pub struct DebugTranslateParams {
    pub cpu: u32,
    pub addr: u64,
}

/// Parameters for `POST /v1/debug/hang`.
#[derive(Clone, Debug, Deserialize)]
pub struct DebugHangParams {
    #[serde(default = "default_hang_samples")]
    pub samples: u32,
    #[serde(default = "default_hang_interval_ms")]
    pub interval_ms: u64,
}

impl Default for DebugHangParams {
    fn default() -> Self {
        Self {
            samples: default_hang_samples(),
            interval_ms: default_hang_interval_ms(),
        }
    }
}

fn default_hang_samples() -> u32 {
    3
}

fn default_hang_interval_ms() -> u64 {
    250
}

/// Parameters for `POST /v1/debug/raw`.
#[derive(Clone, Debug, Deserialize)]
pub struct DebugRawParams {
    pub command: String,
    #[serde(default)]
    pub hmp: bool,
}

/// What a handler decided for one request.
pub enum Outcome {
    Reply(Reply),
    /// Send the WebSocket upgrade response, then hand the stream to [`Handler::raw`].
    Raw(Reply),
}

pub trait Handler: Send + Sync + 'static {
    /// The engine name `ping` reports.
    fn engine(&self) -> String;

    /// The verbs this server offers. Others are refused before `handle`.
    fn verbs(&self) -> Vec<Verb> {
        Verb::ALL.to_vec()
    }

    /// `ping` is answered by the server and never reaches here.
    fn handle(&self, conn: &Conn, req: Request) -> Outcome;

    /// Capture display `head` as PNG bytes for `GET /v1/screen/shot`.
    fn screenshot_png(&self, _head: u32) -> Result<Vec<u8>, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "PNG screenshot streaming is not supported",
        ))
    }

    /// Capture display `head` with optional crop/resize for `GET /v1/screen/shot`.
    fn screenshot_png_opts(&self, params: ScreenShotParams) -> Result<Vec<u8>, Reply> {
        self.screenshot_png(params.head)
    }

    /// Sample one RGB pixel and frame hash for `GET /v1/screen/pixel`.
    fn screen_pixel(&self, _params: ScreenPixelParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "pixel sampling is not supported",
        ))
    }

    /// Wait for frame stability or golden PNG match for `POST /v1/screen/wait`.
    fn screen_wait(&self, _params: ScreenWaitParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "screen wait is not supported",
        ))
    }

    /// Run a batched HID sequence for `POST /v1/input`.
    fn input(&self, _req: InputRequest) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "display input injection is not supported",
        ))
    }

    /// Per-vCPU state, architecture, and GDB stub port for `GET /v1/debug/status`.
    fn debug_status(&self) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug status is not supported",
        ))
    }

    /// Halt guest execution for `POST /v1/debug/pause`.
    fn debug_pause(&self) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug pause is not supported",
        ))
    }

    /// Resume guest execution for `POST /v1/debug/resume`.
    fn debug_resume(&self) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug resume is not supported",
        ))
    }

    /// Read structured register groups for `GET /v1/debug/regs`.
    fn debug_regs(&self, _cpu: u32) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug regs is not supported",
        ))
    }

    /// Read virtual or physical guest memory for `GET /v1/debug/mem`.
    fn debug_mem(&self, _params: DebugMemParams) -> Result<Vec<u8>, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug mem is not supported",
        ))
    }

    /// Translate a virtual address or dump TLB entries for `GET /v1/debug/translate`.
    fn debug_translate(&self, _params: DebugTranslateParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug translate is not supported",
        ))
    }

    /// Read JIT translation health metrics for `GET /v1/debug/jit`.
    fn debug_jit(&self) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug jit is not supported",
        ))
    }

    /// Run a multi-sample hang/livelock probe for `POST /v1/debug/hang`.
    fn debug_hang(&self, _params: DebugHangParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug hang is not supported",
        ))
    }

    /// Execute a multiplexed raw QMP/HMP or monitor command for `POST /v1/debug/raw`.
    fn debug_raw(&self, _params: DebugRawParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "debug raw is not supported",
        ))
    }

    /// Read log lines/bytes for `GET /v1/logs` (both JSON and SSE follow).
    fn read_logs(
        &self,
        _stream: &str,
        _since: Option<u64>,
        _lines: Option<usize>,
    ) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "log reading is not supported",
        ))
    }

    /// Open a live classic libpcap byte stream for `GET /v1/net/pcap`.
    fn pcap_stream(&self) -> Result<Box<dyn io::Read + Send>, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "packet capture is not active on this runner",
        ))
    }

    /// Pack a streamed tar archive into ISO9660 or SIMH `.tap` media and load it.
    fn drive_load_stream(
        &self,
        _drive: Option<String>,
        _format: Option<&str>,
        _volume_id: Option<&str>,
        _reader: &mut dyn io::Read,
    ) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "streaming drive media load is not supported",
        ))
    }

    /// Eject a removable drive and return its extracted tar stream.
    fn drive_eject_extract(
        &self,
        _drive: Option<String>,
    ) -> Result<Box<dyn io::Read + Send>, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "tape extraction on eject is not supported",
        ))
    }

    /// Classify the active console prompt for `GET /v1/guest/state`.
    fn guest_state(&self, _line: &str) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "guest console inspection is not supported",
        ))
    }

    /// Drive guest boot transitions for `POST /v1/guest/boot`.
    fn guest_boot(&self, _params: GuestBootParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "guest boot automation is not supported",
        ))
    }

    /// Execute a command or script in a normalized guest shell for `POST /v1/guest/exec`.
    fn guest_exec(&self, _params: GuestExecParams) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "guest exec is not supported",
        ))
    }

    /// Push raw file bytes to the guest for `PUT /v1/guest/files`.
    fn guest_put_file(
        &self,
        _params: GuestFileParams,
        _reader: &mut dyn io::Read,
    ) -> Result<serde_json::Value, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "guest file push is not supported",
        ))
    }

    /// Pull raw file bytes from the guest for `GET /v1/guest/files`.
    fn guest_get_file(&self, _params: GuestFileParams) -> Result<GuestFileStream, Reply> {
        Err(Reply::err(
            ErrorKind::Unsupported,
            "guest file pull is not supported",
        ))
    }

    /// Runs on the connection's thread after an [`Outcome::Raw`] upgrade, with
    /// the stream wrapped in RFC 6455 WebSocket binary frames.
    fn raw(&self, conn: &Conn, stream: RawStream) {
        let _ = (conn, stream);
    }

    /// The connection is gone, whatever the reason. Called exactly once,
    /// after `raw` if there was one.
    fn closed(&self, conn: &Conn) {
        let _ = conn;
    }
}

/// Broadcasts events to all active `GET /v1/events` SSE subscribers.
#[derive(Clone)]
pub struct EventSender {
    subscribers: Arc<Mutex<Vec<mpsc::SyncSender<Event>>>>,
}

impl EventSender {
    /// Deliver `event` to every active SSE subscriber. Returns `Ok(true)` if
    /// at least one subscriber received it.
    pub fn send(&self, event: &Event) -> io::Result<bool> {
        let mut subs = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        let mut sent = false;
        subs.retain(|tx| match tx.try_send(event.clone()) {
            Ok(()) => {
                sent = true;
                true
            }
            Err(mpsc::TrySendError::Full(_)) => true,
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        });
        Ok(sent)
    }
}

pub struct Conn {
    pub id: u64,
    pub peer: Option<SocketAddr>,
    events: EventSender,
}

impl Conn {
    pub fn events(&self) -> EventSender {
        self.events.clone()
    }
}

/// Ids are unique across servers: one handler serves a TCP port and a Unix
/// socket, and keys console leases by connection id.
static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

struct Shared {
    handler: Arc<dyn Handler>,
    events: EventSender,
    stop: AtomicBool,
    live: Mutex<HashMap<u64, Stream>>,
    /// Unary requests currently being handled; shutdown lets them finish.
    busy: (Mutex<usize>, Condvar),
}

pub struct Server {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<thread::JoinHandle<()>>,
    #[cfg(unix)]
    unix_path: Option<(std::path::PathBuf, u64, u64, std::os::unix::net::UnixStream)>,
}

impl Server {
    pub fn bind(
        addr: impl std::net::ToSocketAddrs,
        handler: Arc<dyn Handler>,
    ) -> io::Result<Server> {
        let listener = TcpListener::bind(addr)?;
        let addr = listener.local_addr()?;
        let shared = new_shared(handler);
        let sh = shared.clone();
        let accept = thread::Builder::new()
            .name("control-accept".into())
            .spawn(move || accept_loop(listener, sh))?;
        Ok(Server {
            addr,
            shared,
            accept: Some(accept),
            #[cfg(unix)]
            unix_path: None,
        })
    }

    #[cfg(unix)]
    pub fn bind_unix(path: &std::path::Path, handler: Arc<dyn Handler>) -> io::Result<Server> {
        use std::os::unix::fs::MetadataExt;
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("socket has no directory"))?;
        let md = std::fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no preconditions.
        if !md.is_dir() || md.uid() != unsafe { libc::geteuid() } || md.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "socket directory must be private and owned by this user",
            ));
        }
        let listener = std::os::unix::net::UnixListener::bind(path)?;
        let socket = std::fs::symlink_metadata(path)?;
        let (wake, wake_rx) = std::os::unix::net::UnixStream::pair()?;
        let shared = new_shared(handler);
        let sh = shared.clone();
        let accept = thread::Builder::new()
            .name("control-accept".into())
            .spawn(move || {
                use std::os::fd::AsRawFd;
                let mut fds = [
                    libc::pollfd {
                        fd: listener.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_rx.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                loop {
                    // SAFETY: both descriptors and the poll array remain live here.
                    let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
                    if sh.stop.load(Ordering::Acquire) {
                        break;
                    }
                    if n < 0 {
                        if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if fds[0].revents & libc::POLLIN == 0 {
                        continue;
                    }
                    let Ok((stream, _)) = listener.accept() else {
                        continue;
                    };
                    let sh = sh.clone();
                    let _ = thread::Builder::new()
                        .name("control-conn".into())
                        .spawn(move || serve(Stream::Unix(stream), sh));
                }
            })?;
        Ok(Server {
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            shared,
            accept: Some(accept),
            unix_path: Some((path.to_path_buf(), socket.dev(), socket.ino(), wake)),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn events(&self) -> EventSender {
        self.shared.events.clone()
    }

    /// Stop accepting and close every connection, SSE and WebSocket included.
    pub fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        if let Some((_, _, _, wake)) = &mut self.unix_path {
            let _ = wake.write_all(&[1]);
        } else {
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
        }
        #[cfg(not(unix))]
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
        let (count, idle) = &self.shared.busy;
        let _ = idle.wait_timeout_while(count.lock().unwrap(), DRAIN, |n| *n > 0);
        self.shared
            .events
            .subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        for s in self.shared.live.lock().unwrap().values() {
            let _ = s.shutdown(Shutdown::Both);
        }
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
        #[cfg(unix)]
        if let Some((path, dev, ino, _)) = self.unix_path.take() {
            use std::os::unix::fs::MetadataExt;
            if std::fs::symlink_metadata(&path).is_ok_and(|m| m.dev() == dev && m.ino() == ino) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn new_shared(handler: Arc<dyn Handler>) -> Arc<Shared> {
    Arc::new(Shared {
        handler,
        events: EventSender {
            subscribers: Arc::default(),
        },
        stop: AtomicBool::new(false),
        live: Mutex::new(HashMap::new()),
        busy: (Mutex::new(0), Condvar::new()),
    })
}

fn accept_loop(listener: TcpListener, sh: Arc<Shared>) {
    for stream in listener.incoming() {
        if sh.stop.load(Ordering::Acquire) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let sh = sh.clone();
        let _ = thread::Builder::new()
            .name("control-conn".into())
            .spawn(move || serve(Stream::Tcp(stream), sh));
    }
}

fn serve(stream: Stream, sh: Arc<Shared>) {
    if let Stream::Tcp(s) = &stream {
        let _ = s.set_nodelay(true);
    }
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let peer = match &stream {
        Stream::Tcp(s) => match s.peer_addr() {
            Ok(peer) => Some(peer),
            Err(_) => return,
        },
        #[cfg(any(unix, windows))]
        Stream::Unix(_) => None,
    };
    let (Ok(mut out), Ok(live)) = (stream.try_clone(), stream.try_clone()) else {
        return;
    };
    let id = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    sh.live.lock().unwrap().insert(id, live);
    let conn = Conn {
        id,
        peer,
        events: sh.events.clone(),
    };
    run(&conn, stream, &mut out, &sh);
    sh.handler.closed(&conn);
    sh.live.lock().unwrap().remove(&id);
}

struct Busy<'a>(&'a (Mutex<usize>, Condvar));

impl<'a> Busy<'a> {
    fn enter(b: &'a (Mutex<usize>, Condvar)) -> Self {
        *b.0.lock().unwrap() += 1;
        Busy(b)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        *self.0 .0.lock().unwrap() -= 1;
        self.0 .1.notify_all();
    }
}

fn send_reply(out: &mut Stream, r: &Reply) -> io::Result<()> {
    let status = if r.ok {
        200
    } else {
        r.kind.unwrap_or(ErrorKind::Other).http_status()
    };
    let body = serde_json::to_vec(r).expect("reply serializes");
    write_response(out, status, "application/json", &body)
}

fn send_error(out: &mut Stream, kind: ErrorKind, msg: impl Into<String>) -> io::Result<()> {
    send_reply(out, &Reply::err(kind, msg))
}

#[derive(Deserialize)]
struct StopBody {
    #[serde(default)]
    clean: bool,
    #[serde(default, alias = "timeout")]
    timeout_sec: Option<u64>,
}

#[derive(Deserialize)]
struct AudioMuteBody {
    muted: bool,
}

#[derive(Deserialize)]
struct SerialSendBody {
    data: String,
}

#[derive(Deserialize)]
struct WaitSerialBody {
    pattern: Patterns,
    timeout_ms: u64,
    #[serde(default)]
    since: Option<u64>,
}

#[derive(Deserialize)]
struct DriveLoadBody {
    path: String,
}

#[derive(Deserialize)]
struct ScreenshotBody {
    #[serde(default)]
    head: u32,
    path: String,
}

#[derive(Deserialize)]
struct PortBindBody {
    socket: String,
    #[serde(default = "default_port_protocol")]
    protocol: String,
}

fn default_port_protocol() -> String {
    "raw".into()
}

fn norm_line(raw: &str) -> String {
    let decoded = decode_component(raw);
    if decoded == "console" {
        String::new()
    } else {
        decoded
    }
}

enum Route {
    OpenApi,
    Events,
    LogsSse {
        stream: String,
        since: Option<u64>,
        lines: Option<usize>,
    },
    ScreenshotPng(ScreenShotParams),
    ScreenPixel(ScreenPixelParams),
    ScreenWait(ScreenWaitParams),
    Input(InputRequest),
    DebugStatus,
    DebugPause,
    DebugResume,
    DebugRegs {
        cpu: u32,
    },
    DebugMem(DebugMemParams),
    DebugTranslate(DebugTranslateParams),
    DebugJit,
    DebugHang(DebugHangParams),
    DebugRaw(DebugRawParams),
    NetPcap,
    DriveEjectExtract {
        drive: Option<String>,
    },
    GuestState {
        line: String,
    },
    GuestBoot(GuestBootParams),
    GuestExec(GuestExecParams),
    GuestGetFile(GuestFileParams),
    ConsoleWs {
        line: String,
        lease: bool,
        from: Option<u64>,
        key: String,
    },
    Rpc(Request),
}

fn parse_body<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, Reply> {
    serde_json::from_slice(body)
        .map_err(|e| Reply::err(ErrorKind::BadRequest, format!("bad JSON body: {e}")))
}

fn parse_optional_body<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<Option<T>, Reply> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    parse_body(body).map(Some)
}

fn route(req: &HttpRequest) -> Result<Route, Reply> {
    let segs: Vec<&str> = req
        .path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    match (req.method.as_str(), segs.as_slice()) {
        ("GET", ["openapi.json"]) => Ok(Route::OpenApi),
        ("GET", ["v1", "ping"]) => Ok(Route::Rpc(Request::Ping {})),
        ("GET", ["v1", "status"]) => Ok(Route::Rpc(Request::Status {})),
        ("GET", ["v1", "events"]) => Ok(Route::Events),
        ("GET", ["v1", "logs"]) => {
            let stream = req.query_param("stream").unwrap_or_else(|| "runner".into());
            let since = req
                .query_param("since")
                .map(|v| {
                    v.parse::<u64>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid since offset"))
                })
                .transpose()?;
            let lines = req
                .query_param("lines")
                .map(|v| {
                    v.parse::<usize>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid lines count"))
                })
                .transpose()?;
            let follow = req
                .query_param("follow")
                .is_some_and(|v| v == "true" || v == "1");
            if follow {
                Ok(Route::LogsSse {
                    stream,
                    since,
                    lines,
                })
            } else {
                Ok(Route::Rpc(Request::Logs {
                    stream,
                    since,
                    lines,
                }))
            }
        }
        ("GET", ["v1", "port"]) => Ok(Route::Rpc(Request::PortList {})),
        ("POST", ["v1", "port", name, "bind"]) => {
            let body: PortBindBody = parse_body(&req.body)?;
            Ok(Route::Rpc(Request::PortBind {
                name: decode_component(name),
                socket: body.socket,
                protocol: body.protocol,
            }))
        }
        ("POST", ["v1", "port", name, "unbind"]) => Ok(Route::Rpc(Request::PortUnbind {
            name: decode_component(name),
        })),
        ("GET", ["v1", "serial"]) => Ok(Route::Rpc(Request::SerialList {})),
        ("POST", ["v1", "lifecycle", action]) => match *action {
            "stop" => {
                let body: Option<StopBody> = parse_optional_body(&req.body)?;
                let (clean, timeout) = body
                    .map(|b| (b.clean, b.timeout_sec))
                    .unwrap_or((false, None));
                Ok(Route::Rpc(Request::Stop { clean, timeout }))
            }
            "quit" => Ok(Route::Rpc(Request::Quit {})),
            "reset" => Ok(Route::Rpc(Request::Reset {})),
            "power-button" => Ok(Route::Rpc(Request::PowerButton {})),
            "nmi" => Ok(Route::Rpc(Request::Nmi {})),
            "pause" => Ok(Route::Rpc(Request::Pause {})),
            "resume" => Ok(Route::Rpc(Request::Resume {})),
            "cont" => Ok(Route::Rpc(Request::Cont {})),
            "audio-mute" => {
                let body: AudioMuteBody = parse_body(&req.body)?;
                Ok(Route::Rpc(Request::SetAudioMuted { muted: body.muted }))
            }
            other => Err(Reply::err(
                ErrorKind::UnknownVerb,
                format!("unknown lifecycle action {other:?}"),
            )),
        },
        ("GET", ["v1", "serial", line]) => {
            let since = req
                .query_param("since")
                .map(|v| {
                    v.parse::<u64>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid since offset"))
                })
                .transpose()?;
            let max = req
                .query_param("max")
                .map(|v| {
                    v.parse::<usize>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid max bytes"))
                })
                .transpose()?;
            Ok(Route::Rpc(Request::SerialRead {
                line: norm_line(line),
                since,
                max,
            }))
        }
        ("POST", ["v1", "serial", line, action]) => match *action {
            "send" => {
                let is_json = req
                    .header("content-type")
                    .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"));
                let data = if is_json {
                    let body: SerialSendBody = parse_body(&req.body)?;
                    body.data
                } else {
                    String::from_utf8_lossy(&req.body).into_owned()
                };
                Ok(Route::Rpc(Request::SerialSend {
                    line: norm_line(line),
                    data,
                }))
            }
            "wait" => {
                let body: WaitSerialBody = parse_body(&req.body)?;
                Ok(Route::Rpc(Request::WaitSerial {
                    line: norm_line(line),
                    pattern: body.pattern,
                    timeout_ms: body.timeout_ms,
                    since: body.since,
                }))
            }
            "lease" => Ok(Route::Rpc(Request::Lease {
                line: norm_line(line),
            })),
            "release" => Ok(Route::Rpc(Request::Release {
                line: norm_line(line),
            })),
            "break-lease" => Ok(Route::Rpc(Request::BreakLease {
                line: norm_line(line),
            })),
            other => Err(Reply::err(
                ErrorKind::UnknownVerb,
                format!("unknown serial action {other:?}"),
            )),
        },
        ("GET", ["v1", "serial", line, "ws"]) => {
            if !req.is_ws_upgrade() {
                return Err(Reply::err(
                    ErrorKind::BadRequest,
                    "expected WebSocket upgrade headers",
                ));
            }
            let key = req
                .header("sec-websocket-key")
                .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "missing Sec-WebSocket-Key"))?
                .to_owned();
            let lease = req
                .query_param("lease")
                .is_some_and(|v| v == "true" || v == "1");
            let from = req
                .query_param("from")
                .map(|v| {
                    v.parse::<u64>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid from offset"))
                })
                .transpose()?;
            Ok(Route::ConsoleWs {
                line: decode_component(line),
                lease,
                from,
                key,
            })
        }
        ("POST", ["v1", "drive", name, action]) => {
            let decoded = decode_component(name);
            let drive = (decoded != "default").then_some(decoded);
            match *action {
                "load" => {
                    let body: DriveLoadBody = parse_body(&req.body)?;
                    Ok(Route::Rpc(Request::CdromLoad {
                        path: body.path,
                        drive,
                    }))
                }
                "eject" => {
                    let extract = req
                        .query_param("extract")
                        .is_some_and(|v| v == "true" || v == "1");
                    if extract {
                        Ok(Route::DriveEjectExtract { drive })
                    } else {
                        Ok(Route::Rpc(Request::CdromEject { drive }))
                    }
                }
                other => Err(Reply::err(
                    ErrorKind::UnknownVerb,
                    format!("unknown drive action {other:?}"),
                )),
            }
        }
        ("GET", ["v1", "net", "pcap"]) => Ok(Route::NetPcap),
        ("GET", ["v1", "guest", "state"]) => {
            let line = req
                .query_param("line")
                .map(|l| norm_line(&l))
                .unwrap_or_default();
            Ok(Route::GuestState { line })
        }
        ("POST", ["v1", "guest", "boot"]) => {
            let mut params: GuestBootParams = parse_body(&req.body)?;
            params.line = norm_line(&params.line);
            Ok(Route::GuestBoot(params))
        }
        ("POST", ["v1", "guest", "exec"]) => {
            let mut params: GuestExecParams = parse_body(&req.body)?;
            params.line = norm_line(&params.line);
            Ok(Route::GuestExec(params))
        }
        ("GET", ["v1", "guest", "files"]) => Ok(Route::GuestGetFile(parse_guest_file_params(req)?)),
        ("GET", ["v1", "screen", "shot"]) => {
            let head = req
                .query_param("head")
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid head"))
                })
                .transpose()?
                .unwrap_or(0);
            let crop = req
                .query_param("crop")
                .map(|v| parse_crop(&v))
                .transpose()?;
            let max_width = req
                .query_param("max_width")
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid max_width"))
                })
                .transpose()?;
            Ok(Route::ScreenshotPng(ScreenShotParams {
                head,
                crop,
                max_width,
            }))
        }
        ("GET", ["v1", "screen", "pixel"]) => {
            let head = req
                .query_param("head")
                .map(|v| {
                    v.parse::<u32>()
                        .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid head"))
                })
                .transpose()?
                .unwrap_or(0);
            let x = req
                .query_param("x")
                .ok_or_else(|| {
                    Reply::err(ErrorKind::BadRequest, "missing required query param 'x'")
                })?
                .parse::<u32>()
                .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid x coordinate"))?;
            let y = req
                .query_param("y")
                .ok_or_else(|| {
                    Reply::err(ErrorKind::BadRequest, "missing required query param 'y'")
                })?
                .parse::<u32>()
                .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid y coordinate"))?;
            Ok(Route::ScreenPixel(ScreenPixelParams { head, x, y }))
        }
        ("POST", ["v1", "screen", "wait"]) => {
            let params: ScreenWaitParams = parse_body(&req.body)?;
            Ok(Route::ScreenWait(params))
        }
        ("POST", ["v1", "input"]) => {
            let input_req: InputRequest = parse_body(&req.body)?;
            Ok(Route::Input(input_req))
        }
        ("GET", ["v1", "debug", "status"]) => Ok(Route::DebugStatus),
        ("POST", ["v1", "debug", "pause"]) => Ok(Route::DebugPause),
        ("POST", ["v1", "debug", "resume"]) => Ok(Route::DebugResume),
        ("GET", ["v1", "debug", "regs"]) => {
            let cpu = parse_opt_u32_param(req, "cpu")?.unwrap_or(0);
            Ok(Route::DebugRegs { cpu })
        }
        ("GET", ["v1", "debug", "mem"]) => {
            let cpu = parse_opt_u32_param(req, "cpu")?.unwrap_or(0);
            let space = req.query_param("space").unwrap_or_else(|| "virtual".into());
            if !matches!(space.as_str(), "virtual" | "physical") {
                return Err(Reply::err(
                    ErrorKind::BadRequest,
                    "space must be 'virtual' or 'physical'",
                ));
            }
            let addr_raw = req.query_param("addr").ok_or_else(|| {
                Reply::err(ErrorKind::BadRequest, "missing required query param 'addr'")
            })?;
            let addr = parse_u64_radix(&addr_raw)
                .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "invalid addr"))?;
            let len = req
                .query_param("len")
                .map(|v| {
                    parse_u64_radix(&v)
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "invalid len"))
                })
                .transpose()?
                .unwrap_or(64);
            if len == 0 || len > 16 * 1024 * 1024 {
                return Err(Reply::err(
                    ErrorKind::BadRequest,
                    "len must be between 1 and 16777216 bytes",
                ));
            }
            let want_json = req
                .header("accept")
                .is_some_and(|a| a.to_ascii_lowercase().contains("application/json"));
            Ok(Route::DebugMem(DebugMemParams {
                cpu,
                space,
                addr,
                len,
                want_json,
            }))
        }
        ("GET", ["v1", "debug", "translate"]) => {
            let cpu = parse_opt_u32_param(req, "cpu")?.unwrap_or(0);
            let addr = req
                .query_param("addr")
                .map(|v| {
                    parse_u64_radix(&v)
                        .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "invalid addr"))
                })
                .transpose()?
                .unwrap_or(0);
            Ok(Route::DebugTranslate(DebugTranslateParams { cpu, addr }))
        }
        ("GET", ["v1", "debug", "jit"]) => Ok(Route::DebugJit),
        ("POST", ["v1", "debug", "hang"]) => {
            let params: DebugHangParams = parse_optional_body(&req.body)?.unwrap_or_default();
            Ok(Route::DebugHang(params))
        }
        ("POST", ["v1", "debug", "raw"]) => {
            let params: DebugRawParams = parse_body(&req.body)?;
            Ok(Route::DebugRaw(params))
        }
        ("POST", ["v1", "screen", "shot"]) => {
            let body: ScreenshotBody = parse_body(&req.body)?;
            Ok(Route::Rpc(Request::Screenshot {
                head: body.head,
                path: body.path,
            }))
        }
        _ => Err(Reply::err(
            ErrorKind::UnknownVerb,
            format!("no route for {} {}", req.method, req.path),
        )),
    }
}

fn serve_pcap(out: &mut Stream, sh: &Shared) {
    let mut reader = match sh.handler.pcap_stream() {
        Ok(r) => r,
        Err(reply) => {
            let _ = send_reply(out, &reply);
            return;
        }
    };
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.tcpdump.pcap\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
    if out.write_all(head).is_err() || out.flush().is_err() {
        return;
    }
    let mut buf = [0u8; 8192];
    loop {
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                let _ = out.write_all(b"0\r\n\r\n");
                let _ = out.flush();
                return;
            }
            Ok(n) => {
                if write_chunk(out, &buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

fn serve_drive_eject_extract(out: &mut Stream, sh: &Shared, drive: Option<String>) {
    let mut reader = match sh.handler.drive_eject_extract(drive) {
        Ok(r) => r,
        Err(reply) => {
            let _ = send_reply(out, &reply);
            return;
        }
    };
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: application/x-tar\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
    if out.write_all(head).is_err() || out.flush().is_err() {
        return;
    }
    let mut buf = [0u8; 64 * 1024];
    loop {
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                let _ = out.write_all(b"0\r\n\r\n");
                let _ = out.flush();
                return;
            }
            Ok(n) => {
                if write_chunk(out, &buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

fn serve_sse(out: &mut Stream, sh: &Shared) {
    // Before the head: a client that has it expects every later event.
    let (tx, rx) = mpsc::sync_channel(SSE_QUEUE);
    sh.events
        .subscribers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(tx);
    if write_sse_head(out).is_err() {
        return;
    }
    loop {
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        match rx.recv_timeout(SSE_KEEPALIVE) {
            Ok(ev) => {
                if write_sse_event(out, ev.event_name(), &ev.to_json()).is_err() {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if write_chunk(out, b": keepalive\n\n").is_err() {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn serve_logs_sse(
    out: &mut Stream,
    sh: &Shared,
    stream: &str,
    since: Option<u64>,
    lines: Option<usize>,
) {
    let initial = match sh.handler.read_logs(stream, since, lines) {
        Ok(v) => v,
        Err(reply) => {
            let _ = send_reply(out, &reply);
            return;
        }
    };
    if write_sse_head(out).is_err() {
        return;
    }
    let mut offset = initial["next_offset"].as_u64().unwrap_or(0);
    let has_content = initial["content"].as_str().is_some_and(|s| !s.is_empty());
    if has_content && write_sse_event(out, "log", &initial.to_string()).is_err() {
        return;
    }
    let mut last_send = std::time::Instant::now();
    loop {
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
        match sh.handler.read_logs(stream, Some(offset), None) {
            Ok(chunk) => {
                let next = chunk["next_offset"].as_u64().unwrap_or(offset);
                let content = chunk["content"].as_str().unwrap_or("");
                if !content.is_empty() || next < offset {
                    if !content.is_empty()
                        && write_sse_event(out, "log", &chunk.to_string()).is_err()
                    {
                        return;
                    }
                    offset = next;
                    last_send = std::time::Instant::now();
                } else if last_send.elapsed() >= SSE_KEEPALIVE {
                    if write_chunk(out, b": keepalive\n\n").is_err() {
                        return;
                    }
                    last_send = std::time::Instant::now();
                }
            }
            Err(_) => return,
        }
    }
}

fn send_ws_accept(out: &mut Stream, key: &str, data: Option<&serde_json::Value>) -> io::Result<()> {
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let mut head = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
    );
    if let Some(d) = data {
        if let Some(v) = d.get("start").and_then(|v| v.as_u64()) {
            head.push_str(&format!("X-Origami-Start: {v}\r\n"));
        }
        if let Some(v) = d.get("live_from").and_then(|v| v.as_u64()) {
            head.push_str(&format!("X-Origami-Live-From: {v}\r\n"));
        }
        if let Some(v) = d.get("leased").and_then(|v| v.as_bool()) {
            head.push_str(&format!("X-Origami-Leased: {v}\r\n"));
        }
        if let Some(v) = d.get("conn").and_then(|v| v.as_u64()) {
            head.push_str(&format!("X-Origami-Conn: {v}\r\n"));
        }
    }
    head.push_str("\r\n");
    out.write_all(head.as_bytes())?;
    out.flush()
}

fn parse_opt_u32_param(req: &HttpRequest, name: &str) -> Result<Option<u32>, Reply> {
    req.query_param(name)
        .map(|v| {
            v.parse::<u32>()
                .map_err(|_| Reply::err(ErrorKind::BadRequest, format!("invalid {name}")))
        })
        .transpose()
}

fn parse_u64_radix(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn parse_crop(raw: &str) -> Result<(u32, u32, u32, u32), Reply> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 4 {
        return Err(Reply::err(
            ErrorKind::BadRequest,
            "crop must be formatted as x,y,w,h",
        ));
    }
    let parse = |i: usize| {
        parts[i]
            .trim()
            .parse::<u32>()
            .map_err(|_| Reply::err(ErrorKind::BadRequest, "invalid crop value"))
    };
    let (x, y, w, h) = (parse(0)?, parse(1)?, parse(2)?, parse(3)?);
    if w == 0 || h == 0 {
        return Err(Reply::err(
            ErrorKind::BadRequest,
            "crop width and height must be positive",
        ));
    }
    Ok((x, y, w, h))
}

fn parse_guest_file_params(req: &HttpRequest) -> Result<GuestFileParams, Reply> {
    let path = req
        .query_param("path")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "missing required query param 'path'"))?;
    let via = req
        .query_param("via")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "auto".into());
    let line = req
        .query_param("line")
        .map(|l| norm_line(&l))
        .unwrap_or_default();
    let take_lease = req
        .query_param("take_lease")
        .is_some_and(|v| v == "true" || v == "1");
    Ok(GuestFileParams {
        path,
        via,
        line,
        user: req.query_param("user"),
        password: req.query_param("password"),
        take_lease,
    })
}

fn serve_guest_get(out: &mut Stream, sh: &Shared, params: GuestFileParams) {
    let mut file = match sh.handler.guest_get_file(params) {
        Ok(f) => f,
        Err(reply) => {
            let _ = send_reply(out, &reply);
            return;
        }
    };
    let mut head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-cache\r\nX-Origami-Transport: {}\r\n",
        file.transport
    );
    if let Some(crc) = file.crc {
        head.push_str(&format!("X-Origami-Cksum: {crc}\r\n"));
    }
    if let Some(len) = file.len {
        head.push_str(&format!("X-Origami-Bytes: {len}\r\n"));
    }
    head.push_str("Transfer-Encoding: chunked\r\n\r\n");
    if out.write_all(head.as_bytes()).is_err() || out.flush().is_err() {
        return;
    }
    let mut buf = [0u8; 64 * 1024];
    loop {
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        match file.reader.read(&mut buf) {
            Ok(0) => {
                let _ = out.write_all(b"0\r\n\r\n");
                let _ = out.flush();
                return;
            }
            Ok(n) => {
                if write_chunk(out, &buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

fn is_streaming_guest_put(req: &HttpRequest) -> bool {
    if req.method != "PUT" {
        return false;
    }
    let segs: Vec<&str> = req
        .path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    matches!(segs.as_slice(), ["v1", "guest", "files"])
}

fn is_streaming_drive_load(req: &HttpRequest) -> bool {
    if req.method != "POST" {
        return false;
    }
    let segs: Vec<&str> = req
        .path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if !matches!(segs.as_slice(), ["v1", "drive", _, "load"]) {
        return false;
    }
    req.header("content-type").is_some_and(|ct| {
        let lower = ct.to_ascii_lowercase();
        lower.contains("application/x-tar") || lower.contains("application/octet-stream")
    })
}

fn run(conn: &Conn, stream: Stream, out: &mut Stream, sh: &Shared) {
    let handler = &sh.handler;
    let offered = handler.verbs();
    let mut reader = HttpReader::new(stream);
    loop {
        let mut req = match reader.read_request_head() {
            Ok(Some(r)) => r,
            Ok(None) | Err(HttpError::Io(_)) => return,
            Err(HttpError::TooLarge) => {
                let _ = send_error(out, ErrorKind::TooLarge, "request exceeds size limit");
                return;
            }
            Err(HttpError::Malformed(msg)) => {
                let _ = send_error(out, ErrorKind::BadRequest, msg);
                return;
            }
        };
        let close_after = req.wants_close();
        if is_streaming_guest_put(&req) {
            let _busy = Busy::enter(&sh.busy);
            let params = match parse_guest_file_params(&req) {
                Ok(p) => p,
                Err(reply) => {
                    let _ = send_reply(out, &reply);
                    return;
                }
            };
            let mut body_reader = match reader.body_reader(&req.headers) {
                Ok(r) => r,
                Err(HttpError::Malformed(msg)) => {
                    let _ = send_error(out, ErrorKind::BadRequest, msg);
                    return;
                }
                Err(HttpError::TooLarge) => {
                    let _ = send_error(out, ErrorKind::TooLarge, "request exceeds size limit");
                    return;
                }
                Err(HttpError::Io(_)) => return,
            };
            match handler.guest_put_file(params, &mut body_reader) {
                Ok(data) => {
                    let _ = io::copy(&mut body_reader, &mut io::sink());
                    if send_reply(out, &Reply::data(data)).is_err() || close_after {
                        return;
                    }
                    continue;
                }
                Err(reply) => {
                    let _ = io::copy(&mut body_reader, &mut io::sink());
                    if send_reply(out, &reply).is_err() || close_after {
                        return;
                    }
                    continue;
                }
            }
        }
        if is_streaming_drive_load(&req) {
            let _busy = Busy::enter(&sh.busy);
            if !offered.contains(&Verb::CdromLoad) {
                let _ = send_error(out, ErrorKind::Unsupported, "cdrom-load is not offered");
                return;
            }
            let segs: Vec<&str> = req
                .path
                .trim_start_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            let decoded = decode_component(segs[2]);
            let drive = (decoded != "default").then_some(decoded);
            let format = req.query_param("format");
            let volume_id = req.query_param("volume_id");
            let mut body_reader = match reader.body_reader(&req.headers) {
                Ok(r) => r,
                Err(HttpError::Malformed(msg)) => {
                    let _ = send_error(out, ErrorKind::BadRequest, msg);
                    return;
                }
                Err(HttpError::TooLarge) => {
                    let _ = send_error(out, ErrorKind::TooLarge, "request exceeds size limit");
                    return;
                }
                Err(HttpError::Io(_)) => return,
            };
            match handler.drive_load_stream(
                drive,
                format.as_deref(),
                volume_id.as_deref(),
                &mut body_reader,
            ) {
                Ok(data) => {
                    let _ = io::copy(&mut body_reader, &mut io::sink());
                    if send_reply(out, &Reply::data(data)).is_err() || close_after {
                        return;
                    }
                    continue;
                }
                Err(reply) => {
                    let _ = send_reply(out, &reply);
                    return;
                }
            }
        }
        req.body = match reader.read_body_bytes(&req.headers) {
            Ok(b) => b,
            Err(HttpError::Io(_)) => return,
            Err(HttpError::TooLarge) => {
                let _ = send_error(out, ErrorKind::TooLarge, "request exceeds size limit");
                return;
            }
            Err(HttpError::Malformed(msg)) => {
                let _ = send_error(out, ErrorKind::BadRequest, msg);
                return;
            }
        };
        let parsed = match route(&req) {
            Ok(r) => r,
            Err(reply) => {
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
                continue;
            }
        };
        match parsed {
            Route::OpenApi => {
                let body = serde_json::to_vec(&openapi::schema()).expect("openapi serializes");
                if write_response(out, 200, "application/json", &body).is_err() || close_after {
                    return;
                }
            }
            Route::Events => {
                serve_sse(out, sh);
                return;
            }
            Route::NetPcap => {
                serve_pcap(out, sh);
                return;
            }
            Route::DriveEjectExtract { drive } => {
                let _busy = Busy::enter(&sh.busy);
                if !offered.contains(&Verb::CdromEject) {
                    let _ = send_error(out, ErrorKind::Unsupported, "cdrom-eject is not offered");
                    return;
                }
                serve_drive_eject_extract(out, sh, drive);
                return;
            }
            Route::GuestState { line } => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.guest_state(&line) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::GuestBoot(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.guest_boot(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::GuestExec(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.guest_exec(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::GuestGetFile(params) => {
                let _busy = Busy::enter(&sh.busy);
                serve_guest_get(out, sh, params);
                return;
            }
            Route::LogsSse {
                stream,
                since,
                lines,
            } => {
                if !offered.contains(&Verb::Logs) {
                    let _ = send_error(out, ErrorKind::Unsupported, "logs is not offered");
                    return;
                }
                serve_logs_sse(out, sh, &stream, since, lines);
                return;
            }
            Route::ScreenshotPng(params) => {
                let _busy = Busy::enter(&sh.busy);
                match handler.screenshot_png_opts(params) {
                    Ok(png) => {
                        if write_response_with_headers(
                            out,
                            200,
                            &[("Content-Type", "image/png")],
                            &png,
                        )
                        .is_err()
                            || close_after
                        {
                            return;
                        }
                    }
                    Err(reply) => {
                        if send_reply(out, &reply).is_err() || close_after {
                            return;
                        }
                    }
                }
            }
            Route::ScreenPixel(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.screen_pixel(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::ScreenWait(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.screen_wait(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::Input(input_req) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.input(input_req) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugStatus => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_status() {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugPause => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_pause() {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugResume => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_resume() {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugRegs { cpu } => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_regs(cpu) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugMem(params) => {
                let _busy = Busy::enter(&sh.busy);
                let want_json = params.want_json;
                let cpu = params.cpu;
                let space = params.space.clone();
                let addr = params.addr;
                match handler.debug_mem(params) {
                    Ok(bytes) if want_json => {
                        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                        let reply = Reply::data(serde_json::json!({
                            "cpu": cpu,
                            "space": space,
                            "addr": format!("0x{addr:x}"),
                            "len": bytes.len(),
                            "hex": hex,
                        }));
                        if send_reply(out, &reply).is_err() || close_after {
                            return;
                        }
                    }
                    Ok(bytes) => {
                        let addr_hdr = format!("0x{addr:x}");
                        let len_hdr = bytes.len().to_string();
                        if write_response_with_headers(
                            out,
                            200,
                            &[
                                ("Content-Type", "application/octet-stream"),
                                ("X-Origami-Space", &space),
                                ("X-Origami-Addr", &addr_hdr),
                                ("X-Origami-Len", &len_hdr),
                            ],
                            &bytes,
                        )
                        .is_err()
                            || close_after
                        {
                            return;
                        }
                    }
                    Err(reply) => {
                        if send_reply(out, &reply).is_err() || close_after {
                            return;
                        }
                    }
                }
            }
            Route::DebugTranslate(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_translate(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugJit => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_jit() {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugHang(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_hang(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::DebugRaw(params) => {
                let _busy = Busy::enter(&sh.busy);
                let reply = match handler.debug_raw(params) {
                    Ok(data) => Reply::data(data),
                    Err(r) => r,
                };
                if send_reply(out, &reply).is_err() || close_after {
                    return;
                }
            }
            Route::ConsoleWs {
                line,
                lease,
                from,
                key,
            } => {
                let busy = Busy::enter(&sh.busy);
                if !offered.contains(&Verb::Console) {
                    let _ = send_error(out, ErrorKind::Unsupported, "console is not offered");
                    return;
                }
                let outcome = handler.handle(conn, Request::Console { line, lease, from });
                match outcome {
                    Outcome::Reply(r) => {
                        let _ = send_reply(out, &r);
                        return;
                    }
                    Outcome::Raw(r) => {
                        if send_ws_accept(out, &key, r.data.as_ref()).is_err() {
                            return;
                        }
                        drop(busy);
                        let (stream, pending) = reader.into_parts();
                        let Ok(ws) = RawStream::new_ws(stream, pending, false) else {
                            return;
                        };
                        handler.raw(conn, ws);
                        let _ = out.flush();
                        return;
                    }
                }
            }
            Route::Rpc(rpc) => {
                let verb = rpc.verb();
                let _busy = Busy::enter(&sh.busy);
                let outcome = if verb == Verb::Ping {
                    Outcome::Reply(Reply::data(PingData {
                        protocol: PROTOCOL,
                        engine: handler.engine(),
                        verbs: offered.iter().map(|v| v.name().to_owned()).collect(),
                    }))
                } else if !offered.contains(&verb) {
                    Outcome::Reply(Reply::err(
                        ErrorKind::Unsupported,
                        format!("{} is not offered by this server", verb.name()),
                    ))
                } else {
                    handler.handle(conn, rpc)
                };
                match outcome {
                    Outcome::Reply(r) => {
                        if send_reply(out, &r).is_err() || close_after {
                            return;
                        }
                    }
                    Outcome::Raw(r) => {
                        if send_error(
                            out,
                            ErrorKind::BadRequest,
                            "use WebSocket endpoint for raw console",
                        )
                        .is_err()
                            || r.ok
                            || close_after
                        {
                            return;
                        }
                    }
                }
            }
        }
    }
}
