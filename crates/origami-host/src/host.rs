//! What the runner answers on its control socket.

use crate::broker::{pump, Broker, ConnId, Connection, InputError, Notice, Notifier, Reader};
use crate::link::{Link, LinkSink};
use crate::rfc2217::PortBridge;
use origami_engine::{Control, RunState, Session, Stop};
use origami_protocol::{
    BootOffsetData, Conn, ConsoleData, ErrorKind, Event, EventSender, Handler, Outcome,
    PcapSource, RawStream, Reply, Request, Verb,
};
use serde_json::json;
use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Default line alias when a caller omits the UART name.
const LINE: &str = "console";

/// Bytes `serial-read` returns when the caller names no limit.
const READ_DEFAULT: usize = 64 * 1024;

type Slot = Arc<ConsoleSlot>;

/// Specification for one brokered node-0 serial line.
pub struct SerialLineSpec {
    pub name: String,
    pub primary: bool,
    pub broker: Arc<Broker<LinkSink>>,
    pub link: Arc<Link>,
}

struct SerialLine {
    name: String,
    primary: bool,
    broker: Arc<Broker<LinkSink>>,
    link: Arc<Link>,
}

/// One control connection's per-line broker connections and pending WS reader.
struct ConsoleSlot {
    conns: Mutex<HashMap<String, Connection<LinkSink>>>,
    pending_raw: Mutex<Option<(String, Reader)>>,
}

