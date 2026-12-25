//! Multi-OS guest console classifier, lease-aware `/bin/sh` normalizer,
//! boot driver, command execution, and file transfer transport selection.

use crate::broker::{Broker, Connection, InputError, InputSink, Notifier, SendOutcome};
use crate::input::{wait_screen, InputExecutor, ScreenSource};
use crate::serial_xfer::{self, SerialChannel, SerialEncoding};
use origami_media::cksum::cksum_bytes;
use origami_protocol::{ErrorKind, Reply};
use serde_json::{json, Value};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Commands strictly shorter than this byte count run inline with short wrappers
/// so the full line stays under IRIX's `MAX_CANON = 256` limit.
pub const INLINE_CMD_LIMIT: usize = 140;

/// Tail window scanned by Stage 1 prompt classification.
pub const CLASSIFY_TAIL_BYTES: usize = 4096;

/// Prompt string set on normalized POSIX `/bin/sh` sessions.
pub const NORMALIZED_PROMPT: &str = "ORIGAMIsh> ";

const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_STEP: Duration = Duration::from_millis(150);
/// `ps` keeps a one-CPU guest busy, so starting a desktop is not polled any faster.
const DESKTOP_POLL: Duration = Duration::from_secs(1);
/// How long a typed key may take to show, at first and after misses.
const ECHO_TIMEOUT: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 1000 });
const ECHO_TIMEOUT_MAX: Duration = Duration::from_secs(10);
const LOGIN_RETRY: Duration = Duration::from_secs(10);
const PROBE_CLEAR: usize = 8;
const NUDGE_QUIET: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });
const NUDGE_LIMIT: u32 = 3;
const NUDGE_TAIL_BYTES: usize = 16 * 1024;
const READ_CHUNK: usize = 64 * 1024;
const SSH_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestState {
    L1,
    ArcsMenu,
    ArcsMonitor,
    EfiShell,
    Elilo,
    Pod,
    Sash,
    Tset,
    Password,
    Login,
    UnixShell,
    Unknown,
}

