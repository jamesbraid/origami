//! What the runner answers on its control socket.

use crate::broker::{pump, Broker, ConnId, Connection, InputError, Notice, Notifier, Reader};
use crate::link::{Link, LinkSink};
use origami_engine::{Control, RunState, Session, Stop};
use origami_protocol::{
    BootOffsetData, Conn, ConsoleData, ErrorKind, Event, EventSender, Handler, Outcome, RawStream,
    Reply, Request, Verb,
};
use serde_json::json;
use std::collections::HashMap;
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// The only console a QEMU machine has.
const LINE: &str = "console";

/// Bytes `serial-read` returns when the caller names no limit.
const READ_DEFAULT: usize = 64 * 1024;

type Slot = Arc<ConsoleSlot>;

/// One control connection's place at the console: its broker connection,
/// made on first use, and the reader a `console` request set up.
struct ConsoleSlot {
    conn: Mutex<Option<Connection<LinkSink>>>,
    reader: Mutex<Option<Reader>>,
}

#[derive(Clone, Debug, Default)]
struct StatusMeta {
    id: String,
    name: String,
    dir: String,
    preset: String,
    forwards: Vec<String>,
    ephemeral: bool,
    state_dir: Option<String>,
}

impl StatusMeta {
    fn from_dirs(base_dir: &Path, state_dir: &Path, ephemeral: bool) -> Self {
        let (_, canonical) = origami_machine::control::session_identity(base_dir)
            .unwrap_or_else(|_| (String::new(), base_dir.to_path_buf()));
        let (id, canonical_state) = origami_machine::control::session_identity(state_dir)
            .unwrap_or_else(|_| (String::new(), state_dir.to_path_buf()));
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (preset, forwards) = origami_machine::read_machine(&canonical)
            .map(|file| {
                let forwards = file
                    .network
                    .forward
                    .into_iter()
                    .map(|f| format!("{}->{}/{}", f.host_port, f.guest_port, f.protocol))
                    .collect();
                (file.machine.model, forwards)
            })
            .unwrap_or_default();
        Self {
            id,
            name,
            dir: canonical.display().to_string(),
            preset,
            forwards,
            ephemeral,
            state_dir: ephemeral.then(|| canonical_state.display().to_string()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct StatusPorts {
    control: u16,
    console: u16,
    qmp: u16,
}

pub struct Host {
    session: Arc<dyn Session>,
    broker: Arc<Broker<LinkSink>>,
    link: Arc<Link>,
    /// Removable drives by guest name; the first is the default.
    cdroms: Vec<String>,
    engine: String,
    dir: Option<PathBuf>,
    meta: StatusMeta,
    ports: Mutex<StatusPorts>,
    shots: AtomicU64,
    me: Weak<Host>,
    slots: Mutex<HashMap<u64, Slot>>,
    events: Mutex<Option<EventSender>>,
}

impl Host {
    pub fn new(
        engine: &str,
        session: Arc<dyn Session>,
        broker: Arc<Broker<LinkSink>>,
        link: Arc<Link>,
        cdroms: Vec<String>,
    ) -> Arc<Host> {
        Arc::new_cyclic(|me| Host {
            session,
            broker,
            link,
            cdroms,
            engine: engine.into(),
            dir: None,
            meta: StatusMeta::default(),
            ports: Mutex::default(),
            shots: AtomicU64::new(0),
            me: me.clone(),
            slots: Mutex::default(),
            events: Mutex::default(),
        })
    }

    pub fn with_dir(
        engine: &str,
        dir: &Path,
        session: Arc<dyn Session>,
        broker: Arc<Broker<LinkSink>>,
        link: Arc<Link>,
        cdroms: Vec<String>,
    ) -> Arc<Host> {
        Self::with_dirs(engine, dir, dir, false, session, broker, link, cdroms)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_dirs(
        engine: &str,
        base_dir: &Path,
        state_dir: &Path,
        ephemeral: bool,
        session: Arc<dyn Session>,
        broker: Arc<Broker<LinkSink>>,
        link: Arc<Link>,
        cdroms: Vec<String>,
    ) -> Arc<Host> {
        Arc::new_cyclic(|me| Host {
            session,
            broker,
            link,
            cdroms,
            engine: engine.into(),
            dir: Some(state_dir.to_path_buf()),
            meta: StatusMeta::from_dirs(base_dir, state_dir, ephemeral),
            ports: Mutex::default(),
            shots: AtomicU64::new(0),
            me: me.clone(),
            slots: Mutex::default(),
            events: Mutex::default(),
        })
    }

    pub fn set_ports(&self, control: u16, console: u16, qmp: u16) {
        *self.ports.lock().unwrap_or_else(|e| e.into_inner()) = StatusPorts {
            control,
            console,
            qmp,
        };
    }

    pub fn set_events(&self, events: EventSender) {
        *self.events.lock().unwrap_or_else(|e| e.into_inner()) = Some(events);
    }

    pub fn broker(&self) -> &Arc<Broker<LinkSink>> {
        &self.broker
    }

    pub fn link(&self) -> &Arc<Link> {
        &self.link
    }

    /// Broadcast a state change event to all SSE subscribers.
    pub fn state_changed(&self, state: &str) {
        let ev = Event::StateChanged {
            state: state.into(),
        };
        self.broadcast(&ev);
    }

    fn broadcast(&self, ev: &Event) {
        let sender = self
            .events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(sender) = sender {
            let _ = sender.send(ev);
        }
    }

    /// Broadcast a broker notice tagged with control connection `id`.
    fn deliver(&self, id: u64, n: Notice) {
        let ev = match n {
            Notice::InputDropped { holder } => Event::Notice {
                line: LINE.into(),
                text: format!(
                    "another client holds the console (connection {}); your input is ignored",
                    holder.0
                ),
                conn: id,
            },
            Notice::LeaseBroken { ctrl_u } => Event::LeaseLost {
                line: LINE.into(),
                reason: "another client broke the lease".into(),
                ctrl_u,
                conn: id,
            },
        };
        self.broadcast(&ev);
    }

    fn slot(&self, conn: &Conn) -> Slot {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots
            .entry(conn.id)
            .or_insert_with(|| {
                let (me, id) = (self.me.clone(), conn.id);
                let notifier: Arc<dyn Notifier> = Arc::new(move |n: Notice| {
                    if let Some(host) = me.upgrade() {
                        host.deliver(id, n);
                    }
                });
                Arc::new(ConsoleSlot {
                    conn: Mutex::new(Some(self.broker.connect(Some(notifier)))),
                    reader: Mutex::new(None),
                })
            })
            .clone()
    }

    fn on_console<T>(
        &self,
        conn: &Conn,
        f: impl FnOnce(&Connection<LinkSink>) -> Result<T, InputError>,
    ) -> Result<T, Reply> {
        self.link
            .ensure()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("console: {e}")))?;
        let slot = self.slot(conn);
        let guard = slot.conn.lock().unwrap_or_else(|e| e.into_inner());
        let c = guard
            .as_ref()
            .ok_or_else(|| Reply::err(ErrorKind::Io, "this connection is in raw console mode"))?;
        f(c).map_err(input_error)
    }

    fn state(&self) -> RunState {
        self.session.status().state
    }

    fn handle_inner(&self, conn: &Conn, req: Request) -> Result<Outcome, Reply> {
        let ok = |r: Reply| Ok(Outcome::Reply(r));
        match req {
            Request::Ping {} => ok(Reply::ok()),
            Request::Status {} => {
                let facts = self.session.status();
                let problem = if matches!(facts.state, RunState::Paused) {
                    self.session.run_problem()
                } else {
                    None
                };
                let ports = *self.ports.lock().unwrap_or_else(|e| e.into_inner());
                let mut status = json!({
                    "id": self.meta.id,
                    "name": self.meta.name,
                    "dir": self.meta.dir,
                    "preset": self.meta.preset,
                    "ephemeral": self.meta.ephemeral,
                    "ports": {
                        "control": ports.control,
                        "console": ports.console,
                        "qmp": ports.qmp,
                        "forwards": self.meta.forwards,
                    },
                    "state": state_name(&facts.state),
                    "qemu_pid": facts.pid,
                    "pid": std::process::id(),
                    "engine": self.engine,
                    "boot_offset": self.broker.boot_offset(),
                    "problem": problem,
                });
                if let Some(state_dir) = &self.meta.state_dir {
                    status["state_dir"] = json!(state_dir);
                }
                ok(Reply::data(status))
            }
            Request::Quit {} => {
                self.stop_clean(None)?;
                ok(Reply::ok())
            }
            Request::Stop { clean, timeout } => {
                if clean {
                    self.stop_clean(timeout.map(Duration::from_secs))?;
                } else {
                    self.stop_in_background(Stop::Force);
                }
                ok(Reply::ok())
            }
            Request::SerialSend { data } => {
                let sent = self.on_console(conn, |c| c.send(data.as_bytes()))?;
                match sent {
                    crate::broker::SendOutcome::Sent => ok(Reply::ok()),
                    crate::broker::SendOutcome::Dropped => ok(Reply::err(
                        ErrorKind::LeaseHeld,
                        "another client holds the console",
                    )),
                }
            }
            Request::SerialRead { since, max } => {
                let mut reader = self
                    .broker
                    .reader_at(since.unwrap_or(self.broker.ring().head()));
                self.link_ensure()?;
                let mut buf = vec![0u8; max.unwrap_or(READ_DEFAULT).min(1 << 20)];
                let o = reader.read(&mut buf);
                ok(Reply::data(json!({
                    "data": String::from_utf8_lossy(&buf[..o.n]),
                    "next": reader.offset(),
                    "dropped": o.dropped,
                    "eof": o.eof,
                })))
            }
            Request::WaitSerial {
                pattern,
                timeout_ms,
                since,
            } => {
                let mut reader = self
                    .broker
                    .reader_at(since.unwrap_or(self.broker.ring().head()));
                self.link_ensure()?;
                match reader.wait_for(pattern.as_bytes(), Duration::from_millis(timeout_ms)) {
                    crate::broker::WaitResult::Found(offset) => {
                        ok(Reply::data(json!({ "offset": offset })))
                    }
                    crate::broker::WaitResult::Timeout => {
                        ok(Reply::err(ErrorKind::Timeout, "the pattern did not appear"))
                    }
                    crate::broker::WaitResult::Eof => {
                        ok(Reply::err(ErrorKind::NotRunning, "the console ended"))
                    }
                }
            }
            Request::Screenshot { head, path } => {
                self.session
                    .screendump(head as usize, Path::new(&path))
                    .map_err(engine_error)?;
                ok(Reply::ok())
            }
            Request::CdromLoad { path, drive } => {
                let drive = self.drive(drive)?;
                self.session
                    .media(&drive, Some(Path::new(&path)))
                    .map_err(engine_error)?;
                ok(Reply::ok())
            }
            Request::CdromEject { drive } => {
                let drive = self.drive(drive)?;
                self.session.media(&drive, None).map_err(engine_error)?;
                ok(Reply::ok())
            }
            Request::Reset {} => {
                self.link_ensure()?;
                let boot_offset = self.broker.mark_boot();
                self.session.control(Control::Reset).map_err(engine_error)?;
                ok(Reply::data(BootOffsetData { boot_offset }))
            }
            Request::PowerButton {} => self.control(Control::PowerButton),
            Request::Nmi {} => self.control(Control::Nmi),
            Request::Pause {} => self.control(Control::Pause),
            Request::Resume {} => self.control(Control::Resume),
            Request::SetAudioMuted { muted } => {
                if !self.session.can_mute_host_audio() {
                    return ok(Reply::err(
                        ErrorKind::Unsupported,
                        "host audio mute is not available",
                    ));
                }
                self.session
                    .set_host_audio_muted(muted)
                    .map_err(engine_error)?;
                ok(Reply::ok())
            }
            Request::Cont {} => {
                if self.state() != RunState::Prelaunch {
                    return ok(Reply::err(
                        ErrorKind::Engine,
                        "the machine was not started paused",
                    ));
                }
                self.link_ensure()?;
                // Mark first: output the guest writes the instant it runs
                // belongs to the boot.
                let boot_offset = self.broker.mark_boot();
                self.session
                    .control(Control::Resume)
                    .map_err(engine_error)?;
                ok(Reply::data(BootOffsetData { boot_offset }))
            }
            Request::Console { line, lease, from } => {
                if !line.is_empty() && line != LINE {
                    return ok(Reply::err(
                        ErrorKind::BadRequest,
                        format!("no console named {line}"),
                    ));
                }
                // Place the reader before connecting: the guest may speak the
                // moment the runner does.
                let reader = self
                    .broker
                    .reader_at(from.unwrap_or(self.broker.ring().head()));
                let leased = self.on_console(conn, |c| {
                    if lease {
                        c.lease()?;
                    }
                    Ok(c.holds_lease())
                })?;
                let start = reader.offset();
                *self
                    .slot(conn)
                    .reader
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(reader);
                Ok(Outcome::Raw(Reply::data(ConsoleData {
                    start,
                    live_from: self.broker.live_from(),
                    leased,
                    conn: conn.id,
                })))
            }
            Request::Lease { .. } => {
                let g = self.on_console(conn, |c| c.lease())?;
                ok(Reply::data(
                    json!({"offset": g.offset, "input_seq": g.input_seq}),
                ))
            }
            Request::Release { .. } => {
                let i = self.on_console(conn, |c| c.release())?;
                ok(Reply::data(json!({ "ctrl_u": i.ctrl_u })))
            }
            Request::BreakLease { .. } => {
                let old = self.broker.break_lease().map_err(input_error)?;
                ok(Reply::data(json!({ "broken": old.map(|c: ConnId| c.0) })))
            }
        }
    }

    fn link_ensure(&self) -> Result<(), Reply> {
        self.link
            .ensure()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("console: {e}")))
    }

    fn control(&self, c: Control) -> Result<Outcome, Reply> {
        self.session.control(c).map_err(engine_error)?;
        Ok(Outcome::Reply(Reply::ok()))
    }

    fn drive(&self, drive: Option<String>) -> Result<String, Reply> {
        drive
            .or_else(|| self.cdroms.first().cloned())
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "this machine has no CD-ROM drive"))
    }

    /// Reply only once the quit is sent or has failed, so a failure reaches
    /// the caller; the wait for the exit can take minutes and goes on behind.
    fn stop_clean(&self, timeout: Option<Duration>) -> Result<(), Reply> {
        self.session.ask_stop().map_err(|e| {
            Reply::err(
                ErrorKind::Engine,
                format!("could not ask the machine to quit: {e}"),
            )
        })?;
        self.stop_in_background(Stop::Clean { timeout });
        Ok(())
    }

    // A stop can take minutes (a CHD disk folds into its image), so the
    // reply does not wait for it; the caller waits on the runner's exit.
    fn stop_in_background(&self, how: Stop) {
        let session = self.session.clone();
        let _ = std::thread::Builder::new()
            .name("stop".into())
            .spawn(move || {
                if let Err(error) = session.stop(how) {
                    eprintln!("origami: stop failed: {error}");
                }
            });
    }
}

