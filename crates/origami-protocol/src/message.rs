use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The version `ping` reports. A change that breaks an older client bumps it.
pub const PROTOCOL: u32 = 1;

/// A verb's name on the wire, without its arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verb {
    Ping,
    Status,
    Quit,
    SerialSend,
    SerialRead,
    SerialList,
    WaitSerial,
    Screenshot,
    CdromLoad,
    CdromEject,
    Reset,
    PowerButton,
    Nmi,
    Pause,
    Resume,
    SetAudioMuted,
    Stop,
    Console,
    Lease,
    Release,
    BreakLease,
    Cont,
    PortList,
    PortBind,
    PortUnbind,
    Logs,
}

impl Verb {
    pub const ALL: [Verb; 26] = [
        Verb::Ping,
        Verb::Status,
        Verb::Quit,
        Verb::SerialSend,
        Verb::SerialRead,
        Verb::SerialList,
        Verb::WaitSerial,
        Verb::Screenshot,
        Verb::CdromLoad,
        Verb::CdromEject,
        Verb::Reset,
        Verb::PowerButton,
        Verb::Nmi,
        Verb::Pause,
        Verb::Resume,
        Verb::SetAudioMuted,
        Verb::Stop,
        Verb::Console,
        Verb::Lease,
        Verb::Release,
        Verb::BreakLease,
        Verb::Cont,
        Verb::PortList,
        Verb::PortBind,
        Verb::PortUnbind,
        Verb::Logs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Verb::Ping => "ping",
            Verb::Status => "status",
            Verb::Quit => "quit",
            Verb::SerialSend => "serial-send",
            Verb::SerialRead => "serial-read",
            Verb::SerialList => "serial-list",
            Verb::WaitSerial => "wait-serial",
            Verb::Screenshot => "screenshot",
            Verb::CdromLoad => "cdrom-load",
            Verb::CdromEject => "cdrom-eject",
            Verb::Reset => "reset",
            Verb::PowerButton => "power-button",
            Verb::Nmi => "nmi",
            Verb::Pause => "pause",
            Verb::Resume => "resume",
            Verb::SetAudioMuted => "set-audio-muted",
            Verb::Stop => "stop",
            Verb::Console => "console",
            Verb::Lease => "lease",
            Verb::Release => "release",
            Verb::BreakLease => "break-lease",
            Verb::Cont => "cont",
            Verb::PortList => "port-list",
            Verb::PortBind => "port-bind",
            Verb::PortUnbind => "port-unbind",
            Verb::Logs => "logs",
        }
    }

    pub fn from_name(name: &str) -> Option<Verb> {
        Verb::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// What `wait-serial` looks for. One pattern stays a plain string on the wire,
/// which a runner from an earlier version reads; a list is refused by it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Patterns {
    One(String),
    Many(Vec<String>),
}

impl Patterns {
    pub fn as_slice(&self) -> &[String] {
        match self {
            Patterns::One(pattern) => std::slice::from_ref(pattern),
            Patterns::Many(patterns) => patterns,
        }
    }
}

impl From<&str> for Patterns {
    fn from(pattern: &str) -> Self {
        Patterns::One(pattern.to_owned())
    }
}

impl From<&String> for Patterns {
    fn from(pattern: &String) -> Self {
        Patterns::One(pattern.clone())
    }
}

impl From<Vec<String>> for Patterns {
    fn from(mut patterns: Vec<String>) -> Self {
        match patterns.len() {
            1 => Patterns::One(patterns.remove(0)),
            _ => Patterns::Many(patterns),
        }
    }
}

fn zero() -> u32 {
    0
}