#[derive(Clone, Debug, Default)]
struct StatusMeta {
    id: String,
    name: String,
    dir: String,
    preset: String,
    forwards: Vec<String>,
    forward_rules: Vec<origami_machine::PortForward>,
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
        let (preset, forward_rules) = origami_machine::read_machine(&canonical)
            .map(|file| (file.machine.model, file.network.forward))
            .unwrap_or_default();
        let forwards = forward_rules
            .iter()
            .map(|f| format!("{}->{}/{}", f.host_port, f.guest_port, f.protocol))
            .collect();
        Self {
            id,
            name,
            dir: canonical.display().to_string(),
            preset,
            forwards,
            forward_rules,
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
    primary_line: String,
    lines: Vec<Arc<SerialLine>>,
    bridges: Mutex<HashMap<String, PortBridge>>,
    /// Configured `plp0` binding metadata (handled directly by QEMU chardev).
    static_ports: Mutex<Vec<origami_machine::PortBinding>>,
    /// Removable drives by guest name; the first is the default.
    cdroms: Vec<String>,
    /// Runner-owned temporary media files created by streaming `drive load`.
    loaded_media: Mutex<HashMap<String, PathBuf>>,
    /// Currently loaded media path per drive (owned or caller-supplied).
    current_media: Mutex<HashMap<String, PathBuf>>,
    media_seq: AtomicU64,
    engine: String,
    dir: Option<PathBuf>,
    meta: StatusMeta,
    ports: Mutex<StatusPorts>,
    forwards: Mutex<Option<Vec<origami_machine::PortForward>>>,
    pcap: Mutex<Option<PcapSource>>,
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
        let lines = vec![SerialLineSpec {
            name: LINE.into(),
            primary: true,
            broker,
            link,
        }];
        Self::build(engine, None, StatusMeta::default(), session, lines, cdroms)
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
        let lines = vec![SerialLineSpec {
            name: LINE.into(),
            primary: true,
            broker,
            link,
        }];
        Self::build(
            engine,
            Some(state_dir.to_path_buf()),
            StatusMeta::from_dirs(base_dir, state_dir, ephemeral),
            session,
            lines,
            cdroms,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_lines(
        engine: &str,
        base_dir: &Path,
        state_dir: &Path,
        ephemeral: bool,
        session: Arc<dyn Session>,
        lines: Vec<SerialLineSpec>,
        cdroms: Vec<String>,
    ) -> Arc<Host> {
        Self::build(
            engine,
            Some(state_dir.to_path_buf()),
            StatusMeta::from_dirs(base_dir, state_dir, ephemeral),
            session,
            lines,
            cdroms,
        )
    }

    fn build(
        engine: &str,
        dir: Option<PathBuf>,
        meta: StatusMeta,
        session: Arc<dyn Session>,
        specs: Vec<SerialLineSpec>,
        cdroms: Vec<String>,
    ) -> Arc<Host> {
        let lines: Vec<Arc<SerialLine>> = specs
            .into_iter()
            .map(|s| {
                Arc::new(SerialLine {
                    name: s.name,
                    primary: s.primary,
                    broker: s.broker,
                    link: s.link,
                })
            })
            .collect();
        let primary = lines
            .iter()
            .find(|l| l.primary)
            .or_else(|| lines.first())
            .expect("host requires at least one serial line");
        let primary_line = primary.name.clone();
        let broker = primary.broker.clone();
        let link = primary.link.clone();
        Arc::new_cyclic(|me| Host {
            session,
            broker,
            link,
            primary_line,
            lines,
            bridges: Mutex::default(),
            static_ports: Mutex::default(),
            cdroms,
            loaded_media: Mutex::default(),
            current_media: Mutex::default(),
            media_seq: AtomicU64::new(0),
            engine: engine.into(),
            dir,
            meta,
            ports: Mutex::default(),
            forwards: Mutex::default(),
            pcap: Mutex::default(),
            shots: AtomicU64::new(0),
            me: me.clone(),
            slots: Mutex::default(),
            events: Mutex::default(),
        })
    }

    pub fn set_static_ports(&self, ports: Vec<origami_machine::PortBinding>) {
        *self.static_ports.lock().unwrap_or_else(|e| e.into_inner()) = ports;
    }

    /// Bind a brokered UART line to a Unix or TCP socket (`raw` or `rfc2217`).
    pub fn bind_port(
        &self,
        name: &str,
        socket: &str,
        protocol: &str,
    ) -> Result<serde_json::Value, Reply> {
        if !matches!(protocol, "raw" | "rfc2217") {
            return Err(Reply::err(
                ErrorKind::BadRequest,
                format!("protocol must be 'raw' or 'rfc2217' (got '{protocol}')"),
            ));
        }
        if name == "plp0" {
            return Err(Reply::err(
                ErrorKind::Unsupported,
                "plp0 parallel port must be configured before launch",
            ));
        }
        let line = self.resolve_line(name)?;
        let bridge = PortBridge::bind(socket, protocol, line.broker.clone())
            .map_err(|e| Reply::err(ErrorKind::Io, format!("bind {name} to {socket}: {e}")))?;
        let info = json!({
            "name": line.name,
            "socket": bridge.socket,
            "protocol": bridge.protocol,
            "active": true,
        });
        self.bridges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(line.name.clone(), bridge);
        Ok(info)
    }

    fn resolve_line(&self, name: &str) -> Result<Arc<SerialLine>, Reply> {
        if name.is_empty() || name == LINE || name == self.primary_line {
            return self
                .lines
                .iter()
                .find(|l| l.primary)
                .or_else(|| self.lines.first())
                .cloned()
                .ok_or_else(|| Reply::err(ErrorKind::BadRequest, "no console lines available"));
        }
        self.lines
            .iter()
            .find(|l| l.name == name)
            .cloned()
            .ok_or_else(|| Reply::err(ErrorKind::BadRequest, format!("no console named {name}")))
    }

    fn serial_list_json(&self) -> serde_json::Value {
        let bridges = self.bridges.lock().unwrap_or_else(|e| e.into_inner());
        let list: Vec<serde_json::Value> = self
            .lines
            .iter()
            .map(|l| {
                let bound = bridges.get(&l.name).map(|b| {
                    let st = b.state();
                    json!({
                        "socket": b.socket,
                        "protocol": b.protocol,
                        "com_port_negotiated": st.com_port_negotiated,
                        "baudrate": st.baudrate,
                        "datasize": st.datasize,
                        "parity": st.parity,
                        "stopsize": st.stopsize,
                        "break_on": st.break_on,
                        "dtr": st.dtr,
                        "rts": st.rts,
                    })
                });
                let log = l
                    .link
                    .log_path()
                    .file_name()
                    .map(|n| format!("logs/{}", n.to_string_lossy()))
                    .unwrap_or_default();
                json!({
                    "name": l.name,
                    "primary": l.primary,
                    "head": l.broker.ring().head(),
                    "live_from": l.broker.live_from(),
                    "boot_offset": l.broker.boot_offset(),
                    "lease_holder": l.broker.holder().map(|c| c.0),
                    "bound_socket": bound,
                    "log": log,
                })
            })
            .collect();
        json!({ "lines": list })
    }

    fn port_list_json(&self) -> serde_json::Value {
        let bridges = self.bridges.lock().unwrap_or_else(|e| e.into_inner());
        let mut ports: Vec<serde_json::Value> = bridges
            .iter()
            .map(|(name, b)| {
                let st = b.state();
                json!({
                    "name": name,
                    "socket": b.socket,
                    "protocol": b.protocol,
                    "active": true,
                    "com_port_negotiated": st.com_port_negotiated,
                    "baudrate": st.baudrate,
                    "dtr": st.dtr,
                    "rts": st.rts,
                })
            })
            .collect();
        let statics = self.static_ports.lock().unwrap_or_else(|e| e.into_inner());
        for p in statics.iter() {
            if !bridges.contains_key(&p.name) {
                ports.push(json!({
                    "name": p.name,
                    "socket": p.socket,
                    "protocol": p.protocol,
                    "active": true,
                }));
            }
        }
        ports.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        json!({ "ports": ports })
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

    pub fn set_forwards(&self, forwards: Vec<origami_machine::PortForward>) {
        *self.forwards.lock().unwrap_or_else(|e| e.into_inner()) = Some(forwards);
    }

    pub fn set_pcap(&self, pcap: Option<PcapSource>) {
        *self.pcap.lock().unwrap_or_else(|e| e.into_inner()) = pcap;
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

    /// Broadcast a broker notice tagged with control connection `id` and `line`.
    fn deliver(&self, id: u64, line: &str, n: Notice) {
        let ev = match n {
            Notice::InputDropped { holder } => Event::Notice {
                line: line.into(),
                text: format!(
                    "another client holds the console (connection {}); your input is ignored",
                    holder.0
                ),
                conn: id,
            },
            Notice::LeaseBroken { ctrl_u } => Event::LeaseLost {
                line: line.into(),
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
                Arc::new(ConsoleSlot {
                    conns: Mutex::default(),
                    pending_raw: Mutex::default(),
                })
            })
            .clone()
    }

    fn on_line<T>(
        &self,
        conn: &Conn,
        line: &SerialLine,
        f: impl FnOnce(&Connection<LinkSink>) -> Result<T, InputError>,
    ) -> Result<T, Reply> {
        line.link
            .ensure()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("console: {e}")))?;
        let slot = self.slot(conn);
        let mut conns = slot.conns.lock().unwrap_or_else(|e| e.into_inner());
        let c = conns.entry(line.name.clone()).or_insert_with(|| {
            let (me, id, line_name) = (self.me.clone(), conn.id, line.name.clone());
            let notifier: Arc<dyn Notifier> = Arc::new(move |n: Notice| {
                if let Some(host) = me.upgrade() {
                    host.deliver(id, &line_name, n);
                }
            });
            line.broker.connect(Some(notifier))
        });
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
                let resolved_guard = self.forwards.lock().unwrap_or_else(|e| e.into_inner());
                let (forwards, forward_rules) = match resolved_guard.as_ref() {
                    Some(rules) => (
                        rules
                            .iter()
                            .map(|f| format!("{}->{}/{}", f.host_port, f.guest_port, f.protocol))
                            .collect::<Vec<_>>(),
                        rules.clone(),
                    ),
                    None => (self.meta.forwards.clone(), self.meta.forward_rules.clone()),
                };
                drop(resolved_guard);
                let uarts: Vec<&str> = self.lines.iter().map(|l| l.name.as_str()).collect();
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
                        "forwards": forwards,
                        "forward_rules": forward_rules,
                    },
                    "uarts": uarts,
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
            Request::SerialList {} => ok(Reply::data(self.serial_list_json())),
            Request::SerialSend { line, data } => {
                let target = self.resolve_line(&line)?;
                let sent = self.on_line(conn, &target, |c| c.send(data.as_bytes()))?;
                match sent {
                    crate::broker::SendOutcome::Sent => ok(Reply::ok()),
                    crate::broker::SendOutcome::Dropped => ok(Reply::err(
                        ErrorKind::LeaseHeld,
                        "another client holds the console",
                    )),
                }
            }
            Request::SerialRead { line, since, max } => {
                let target = self.resolve_line(&line)?;
                let mut reader = target
                    .broker
                    .reader_at(since.unwrap_or(target.broker.ring().head()));
                self.link_ensure_line(&target)?;
                let mut buf = vec![0u8; max.unwrap_or(READ_DEFAULT).min(1 << 20)];
                let o = reader.read(&mut buf);
                ok(Reply::data(json!({
                    "line": target.name,
                    "data": String::from_utf8_lossy(&buf[..o.n]),
                    "next": reader.offset(),
                    "dropped": o.dropped,
                    "eof": o.eof,
                })))
            }
            Request::WaitSerial {
                line,
                pattern,
                timeout_ms,
                since,
            } => {
                let target = self.resolve_line(&line)?;
                let mut reader = target
                    .broker
                    .reader_at(since.unwrap_or(target.broker.ring().head()));
                self.link_ensure_line(&target)?;
                match reader.wait_for(pattern.as_bytes(), Duration::from_millis(timeout_ms)) {
                    crate::broker::WaitResult::Found(offset) => {
                        ok(Reply::data(json!({ "line": target.name, "offset": offset })))
                    }
                    crate::broker::WaitResult::Timeout => {
                        ok(Reply::err(ErrorKind::Timeout, "the pattern did not appear"))
                    }
                    crate::broker::WaitResult::Eof => {
                        ok(Reply::err(ErrorKind::NotRunning, "the console ended"))
                    }
                }
            }
            Request::PortList {} => ok(Reply::data(self.port_list_json())),
            Request::PortBind {
                name,
                socket,
                protocol,
            } => ok(Reply::data(self.bind_port(&name, &socket, &protocol)?)),
            Request::Logs {
                stream,
                since,
                lines,
            } => ok(Reply::data(self.read_logs_json(&stream, since, lines)?)),
            Request::Screenshot { head, path } => {
                self.session
                    .screendump(head as usize, Path::new(&path))
                    .map_err(engine_error)?;
                ok(Reply::ok())
            }
            Request::CdromLoad { path, drive } => {
                let drive = self.drive(drive)?;
                let loaded_path = PathBuf::from(&path);
                self.session
                    .media(&drive, Some(&loaded_path))
                    .map_err(engine_error)?;
                let prev_owned = self
                    .loaded_media
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&drive);
                if let Some(prev) = prev_owned {
                    let _ = std::fs::remove_file(prev);
                }
                self.current_media
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(drive, loaded_path);
                ok(Reply::ok())
            }
            Request::CdromEject { drive } => {
                let drive = self.drive(drive)?;
                self.session.media(&drive, None).map_err(engine_error)?;
                self.current_media
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&drive);
                if let Some(prev) = self
                    .loaded_media
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&drive)
                {
                    let _ = std::fs::remove_file(prev);
                }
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
                let target = self.resolve_line(&line)?;
                // Place the reader before connecting: the guest may speak the
                // moment the runner does.
                let reader = target
                    .broker
                    .reader_at(from.unwrap_or(target.broker.ring().head()));
                let leased = self.on_line(conn, &target, |c| {
                    if lease {
                        c.lease()?;
                    }
                    Ok(c.holds_lease())
                })?;
                let start = reader.offset();
                *self
                    .slot(conn)
                    .pending_raw
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((target.name.clone(), reader));
                Ok(Outcome::Raw(Reply::data(ConsoleData {
                    start,
                    live_from: target.broker.live_from(),
                    leased,
                    conn: conn.id,
                })))
            }
            Request::Lease { line } => {
                let target = self.resolve_line(&line)?;
                let g = self.on_line(conn, &target, |c| c.lease())?;
                ok(Reply::data(
                    json!({"offset": g.offset, "input_seq": g.input_seq}),
                ))
            }
            Request::Release { line } => {
                let target = self.resolve_line(&line)?;
                let i = self.on_line(conn, &target, |c| c.release())?;
                ok(Reply::data(json!({ "ctrl_u": i.ctrl_u })))
            }
            Request::BreakLease { line } => {
                let target = self.resolve_line(&line)?;
                let old = target.broker.break_lease().map_err(input_error)?;
                ok(Reply::data(json!({ "broken": old.map(|c: ConnId| c.0) })))
            }
        }
    }

    fn link_ensure(&self) -> Result<(), Reply> {
        self.link
            .ensure()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("console: {e}")))
    }

    fn link_ensure_line(&self, line: &SerialLine) -> Result<(), Reply> {
        line.link
            .ensure()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("console: {e}")))
    }

    fn log_path_for_stream(&self, stream: &str) -> Result<PathBuf, Reply> {
        if stream.is_empty()
            || stream.contains('/')
            || stream.contains('\\')
            || stream.contains("..")
        {
            return Err(Reply::err(
                ErrorKind::BadRequest,
                format!("invalid log stream '{stream}'"),
            ));
        }
        let base = self
            .dir
            .as_deref()
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "log directory is not set"))?;
        let logs = base.join("logs");
        let path = match stream {
            "runner" => logs.join("runner.log"),
            "shares" => logs.join("shares.log"),
            "serial" => self.link.log_path().to_path_buf(),
            other => self
                .lines
                .iter()
                .find(|l| l.name == other)
                .map_or_else(|| logs.join(format!("serial-{other}.log")), |l| l.link.log_path().to_path_buf()),
        };
        Ok(path)
    }

    fn read_logs_json(
        &self,
        stream: &str,
        since: Option<u64>,
        lines: Option<usize>,
    ) -> Result<serde_json::Value, Reply> {
        let path = self.log_path_for_stream(stream)?;
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(json!({
                    "stream": stream,
                    "path": path.display().to_string(),
                    "lines": [],
                    "content": "",
                    "offset": 0,
                    "next_offset": 0,
                }));
            }
            Err(e) => {
                return Err(Reply::err(
                    ErrorKind::Io,
                    format!("cannot read log {}: {e}", path.display()),
                ))
            }
        };
        let len = file.metadata().map_or(0, |m| m.len());
        let (offset, content) = if let Some(since_off) = since {
            let start = if since_off > len { 0 } else { since_off };
            let mut buf = Vec::new();
            file.seek(SeekFrom::Start(start))
                .and_then(|_| file.take(1 << 20).read_to_end(&mut buf))
                .map_err(|e| Reply::err(ErrorKind::Io, e.to_string()))?;
            let next = start + buf.len() as u64;
            let text = String::from_utf8_lossy(&buf).into_owned();
            return Ok(json!({
                "stream": stream,
                "path": path.display().to_string(),
                "lines": text.lines().collect::<Vec<_>>(),
                "content": text,
                "offset": start,
                "next_offset": next,
            }));
        } else {
            let mut buf = Vec::new();
            let start = len.saturating_sub(1 << 20);
            file.seek(SeekFrom::Start(start))
                .and_then(|_| file.read_to_end(&mut buf))
                .map_err(|e| Reply::err(ErrorKind::Io, e.to_string()))?;
            (start, String::from_utf8_lossy(&buf).into_owned())
        };
        let all_lines: Vec<&str> = content.lines().collect();
        let selected: &[&str] = match lines {
            Some(n) if n < all_lines.len() => &all_lines[all_lines.len() - n..],
            _ => &all_lines,
        };
        let out_content = if lines.is_some() && selected.len() < all_lines.len() {
            let mut joined = selected.join("\n");
            if content.ends_with('\n') && !joined.is_empty() {
                joined.push('\n');
            }
            joined
        } else {
            content.clone()
        };
        Ok(json!({
            "stream": stream,
            "path": path.display().to_string(),
            "lines": selected,
            "content": out_content,
            "offset": offset,
            "next_offset": len,
        }))
    }

    fn control(&self, c: Control) -> Result<Outcome, Reply> {
        self.session.control(c).map_err(engine_error)?;
        Ok(Outcome::Reply(Reply::ok()))
    }

    fn drive(&self, drive: Option<String>) -> Result<String, Reply> {
        drive
            .or_else(|| self.cdroms.first().cloned())
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "this machine has no removable drive"))
    }

    fn media_dir(&self) -> Result<PathBuf, Reply> {
        let base = self
            .dir
            .as_deref()
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "media directory is not set"))?;
        let state = base.join("state");
        let dir = if state.is_dir() {
            state.join("media")
        } else {
            base.join("media")
        };
        std::fs::create_dir_all(&dir)
            .map_err(|e| Reply::err(ErrorKind::Io, format!("create media dir: {e}")))?;
        Ok(dir)
    }

    fn drive_kind(&self, name: &str) -> Option<String> {
        if self.meta.dir.is_empty() {
            return None;
        }
        origami_machine::read_machine(Path::new(&self.meta.dir))
            .ok()?
            .drive
            .into_iter()
            .find(|d| d.name == name)
            .map(|d| d.kind)
    }

    fn resolve_media_format(&self, drive: &str, requested: Option<&str>) -> Result<&'static str, Reply> {
        match requested {
            Some("iso") => Ok("iso"),
            Some("tap") => Ok("tap"),
            Some(other) => Err(Reply::err(
                ErrorKind::BadRequest,
                format!("format must be 'iso' or 'tap' (got '{other}')"),
            )),
            None => match self.drive_kind(drive).as_deref() {
                Some("tape") => Ok("tap"),
                _ => Ok("iso"),
            },
        }
    }

    fn configured_tape_path(&self, drive: &str) -> Option<PathBuf> {
        if self.meta.dir.is_empty() {
            return None;
        }
        let d = origami_machine::read_machine(Path::new(&self.meta.dir))
            .ok()?
            .drive
            .into_iter()
            .find(|d| d.name == drive && d.kind == "tape")?;
        let p = PathBuf::from(&d.image);
        Some(if p.is_absolute() {
            p
        } else {
            PathBuf::from(&self.meta.dir).join(p)
        })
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
        let pending = slot
            .pending_raw
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some((line_name, reader)) = pending else {
            return;
        };
        let connection = slot
            .conns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&line_name);
        let Some(connection) = connection else {
            return;
        };
        let (Ok(out), Ok(closer)) = (stream.try_clone_writer(), stream.try_clone_writer()) else {
            return;
        };
        pump(connection, reader, stream, out, move || {
            let _ = closer.shutdown(Shutdown::Both);
        });
    }

    fn read_logs(
        &self,
        stream: &str,
        since: Option<u64>,
        lines: Option<usize>,
    ) -> Result<serde_json::Value, Reply> {
        self.read_logs_json(stream, since, lines)
    }

    fn pcap_stream(&self) -> Result<Box<dyn Read + Send>, Reply> {
        let src = self
            .pcap
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                Reply::err(
                    ErrorKind::Unsupported,
                    "packet capture is not active; start with --pcap or configure a share",
                )
            })?;
        Ok(src())
    }

    fn drive_load_stream(
        &self,
        drive: Option<String>,
        format: Option<&str>,
        volume_id: Option<&str>,
        reader: &mut dyn Read,
    ) -> Result<serde_json::Value, Reply> {
        let drive = self.drive(drive)?;
        let fmt = self.resolve_media_format(&drive, format)?;
        let media_dir = self.media_dir()?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let safe_drive: String = drive
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let media_path = media_dir.join(format!("{safe_drive}-{}-{seq}.{fmt}", std::process::id()));
        struct FileGuard(PathBuf, bool);
        impl Drop for FileGuard {
            fn drop(&mut self) {
                if self.1 {
                    let _ = std::fs::remove_file(&self.0);
                }
            }
        }
        let mut guard = FileGuard(media_path.clone(), true);

        let vol = volume_id.filter(|s| !s.is_empty()).unwrap_or("ORIGAMI");
        let build_res = match fmt {
            "iso" => {
                let unpack_dir = media_dir.join(format!(".unpack-{}-{seq}", std::process::id()));
                struct DirGuard(PathBuf);
                impl Drop for DirGuard {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_dir_all(&self.0);
                    }
                }
                let _dir_guard = DirGuard(unpack_dir.clone());
                origami_media::tap::unpack_tar_to_dir(reader, &unpack_dir).and_then(|()| {
                    let file = std::fs::File::create(&media_path)?;
                    origami_media::iso9660::build_from_dir(
                        &unpack_dir,
                        vol,
                        BufWriter::new(file),
                    )
                })
            }
            "tap" => std::fs::File::create(&media_path).and_then(|file| {
                origami_media::tap::tar_to_tap(
                    reader,
                    BufWriter::new(file),
                    origami_media::tap::DEFAULT_BLOCK_SIZE,
                )
            }),
            _ => unreachable!(),
        };
        if let Err(e) = build_res {
            return Err(Reply::err(
                ErrorKind::Io,
                format!("build {fmt} media for {drive}: {e}"),
            ));
        }

        self.session
            .media(&drive, Some(&media_path))
            .map_err(engine_error)?;

        let size = std::fs::metadata(&media_path).map_or(0, |m| m.len());
        guard.1 = false;
        let prev_owned = self
            .loaded_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(drive.clone(), media_path.clone());
        if let Some(prev) = prev_owned {
            let _ = std::fs::remove_file(prev);
        }
        self.current_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(drive.clone(), media_path.clone());

        Ok(json!({
            "drive": drive,
            "format": fmt,
            "path": media_path.display().to_string(),
            "size": size,
            "volume_id": (fmt == "iso").then_some(vol),
        }))
    }

    fn drive_eject_extract(&self, drive: Option<String>) -> Result<Box<dyn Read + Send>, Reply> {
        let drive = self.drive(drive)?;
        let owned = self
            .loaded_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&drive)
            .cloned();
        let current = self
            .current_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&drive)
            .cloned();
        let source = owned
            .clone()
            .or(current)
            .or_else(|| self.configured_tape_path(&drive))
            .ok_or_else(|| {
                Reply::err(
                    ErrorKind::BadRequest,
                    format!("no tape image is currently loaded in {drive}"),
                )
            })?;

        self.session.media(&drive, None).map_err(engine_error)?;
        self.current_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&drive);
        let owned_removed = self
            .loaded_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&drive);

        let media_dir = self.media_dir()?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let tar_path = media_dir.join(format!(".extract-{}-{seq}.tar", std::process::id()));
        let extract_res = std::fs::File::open(&source).and_then(|tap| {
            let tar = std::fs::File::create(&tar_path)?;
            origami_media::tap::tap_to_tar(BufReader::new(tap), BufWriter::new(tar))
        });
        if let Some(owned_path) = owned_removed {
            let _ = std::fs::remove_file(owned_path);
        }
        if let Err(e) = extract_res {
            let _ = std::fs::remove_file(&tar_path);
            return Err(Reply::err(
                ErrorKind::Io,
                format!("extract tape {drive} ({}): {e}", source.display()),
            ));
        }

        let file = std::fs::File::open(&tar_path).map_err(|e| {
            let _ = std::fs::remove_file(&tar_path);
            Reply::err(ErrorKind::Io, format!("open extracted tar: {e}"))
        })?;
        struct TempTarReader {
            file: std::fs::File,
            path: PathBuf,
        }
        impl Read for TempTarReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.file.read(buf)
            }
        }
        impl Drop for TempTarReader {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
        Ok(Box::new(TempTarReader {
            file,
            path: tar_path,
        }))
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

impl Drop for Host {
    fn drop(&mut self) {
        if let Ok(mut map) = self.loaded_media.lock() {
            for (_, path) in map.drain() {
                let _ = std::fs::remove_file(path);
            }
        }
        if let Some(base) = self.dir.as_deref() {
            let state = base.join("state");
            let dir = if state.is_dir() {
                state.join("media")
            } else {
                base.join("media")
            };
            let _ = std::fs::remove_dir(dir);
        }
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

#[cfg(all(test, unix))]
mod multi_uart_tests {
    use super::*;
    use crate::broker::{Broker, Config};
    use crate::rfc2217;
    use origami_engine::fake::FakeEngine;
    use origami_engine::{Engine, LaunchPlan};
    use origami_protocol::{Client, Server};
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};

    #[test]
    fn multi_uart_http_ws_rfc2217_and_logs_sse_work_concurrently() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("runner.log"), "boot line 1\nboot line 2\n").unwrap();

        let l1_sock = dir.path().join("l1.sock");
        let a_sock = dir.path().join("ioc3_a.sock");
        let b_sock = dir.path().join("ioc3_b.sock");
        let l1_listener = UnixListener::bind(&l1_sock).unwrap();
        let a_listener = UnixListener::bind(&a_sock).unwrap();
        let b_listener = UnixListener::bind(&b_sock).unwrap();

        let make_line = |name: &str, primary: bool, sock: &Path| {
            let (link, tail) = Link::new_for_line(dir.path(), name, primary);
            let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
            link.set_writer(writer);
            link.set_socket(sock.to_path_buf());
            SerialLineSpec {
                name: name.into(),
                primary,
                broker,
                link,
            }
        };
        let specs = vec![
            make_line("l1", true, &l1_sock),
            make_line("ioc3_a", false, &a_sock),
            make_line("ioc3_b", false, &b_sock),
        ];

        let alias = logs.join("serial.log");
        assert!(std::fs::symlink_metadata(&alias)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_link(&alias).unwrap(),
            PathBuf::from("serial-l1.log")
        );

        let fake = FakeEngine::new();
        let plan = LaunchPlan::new("fake", dir.path().to_path_buf(), json!({}));
        let session = fake.launch(plan, Arc::new(|_| {})).unwrap();
        let host = Host::with_lines(
            "fake",
            dir.path(),
            dir.path(),
            false,
            session.clone(),
            specs,
            vec![],
        );
        let server = Server::bind("127.0.0.1:0", host.clone()).unwrap();
        let port = server.local_addr().port();

        let mut c = Client::connect(port, Duration::from_secs(3)).unwrap();
        let list = c.call_data(&Request::SerialList {}).unwrap();
        let names: Vec<&str> = list["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["l1", "ioc3_a", "ioc3_b"]);

        let ws_client = Client::connect(port, Duration::from_secs(3)).unwrap();
        let (_, mut ws_l1) = ws_client.console("l1", false, None).unwrap();
        let (mut l1_peer, _) = l1_listener.accept().unwrap();

        let ws_a_client = Client::connect(port, Duration::from_secs(3)).unwrap();
        let (_, mut ws_a) = ws_a_client.console("ioc3_a", false, None).unwrap();
        let (mut a_peer, _) = a_listener.accept().unwrap();

        l1_peer.write_all(b"L1> ").unwrap();
        a_peer.write_all(b"IRIX login: ").unwrap();

        let mut buf = [0u8; 64];
        let n1 = ws_l1.read(&mut buf).unwrap();
        assert_eq!(&buf[..n1], b"L1> ");
        let n2 = ws_a.read(&mut buf).unwrap();
        assert_eq!(&buf[..n2], b"IRIX login: ");

        let read_a = c
            .call_data(&Request::SerialRead {
                line: "ioc3_a".into(),
                since: Some(0),
                max: Some(64),
            })
            .unwrap();
        assert_eq!(read_a["line"], "ioc3_a");
        assert!(read_a["data"].as_str().unwrap().contains("IRIX login: "));

        let bind_sock = dir.path().join("ioc3_b_rfc2217.sock");
        let bound = c
            .call_data(&Request::PortBind {
                name: "ioc3_b".into(),
                socket: bind_sock.display().to_string(),
                protocol: "rfc2217".into(),
            })
            .unwrap();
        assert_eq!(bound["protocol"], "rfc2217");
        assert_eq!(bound["active"], true);

        let mut rfc = UnixStream::connect(&bind_sock).unwrap();
        rfc.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut greeting = [0u8; 15];
        rfc.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting.to_vec(), rfc2217::server_greeting());

        let mut negotiate = vec![rfc2217::IAC, rfc2217::DO, rfc2217::OPT_COM_PORT];
        negotiate.extend_from_slice(&[
            rfc2217::IAC,
            rfc2217::SB,
            rfc2217::OPT_COM_PORT,
            rfc2217::CMD_SET_BAUDRATE,
            0,
            0x01,
            0xc2,
            0x00,
            rfc2217::IAC,
            rfc2217::SE,
        ]);
        rfc.write_all(&negotiate).unwrap();
        let mut reply = [0u8; 10];
        rfc.read_exact(&mut reply).unwrap();
        assert_eq!(
            reply,
            [
                rfc2217::IAC,
                rfc2217::SB,
                rfc2217::OPT_COM_PORT,
                101,
                0,
                0x01,
                0xc2,
                0x00,
                rfc2217::IAC,
                rfc2217::SE,
            ]
        );
        let _ = b_listener;
        drop(rfc);

        let log_json = c
            .call_data(&Request::Logs {
                stream: "runner".into(),
                since: None,
                lines: Some(1),
            })
            .unwrap();
        assert_eq!(log_json["lines"], json!(["boot line 2"]));

        let mut sse = Client::connect(port, Duration::from_secs(3)).unwrap();
        sse.subscribe_logs("runner", None, None).unwrap();
        let first = sse.next_sse_json(Duration::from_secs(2)).unwrap().unwrap();
        assert!(first["content"].as_str().unwrap().contains("boot line 1"));
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(logs.join("runner.log"))
                .unwrap();
            writeln!(f, "appended live").unwrap();
        }
        let next = sse.next_sse_json(Duration::from_secs(2)).unwrap().unwrap();
        assert!(next["content"].as_str().unwrap().contains("appended live"));

        drop(ws_l1);
        drop(ws_a);
        drop(server);
        session.stop(Stop::Force).unwrap();
    }

    #[test]
    fn drive_load_from_iso_and_tape_round_trip_with_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("payload");
        std::fs::create_dir_all(src_dir.join("nested/sub")).unwrap();
        let payload_a = b"Hello RockRidge ISO & SIMH tape!\n";
        let payload_b: Vec<u8> = (0..32_777usize)
            .map(|i| (i.wrapping_mul(53) ^ (i >> 2)) as u8)
            .collect();
        std::fs::write(src_dir.join("LongMixedCaseName.txt"), payload_a).unwrap();
        std::fs::write(src_dir.join("nested/sub/blob.bin"), &payload_b).unwrap();

        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let fake = FakeEngine::new();
        let plan = LaunchPlan::new(
            "fake",
            dir.path().to_path_buf(),
            json!({ "removable": ["cdrom4", "tape5"] }),
        );
        let session = fake.launch(plan, Arc::new(|_| {})).unwrap();
        let (link, tail) = Link::new_for_line(dir.path(), "console", true);
        let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
        link.set_writer(writer);
        let host = Host::with_lines(
            "fake",
            dir.path(),
            dir.path(),
            false,
            session.clone(),
            vec![SerialLineSpec {
                name: "console".into(),
                primary: true,
                broker,
                link,
            }],
            vec!["cdrom4".into(), "tape5".into()],
        );
        let server = Server::bind("127.0.0.1:0", host.clone()).unwrap();
        let port = server.local_addr().port();

        origami_machine::control::write(
            dir.path(),
            &origami_machine::control::Record {
                control_port: port,
                ..Default::default()
            },
        )
        .unwrap();

        // 1. Folder-as-CD ISO9660 + RockRidge hot-load.
        let iso_info = crate::client::drive_load_from(
            dir.path(),
            &src_dir,
            Some("cdrom4"),
            Some("iso"),
            Some("ORIGAMI_TEST"),
        )
        .unwrap();
        assert_eq!(iso_info["format"], "iso");
        assert_eq!(iso_info["drive"], "cdrom4");
        let iso_path = PathBuf::from(iso_info["path"].as_str().unwrap());
        assert!(iso_path.starts_with(dir.path().join("state/media")));
        assert!(iso_path.is_file());
        let iso_bytes = std::fs::read(&iso_path).unwrap();
        assert_eq!(&iso_bytes[16 * 2048 + 1..16 * 2048 + 6], b"CD001");
        assert!(
            iso_bytes
                .windows(b"LongMixedCaseName.txt".len())
                .any(|w| w == b"LongMixedCaseName.txt"),
            "ISO must contain RockRidge filename"
        );
        crate::client::drive_eject(dir.path(), Some("cdrom4")).unwrap();
        assert!(!iso_path.exists(), "temp ISO must be removed on eject");

        // 2. Folder-as-tape (.tap) load + eject --extract round-trip with cksum verification.
        let tap_info = crate::client::drive_load_from(
            dir.path(),
            &src_dir,
            Some("tape5"),
            Some("tap"),
            None,
        )
        .unwrap();
        assert_eq!(tap_info["format"], "tap");
        let tap_path = PathBuf::from(tap_info["path"].as_str().unwrap());
        assert!(tap_path.starts_with(dir.path().join("state/media")));
        assert!(tap_path.is_file());

        let extracted = dir.path().join("extracted");
        crate::client::drive_eject_extract(dir.path(), Some("tape5"), &extracted).unwrap();
        assert!(!tap_path.exists(), "temp .tap must be removed on extract");

        let got_a = std::fs::read(extracted.join("LongMixedCaseName.txt")).unwrap();
        let got_b = std::fs::read(extracted.join("nested/sub/blob.bin")).unwrap();
        assert_eq!(
            origami_media::cksum::cksum_bytes(&got_a),
            origami_media::cksum::cksum_bytes(payload_a)
        );
        assert_eq!(
            origami_media::cksum::cksum_bytes(&got_b),
            origami_media::cksum::cksum_bytes(&payload_b)
        );

        drop(server);
        drop(host);
        session.stop(Stop::Force).unwrap();
    }
}