impl Handler for Host {
    fn engine(&self) -> String {
        self.engine.clone()
    }

    fn verbs(&self) -> Vec<Verb> {
        Verb::ALL
            .into_iter()
            .filter(|verb| *verb != Verb::SetAudioMuted || self.session.can_mute_host_audio())
            .collect()
    }

    fn handle(&self, conn: &Conn, req: Request) -> Outcome {
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if events.is_none() {
            *events = Some(conn.events());
        }
        drop(events);
        match self.handle_inner(conn, req) {
            Ok(o) => o,
            Err(r) => Outcome::Reply(r),
        }
    }

    fn raw(&self, conn: &Conn, stream: RawStream) {
        let slot = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&conn.id)
            .cloned();
        let Some(slot) = slot else { return };
        let reader = slot.reader.lock().unwrap_or_else(|e| e.into_inner()).take();
        let connection = slot.conn.lock().unwrap_or_else(|e| e.into_inner()).take();
        let (Some(reader), Some(connection)) = (reader, connection) else {
            return;
        };
        let (Ok(out), Ok(closer)) = (stream.try_clone_writer(), stream.try_clone_writer()) else {
            return;
        };
        pump(connection, reader, stream, out, move || {
            let _ = closer.shutdown(Shutdown::Both);
        });
    }

    fn screenshot_png(&self, head: u32) -> Result<Vec<u8>, Reply> {
        let base = self
            .dir
            .as_deref()
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "screenshot directory is not set"))?;
        let state = base.join("state");
        let dir = if state.is_dir() { &state } else { base };
        let seq = self.shots.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".shot-{}-{seq}.ppm", std::process::id()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        self.session
            .screendump(head as usize, &path)
            .map_err(engine_error)?;
        let raw = std::fs::read(&path).map_err(|e| Reply::err(ErrorKind::Io, e.to_string()))?;
        if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Ok(raw);
        }
        ppm_to_png(&raw).map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn closed(&self, conn: &Conn) {
        // Dropping the slot ends a lease this connection still held.
        self.slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&conn.id);
    }
}