/// A request. Empty struct variants keep `args` an object on the wire, so
/// every verb has the same shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", content = "args", rename_all = "kebab-case")]
pub enum Request {
    Ping {},
    Status {},
    Quit {},
    SerialSend {
        #[serde(default)]
        line: String,
        data: String,
    },
    /// Output from absolute ring offset `since` (default: the broker's
    /// current tail), at most `max` bytes.
    SerialRead {
        #[serde(default)]
        line: String,
        #[serde(default)]
        since: Option<u64>,
        #[serde(default)]
        max: Option<usize>,
    },
    SerialList {},
    WaitSerial {
        #[serde(default)]
        line: String,
        pattern: Patterns,
        timeout_ms: u64,
        #[serde(default)]
        since: Option<u64>,
    },
    Screenshot {
        #[serde(default = "zero")]
        head: u32,
        path: String,
    },
    CdromLoad {
        path: String,
        #[serde(default)]
        drive: Option<String>,
    },
    CdromEject {
        #[serde(default)]
        drive: Option<String>,
    },
    /// The reply carries a [`BootOffsetData`].
    Reset {},
    PowerButton {},
    Nmi {},
    Pause {},
    Resume {},
    SetAudioMuted {
        muted: bool,
    },
    /// `timeout` is seconds to wait for a clean shutdown before forcing.
    Stop {
        #[serde(default)]
        clean: bool,
        #[serde(default)]
        timeout: Option<u64>,
    },
    /// `line` names the console (empty: the machine's first). `lease` asks
    /// for the input lease together with the stream. `from` starts the
    /// output at an absolute ring offset instead of the live tail.
    Console {
        #[serde(default)]
        line: String,
        #[serde(default)]
        lease: bool,
        #[serde(default)]
        from: Option<u64>,
    },
    Lease {
        #[serde(default)]
        line: String,
    },
    Release {
        #[serde(default)]
        line: String,
    },
    BreakLease {
        #[serde(default)]
        line: String,
    },
    /// Resume a start made with `--hold`; the reply carries a
    /// [`BootOffsetData`].
    Cont {},
    PortList {},
    PortBind {
        name: String,
        socket: String,
        #[serde(default = "default_port_protocol")]
        protocol: String,
    },
    PortUnbind {
        name: String,
    },
    Logs {
        #[serde(default = "default_log_stream")]
        stream: String,
        #[serde(default)]
        since: Option<u64>,
        #[serde(default)]
        lines: Option<usize>,
    },
}

fn default_port_protocol() -> String {
    "raw".into()
}

fn default_log_stream() -> String {
    "runner".into()
}

impl Request {
    pub fn verb(&self) -> Verb {
        match self {
            Request::Ping {} => Verb::Ping,
            Request::Status {} => Verb::Status,
            Request::Quit {} => Verb::Quit,
            Request::SerialSend { .. } => Verb::SerialSend,
            Request::SerialRead { .. } => Verb::SerialRead,
            Request::SerialList {} => Verb::SerialList,
            Request::WaitSerial { .. } => Verb::WaitSerial,
            Request::Screenshot { .. } => Verb::Screenshot,
            Request::CdromLoad { .. } => Verb::CdromLoad,
            Request::CdromEject { .. } => Verb::CdromEject,
            Request::Reset {} => Verb::Reset,
            Request::PowerButton {} => Verb::PowerButton,
            Request::Nmi {} => Verb::Nmi,
            Request::Pause {} => Verb::Pause,
            Request::Resume {} => Verb::Resume,
            Request::SetAudioMuted { .. } => Verb::SetAudioMuted,
            Request::Stop { .. } => Verb::Stop,
            Request::Console { .. } => Verb::Console,
            Request::Lease { .. } => Verb::Lease,
            Request::Release { .. } => Verb::Release,
            Request::BreakLease { .. } => Verb::BreakLease,
            Request::Cont {} => Verb::Cont,
            Request::PortList {} => Verb::PortList,
            Request::PortBind { .. } => Verb::PortBind,
            Request::PortUnbind { .. } => Verb::PortUnbind,
            Request::Logs { .. } => Verb::Logs,
        }
    }