impl GuestState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L1 => "l1",
            Self::ArcsMenu => "arcs-menu",
            Self::ArcsMonitor => "arcs-monitor",
            Self::EfiShell => "efi-shell",
            Self::Elilo => "elilo",
            Self::Pod => "pod",
            Self::Sash => "sash",
            Self::Tset => "tset",
            Self::Password => "password",
            Self::Login => "login",
            Self::UnixShell => "unix-shell",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_prom(self) -> bool {
        matches!(
            self,
            Self::L1 | Self::ArcsMonitor | Self::EfiShell | Self::Pod
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifiedPrompt {
    pub state: GuestState,
    pub matched_line: String,
    pub offset: usize,
}

impl ClassifiedPrompt {
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.state.as_str(),
            "matched_line": self.matched_line,
            "offset": self.offset,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootTarget {
    Prom,
    Login,
    Shell,
    Desktop,
}

impl BootTarget {
    pub fn parse(s: &str) -> Result<Self, GuestError> {
        match s {
            "prom" => Ok(Self::Prom),
            "login" => Ok(Self::Login),
            "shell" => Ok(Self::Shell),
            "desktop" => Ok(Self::Desktop),
            other => Err(GuestError::BadRequest(format!(
                "invalid boot target '{other}' (expected prom, login, shell, or desktop)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prom => "prom",
            Self::Login => "login",
            Self::Shell => "shell",
            Self::Desktop => "desktop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpTransport {
    Auto,
    Nfs,
    Ssh,
    Tape,
    Cdrom,
    Serial,
}

impl CpTransport {
    pub fn parse(s: &str) -> Result<Self, GuestError> {
        match s {
            "" | "auto" => Ok(Self::Auto),
            "nfs" => Ok(Self::Nfs),
            "ssh" => Ok(Self::Ssh),
            "tape" => Ok(Self::Tape),
            "cdrom" => Ok(Self::Cdrom),
            "serial" => Ok(Self::Serial),
            other => Err(GuestError::BadRequest(format!(
                "invalid transfer transport '{other}' (expected auto, nfs, ssh, tape, cdrom, or serial)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Nfs => "nfs",
            Self::Ssh => "ssh",
            Self::Tape => "tape",
            Self::Cdrom => "cdrom",
            Self::Serial => "serial",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpDirection {
    Push,
    Pull,
}

/// Capabilities probed from `machine.toml` and live forwards for transport choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportProbe {
    pub nfs_available: bool,
    pub ssh_available: bool,
    pub has_tape: bool,
    pub has_cdrom: bool,
}

/// Select the preferred transfer backend: NFS -> SSH -> cdrom (push) -> serial.
pub fn select_cp_transport(
    requested: CpTransport,
    direction: CpDirection,
    probe: &TransportProbe,
) -> Result<CpTransport, GuestError> {
    if requested != CpTransport::Auto {
        if requested == CpTransport::Cdrom && direction == CpDirection::Pull {
            return Err(GuestError::BadRequest(
                "cdrom transport is read-only and only supports pushing to the guest".into(),
            ));
        }
        return Ok(requested);
    }
    if probe.nfs_available {
        Ok(CpTransport::Nfs)
    } else if probe.ssh_available {
        Ok(CpTransport::Ssh)
    } else if direction == CpDirection::Push && probe.has_cdrom {
        Ok(CpTransport::Cdrom)
    } else {
        Ok(CpTransport::Serial)
    }
}

/// Inspect machine config and resolved forwards to build a [`TransportProbe`].
pub fn probe_transports(
    dir: Option<&Path>,
    forwards: &[origami_machine::PortForward],
) -> TransportProbe {
    let mut probe = TransportProbe::default();
    if let Some(d) = dir {
        if let Ok(file) = origami_machine::read_machine(d) {
            let net_up = file.network.mode != "none";
            probe.nfs_available = net_up && !file.share.is_empty();
            probe.has_tape = file.drive.iter().any(|drv| drv.kind == "tape");
            probe.has_cdrom = file.drive.iter().any(|drv| drv.kind == "cdrom");
        }
    }
    probe.ssh_available = forwards.iter().any(|f| {
        f.protocol == "tcp"
            && f.guest_port == 22
            && f.host_port > 0
            && TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, f.host_port)),
                SSH_PROBE_TIMEOUT,
            )
            .is_ok()
    });
    probe
}

#[derive(Clone, Debug)]
pub struct LoginOpts {
    pub user: String,
    pub password: Option<String>,
}

impl Default for LoginOpts {
    fn default() -> Self {
        Self {
            user: "root".into(),
            password: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellInfo {
    pub os: String,
    pub has_gzip: bool,
    pub has_uuencode: bool,
    pub has_base64: bool,
    pub has_cksum: bool,
}

impl ShellInfo {
    pub fn preferred_encoding(&self) -> SerialEncoding {
        if self.has_base64 {
            SerialEncoding::Base64
        } else if self.has_uuencode {
            SerialEncoding::Uuencode
        } else {
            SerialEncoding::Auto
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecResult {
    pub stdout: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub os: String,
    pub staged: bool,
}

impl ExecResult {
    pub fn to_json(&self) -> Value {
        json!({
            "stdout": self.stdout,
            "exit_code": self.exit_code,
            "duration_ms": self.duration_ms,
            "os": self.os,
            "staged": self.staged,
        })
    }
}

#[derive(Debug)]
pub enum GuestError {
    LeaseHeld(u64),
    BadRequest(String),
    Unsupported(String),
    Timeout(String),
    NotRunning(String),
    Io(String),
    Protocol(String),
}

impl GuestError {
    pub fn into_reply(self) -> Reply {
        match self {
            Self::LeaseHeld(holder) => Reply::err(
                ErrorKind::LeaseHeld,
                format!(
                    "console lease is held by connection {holder}; pass take_lease to override"
                ),
            ),
            Self::BadRequest(msg) => Reply::err(ErrorKind::BadRequest, msg),
            Self::Unsupported(msg) => Reply::err(ErrorKind::Unsupported, msg),
            Self::Timeout(msg) => Reply::err(ErrorKind::Timeout, msg),
            Self::NotRunning(msg) => Reply::err(ErrorKind::NotRunning, msg),
            Self::Io(msg) => Reply::err(ErrorKind::Io, msg),
            Self::Protocol(msg) => Reply::err(ErrorKind::Engine, msg),
        }
    }
}

impl std::fmt::Display for GuestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LeaseHeld(h) => write!(f, "console lease held by connection {h}"),
            Self::BadRequest(s)
            | Self::Unsupported(s)
            | Self::Timeout(s)
            | Self::NotRunning(s)
            | Self::Io(s)
            | Self::Protocol(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for GuestError {}

impl From<InputError> for GuestError {
    fn from(e: InputError) -> Self {
        match e {
            InputError::LeaseHeld(h) => Self::LeaseHeld(h.0),
            InputError::NotHolder => Self::LeaseHeld(0),
            InputError::Stalled => Self::Timeout("console input timed out".into()),
            InputError::Io(io_e) => Self::Io(io_e.to_string()),
        }
    }
}

fn next_nonce() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:x}_{:x}", std::process::id(), n)
}

fn split_marker(marker: &str) -> String {
    let mid = marker.len() / 2;
    format!("{}''{}", &marker[..mid], &marker[mid..])
}

fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn is_efi_fs_prompt(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("fs") else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(":\\>") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn classify_line(raw_line: &str) -> Option<GuestState> {
    let clean = strip_ansi(raw_line.trim_end_matches('\r'));
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    if clean.contains("System Maintenance Menu")
        || clean.contains("Enter Choice:")
        || clean.contains("Enter choice:")
    {
        return Some(GuestState::ArcsMenu);
    }
    if trimmed.ends_with("Shell>") || is_efi_fs_prompt(trimmed) {
        return Some(GuestState::EfiShell);
    }
    if clean.contains("ELILO boot:") {
        return Some(GuestState::Elilo);
    }
    if trimmed.starts_with("POD") && trimmed.ends_with('>') {
        return Some(GuestState::Pod);
    }
    if trimmed == "sash:" || trimmed.ends_with("sash:") {
        return Some(GuestState::Sash);
    }
    // Require `L1>` or a bare/trailing-space `L1 ` prompt so log lines like "L1 cache" do not match.
    if trimmed == "L1>" || trimmed.ends_with("L1>") || clean == "L1 " || trimmed == "L1" {
        return Some(GuestState::L1);
    }
    if trimmed == ">>" || trimmed.ends_with(">>") {
        return Some(GuestState::ArcsMonitor);
    }
    if clean.contains("TERM = (") {
        return Some(GuestState::Tset);
    }
    if trimmed.ends_with("Password:") || trimmed.ends_with("password:") {
        return Some(GuestState::Password);
    }
    if trimmed.ends_with("login:") {
        return Some(GuestState::Login);
    }
    if clean.contains(NORMALIZED_PROMPT) || trimmed == NORMALIZED_PROMPT.trim_end() {
        return Some(GuestState::UnixShell);
    }
    if clean.ends_with("# ")
        || clean.ends_with("$ ")
        || clean.ends_with("% ")
        || trimmed == "#"
        || trimmed == "$"
        || trimmed == "%"
    {
        return Some(GuestState::UnixShell);
    }
    None
}

/// Stage 1 prompt classifier over the trailing bytes of a console ring buffer.
pub fn classify_console(tail: &str) -> ClassifiedPrompt {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut start = 0usize;
    for chunk in tail.split_inclusive('\n') {
        let content = chunk.strip_suffix('\n').unwrap_or(chunk);
        lines.push((start, content));
        start += chunk.len();
    }
    if let Some((offset, last)) = lines.last().copied() {
        if let Some(state) = classify_line(last) {
            return ClassifiedPrompt {
                state,
                matched_line: strip_ansi(last.trim_end_matches('\r')),
                offset,
            };
        }
    }
    // Check recent non-empty lines for multi-line banners like ARCS System Maintenance Menu.
    let mut seen = 0usize;
    for &(offset, line) in lines.iter().rev() {
        if line.trim().is_empty() {
            continue;
        }
        seen += 1;
        if let Some(state) = classify_line(line) {
            // Only let multi-line banner states match past the final non-empty line.
            if seen == 1 || state == GuestState::ArcsMenu {
                return ClassifiedPrompt {
                    state,
                    matched_line: strip_ansi(line.trim_end_matches('\r')),
                    offset,
                };
            }
            break;
        }
        if seen >= 10 {
            break;
        }
    }
    ClassifiedPrompt {
        state: GuestState::Unknown,
        matched_line: String::new(),
        offset: tail.len(),
    }
}

/// Classify the prompt at the end of `broker`'s ring. A prompt from before this
/// boot does not count: the guest is no longer at it.
pub fn classify_broker<S: InputSink>(broker: &Broker<S>) -> ClassifiedPrompt {
    let head = broker.ring().head();
    let start = head
        .saturating_sub(CLASSIFY_TAIL_BYTES as u64)
        .max(broker.live_from())
        .max(broker.boot_offset());
    let mut reader = broker.reader_at(start);
    let mut buf = vec![0u8; CLASSIFY_TAIL_BYTES];
    let o = reader.read(&mut buf);
    let text = String::from_utf8_lossy(&buf[..o.n]);
    classify_console(&text)
}

/// Whether IRIX was at a prompt, or up, since it last started to boot or stop,
/// so that Enter can only reach a getty or a shell.
fn was_up(tail: &str) -> bool {
    const UP: [&str; 3] = [NORMALIZED_PROMPT, "login:", "The system is ready."];
    const NOT_UP: [&str; 5] = [
        "Starting up the system",
        "System Maintenance",
        "The system is coming",
        "The system is shutting down",
        "The system is being restarted",
    ];
    tail.lines()
        .rev()
        .find_map(|line| {
            let says = |marks: &[&str]| marks.iter().any(|m| line.contains(m));
            (says(&UP) || says(&NOT_UP)).then(|| says(&UP))
        })
        .unwrap_or(false)
}

/// RAII lease holder over a brokered console line.
pub struct LeaseSession<S: InputSink> {
    conn: Connection<S>,
}

impl<S: InputSink> LeaseSession<S> {
    /// Acquire the console lease, optionally breaking an existing holder first.
    pub fn acquire(
        broker: &Arc<Broker<S>>,
        notifier: Option<Arc<dyn Notifier>>,
        take_lease: bool,
    ) -> Result<Self, GuestError> {
        let conn = broker.connect(notifier);
        match conn.lease() {
            Ok(_) => Ok(Self { conn }),
            Err(InputError::LeaseHeld(_holder)) if take_lease => {
                let _ = broker.break_lease()?;
                match conn.lease() {
                    Ok(_) => Ok(Self { conn }),
                    Err(e) => Err(e.into()),
                }
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn broker(&self) -> &Arc<Broker<S>> {
        self.conn.broker()
    }

    pub fn ring_head(&self) -> u64 {
        self.broker().ring().head()
    }

    pub fn send_bytes(&self, data: &[u8]) -> Result<(), GuestError> {
        match self.conn.send(data)? {
            SendOutcome::Sent => Ok(()),
            SendOutcome::Dropped => {
                let holder = self.broker().holder().map_or(0, |c| c.0);
                Err(GuestError::LeaseHeld(holder))
            }
        }
    }

    pub fn send_str(&self, data: &str) -> Result<(), GuestError> {
        self.send_bytes(data.as_bytes())
    }

    pub fn read_tail(&self, max_bytes: usize) -> String {
        let head = self.ring_head();
        let start = head.saturating_sub(max_bytes as u64);
        self.read_range(start, head)
    }

    /// The last `max_bytes` of console since the current boot began.
    fn read_boot_tail(&self, max_bytes: usize) -> String {
        let head = self.ring_head();
        let start = head
            .saturating_sub(max_bytes as u64)
            .max(self.broker().live_from())
            .max(self.broker().boot_offset());
        self.read_range(start, head)
    }

    pub fn read_range(&self, start: u64, end_at_least: u64) -> String {
        let mut out = Vec::new();
        let mut cursor = start;
        let mut buf = vec![0u8; READ_CHUNK];
        while cursor < end_at_least {
            let mut reader = self.broker().reader_at(cursor);
            let o = reader.read(&mut buf);
            if o.n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..o.n]);
            cursor = reader.offset();
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn wait_change(&self, prev_head: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.ring_head() > prev_head {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    pub fn wait_pattern(
        &self,
        pattern: &str,
        timeout: Duration,
        since: u64,
    ) -> Result<u64, GuestError> {
        let mut reader = self.broker().reader_at(since);
        match reader.wait_for(pattern.as_bytes(), timeout) {
            crate::broker::WaitResult::Found(off) => Ok(off),
            crate::broker::WaitResult::Timeout => Err(GuestError::Timeout(format!(
                "timed out waiting for {pattern:?}"
            ))),
            crate::broker::WaitResult::Eof => {
                Err(GuestError::NotRunning("console stream ended".into()))
            }
        }
    }

    pub fn classify(&self) -> ClassifiedPrompt {
        classify_broker(self.broker())
    }
}

impl<S: InputSink> Drop for LeaseSession<S> {
    fn drop(&mut self) {
        let _ = self.conn.release();
    }
}

impl<S: InputSink> SerialChannel for LeaseSession<S> {
    fn head(&mut self) -> origami_machine::Result<u64> {
        Ok(self.ring_head())
    }

    fn send(&mut self, data: &str) -> origami_machine::Result<()> {
        self.send_str(data).map_err(|e| e.to_string().into())
    }

    fn read_from(&mut self, since: u64, max: usize) -> origami_machine::Result<(String, u64)> {
        let mut reader = self.broker().reader_at(since);
        let mut buf = vec![0u8; max.min(1 << 20)];
        let o = reader.read(&mut buf);
        Ok((
            String::from_utf8_lossy(&buf[..o.n]).into_owned(),
            reader.offset(),
        ))
    }

    fn wait_for(
        &mut self,
        pattern: &str,
        timeout: Duration,
        since: u64,
    ) -> origami_machine::Result<u64> {
        self.wait_pattern(pattern, timeout, since)
            .map_err(|e| e.to_string().into())
    }
}

fn remaining(deadline: Instant) -> Result<Duration, GuestError> {
    let now = Instant::now();
    if now >= deadline {
        Err(GuestError::Timeout(TIMED_OUT.into()))
    } else {
        Ok(deadline - now)
    }
}

fn normalize_crlf(s: &str) -> String {
    s.replace("\r\n", "\n")
}

fn parse_probe_bool(body: &str, key: &str) -> bool {
    let want = format!("{key}=1");
    body.lines().any(|l| l.trim() == want)
}

fn extract_between<'a>(haystack: &'a str, begin: &str, end: &str) -> Result<&'a str, GuestError> {
    let b = haystack
        .find(begin)
        .ok_or_else(|| GuestError::Protocol(format!("missing begin marker {begin}")))?
        + begin.len();
    let rest = &haystack[b..];
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
        .unwrap_or(rest);
    let e = rest
        .find(end)
        .ok_or_else(|| GuestError::Protocol(format!("missing end marker {end}")))?;
    Ok(&rest[..e])
}

/// Stage 2 normalizer: log in if needed, enter `/bin/sh`, set split-quoted `PS1`, and probe tools.
pub fn normalize_shell<S: InputSink>(
    session: &mut LeaseSession<S>,
    opts: &LoginOpts,
    timeout: Duration,
) -> Result<ShellInfo, GuestError> {
    let deadline = Instant::now() + timeout;
    let mut probed_enter = false;
    let mut sent_password = false;

    loop {
        let prompt = session.classify();
        match prompt.state {
            GuestState::UnixShell => {
                if !prompt.matched_line.contains(NORMALIZED_PROMPT) {
                    let h = session.ring_head();
                    session.send_str("/bin/sh\r")?;
                    let _ = session.wait_change(h, POLL_STEP.min(remaining(deadline)?));
                    let ack = format!("_OP_{}_", next_nonce());
                    let h2 = session.ring_head();
                    session.send_str(&format!(
                        "PS1='ORIGAMI''sh> '; export PS1; echo {}\r",
                        split_marker(&ack)
                    ))?;
                    let ack_off = session.wait_pattern(
                        &ack,
                        Duration::from_secs(5).min(remaining(deadline)?),
                        h2,
                    )?;
                    let _ = session.wait_pattern(
                        NORMALIZED_PROMPT,
                        Duration::from_secs(5).min(remaining(deadline)?),
                        ack_off,
                    )?;
                }
                return probe_shell_info(session, remaining(deadline)?);
            }
            GuestState::Tset => {
                let h = session.ring_head();
                session.send_str("\r")?;
                let _ = session.wait_change(h, Duration::from_secs(2).min(remaining(deadline)?));
            }
            GuestState::Login => {
                let h = session.ring_head();
                session.send_str(&format!("{}\r", opts.user))?;
                let _ = session.wait_change(h, Duration::from_secs(3).min(remaining(deadline)?));
                sent_password = false;
            }
            GuestState::Password => {
                if sent_password {
                    return Err(GuestError::Protocol(
                        "guest rejected credentials at Password prompt".into(),
                    ));
                }
                let pw = opts.password.as_deref().ok_or_else(|| {
                    GuestError::BadRequest(
                        "guest requested a password but none was provided".into(),
                    )
                })?;
                let h = session.ring_head();
                session.send_str(&format!("{pw}\r"))?;
                sent_password = true;
                let _ = session.wait_change(h, Duration::from_secs(3).min(remaining(deadline)?));
            }
            GuestState::Unknown => {
                let h = session.ring_head();
                if !probed_enter {
                    session.send_str("\r")?;
                    probed_enter = true;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                let _ = session.wait_change(h, POLL_STEP.min(left));
                remaining(deadline).map_err(|_| GuestError::Timeout(NO_PROMPT.into()))?;
            }
            fw => {
                return Err(GuestError::Protocol(format!(
                    "guest console is at '{}' prompt; run guest boot --to shell first",
                    fw.as_str()
                )));
            }
        }
        let _ = remaining(deadline)?;
    }
}

fn probe_line<S: InputSink>(
    session: &mut LeaseSession<S>,
    cmd: &str,
    timeout: Duration,
) -> Result<String, GuestError> {
    let start = session.ring_head();
    session.send_str(cmd)?;
    session.send_str("\r")?;
    let prompt_off = session.wait_pattern(NORMALIZED_PROMPT, timeout, start)?;
    Ok(normalize_crlf(&session.read_range(start, prompt_off)))
}

fn probe_tool<S: InputSink>(
    session: &mut LeaseSession<S>,
    tool: &str,
    key: &str,
    timeout: Duration,
) -> Result<bool, GuestError> {
    let cmd =
        format!("(command -v {tool}||which {tool})>/dev/null 2>&1&&echo {key}=1||echo {key}=0");
    let raw = probe_line(session, &cmd, timeout)?;
    Ok(parse_probe_bool(&raw, key))
}

fn probe_shell_info<S: InputSink>(
    session: &mut LeaseSession<S>,
    timeout: Duration,
) -> Result<ShellInfo, GuestError> {
    let deadline = Instant::now() + timeout.min(Duration::from_secs(15));
    // Run each probe on its own short line (< 80 bytes) so IRIX MAX_CANON=256 never truncates it.
    let os_raw = probe_line(
        session,
        "uname -s 2>/dev/null || echo unknown",
        remaining(deadline)?,
    )?;
    let os = os_raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.contains("uname"))
        .unwrap_or("unknown")
        .to_owned();
    let has_gzip = probe_tool(session, "gzip", "GZIP", remaining(deadline)?)?;
    let has_uuencode = probe_tool(session, "uuencode", "UU", remaining(deadline)?)?;
    let has_base64 = probe_tool(session, "base64", "B64", remaining(deadline)?)?;
    let has_cksum = probe_tool(session, "cksum", "CKSUM", remaining(deadline)?)?;
    Ok(ShellInfo {
        os,
        has_gzip,
        has_uuencode,
        has_base64,
        has_cksum,
    })
}

fn read_after_end<S: InputSink>(
    session: &LeaseSession<S>,
    start: u64,
    end_off: u64,
    end_marker: &str,
) -> String {
    let min_end = end_off + end_marker.len() as u64;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let head = session.ring_head();
        let text = session.read_range(start, head.max(min_end));
        if let Some(pos) = text.find(end_marker) {
            let after = &text[pos + end_marker.len()..];
            if after.contains('\n') || after.contains('\r') || Instant::now() >= deadline {
                return text;
            }
        }
        if Instant::now() >= deadline {
            return text;
        }
        let _ = session.wait_change(head, Duration::from_millis(20));
    }
}

/// Stop a command that ran out of time, so the next one finds a shell.
fn interrupt<S: InputSink>(session: &mut LeaseSession<S>) -> GuestError {
    let since = session.ring_head();
    let stopped = session.send_str("\x03").is_ok()
        && session
            .wait_pattern(NORMALIZED_PROMPT, INTERRUPT_TIMEOUT, since)
            .is_ok();
    let fate = if stopped {
        "was interrupted"
    } else {
        "did not stop for Ctrl-C and still has the console"
    };
    GuestError::Timeout(format!("the command ran out of time and {fate}"))
}

fn exec_inline<S: InputSink>(
    session: &mut LeaseSession<S>,
    command: &str,
    os: &str,
    timeout: Duration,
    staged: bool,
) -> Result<ExecResult, GuestError> {
    let started = Instant::now();
    let id = next_nonce();
    let beg = format!("_OB_{id}_");
    let end = format!("_OE_{id}_");
    let start = session.ring_head();
    let cmd = if command.contains('\n') {
        format!(
            "echo {}; (\n{}\n); _orc=$?; echo {}$_orc\r",
            split_marker(&beg),
            command.trim_end_matches('\n'),
            split_marker(&end),
        )
    } else {
        format!(
            "echo {}; ( {} ); _orc=$?; echo {}$_orc\r",
            split_marker(&beg),
            command,
            split_marker(&end),
        )
    };
    session.send_str(&cmd)?;
    let end_off = match session.wait_pattern(&end, timeout, start) {
        Ok(off) => off,
        Err(GuestError::Timeout(_)) => return Err(interrupt(session)),
        Err(e) => return Err(e),
    };
    let raw = read_after_end(session, start, end_off, &end);
    let stdout = normalize_crlf(extract_between(&raw, &beg, &end)?);
    let after_end = &raw[raw.find(&end).unwrap() + end.len()..];
    let rc_tok = after_end
        .lines()
        .next()
        .unwrap_or("")
        .trim_end_matches('\r')
        .trim();
    let exit_code = rc_tok
        .split_whitespace()
        .next()
        .unwrap_or("")
        .parse::<i32>()
        .map_err(|_| GuestError::Protocol(format!("invalid guest exit code {rc_tok:?}")))?;
    Ok(ExecResult {
        stdout,
        exit_code,
        duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        os: os.to_owned(),
        staged,
    })
}

/// Normalize the shell and run `command`; commands >= 200 bytes stage through `serial_xfer`.
pub fn exec<S: InputSink>(
    session: &mut LeaseSession<S>,
    command: &str,
    opts: &LoginOpts,
    timeout: Duration,
) -> Result<ExecResult, GuestError> {
    let deadline = Instant::now() + timeout;
    let shell = normalize_shell(session, opts, remaining(deadline)?)?;
    if command.len() < INLINE_CMD_LIMIT {
        return exec_inline(session, command, &shell.os, remaining(deadline)?, false);
    }
    let started = Instant::now();
    let nonce = next_nonce();
    let remote = format!("/tmp/.origami-{nonce}.sh");
    let enc = shell.preferred_encoding();
    let gzip = shell.has_gzip && command.len() >= 512;
    serial_xfer::put_bytes(session, command.as_bytes(), &remote, enc, gzip)
        .map_err(|e| GuestError::Protocol(format!("stage script to {remote}: {e}")))?;
    let q = shell_quote(&remote);
    let runner = format!("/bin/sh {q}; _orc=$?; rm -f {q}; exit $_orc");
    let mut res = exec_inline(session, &runner, &shell.os, remaining(deadline)?, true)?;
    res.duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok(res)
}

pub(crate) const NEEDS_DISPLAY: &str = "guest boot --to desktop needs a shared display: stop the machine, then start it with `origami run -d --display shm`";
const TIMED_OUT: &str = "guest operation timed out";
const NO_PROMPT: &str = "guest operation timed out: no shell or login prompt on the console; an earlier command may still be running";

/// Display and HID input handles used by `boot_to_with_desktop`.
pub struct DesktopDriver<'a> {
    pub screen: &'a dyn ScreenSource,
    pub executor: &'a Mutex<InputExecutor>,
    pub head: u32,
    pub quiet_ms: u64,
    pub poll_ms: u64,
}

/// Drive transitions from the current classified state toward `target`.
pub fn boot_to<S: InputSink>(
    session: &mut LeaseSession<S>,
    target: BootTarget,
    opts: &LoginOpts,
    timeout: Duration,
) -> Result<Value, GuestError> {
    boot_to_with_desktop(session, target, opts, None, timeout)
}

/// Drive transitions toward `target`, using `desktop` to confirm and log into `xdm`.
pub fn boot_to_with_desktop<S: InputSink>(
    session: &mut LeaseSession<S>,
    target: BootTarget,
    opts: &LoginOpts,
    desktop: Option<DesktopDriver<'_>>,
    timeout: Duration,
) -> Result<Value, GuestError> {
    if target == BootTarget::Desktop && desktop.is_none() {
        return Err(GuestError::Unsupported(NEEDS_DISPLAY.into()));
    }
    let mut waiting = match target {
        BootTarget::Prom => "a PROM prompt",
        _ => "a login or shell prompt on the console",
    };
    drive_boot(session, target, opts, desktop, timeout, &mut waiting).map_err(|e| {
        let GuestError::Timeout(why) = e else {
            return e;
        };
        let why = match why.as_str() {
            TIMED_OUT => String::new(),
            _ => format!(" ({why})"),
        };
        let seen = session.classify();
        let line = match seen.matched_line.trim() {
            "" => String::new(),
            line => format!(" at {line:?}"),
        };
        GuestError::Timeout(format!(
            "guest boot --to {} timed out waiting for {waiting}{why}; console last seen: {}{line}",
            target.as_str(),
            seen.state.as_str()
        ))
    })
}

fn drive_boot<S: InputSink>(
    session: &mut LeaseSession<S>,
    target: BootTarget,
    opts: &LoginOpts,
    desktop: Option<DesktopDriver<'_>>,
    timeout: Duration,
    waiting: &mut &'static str,
) -> Result<Value, GuestError> {
    let deadline = Instant::now() + timeout;
    let mut sent_esc = false;
    let mut sent_menu_choice = false;
    let mut sent_boot = false;
    let mut nudges = 0;
    let (mut head, mut quiet_since) = (session.ring_head(), Instant::now());

    loop {
        let prompt = session.classify();
        match target {
            BootTarget::Prom => {
                if prompt.state.is_prom() {
                    return Ok(json!({
                        "target": target.as_str(),
                        "state": prompt.state.as_str(),
                        "matched_line": prompt.matched_line,
                    }));
                }
                let h = session.ring_head();
                match prompt.state {
                    GuestState::ArcsMenu => {
                        session.send_str("5\r")?;
                    }
                    GuestState::Unknown if !sent_esc => {
                        session.send_bytes(b"\x1b")?;
                        sent_esc = true;
                    }
                    GuestState::UnixShell
                    | GuestState::Login
                    | GuestState::Password
                    | GuestState::Tset => {
                        return Err(GuestError::Protocol(format!(
                            "guest is already past firmware at '{}'",
                            prompt.state.as_str()
                        )));
                    }
                    _ => {}
                }
                let left = remaining(deadline).map_err(|_| {
                    GuestError::Timeout(
                        "no PROM prompt on the serial console; a machine with graphics may show it on its screen instead (see origami screen shot)"
                            .into(),
                    )
                })?;
                let _ = session.wait_change(h, POLL_STEP.min(left));
            }
            BootTarget::Login => {
                if matches!(
                    prompt.state,
                    GuestState::Login
                        | GuestState::Password
                        | GuestState::Tset
                        | GuestState::UnixShell
                ) {
                    return Ok(json!({
                        "target": target.as_str(),
                        "state": prompt.state.as_str(),
                        "matched_line": prompt.matched_line,
                    }));
                }
                let h = session.ring_head();
                match prompt.state {
                    GuestState::ArcsMenu if !sent_menu_choice => {
                        session.send_str("1\r")?;
                        sent_menu_choice = true;
                    }
                    GuestState::ArcsMonitor if !sent_boot => {
                        session.send_str("boot\r")?;
                        sent_boot = true;
                    }
                    GuestState::Elilo if !sent_boot => {
                        session.send_str("\r")?;
                        sent_boot = true;
                    }
                    GuestState::EfiShell if !sent_boot => {
                        session.send_str("exit\r")?;
                        sent_boot = true;
                    }
                    _ => {}
                }
                let _ = session.wait_change(h, POLL_STEP.min(remaining(deadline)?));
            }
            BootTarget::Shell | BootTarget::Desktop => {
                if matches!(
                    prompt.state,
                    GuestState::Login
                        | GuestState::Password
                        | GuestState::Tset
                        | GuestState::UnixShell
                ) {
                    *waiting = "a shell on the console";
                    let shell = normalize_shell(session, opts, remaining(deadline)?)?;
                    if target == BootTarget::Shell {
                        return Ok(json!({
                            "target": target.as_str(),
                            "state": GuestState::UnixShell.as_str(),
                            "os": shell.os,
                            "encoders": {
                                "gzip": shell.has_gzip,
                                "uuencode": shell.has_uuencode,
                                "base64": shell.has_base64,
                                "cksum": shell.has_cksum,
                            },
                        }));
                    }
                    let driver =
                        desktop.ok_or_else(|| GuestError::Unsupported(NEEDS_DISPLAY.into()))?;
                    let left = remaining(deadline)?;
                    return boot_desktop(session, &shell, opts, driver, left, waiting);
                }
                let h = session.ring_head();
                match prompt.state {
                    GuestState::ArcsMenu if !sent_menu_choice => {
                        session.send_str("1\r")?;
                        sent_menu_choice = true;
                    }
                    GuestState::ArcsMonitor if !sent_boot => {
                        session.send_str("boot\r")?;
                        sent_boot = true;
                    }
                    GuestState::Elilo if !sent_boot => {
                        session.send_str("\r")?;
                        sent_boot = true;
                    }
                    GuestState::EfiShell if !sent_boot => {
                        session.send_str("exit\r")?;
                        sent_boot = true;
                    }
                    // A kernel message over the prompt: ask for it again.
                    GuestState::Unknown => {
                        if h != head {
                            (head, quiet_since) = (h, Instant::now());
                        } else if nudges < NUDGE_LIMIT
                            && quiet_since.elapsed() >= NUDGE_QUIET
                            && was_up(&session.read_boot_tail(NUDGE_TAIL_BYTES))
                        {
                            session.send_str("\r")?;
                            nudges += 1;
                            quiet_since = Instant::now();
                        }
                    }
                    _ => {}
                }
                let _ = session.wait_change(h, POLL_STEP.min(remaining(deadline)?));
            }
        }
        let _ = remaining(deadline)?;
    }
}

fn proc_token_matches(line: &str, name: &str) -> bool {
    line.split_whitespace().any(|tok| {
        let tok = tok.trim_end_matches(':');
        tok.rsplit('/').next().unwrap_or(tok) == name
    })
}

fn has_proc(ps_out: &str, names: &[&str]) -> bool {
    ps_out
        .lines()
        .any(|l| names.iter().any(|n| proc_token_matches(l, n)))
}

fn find_wm_process(ps_out: &str) -> Option<&'static str> {
    const WMS: [&str; 6] = ["4Dwm", "toolchest", "desktop", "mwm", "fvwm", "twm"];
    WMS.into_iter()
        .find(|wm| ps_out.lines().any(|l| proc_token_matches(l, wm)))
}

fn wait_desktop_screen(
    driver: &DesktopDriver<'_>,
    deadline: Instant,
    label: &str,
) -> Result<crate::input::WaitOutcome, GuestError> {
    let wait_ms = remaining(deadline)?.as_millis().min(u64::MAX as u128) as u64;
    let outcome = wait_screen(
        || driver.screen.capture_frame(driver.head),
        driver.quiet_ms,
        wait_ms,
        driver.poll_ms,
        None,
        None,
    )
    .map_err(GuestError::Protocol)?;
    if !outcome.stable {
        return Err(GuestError::Timeout(format!(
            "timed out waiting for {label} screen to settle"
        )));
    }
    Ok(outcome)
}

/// IRIX's Xlogin script starts clogin only with both of these, and otherwise
/// leaves the plain xdm login up without a word.
const GREETER_CHECK: &str = "[ -x /etc/chkconfig ] && { [ -x /usr/Cadmin/bin/clogin ] || echo NO_CLOGIN; /etc/chkconfig visuallogin || echo NO_VISUALLOGIN; }";

const WINDOWSYSTEM_CHECK: &str =
    "[ ! -x /etc/chkconfig ] || /etc/chkconfig windowsystem || echo NO_WINDOWSYSTEM";

fn plain_greeter_setup(out: &str) -> Option<&'static str> {
    let says = |word| out.lines().any(|l| l.trim() == word);
    if says("NO_CLOGIN") {
        Some("/usr/Cadmin/bin/clogin is missing, so the desktop is not fully installed")
    } else if says("NO_VISUALLOGIN") {
        Some("the visuallogin flag is off (chkconfig -f visuallogin on)")
    } else {
        None
    }
}

/// Wait until the greeter echoes a key. X shows a bare background for several
/// seconds first, and what is typed at that is lost. Returns the empty greeter's hash.
fn wait_greeter(
    driver: &DesktopDriver<'_>,
    deadline: Instant,
    waiting: &mut &'static str,
) -> Result<String, GuestError> {
    let press = |key: &str| {
        driver
            .executor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(
                driver.screen,
                driver.head,
                &[json!({ "action": "key", "key": key })],
            )
            .map_err(GuestError::Protocol)
    };
    let shows = |want: &dyn Fn(&str) -> bool, within: Duration| -> Result<bool, GuestError> {
        let end = (Instant::now() + within).min(deadline);
        loop {
            let frame = driver
                .screen
                .capture_frame(driver.head)
                .map_err(GuestError::Protocol)?;
            if want(&frame.hash_hex()) {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(driver.poll_ms));
        }
    };
    let mut patience = ECHO_TIMEOUT;
    loop {
        *waiting = "the greeter screen to stop changing";
        // A late echo of an earlier probe must not pass for part of the empty field.
        for _ in 0..PROBE_CLEAR {
            press("backspace")?;
        }
        let empty = wait_desktop_screen(driver, deadline, "xdm greeter")?.frame_hash;
        *waiting = "the greeter to show a typed key and take it back";
        press("x")?;
        let echoed = shows(&|hash| hash != empty, patience)?;
        press("backspace")?;
        if echoed && shows(&|hash| hash == empty, patience)? {
            return Ok(empty);
        }
        // A guest on a loaded host can be slower than this every time.
        patience = (patience * 2).min(ECHO_TIMEOUT_MAX);
    }
}

fn boot_desktop<S: InputSink>(
    session: &mut LeaseSession<S>,
    shell: &ShellInfo,
    opts: &LoginOpts,
    driver: DesktopDriver<'_>,
    timeout: Duration,
    waiting: &mut &'static str,
) -> Result<Value, GuestError> {
    let deadline = Instant::now() + timeout;
    *waiting = "the display manager to start";
    let check_cmd = "ps -ef 2>/dev/null || ps aux 2>/dev/null";
    let first = format!("{check_cmd}; {GREETER_CHECK}");
    let mut ps = exec_inline(session, &first, &shell.os, remaining(deadline)?, false)?;
    let mut plain_greeter = plain_greeter_setup(&ps.stdout);
    let no_x_yet = !has_proc(&ps.stdout, &["Xsgi", "Xradsgi", "Xorg"]);
    if no_x_yet && find_wm_process(&ps.stdout).is_none() {
        let flag = exec_inline(
            session,
            WINDOWSYSTEM_CHECK,
            &shell.os,
            remaining(deadline)?,
            false,
        )?;
        if flag.stdout.lines().any(|l| l.trim() == "NO_WINDOWSYSTEM") {
            return Err(GuestError::Unsupported(
                "windowsystem is off, so IRIX will not start X: in the guest run `chkconfig windowsystem on` and `/etc/init.d/xdm stop`, then run this again"
                    .into(),
            ));
        }
    }
    let dm_procs = ["xdm", "gdm", "kdm", "Xsgi", "Xorg"];
    // PsiTech's RAD4 server replaces SGI's under its own name.
    let x_procs = ["Xsgi", "Xradsgi", "Xorg"];

    let started_dm = if has_proc(&ps.stdout, &dm_procs) {
        false
    } else {
        let start_cmd = "if [ -x /etc/init.d/xdm ]; then /etc/init.d/xdm start; elif [ -x /usr/bin/X11/xdm ]; then /usr/bin/X11/xdm; else echo NO_XDM; fi";
        let start = exec_inline(session, start_cmd, &shell.os, remaining(deadline)?, false)?;
        if start.stdout.contains("NO_XDM") {
            return Err(GuestError::Protocol(
                "no display manager (xdm) found on guest".into(),
            ));
        }
        ps = exec_inline(session, check_cmd, &shell.os, remaining(deadline)?, false)?;
        if !has_proc(&ps.stdout, &dm_procs) {
            return Err(GuestError::Protocol(
                "display manager did not start on guest".into(),
            ));
        }
        true
    };

    let wm_process = if let Some(wm) = find_wm_process(&ps.stdout) {
        wm
    } else {
        *waiting = "the X server to start";
        while !has_proc(&ps.stdout, &x_procs) || has_proc(&ps.stdout, &["gfxinit"]) {
            std::thread::sleep(DESKTOP_POLL.min(remaining(deadline)?));
            ps = exec_inline(session, check_cmd, &shell.os, remaining(deadline)?, false)?;
        }

        // X's own greeter stops at the password field even for an account without one.
        let steps = [
            json!({ "action": "type", "text": opts.user }),
            json!({ "action": "key", "key": "enter" }),
            json!({ "action": "wait_ms", "ms": 200 }),
            json!({ "action": "type", "text": opts.password.as_deref().unwrap_or_default() }),
            json!({ "action": "key", "key": "enter" }),
        ];
        let mut empty = String::new();
        let mut retry_at = Instant::now();
        loop {
            // xdm can restart its greeter and forget what was typed.
            if Instant::now() >= retry_at {
                let frame = driver.screen.capture_frame(driver.head);
                if empty.is_empty() || frame.is_ok_and(|f| f.hash_hex() == empty) {
                    empty = wait_greeter(&driver, deadline, waiting)?;
                    ps = exec_inline(session, check_cmd, &shell.os, remaining(deadline)?, false)?;
                    if shell.os.starts_with("IRIX") && !has_proc(&ps.stdout, &["clogin"]) {
                        plain_greeter.get_or_insert("clogin is set up but not running");
                    }
                    driver
                        .executor
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .execute(driver.screen, driver.head, &steps)
                        .map_err(GuestError::Protocol)?;
                }
                retry_at = Instant::now() + LOGIN_RETRY;
                *waiting = "a window manager after typing the login (origami screen shot shows the greeter's answer)";
            }
            ps = exec_inline(session, check_cmd, &shell.os, remaining(deadline)?, false)?;
            if let Some(wm) = find_wm_process(&ps.stdout) {
                break wm;
            }
            std::thread::sleep(DESKTOP_POLL.min(remaining(deadline)?));
        }
    };

    *waiting = "the desktop screen to stop changing";
    let settled = wait_desktop_screen(&driver, deadline, "desktop")?;
    let mut reached = json!({
        "target": "desktop",
        "state": "desktop",
        "os": shell.os,
        "display_manager": "running",
        "started_dm": started_dm,
        "desktop_ready": true,
        "visual_stable": settled.stable,
        "frame_hash": settled.frame_hash,
        "wm_process": wm_process,
        "logged_in_user": opts.user,
    });
    if let Some(why) = plain_greeter {
        reached["warning"] = json!(format!("this IRIX shows the plain xdm login: {why}"));
    }
    Ok(reached)
}

/// Default timeout helper when callers omit `timeout_ms`.
pub fn timeout_or_default(ms: Option<u64>) -> Duration {
    ms.map(Duration::from_millis).unwrap_or(DEFAULT_TIMEOUT)
}

/// Push raw bytes into `remote_path` on the guest over the serial transport.
pub fn put_via_serial<S: InputSink>(
    session: &mut LeaseSession<S>,
    opts: &LoginOpts,
    data: &[u8],
    remote_path: &str,
    timeout: Duration,
) -> Result<Value, GuestError> {
    let shell = normalize_shell(session, opts, timeout)?;
    let enc = shell.preferred_encoding();
    let gzip = shell.has_gzip && data.len() >= 512;
    let res = serial_xfer::put_bytes(session, data, remote_path, enc, gzip)
        .map_err(|e| GuestError::Protocol(format!("serial put to {remote_path}: {e}")))?;
    Ok(json!({
        "path": remote_path,
        "transport": "serial",
        "bytes": res.bytes,
        "crc": res.crc,
        "encoding": res.encoding.as_str(),
        "gzip": res.gzip,
    }))
}

/// Pull raw bytes from `remote_path` on the guest over the serial transport.
pub fn get_via_serial<S: InputSink>(
    session: &mut LeaseSession<S>,
    opts: &LoginOpts,
    remote_path: &str,
    timeout: Duration,
) -> Result<(Vec<u8>, u32), GuestError> {
    let shell = normalize_shell(session, opts, timeout)?;
    let enc = shell.preferred_encoding();
    let gzip = shell.has_gzip;
    let (bytes, res) = serial_xfer::get_bytes(session, remote_path, enc, gzip)
        .map_err(|e| GuestError::Protocol(format!("serial get from {remote_path}: {e}")))?;
    let (crc, _) = cksum_bytes(&bytes);
    debug_assert_eq!(crc, res.crc);
    Ok((bytes, res.crc))
}

/// Read all bytes from `reader` into memory for serial transfer.
pub fn read_payload(reader: &mut dyn Read) -> Result<Vec<u8>, GuestError> {
    let mut data = Vec::new();
    reader
        .read_to_end(&mut data)
        .map_err(|e| GuestError::Io(e.to_string()))?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::{Config, Notice, RingWriter};
    use std::io;
    use std::sync::Mutex;

    #[test]
    fn stage1_classifies_all_prompt_classes() {
        let cases = [
            ("001c01-L1> ", GuestState::L1),
            ("L1> ", GuestState::L1),
            ("L1 ", GuestState::L1),
            (
                "System Maintenance Menu\n\nEnter Choice: ",
                GuestState::ArcsMenu,
            ),
            (
                "System Maintenance Menu\n1) Start System\n",
                GuestState::ArcsMenu,
            ),
            (">> ", GuestState::ArcsMonitor),
            ("Shell> ", GuestState::EfiShell),
            ("fs0:\\> ", GuestState::EfiShell),
            ("FS12:\\> ", GuestState::EfiShell),
            ("ELILO boot: ", GuestState::Elilo),
            ("POD 001c01-0> ", GuestState::Pod),
            ("sash: ", GuestState::Sash),
            ("TERM = (vt100) ", GuestState::Tset),
            ("Password: ", GuestState::Password),
            ("octane login: ", GuestState::Login),
            ("[root@host ~]# ", GuestState::UnixShell),
            ("user@box:~$ ", GuestState::UnixShell),
            ("iris% ", GuestState::UnixShell),
            ("ORIGAMIsh> ", GuestState::UnixShell),
            ("Loading kernel...", GuestState::Unknown),
        ];
        for (tail, expected) in cases {
            let got = classify_console(tail);
            assert_eq!(got.state, expected, "tail={tail:?} got={got:?}");
            assert!(got.offset <= tail.len());
        }
        let log_line = classify_console("L1 cache parity error on CPU 0");
        assert_eq!(log_line.state, GuestState::Unknown);
    }

    #[test]
    fn transport_auto_selection_priority_and_pull_restrictions() {
        let full = TransportProbe {
            nfs_available: true,
            ssh_available: true,
            has_tape: true,
            has_cdrom: true,
        };
        assert_eq!(
            select_cp_transport(CpTransport::Auto, CpDirection::Push, &full).unwrap(),
            CpTransport::Nfs
        );
        let no_nfs = TransportProbe {
            nfs_available: false,
            ..full
        };
        assert_eq!(
            select_cp_transport(CpTransport::Auto, CpDirection::Push, &no_nfs).unwrap(),
            CpTransport::Ssh
        );
        let tape_only = TransportProbe {
            has_tape: true,
            ..Default::default()
        };
        assert_eq!(
            select_cp_transport(CpTransport::Auto, CpDirection::Push, &tape_only).unwrap(),
            CpTransport::Serial
        );
        assert_eq!(
            select_cp_transport(CpTransport::Auto, CpDirection::Pull, &tape_only).unwrap(),
            CpTransport::Serial
        );
        let cd_only = TransportProbe {
            has_cdrom: true,
            ..Default::default()
        };
        assert_eq!(
            select_cp_transport(CpTransport::Auto, CpDirection::Push, &cd_only).unwrap(),
            CpTransport::Cdrom
        );
        assert_eq!(
            select_cp_transport(CpTransport::Auto, CpDirection::Pull, &cd_only).unwrap(),
            CpTransport::Serial
        );
        assert!(select_cp_transport(CpTransport::Cdrom, CpDirection::Pull, &cd_only).is_err());
        assert_eq!(
            select_cp_transport(
                CpTransport::Auto,
                CpDirection::Push,
                &TransportProbe::default()
            )
            .unwrap(),
            CpTransport::Serial
        );
    }

    struct MockResponder {
        writer: Arc<Mutex<RingWriter>>,
        pending: String,
        state: &'static str,
        dm_running: bool,
        wm_running: bool,
        x_server: &'static str,
        window_off: bool,
        lines: usize,
    }

    struct MockSink(Arc<Mutex<MockResponder>>);

    impl InputSink for MockSink {
        fn write_input(&mut self, data: &[u8], _timeout: Duration) -> io::Result<()> {
            let mut r = self.0.lock().unwrap();
            let s = String::from_utf8_lossy(data);
            r.pending.push_str(&s);
            let mut emit = String::new();
            if r.pending.contains('\x03') {
                r.pending.clear();
                emit.push_str(&format!("^C\r\n{NORMALIZED_PROMPT}"));
            }
            while let Some(pos) = r.pending.find(['\r', '\n']) {
                let line = r.pending[..pos].to_owned();
                r.pending.drain(..=pos);
                r.lines += 1;
                assert!(
                    line.len() < 256,
                    "guest line exceeded IRIX MAX_CANON=256 ({} bytes): {line:?}",
                    line.len()
                );
                emit.push_str(&format!("{line}\r\n"));
                match r.state {
                    "arcs-menu" if line.trim() == "1" => {
                        r.state = "login";
                        emit.push_str("IRIX login: ");
                    }
                    "arcs-menu" if line.trim() == "5" => {
                        r.state = "arcs-monitor";
                        emit.push_str(">> ");
                    }
                    "arcs-monitor" if line.trim() == "boot" => {
                        r.state = "login";
                        emit.push_str("IRIX login: ");
                    }
                    "login" => {
                        r.state = "tset";
                        emit.push_str("TERM = (vt100) ");
                    }
                    "tset" => {
                        r.state = "shell";
                        emit.push_str("iris# ");
                    }
                    "shell" => {
                        if line.is_empty() {
                            emit.push_str(NORMALIZED_PROMPT);
                        } else if line.trim() == "/bin/sh" {
                            emit.push_str("$ ");
                        } else if line.contains("PS1='ORIGAMI''sh> '") {
                            let stripped = line.replace("''", "");
                            if stripped.contains("_OP_") {
                                let op = extract_tok(&stripped, "_OP_");
                                emit.push_str(&format!("{op}\r\n"));
                            }
                            emit.push_str(NORMALIZED_PROMPT);
                        } else if line.starts_with("uname -s") {
                            emit.push_str(&format!("IRIX64\r\n{NORMALIZED_PROMPT}"));
                        } else if line.contains("&&echo GZIP=1") {
                            emit.push_str(&format!("GZIP=0\r\n{NORMALIZED_PROMPT}"));
                        } else if line.contains("&&echo UU=1") {
                            emit.push_str(&format!("UU=1\r\n{NORMALIZED_PROMPT}"));
                        } else if line.contains("&&echo B64=1") {
                            emit.push_str(&format!("B64=1\r\n{NORMALIZED_PROMPT}"));
                        } else if line.contains("&&echo CKSUM=1") {
                            emit.push_str(&format!("CKSUM=1\r\n{NORMALIZED_PROMPT}"));
                        } else if line.contains("sleep 1000") {
                        } else if line.replace("''", "").contains("_OB_") {
                            let stripped = line.replace("''", "");
                            let xb = extract_tok(&stripped, "_OB_");
                            let xe = extract_tok(&stripped, "_OE_");
                            if line.contains("ps -ef") {
                                let mut out = String::from("root 1 0 0 init\r\n");
                                if r.dm_running {
                                    out.push_str("root 100 1 0 /usr/bin/X11/xdm\r\n");
                                    out.push_str(&format!("root 101 100 0 {} -bs\r\n", r.x_server));
                                }
                                if r.wm_running {
                                    out.push_str("root 200 100 0 /usr/bin/X11/4Dwm\r\n");
                                }
                                emit.push_str(&format!(
                                    "{xb}\r\n{out}{xe}0\r\n{NORMALIZED_PROMPT}"
                                ));
                            } else if r.window_off && line.contains("chkconfig windowsystem ||") {
                                emit.push_str(&format!(
                                    "{xb}\r\nNO_WINDOWSYSTEM\r\n{xe}0\r\n{NORMALIZED_PROMPT}"
                                ));
                            } else if line.contains("/etc/init.d/xdm start") {
                                r.dm_running = true;
                                emit.push_str(&format!("{xb}\r\n{xe}0\r\n{NORMALIZED_PROMPT}"));
                            } else if line.contains("exit 42") {
                                emit.push_str(&format!(
                                    "{xb}\r\nboom\r\n{xe}42\r\n{NORMALIZED_PROMPT}"
                                ));
                            } else {
                                emit.push_str(&format!(
                                    "{xb}\r\nok\r\n{xe}0\r\n{NORMALIZED_PROMPT}"
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !emit.is_empty() {
                r.writer.lock().unwrap().append(emit.as_bytes());
            }
            Ok(())
        }
    }

    fn extract_tok(s: &str, prefix: &str) -> String {
        let start = s.find(prefix).unwrap();
        let rest = &s[start..];
        let end = rest
            .find(';')
            .or_else(|| rest.find('$'))
            .or_else(|| rest.find('\r'))
            .or_else(|| rest.find('\n'))
            .unwrap_or(rest.len());
        rest[..end].trim().to_owned()
    }

    fn setup_broker(
        initial: &'static str,
        banner: &[u8],
    ) -> (Arc<Broker<MockSink>>, Arc<Mutex<MockResponder>>) {
        let (writer_tmp, _ring_tmp) = crate::broker::ring::new(1024);
        let state = Arc::new(Mutex::new(MockResponder {
            writer: Arc::new(Mutex::new(writer_tmp)),
            pending: String::new(),
            state: initial,
            dm_running: false,
            wm_running: false,
            x_server: "/usr/bin/X11/Xsgi",
            window_off: false,
            lines: 0,
        }));
        let (broker, mut writer) = Broker::new(Config::default(), b"", MockSink(state.clone()));
        writer.append(banner);
        state.lock().unwrap().writer = Arc::new(Mutex::new(writer));
        (broker, state)
    }

    #[test]
    fn a_command_that_times_out_leaves_the_shell_free() {
        let (broker, _state) = setup_broker("shell", b"ORIGAMIsh> ");
        let mut session = LeaseSession::acquire(&broker, None, false).unwrap();
        let mut run = |cmd, ms| {
            exec(
                &mut session,
                cmd,
                &LoginOpts::default(),
                Duration::from_millis(ms),
            )
        };
        let err = run("sleep 1000", 500).unwrap_err().to_string();
        assert!(err.contains("was interrupted"), "{err}");
        assert_eq!(run("ps -ef", 5000).unwrap().exit_code, 0);
    }

    #[test]
    fn a_prompt_from_before_a_restart_is_ignored() {
        let state = Arc::new(Mutex::new(MockResponder {
            writer: Arc::new(Mutex::new(crate::broker::ring::new(1024).0)),
            pending: String::new(),
            state: "shell",
            dm_running: false,
            wm_running: false,
            x_server: "/usr/bin/X11/Xsgi",
            window_off: false,
            lines: 0,
        }));
        let (broker, mut writer) = Broker::new(Config::default(), b"ORIGAMIsh> ", MockSink(state));
        assert_eq!(classify_broker(&broker).state, GuestState::Unknown);
        writer.append(b"ORIGAMIsh> ");
        assert_eq!(classify_broker(&broker).state, GuestState::UnixShell);
        broker.mark_boot();
        assert_eq!(classify_broker(&broker).state, GuestState::Unknown);
    }

    struct MockDesktopScreen {
        state: Arc<Mutex<MockResponder>>,
        typed: Mutex<Vec<origami_engine::Key>>,
        saw_enter: Mutex<usize>,
        /// Captures left before the greeter shows; keys before that are lost.
        blank: Mutex<usize>,
        field: Mutex<u8>,
    }

    impl ScreenSource for MockDesktopScreen {
        fn capture_frame(&self, _head: u32) -> Result<crate::input::RgbFrame, String> {
            let wm = self.state.lock().unwrap().wm_running;
            let mut blank = self.blank.lock().unwrap();
            let px = if wm {
                [30u8, 120, 200]
            } else if *blank > 0 {
                *blank -= 1;
                [0; 3]
            } else {
                [10u8, 20, 30 + *self.field.lock().unwrap()]
            };
            crate::input::RgbFrame::new(2, 2, px.repeat(4))
        }

        fn send_input(&self, events: &[origami_engine::InputEvent]) -> Result<(), String> {
            if *self.blank.lock().unwrap() > 0 {
                return Ok(());
            }
            let mut typed = self.typed.lock().unwrap();
            let mut field = self.field.lock().unwrap();
            let mut enters = self.saw_enter.lock().unwrap();
            for ev in events {
                if let origami_engine::InputEvent::Key { key, down: true } = *ev {
                    if key == origami_engine::Key::Backspace {
                        *field = field.saturating_sub(1);
                        typed.pop();
                    } else if key != origami_engine::Key::ShiftLeft {
                        *field += 1;
                        typed.push(key);
                    }
                    if key == origami_engine::Key::Enter {
                        *enters += 1;
                        if *enters >= 2 {
                            self.state.lock().unwrap().wm_running = true;
                        }
                    }
                }
            }
            Ok(())
        }
    }

    fn fast_executor() -> Mutex<InputExecutor> {
        let mut exec = InputExecutor::default();
        exec.pacing = crate::input::PacingPolicy {
            burst_pause: Duration::ZERO,
            press_hold: Duration::ZERO,
            ..crate::input::PacingPolicy::default()
        };
        exec.steer = crate::input::SteerOpts {
            settle: Duration::ZERO,
            ..crate::input::SteerOpts::default()
        };
        Mutex::new(exec)
    }

    #[test]
    fn boot_to_prom_shell_desktop_and_lease_takeover() {
        let (broker, state) =
            setup_broker("arcs-menu", b"System Maintenance Menu\r\nEnter Choice: ");

        let notices = Arc::new(Mutex::new(Vec::new()));
        let notices_cb = notices.clone();
        let viewer = broker.connect(Some(Arc::new(move |n: Notice| {
            notices_cb.lock().unwrap().push(n);
        })));
        viewer.lease().unwrap();

        let err = LeaseSession::acquire(&broker, None, false).err().unwrap();
        assert!(matches!(err, GuestError::LeaseHeld(id) if id == viewer.id().0));

        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        assert_eq!(
            *notices.lock().unwrap(),
            vec![Notice::LeaseBroken { ctrl_u: false }]
        );

        let prom = boot_to(
            &mut sess,
            BootTarget::Prom,
            &LoginOpts::default(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(prom["state"], "arcs-monitor");

        let shell = boot_to(
            &mut sess,
            BootTarget::Shell,
            &LoginOpts::default(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(shell["state"], "unix-shell");
        assert_eq!(shell["os"], "IRIX64");

        let res = exec(
            &mut sess,
            "echo boom; exit 42",
            &LoginOpts::default(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(res.stdout, "boom\n");
        assert_eq!(res.exit_code, 42);
        assert!(!res.staged);

        // Without a display attached, desktop boot fails honestly.
        let no_disp = boot_to(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(matches!(no_disp, GuestError::Unsupported(_)));
        assert!(no_disp.to_string().contains("--display shm"), "{no_disp}");

        let screen = MockDesktopScreen {
            state: state.clone(),
            typed: Mutex::new(Vec::new()),
            saw_enter: Mutex::new(0),
            blank: Mutex::new(0),
            field: Mutex::new(0),
        };
        let executor = fast_executor();
        let login = LoginOpts {
            user: "root".into(),
            password: Some("pw".into()),
        };
        let desk = boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &login,
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 10,
                poll_ms: 5,
            }),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(desk["state"], "desktop");
        assert_eq!(desk["display_manager"], "running");
        assert_eq!(desk["started_dm"], true);
        assert_eq!(desk["desktop_ready"], true);
        assert_eq!(desk["visual_stable"], true);
        assert_eq!(desk["wm_process"], "4Dwm");
        assert_eq!(desk["logged_in_user"], "root");
        assert!(desk["frame_hash"].as_str().is_some_and(|h| h.len() == 16));
        assert!(desk.get("visual_confirm").is_none());

        use origami_engine::Key;
        assert_eq!(
            *screen.typed.lock().unwrap(),
            vec![
                Key::R,
                Key::O,
                Key::O,
                Key::T,
                Key::Enter,
                Key::P,
                Key::W,
                Key::Enter
            ]
        );

        // A command right below INLINE_CMD_LIMIT must stay well under MAX_CANON=256.
        let near_limit = format!("echo {}", "a".repeat(INLINE_CMD_LIMIT - 6));
        assert_eq!(near_limit.len(), INLINE_CMD_LIMIT - 1);
        let ok = exec(
            &mut sess,
            &near_limit,
            &LoginOpts::default(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(!ok.staged);
    }

    #[test]
    fn a_plain_xdm_greeter_is_explained() {
        assert_eq!(plain_greeter_setup("root 1 xdm\n"), None);
        let missing = plain_greeter_setup("root 1 xdm\r\nNO_CLOGIN\r\nNO_VISUALLOGIN\r\n");
        assert!(missing.unwrap().contains("clogin is missing"));
        assert!(plain_greeter_setup("NO_VISUALLOGIN\n")
            .unwrap()
            .contains("chkconfig"));
    }

    #[test]
    fn desktop_boot_supports_passwordless_root_login() {
        let (broker, state) = setup_broker("shell", b"ORIGAMIsh> ");
        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        let screen = MockDesktopScreen {
            state,
            typed: Mutex::new(Vec::new()),
            saw_enter: Mutex::new(0),
            blank: Mutex::new(20),
            field: Mutex::new(0),
        };
        let executor = fast_executor();
        let desk = boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 10,
                poll_ms: 5,
            }),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(desk["desktop_ready"], true);
        assert_eq!(desk["wm_process"], "4Dwm");
        assert_eq!(desk["logged_in_user"], "root");
        use origami_engine::Key;
        assert_eq!(
            *screen.typed.lock().unwrap(),
            vec![Key::R, Key::O, Key::O, Key::T, Key::Enter, Key::Enter]
        );
    }

    #[test]
    fn a_desktop_timeout_names_the_wait_and_the_console_state() {
        let (broker, state) = setup_broker("shell", b"ORIGAMIsh> ");
        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        // A greeter that takes no keys.
        let screen = MockDesktopScreen {
            state,
            typed: Mutex::new(Vec::new()),
            saw_enter: Mutex::new(0),
            blank: Mutex::new(usize::MAX),
            field: Mutex::new(0),
        };
        let executor = fast_executor();
        let error = boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 10,
                poll_ms: 5,
            }),
            Duration::from_secs(3),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("waiting for the greeter"), "{error}");
        assert!(error.contains("console last seen: unix-shell"), "{error}");
    }

    #[test]
    fn desktop_boot_accepts_the_rad4_x_server() {
        let (broker, state) = setup_broker("shell", b"ORIGAMIsh> ");
        state.lock().unwrap().x_server = "/var/rad4/Xradsgi";
        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        let screen = MockDesktopScreen {
            state,
            typed: Mutex::new(Vec::new()),
            saw_enter: Mutex::new(0),
            blank: Mutex::new(0),
            field: Mutex::new(0),
        };
        let executor = fast_executor();
        let desk = boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 10,
                poll_ms: 5,
            }),
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(desk["wm_process"], "4Dwm");
    }

    #[test]
    fn a_console_without_a_prompt_is_named_in_the_timeout() {
        let (broker, _state) = setup_broker("busy", b"still compiling\r\n");
        let mut session = LeaseSession::acquire(&broker, None, false).unwrap();
        let error = exec(
            &mut session,
            "ps -ef",
            &LoginOpts::default(),
            Duration::from_millis(300),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no shell or login prompt"), "{error}");
    }

    /// A greeter that echoes the first key late and loses the BackSpace after it.
    struct LateEcho {
        screen: MockDesktopScreen,
        held: Mutex<(bool, Option<origami_engine::InputEvent>)>,
    }

    impl ScreenSource for LateEcho {
        fn capture_frame(&self, head: u32) -> Result<crate::input::RgbFrame, String> {
            self.screen.capture_frame(head)
        }

        fn send_input(&self, events: &[origami_engine::InputEvent]) -> Result<(), String> {
            use origami_engine::{InputEvent, Key};
            let mut held = self.held.lock().unwrap();
            for &event in events {
                let InputEvent::Key { key, down: true } = event else {
                    continue;
                };
                if !held.0 && key != Key::Backspace {
                    *held = (true, Some(event));
                } else if let Some(late) = held.1.take() {
                    self.screen.send_input(&[late])?;
                } else {
                    self.screen.send_input(&[event])?;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn a_probe_echoed_late_is_not_left_in_the_login_field() {
        let (broker, state) = setup_broker("shell", b"ORIGAMIsh> ");
        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        let screen = LateEcho {
            screen: MockDesktopScreen {
                state,
                typed: Mutex::new(Vec::new()),
                saw_enter: Mutex::new(0),
                blank: Mutex::new(0),
                field: Mutex::new(0),
            },
            held: Mutex::new((false, None)),
        };
        let executor = fast_executor();
        boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 10,
                poll_ms: 5,
            }),
            Duration::from_secs(8),
        )
        .unwrap();
        use origami_engine::Key;
        assert_eq!(
            *screen.screen.typed.lock().unwrap(),
            vec![Key::R, Key::O, Key::O, Key::T, Key::Enter, Key::Enter]
        );
    }

    /// A greeter that shows every key a fixed time after it was typed.
    struct SlowEcho {
        screen: Arc<MockDesktopScreen>,
        delay: Duration,
        keys: Mutex<std::sync::mpsc::Sender<(Instant, origami_engine::InputEvent)>>,
    }

    impl SlowEcho {
        fn new(screen: MockDesktopScreen, delay: Duration) -> Self {
            let screen = Arc::new(screen);
            let (keys, typed) = std::sync::mpsc::channel::<(Instant, _)>();
            let shown = screen.clone();
            std::thread::spawn(move || {
                for (at, event) in typed {
                    std::thread::sleep(at.saturating_duration_since(Instant::now()));
                    shown.send_input(&[event]).unwrap();
                }
            });
            let keys = Mutex::new(keys);
            Self {
                screen,
                delay,
                keys,
            }
        }
    }

    impl ScreenSource for SlowEcho {
        fn capture_frame(&self, head: u32) -> Result<crate::input::RgbFrame, String> {
            self.screen.capture_frame(head)
        }

        fn send_input(&self, events: &[origami_engine::InputEvent]) -> Result<(), String> {
            let at = Instant::now() + self.delay;
            let keys = self.keys.lock().unwrap();
            for &event in events {
                keys.send((at, event)).unwrap();
            }
            Ok(())
        }
    }

    #[test]
    fn a_greeter_slower_than_the_first_wait_is_still_logged_in_to() {
        let (broker, state) = setup_broker("shell", b"ORIGAMIsh> ");
        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        let greeter = MockDesktopScreen {
            state,
            typed: Mutex::new(Vec::new()),
            saw_enter: Mutex::new(0),
            blank: Mutex::new(0),
            field: Mutex::new(0),
        };
        let screen = SlowEcho::new(greeter, ECHO_TIMEOUT * 3 / 2);
        let executor = fast_executor();
        let desk = boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 300,
                poll_ms: 5,
            }),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(desk["wm_process"], "4Dwm");
    }

    #[test]
    fn a_prompt_under_a_kernel_message_is_asked_for_again() {
        let (broker, _state) = setup_broker(
            "shell",
            b"ORIGAMIsh> WARNING: CPU 0 hasn't seen a scheduler clock interrupt\r\n         Probably caused by splhi\r\n",
        );
        let mut sess = LeaseSession::acquire(&broker, None, false).unwrap();
        let shell = boot_to(
            &mut sess,
            BootTarget::Shell,
            &LoginOpts::default(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(shell["state"], "unix-shell");
    }

    #[test]
    fn a_quiet_console_that_is_not_up_gets_no_key() {
        for banner in [
            "Starting up the system...\r\n",
            "IRIS console login: root\r\nThe system is shutting down.\r\n",
            "The system is coming up.\r\nChecking filesystem\r\n",
        ] {
            let (broker, state) = setup_broker("busy", banner.as_bytes());
            let mut sess = LeaseSession::acquire(&broker, None, false).unwrap();
            boot_to(
                &mut sess,
                BootTarget::Shell,
                &LoginOpts::default(),
                Duration::from_millis(900),
            )
            .unwrap_err();
            assert_eq!(state.lock().unwrap().lines, 0, "{banner}");
        }
    }

    #[test]
    fn desktop_boot_refuses_at_once_when_windowsystem_is_off() {
        let (broker, state) = setup_broker("shell", b"ORIGAMIsh> ");
        state.lock().unwrap().window_off = true;
        let mut sess = LeaseSession::acquire(&broker, None, true).unwrap();
        let screen = MockDesktopScreen {
            state: state.clone(),
            typed: Mutex::new(Vec::new()),
            saw_enter: Mutex::new(0),
            blank: Mutex::new(0),
            field: Mutex::new(0),
        };
        let executor = fast_executor();
        let error = boot_to_with_desktop(
            &mut sess,
            BootTarget::Desktop,
            &LoginOpts::default(),
            Some(DesktopDriver {
                screen: &screen,
                executor: &executor,
                head: 0,
                quiet_ms: 10,
                poll_ms: 5,
            }),
            Duration::from_secs(5),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("windowsystem is off"), "{error}");
        assert!(!state.lock().unwrap().dm_running);
    }
}