fn state_name(state: &RunState) -> &'static str {
    match state {
        RunState::Prelaunch => "prelaunch",
        RunState::Running => "running",
        RunState::Paused => "paused",
        RunState::Unknown(_) => "unknown",
        RunState::Exited { .. } => "exited",
    }
}

/// The name a state change event carries.
pub fn state_text(state: &RunState) -> &'static str {
    state_name(state)
}

fn input_error(e: InputError) -> Reply {
    match e {
        InputError::LeaseHeld(_) => Reply::err(ErrorKind::LeaseHeld, e.to_string()),
        InputError::NotHolder => Reply::err(ErrorKind::LeaseHeld, e.to_string()),
        InputError::Stalled => Reply::err(ErrorKind::Timeout, e.to_string()),
        InputError::Io(_) => Reply::err(ErrorKind::Io, e.to_string()),
    }
}

/// QMP is single-client: while another client holds it, a request waits for
/// the greeting until its read times out, which reads as `Busy`.
fn engine_error(e: Box<dyn std::error::Error + Send + Sync>) -> Reply {
    let text = e.to_string();
    let busy = ["timed out", "temporarily unavailable", "os error 11"]
        .iter()
        .any(|s| text.contains(s));
    Reply::err(
        if busy {
            ErrorKind::Busy
        } else {
            ErrorKind::Engine
        },
        text,
    )
}