    /// Decode one request line. An unknown verb and a malformed request are
    /// told apart so a server can answer each with its own kind.
    pub fn parse(line: &[u8]) -> Result<Request, Reply> {
        let mut v: Value = serde_json::from_slice(line)
            .map_err(|e| Reply::err(ErrorKind::BadRequest, format!("not JSON: {e}")))?;
        let obj = v
            .as_object_mut()
            .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "request is not an object"))?;
        let cmd = obj
            .get("cmd")
            .and_then(Value::as_str)
            .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "missing \"cmd\""))?
            .to_owned();
        if Verb::from_name(&cmd).is_none() {
            return Err(Reply::err(
                ErrorKind::UnknownVerb,
                format!("unknown verb {cmd:?}"),
            ));
        }
        // iris clients omit `args` for argument-less verbs, or send null.
        if matches!(obj.get("args"), None | Some(Value::Null)) {
            obj.insert("args".into(), json!({}));
        }
        serde_json::from_value(v).map_err(|e| {
            Reply::err(
                ErrorKind::BadRequest,
                format!("bad arguments to {cmd}: {e}"),
            )
        })
    }

    pub fn to_line(&self) -> String {
        serde_json::to_string(self).expect("request serializes")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// Another client holds the engine's single-client channel.
    Busy,
    NotRunning,
    LeaseHeld,
    Timeout,
    BadRequest,
    UnknownVerb,
    TooLarge,
    /// The engine refused or failed the operation.
    Engine,
    Io,
    /// The engine does not model this.
    Unsupported,
    /// A kind from a newer server.
    #[serde(other)]
    Other,
}

impl ErrorKind {
    pub fn http_status(self) -> u16 {
        match self {
            ErrorKind::BadRequest => 400,
            ErrorKind::UnknownVerb => 404,
            ErrorKind::LeaseHeld | ErrorKind::Busy => 409,
            ErrorKind::TooLarge => 413,
            ErrorKind::Timeout => 504,
            ErrorKind::Unsupported => 501,
            ErrorKind::NotRunning => 503,
            ErrorKind::Engine | ErrorKind::Io | ErrorKind::Other => 500,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ErrorKind>,
}

impl Reply {
    pub fn ok() -> Reply {
        Reply {
            ok: true,
            data: None,
            error: None,
            kind: None,
        }
    }

    pub fn data(data: impl Serialize) -> Reply {
        Reply {
            ok: true,
            data: Some(serde_json::to_value(data).expect("reply data serializes")),
            error: None,
            kind: None,
        }
    }

    pub fn err(kind: ErrorKind, text: impl Into<String>) -> Reply {
        Reply {
            ok: false,
            data: None,
            error: Some(text.into()),
            kind: Some(kind),
        }
    }

    pub fn to_line(&self) -> String {
        serde_json::to_string(self).expect("reply serializes")
    }
}

/// `ping`'s data. A client uses only the verbs offered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PingData {
    pub protocol: u32,
    pub engine: String,
    pub verbs: Vec<String>,
}

/// Data of `cont` and `reset`: where output after the (re)start begins in
/// the console ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootOffsetData {
    pub boot_offset: u64,
}

/// Data of a `console` reply, sent before the raw bytes begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleData {
    /// Ring offset of the first byte that follows.
    pub start: u64,
    pub live_from: u64,
    /// This connection holds the input lease.
    pub leased: bool,
    /// The console connection's id. Events about it carry the same id, so a
    /// client that watches on a second connection can pick its own out.
    #[serde(default)]
    pub conn: u64,
}

/// A line pushed by the server between replies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    /// This connection's input was dropped because another holds the lease.
    Notice {
        line: String,
        text: String,
        /// The console connection the notice is about; zero if not stated.
        #[serde(default)]
        conn: u64,
    },
    /// This connection's lease ended; `ctrl_u` is set if Ctrl-U was sent to
    /// clear a half-typed line.
    LeaseLost {
        line: String,
        reason: String,
        ctrl_u: bool,
        #[serde(default)]
        conn: u64,
    },
    StateChanged {
        state: String,
    },
    #[serde(other)]
    Unknown,
}

impl Event {
    pub fn event_name(&self) -> &'static str {
        match self {
            Event::Notice { .. } => "notice",
            Event::LeaseLost { .. } => "lease-lost",
            Event::StateChanged { .. } => "state-changed",
            Event::Unknown => "unknown",
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("event serializes")
    }
}