fn next_ppm_token<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    while *pos < data.len() {
        let b = data[*pos];
        if b.is_ascii_whitespace() {
            *pos += 1;
        } else if b == b'#' {
            while *pos < data.len() && data[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
    let start = *pos;
    while *pos < data.len() && !data[*pos].is_ascii_whitespace() && data[*pos] != b'#' {
        *pos += 1;
    }
    (*pos > start).then_some(&data[start..*pos])
}

fn ppm_to_png(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0;
    let magic = next_ppm_token(data, &mut pos).ok_or("empty screendump")?;
    if magic != b"P6" {
        return Err(format!(
            "unsupported screendump format {:?}",
            String::from_utf8_lossy(magic)
        ));
    }
    let parse_u32 = |pos: &mut usize, name: &str| -> Result<u32, String> {
        let tok = next_ppm_token(data, pos).ok_or_else(|| format!("missing PPM {name}"))?;
        std::str::from_utf8(tok)
            .map_err(|_| format!("invalid PPM {name}"))?
            .parse::<u32>()
            .map_err(|_| format!("invalid PPM {name}"))
    };
    let width = parse_u32(&mut pos, "width")?;
    let height = parse_u32(&mut pos, "height")?;
    let maxval = parse_u32(&mut pos, "maxval")?;
    if maxval == 0 || maxval > 255 {
        return Err(format!("unsupported PPM maxval {maxval}"));
    }
    if pos < data.len() && data[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let pixels_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or("PPM dimensions overflow")?;
    let rgb = data
        .get(pos..pos + pixels_len)
        .ok_or("truncated PPM pixel data")?;
    let scaled;
    let rgb = if maxval == 255 {
        rgb
    } else {
        scaled = rgb
            .iter()
            .map(|&v| ((u32::from(v) * 255 + maxval / 2) / maxval) as u8)
            .collect::<Vec<_>>();
        &scaled
    };
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header: {e}"))?;
        writer
            .write_image_data(rgb)
            .map_err(|e| format!("PNG encode: {e}"))?;
    }
    Ok(out)
}
