//! What the runner answers on its control socket.

use crate::broker::{
    pump, Broker, ConnId, Connection, InputError, InputSink, Notice, Notifier, Reader,
};
use crate::debug::{analyze_hang, DebugBackend, DebugError};
use crate::input::{wait_screen, InputExecutor, RgbFrame, ScreenSource};
use crate::link::{Link, LinkSink};
use crate::rfc2217::PortBridge;
use origami_engine::{Control, RunState, Session, Stop};
use origami_protocol::{
    BootOffsetData, Conn, ConsoleData, DebugHangParams, DebugMemParams, DebugRawParams,
    DebugTranslateParams, ErrorKind, Event, EventSender, GuestBootParams, GuestExecParams,
    GuestFileParams, GuestFileStream, Handler, InputRequest, Outcome, PcapSource, RawStream, Reply,
    Request, ScreenPixelParams, ScreenShotParams, ScreenWaitParams, Verb,
};
use serde_json::json;
use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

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
            .map(|file| (file.machine.product, file.network.forward))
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

/// The note of how the run ended, which follows the console's end by a moment.
fn exit_note(dir: &Path) -> Option<serde_json::Value> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(exit) = origami_machine::control::read_exit(dir) {
            return Some(json!(exit));
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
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
    screen_source: Mutex<Option<Arc<dyn ScreenSource>>>,
    input_executor: Mutex<InputExecutor>,
    debug_backend: Mutex<Option<Arc<dyn DebugBackend>>>,
    gdb_port: Mutex<Option<u16>>,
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
            screen_source: Mutex::default(),
            input_executor: Mutex::new(InputExecutor::default()),
            debug_backend: Mutex::default(),
            gdb_port: Mutex::default(),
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
        if self
            .static_ports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|p| p.name == name)
            && !self.lines.iter().any(|l| l.name == name)
        {
            return Err(Reply::err(
                ErrorKind::Unsupported,
                format!("port {name} is bound directly to QEMU; stop the machine to rebind it"),
            ));
        }
        if self.engine == "qemu" && protocol == "rfc2217" {
            // QEMU forwards guest ioctl baud/framing/control only through its native rfc2217 chardev.
            return Err(Reply::err(
                ErrorKind::Unsupported,
                "rfc2217 requires launch-time binding on QEMU so guest modem-control changes are forwarded; stop the machine, bind the port, and restart",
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

    /// Close the socket of a port this runner brokers.
    pub fn unbind_port(&self, name: &str) -> Result<serde_json::Value, Reply> {
        let line = self.resolve_line(name).map(|line| line.name.clone());
        let name = line.as_deref().unwrap_or(name);
        let removed = self
            .bridges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        if removed.is_some() {
            return Ok(json!({ "name": name }));
        }
        let direct = self
            .static_ports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|p| p.name == name);
        Err(if direct {
            Reply::err(
                ErrorKind::Unsupported,
                format!("port {name} is bound directly to QEMU; stop the machine to unbind it"),
            )
        } else {
            Reply::err(
                ErrorKind::BadRequest,
                format!("port {name} is not bound; see origami port ls"),
            )
        })
    }

    /// Send each line what starts its console. One bound to a socket now is the user's.
    pub(crate) fn start_lines(&self, input: &[(String, Vec<u8>)]) {
        for (name, input) in input.iter().filter(|(_, input)| !input.is_empty()) {
            let bridges = self.bridges.lock().unwrap_or_else(|e| e.into_inner());
            let bound = bridges.contains_key(name);
            drop(bridges);
            let line = self.lines.iter().find(|line| line.name == *name);
            let Some(line) = line.filter(|_| !bound) else {
                continue;
            };
            let sent = LinkSink(line.link.clone()).write_input(input, Duration::from_secs(2));
            if let Err(e) = sent {
                eprintln!("origami: cannot start the console on a serial line: {e}");
            }
        }
    }

    pub(crate) fn has_line(&self, name: &str) -> bool {
        self.resolve_line(name).is_ok()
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

    pub fn set_screen_source(&self, source: Arc<dyn ScreenSource>) {
        *self.screen_source.lock().unwrap_or_else(|e| e.into_inner()) = Some(source);
    }

    pub fn set_input_executor(&self, executor: InputExecutor) {
        *self
            .input_executor
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = executor;
    }

    pub fn set_debug_backend(&self, backend: Option<Arc<dyn DebugBackend>>) {
        *self.debug_backend.lock().unwrap_or_else(|e| e.into_inner()) = backend;
    }

    pub fn set_gdb_port(&self, port: Option<u16>) {
        *self.gdb_port.lock().unwrap_or_else(|e| e.into_inner()) = port;
    }

    fn debug_backend(&self) -> Result<Arc<dyn DebugBackend>, Reply> {
        self.debug_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                Reply::err(
                    ErrorKind::Unsupported,
                    "debug backend is not attached to this runner",
                )
            })
    }

    fn capture_rgb_frame(&self, head: u32) -> Result<RgbFrame, Reply> {
        let source = self
            .screen_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // The shared display may not carry a head the engine can still dump.
        match source.map(|source| source.capture_frame(head)) {
            Some(Ok(frame)) => Ok(frame),
            Some(Err(error)) => self
                .dump_rgb_frame(head)
                .map_err(|_| Reply::err(ErrorKind::Engine, error)),
            None => self.dump_rgb_frame(head),
        }
    }

    fn dump_rgb_frame(&self, head: u32) -> Result<RgbFrame, Reply> {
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
        RgbFrame::from_screendump(&raw).map_err(|e| Reply::err(ErrorKind::Engine, e))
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
                let gdb_port = *self.gdb_port.lock().unwrap_or_else(|e| e.into_inner());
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
                        "gdb": gdb_port,
                        "forwards": forwards,
                        "forward_rules": forward_rules,
                    },
                    "gdb_port": gdb_port,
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
                let patterns = pattern.as_slice();
                if patterns.is_empty() {
                    return ok(Reply::err(ErrorKind::BadRequest, "no pattern to wait for"));
                }
                let bytes: Vec<&[u8]> = patterns.iter().map(|p| p.as_bytes()).collect();
                match reader.wait_for_any(&bytes, Duration::from_millis(timeout_ms)) {
                    (crate::broker::WaitResult::Found(offset), n) => ok(Reply::data(json!({
                        "line": target.name,
                        "offset": offset,
                        "pattern": patterns[n],
                    }))),
                    (crate::broker::WaitResult::Timeout, _) => {
                        ok(Reply::err(ErrorKind::Timeout, "the pattern did not appear"))
                    }
                    (crate::broker::WaitResult::Eof, _) => {
                        // Sent here because an ephemeral run's note is deleted with its directory.
                        let mut reply = Reply::err(ErrorKind::NotRunning, "the console ended");
                        reply.data = self.dir.as_deref().and_then(exit_note);
                        ok(reply)
                    }
                }
            }
            Request::PortList {} => ok(Reply::data(self.port_list_json())),
            Request::PortBind {
                name,
                socket,
                protocol,
            } => ok(Reply::data(self.bind_port(&name, &socket, &protocol)?)),
            Request::PortUnbind { name } => ok(Reply::data(self.unbind_port(&name)?)),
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

    fn forwards_list(&self) -> Vec<origami_machine::PortForward> {
        self.forwards
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| self.meta.forward_rules.clone())
    }

    fn machine_dir(&self) -> Option<&Path> {
        (!self.meta.dir.is_empty()).then(|| Path::new(&self.meta.dir))
    }

    fn guest_lease(
        &self,
        line: &str,
        take_lease: bool,
    ) -> Result<(Arc<SerialLine>, crate::guest::LeaseSession<LinkSink>), Reply> {
        let target = self.resolve_line(line)?;
        self.link_ensure_line(&target)?;
        let sess = crate::guest::LeaseSession::acquire(&target.broker, None, take_lease)
            .map_err(|e| e.into_reply())?;
        Ok((target, sess))
    }

    fn login_opts(user: Option<String>, password: Option<String>) -> crate::guest::LoginOpts {
        crate::guest::LoginOpts {
            user: user
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| "root".into()),
            password,
        }
    }

    fn guest_ssh_port(&self) -> Option<u16> {
        self.forwards_list()
            .into_iter()
            .find(|f| f.protocol == "tcp" && f.guest_port == 22 && f.host_port > 0)
            .map(|f| f.host_port)
    }

    fn guest_put_cdrom(
        &self,
        params: &GuestFileParams,
        data: &[u8],
        opts: &crate::guest::LoginOpts,
    ) -> Result<serde_json::Value, Reply> {
        let remote_path = params.path.as_str();
        validate_guest_path(remote_path)?;
        let drive = self
            .machine_dir()
            .and_then(|d| origami_machine::read_machine(d).ok())
            .and_then(|f| {
                f.drive
                    .into_iter()
                    .find(|d| d.kind == "cdrom")
                    .map(|d| d.name)
            })
            .or_else(|| self.cdroms.first().cloned())
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "no cdrom drive attached"))?;
        let media_dir = self.media_dir()?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let stage_dir = media_dir.join(format!(".guest-cp-{}-{seq}", std::process::id()));
        let iso_path = media_dir.join(format!("guest-cp-{}-{seq}.iso", std::process::id()));
        let iso_name = "payload.bin";
        struct Cleanup(PathBuf, PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
                let _ = std::fs::remove_file(&self.1);
            }
        }
        let _cleanup = Cleanup(stage_dir.clone(), iso_path.clone());
        std::fs::create_dir_all(&stage_dir)
            .and_then(|()| std::fs::write(stage_dir.join(iso_name), data))
            .and_then(|()| {
                let f = std::fs::File::create(&iso_path)?;
                origami_media::iso9660::build_from_dir(&stage_dir, "ORIGAMI_CP", BufWriter::new(f))
            })
            .map_err(|e| Reply::err(ErrorKind::Io, format!("build cdrom payload: {e}")))?;
        self.session
            .media(&drive, Some(&iso_path))
            .map_err(engine_error)?;
        let (crc, bytes) = origami_media::cksum::cksum_bytes(data);
        let res = (|| -> Result<serde_json::Value, Reply> {
            let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
            let parent_stmt = mkdir_parent_stmt(remote_path);
            let q_dst = sh_quote(remote_path);
            // IRIX's mediad mounts the disc on /CDROM itself, a few seconds after it
            // arrives, and the drive stays locked until the disc is ejected.
            let script = format!(
                "_mp=/tmp/.origami-cd; _at=; _n=0\n\
                 mkdir -p \"$_mp\"\n\
                 while [ -z \"$_at\" ] && [ $_n -lt 10 ]; do\n\
                   for _d in /dev/rdsk/dks*d*vol /dev/cdrom /dev/sr*; do\n\
                     [ -f /CDROM/{iso_name} ] && _at=/CDROM && break\n\
                     [ -b \"$_d\" ] || [ -c \"$_d\" ] || continue\n\
                     mount -r -t iso9660 \"$_d\" \"$_mp\" >/dev/null 2>&1 || continue\n\
                     [ -f \"$_mp/{iso_name}\" ] && _at=$_mp && break\n\
                     umount \"$_mp\" 2>/dev/null\n\
                   done\n\
                   _n=`expr $_n + 1`; [ -n \"$_at\" ] || sleep 1\n\
                 done\n\
                 if [ -z \"$_at\" ]; then rmdir \"$_mp\"; echo no disc could be mounted; exit 1; fi\n\
                 {parent_stmt}\
                 cp \"$_at/{iso_name}\" {q_dst}; _rc=$?\n\
                 umount \"$_at\"\n\
                 rmdir \"$_mp\" 2>/dev/null\n\
                 eject >/dev/null 2>&1\n\
                 [ \"$_rc\" -eq 0 ] || exit \"$_rc\"\n\
                 cksum {q_dst}\n"
            );
            let out = crate::guest::exec(&mut sess, &script, opts, Duration::from_secs(60))
                .map_err(|e| e.into_reply())?;
            if out.exit_code != 0 {
                return Err(Reply::err(
                    ErrorKind::Engine,
                    format!(
                        "cdrom copy failed in guest (rc={}): {}",
                        out.exit_code,
                        out.stdout.trim()
                    ),
                ));
            }
            verify_remote_cksum(&out.stdout, crc, bytes, remote_path)?;
            Ok(json!({
                "path": remote_path,
                "transport": "cdrom",
                "drive": drive,
                "bytes": bytes,
                "crc": crc,
            }))
        })();
        let _ = self.session.media(&drive, None);
        res
    }

    fn guest_put_tape(&self, data: &[u8], remote_path: &str) -> Result<serde_json::Value, Reply> {
        if self.engine == "qemu" {
            return Err(Reply::err(
                ErrorKind::Unsupported,
                "QEMU scsi-tape does not support live media swap via blockdev-change-medium; attach a .tap image at boot or use --via cdrom/--via serial",
            ));
        }
        let drive = self
            .machine_dir()
            .and_then(|d| origami_machine::read_machine(d).ok())
            .and_then(|f| {
                f.drive
                    .into_iter()
                    .find(|d| d.kind == "tape")
                    .map(|d| d.name)
            })
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "no tape drive attached"))?;
        let media_dir = self.media_dir()?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let stage_dir = media_dir.join(format!(".guest-tap-{}-{seq}", std::process::id()));
        let tap_path = media_dir.join(format!("guest-tap-{}-{seq}.tap", std::process::id()));
        struct Cleanup(PathBuf, PathBuf, bool);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
                if self.2 {
                    let _ = std::fs::remove_file(&self.1);
                }
            }
        }
        let mut cleanup = Cleanup(stage_dir.clone(), tap_path.clone(), true);
        let file_name = Path::new(remote_path)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("payload");
        std::fs::create_dir_all(&stage_dir)
            .and_then(|()| std::fs::write(stage_dir.join(file_name), data))
            .and_then(|()| {
                let mut tar = Vec::new();
                origami_media::tap::pack_dir_to_tar(&stage_dir, &mut tar)?;
                let f = std::fs::File::create(&tap_path)?;
                origami_media::tap::tar_to_tap(
                    std::io::Cursor::new(tar),
                    BufWriter::new(f),
                    origami_media::tap::DEFAULT_BLOCK_SIZE,
                )
            })
            .map_err(|e| Reply::err(ErrorKind::Io, format!("build tape payload: {e}")))?;
        self.session
            .media(&drive, Some(&tap_path))
            .map_err(engine_error)?;
        cleanup.2 = false;
        let prev = self
            .loaded_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(drive.clone(), tap_path.clone());
        if let Some(p) = prev {
            let _ = std::fs::remove_file(p);
        }
        self.current_media
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(drive.clone(), tap_path);
        let (crc, bytes) = origami_media::cksum::cksum_bytes(data);
        Ok(json!({
            "path": remote_path,
            "transport": "tape",
            "drive": drive,
            "bytes": bytes,
            "crc": crc,
        }))
    }

    fn guest_put_nfs(
        &self,
        params: &GuestFileParams,
        data: &[u8],
        opts: &crate::guest::LoginOpts,
    ) -> Result<serde_json::Value, Reply> {
        let remote_path = params.path.as_str();
        validate_guest_path(remote_path)?;
        let share = self
            .machine_dir()
            .and_then(|d| origami_machine::read_machine(d).ok())
            .and_then(|f| f.share.into_iter().next())
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "no NFS share configured"))?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let stage_name = format!(".origami-cp-{}-{seq}", std::process::id());
        let dst = share.path.join(&stage_name);
        struct StageGuard(PathBuf);
        impl Drop for StageGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        std::fs::write(&dst, data).map_err(|e| {
            Reply::err(
                ErrorKind::Io,
                format!("write NFS share {}: {e}", dst.display()),
            )
        })?;
        let _guard = StageGuard(dst.clone());
        let (crc, bytes) = origami_media::cksum::cksum_bytes(data);
        let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
        let parent_stmt = mkdir_parent_stmt(remote_path);
        let q_dst = sh_quote(remote_path);
        let q_share = sh_quote(&format!("10.98.0.4:/{}", share.name));
        let script = format!(
            "{}\
             {parent_stmt}\
             cp \"$_mp/{stage_name}\" {q_dst}; _rc=$?\n\
             if [ \"$_um\" -eq 1 ]; then umount \"$_mp\" 2>/dev/null; rmdir \"$_mp\" 2>/dev/null; fi\n\
             [ \"$_rc\" -eq 0 ] || exit \"$_rc\"\n\
             cksum {q_dst}\n",
            nfs_mount_snippet(&share.name, &q_share),
        );
        let out = crate::guest::exec(&mut sess, &script, opts, Duration::from_secs(60))
            .map_err(|e| e.into_reply())?;
        if out.exit_code != 0 {
            return Err(Reply::err(
                ErrorKind::Engine,
                format!(
                    "nfs copy failed in guest (rc={}): {}",
                    out.exit_code,
                    out.stdout.trim()
                ),
            ));
        }
        verify_remote_cksum(&out.stdout, crc, bytes, remote_path)?;
        Ok(json!({
            "path": remote_path,
            "transport": "nfs",
            "share": share.name,
            "bytes": bytes,
            "crc": crc,
        }))
    }

    fn guest_put_ssh(
        &self,
        data: &[u8],
        remote_path: &str,
        user: &str,
    ) -> Result<serde_json::Value, Reply> {
        let port = self.guest_ssh_port().ok_or_else(|| {
            Reply::err(ErrorKind::Unsupported, "no TCP forward for guest port 22")
        })?;
        let stage_dir = self.media_dir()?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let stage = stage_dir.join(format!(".ssh-put-{}-{seq}", std::process::id()));
        std::fs::write(&stage, data)
            .map_err(|e| Reply::err(ErrorKind::Io, format!("stage ssh payload: {e}")))?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(stage.clone());
        let status = std::process::Command::new("scp")
            .args([
                "-q",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "ConnectTimeout=15",
                "-P",
                &port.to_string(),
            ])
            .arg(&stage)
            .arg(format!("{user}@127.0.0.1:{remote_path}"))
            .output()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("run scp: {e}")))?;
        if !status.status.success() {
            return Err(Reply::err(
                ErrorKind::Engine,
                format!(
                    "scp failed: {}",
                    String::from_utf8_lossy(&status.stderr).trim()
                ),
            ));
        }
        let (crc, bytes) = origami_media::cksum::cksum_bytes(data);
        Ok(json!({
            "path": remote_path,
            "transport": "ssh",
            "bytes": bytes,
            "crc": crc,
        }))
    }

    fn guest_get_nfs(
        &self,
        params: &GuestFileParams,
        opts: &crate::guest::LoginOpts,
    ) -> Result<GuestFileStream, Reply> {
        let remote_path = params.path.as_str();
        validate_guest_path(remote_path)?;
        let share = self
            .machine_dir()
            .and_then(|d| origami_machine::read_machine(d).ok())
            .and_then(|f| f.share.into_iter().next())
            .ok_or_else(|| Reply::err(ErrorKind::Unsupported, "no NFS share configured"))?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let stage_name = format!(".origami-cp-{}-{seq}", std::process::id());
        let src = share.path.join(&stage_name);
        struct StageGuard(PathBuf);
        impl Drop for StageGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _guard = StageGuard(src.clone());
        let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
        let q_src = sh_quote(remote_path);
        let q_share = sh_quote(&format!("10.98.0.4:/{}", share.name));
        let script = format!(
            "{}\
             cp {q_src} \"$_mp/{stage_name}\"; _rc=$?\n\
             if [ \"$_um\" -eq 1 ]; then umount \"$_mp\" 2>/dev/null; rmdir \"$_mp\" 2>/dev/null; fi\n\
             exit \"$_rc\"\n",
            nfs_mount_snippet(&share.name, &q_share),
        );
        let out = crate::guest::exec(&mut sess, &script, opts, Duration::from_secs(60))
            .map_err(|e| e.into_reply())?;
        if out.exit_code != 0 {
            return Err(Reply::err(
                ErrorKind::Engine,
                format!(
                    "nfs get failed in guest (rc={}): {}",
                    out.exit_code,
                    out.stdout.trim()
                ),
            ));
        }
        let bytes = std::fs::read(&src).map_err(|e| {
            Reply::err(
                ErrorKind::Io,
                format!("read NFS share {}: {e}", src.display()),
            )
        })?;
        let (crc, len) = origami_media::cksum::cksum_bytes(&bytes);
        Ok(GuestFileStream {
            reader: Box::new(std::io::Cursor::new(bytes)),
            len: Some(len),
            transport: "nfs".into(),
            crc: Some(crc),
        })
    }

    fn guest_get_ssh(&self, remote_path: &str, user: &str) -> Result<GuestFileStream, Reply> {
        let port = self.guest_ssh_port().ok_or_else(|| {
            Reply::err(ErrorKind::Unsupported, "no TCP forward for guest port 22")
        })?;
        let stage_dir = self.media_dir()?;
        let seq = self.media_seq.fetch_add(1, Ordering::Relaxed);
        let stage = stage_dir.join(format!(".ssh-get-{}-{seq}", std::process::id()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(stage.clone());
        let out = std::process::Command::new("scp")
            .args([
                "-q",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "ConnectTimeout=15",
                "-P",
                &port.to_string(),
            ])
            .arg(format!("{user}@127.0.0.1:{remote_path}"))
            .arg(&stage)
            .output()
            .map_err(|e| Reply::err(ErrorKind::Io, format!("run scp: {e}")))?;
        if !out.status.success() {
            return Err(Reply::err(
                ErrorKind::Engine,
                format!(
                    "scp failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            ));
        }
        let bytes = std::fs::read(&stage)
            .map_err(|e| Reply::err(ErrorKind::Io, format!("read scp output: {e}")))?;
        let (crc, len) = origami_media::cksum::cksum_bytes(&bytes);
        Ok(GuestFileStream {
            reader: Box::new(std::io::Cursor::new(bytes)),
            len: Some(len),
            transport: "ssh".into(),
            crc: Some(crc),
        })
    }

    fn log_path_for_stream(&self, stream: &str) -> Result<PathBuf, Reply> {
        if stream.is_empty() || stream.contains('\\') || stream.contains("..") {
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
            other => self.lines.iter().find(|l| l.name == other).map_or_else(
                || logs.join(origami_machine::serial::log_name(other)),
                |l| l.link.log_path().to_path_buf(),
            ),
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
            .ok_or_else(|| {
                Reply::err(
                    ErrorKind::Unsupported,
                    "this machine has no removable drive",
                )
            })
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

    fn resolve_media_format(
        &self,
        drive: &str,
        requested: Option<&str>,
    ) -> Result<&'static str, Reply> {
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
                    origami_media::iso9660::build_from_dir(&unpack_dir, vol, BufWriter::new(file))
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

    fn guest_state(&self, line: &str) -> Result<serde_json::Value, Reply> {
        let target = self.resolve_line(line)?;
        let _ = target.link.ensure();
        Ok(crate::guest::classify_broker(&target.broker).to_json())
    }

    fn guest_boot(&self, params: GuestBootParams) -> Result<serde_json::Value, Reply> {
        let target_state =
            crate::guest::BootTarget::parse(&params.to).map_err(|e| e.into_reply())?;
        let opts = Self::login_opts(params.user.clone(), params.password.clone());
        let timeout = crate::guest::timeout_or_default(params.timeout_ms);
        let screen = self
            .screen_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if target_state == crate::guest::BootTarget::Desktop && screen.is_none() {
            return Err(Reply::err(
                ErrorKind::Unsupported,
                crate::guest::NEEDS_DISPLAY,
            ));
        }
        let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
        let desktop = screen.as_ref().map(|s| crate::guest::DesktopDriver {
            screen: s.as_ref(),
            executor: &self.input_executor,
            head: 0,
            quiet_ms: 2500,
            poll_ms: 100,
        });
        crate::guest::boot_to_with_desktop(&mut sess, target_state, &opts, desktop, timeout)
            .map_err(|e| e.into_reply())
    }

    fn guest_exec(&self, params: GuestExecParams) -> Result<serde_json::Value, Reply> {
        let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
        let opts = Self::login_opts(params.user.clone(), params.password.clone());
        let timeout = crate::guest::timeout_or_default(params.timeout_ms);
        let res = crate::guest::exec(&mut sess, &params.command, &opts, timeout)
            .map_err(|e| e.into_reply())?;
        Ok(res.to_json())
    }

    fn guest_put_file(
        &self,
        params: GuestFileParams,
        reader: &mut dyn Read,
    ) -> Result<serde_json::Value, Reply> {
        let requested =
            crate::guest::CpTransport::parse(&params.via).map_err(|e| e.into_reply())?;
        let forwards = self.forwards_list();
        let probe = crate::guest::probe_transports(self.machine_dir(), &forwards);
        let chosen =
            crate::guest::select_cp_transport(requested, crate::guest::CpDirection::Push, &probe)
                .map_err(|e| e.into_reply())?;
        let data = crate::guest::read_payload(reader).map_err(|e| e.into_reply())?;
        let opts = Self::login_opts(params.user.clone(), params.password.clone());
        let is_auto = requested == crate::guest::CpTransport::Auto;

        let try_serial = || {
            let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
            crate::guest::put_via_serial(
                &mut sess,
                &opts,
                &data,
                &params.path,
                Duration::from_secs(60),
            )
            .map_err(|e| e.into_reply())
        };

        match chosen {
            crate::guest::CpTransport::Nfs => {
                self.guest_put_nfs(&params, &data, &opts).or_else(|e| {
                    if is_auto {
                        try_serial()
                    } else {
                        Err(e)
                    }
                })
            }
            crate::guest::CpTransport::Ssh => self
                .guest_put_ssh(&data, &params.path, &opts.user)
                .or_else(|e| if is_auto { try_serial() } else { Err(e) }),
            crate::guest::CpTransport::Tape => self.guest_put_tape(&data, &params.path),
            crate::guest::CpTransport::Cdrom => self
                .guest_put_cdrom(&params, &data, &opts)
                .or_else(|e| if is_auto { try_serial() } else { Err(e) }),
            crate::guest::CpTransport::Serial => try_serial(),
            crate::guest::CpTransport::Auto => unreachable!("auto resolved above"),
        }
    }

    fn guest_get_file(&self, params: GuestFileParams) -> Result<GuestFileStream, Reply> {
        let requested =
            crate::guest::CpTransport::parse(&params.via).map_err(|e| e.into_reply())?;
        let forwards = self.forwards_list();
        let probe = crate::guest::probe_transports(self.machine_dir(), &forwards);
        let chosen =
            crate::guest::select_cp_transport(requested, crate::guest::CpDirection::Pull, &probe)
                .map_err(|e| e.into_reply())?;
        let opts = Self::login_opts(params.user.clone(), params.password.clone());
        let is_auto = requested == crate::guest::CpTransport::Auto;

        let try_serial = || {
            let (_line, mut sess) = self.guest_lease(&params.line, params.take_lease)?;
            let (bytes, crc) = crate::guest::get_via_serial(
                &mut sess,
                &opts,
                &params.path,
                Duration::from_secs(60),
            )
            .map_err(|e| e.into_reply())?;
            let len = bytes.len() as u64;
            Ok(GuestFileStream {
                reader: Box::new(std::io::Cursor::new(bytes)),
                len: Some(len),
                transport: "serial".into(),
                crc: Some(crc),
            })
        };

        match chosen {
            crate::guest::CpTransport::Nfs => self.guest_get_nfs(&params, &opts).or_else(|e| {
                if is_auto {
                    try_serial()
                } else {
                    Err(e)
                }
            }),
            crate::guest::CpTransport::Ssh => {
                self.guest_get_ssh(&params.path, &opts.user).or_else(|e| {
                    if is_auto {
                        try_serial()
                    } else {
                        Err(e)
                    }
                })
            }
            crate::guest::CpTransport::Tape => Err(Reply::err(
                ErrorKind::Unsupported,
                "pulling a single file over tape requires drive eject --extract",
            )),
            crate::guest::CpTransport::Cdrom => Err(Reply::err(
                ErrorKind::BadRequest,
                "cdrom transport is read-only",
            )),
            crate::guest::CpTransport::Serial => try_serial(),
            crate::guest::CpTransport::Auto => unreachable!("auto resolved above"),
        }
    }

    fn screenshot_png(&self, head: u32) -> Result<Vec<u8>, Reply> {
        self.screenshot_png_opts(ScreenShotParams {
            head,
            crop: None,
            max_width: None,
        })
    }

    fn screenshot_png_opts(&self, params: ScreenShotParams) -> Result<Vec<u8>, Reply> {
        let mut frame = self.capture_rgb_frame(params.head)?;
        if let Some((x, y, w, h)) = params.crop {
            frame = frame
                .crop(x, y, w, h)
                .map_err(|e| Reply::err(ErrorKind::BadRequest, e))?;
        }
        if let Some(max_w) = params.max_width {
            frame = frame.resize_max_width(max_w);
        }
        frame.to_png().map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn screen_pixel(&self, params: ScreenPixelParams) -> Result<serde_json::Value, Reply> {
        let frame = self.capture_rgb_frame(params.head)?;
        let (r, g, b) = frame
            .pixel(params.x, params.y)
            .map_err(|e| Reply::err(ErrorKind::BadRequest, e))?;
        Ok(json!({
            "head": params.head,
            "x": params.x,
            "y": params.y,
            "r": r,
            "g": g,
            "b": b,
            "frame_hash": frame.hash_hex(),
        }))
    }

    fn screen_wait(&self, params: ScreenWaitParams) -> Result<serde_json::Value, Reply> {
        let golden = match params.golden_png_base64.as_deref() {
            Some(b64) => {
                let bytes = crate::serial_xfer::decode_base64(b64).map_err(|e| {
                    Reply::err(ErrorKind::BadRequest, format!("bad golden base64: {e}"))
                })?;
                Some(RgbFrame::from_png(&bytes).map_err(|e| {
                    Reply::err(ErrorKind::BadRequest, format!("bad golden PNG: {e}"))
                })?)
            }
            None => None,
        };
        let outcome = wait_screen(
            || {
                self.capture_rgb_frame(params.head)
                    .map_err(|r| r.error.unwrap_or_else(|| "capture failed".into()))
            },
            params.quiet_ms,
            params.timeout_ms,
            25,
            golden.as_ref(),
            params.max_diff,
        )
        .map_err(|e| Reply::err(ErrorKind::Engine, e))?;
        Ok(outcome.to_json())
    }

    fn input(&self, req: InputRequest) -> Result<serde_json::Value, Reply> {
        let source = self
            .screen_source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(source) = source {
            return self
                .input_executor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .execute(source.as_ref(), req.head, &req.steps)
                .map_err(|e| Reply::err(ErrorKind::BadRequest, e));
        }
        let backend = self
            .debug_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(backend) = backend {
            if let Some(res) = backend.send_input(&req.steps) {
                return res.map_err(|e| Reply::err(ErrorKind::Engine, e));
            }
        }
        Err(Reply::err(
            ErrorKind::Unsupported,
            "display input needs a shared display: stop the machine, then start it with `origami run -d --display shm`",
        ))
    }

    fn debug_status(&self) -> Result<serde_json::Value, Reply> {
        let backend = self.debug_backend()?;
        let mut val = backend
            .status()
            .map_err(|e| Reply::err(ErrorKind::Engine, e))?;
        if val.get("gdb_port").is_none_or(serde_json::Value::is_null) {
            if let Some(port) = *self.gdb_port.lock().unwrap_or_else(|e| e.into_inner()) {
                val["gdb_port"] = json!(port);
            }
        }
        Ok(val)
    }

    fn debug_pause(&self) -> Result<serde_json::Value, Reply> {
        self.debug_backend()?
            .pause()
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn debug_resume(&self) -> Result<serde_json::Value, Reply> {
        self.debug_backend()?
            .resume()
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn debug_regs(&self, cpu: u32) -> Result<serde_json::Value, Reply> {
        self.debug_backend()?
            .regs(cpu)
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn debug_mem(&self, params: DebugMemParams) -> Result<Vec<u8>, Reply> {
        self.debug_backend()?
            .mem(params.cpu, &params.space, params.addr, params.len)
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn debug_translate(&self, params: DebugTranslateParams) -> Result<serde_json::Value, Reply> {
        self.debug_backend()?
            .translate(params.cpu, params.addr)
            .map_err(DebugError::into_reply)
    }

    fn debug_jit(&self) -> Result<serde_json::Value, Reply> {
        self.debug_backend()?
            .jit()
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn debug_hang(&self, params: DebugHangParams) -> Result<serde_json::Value, Reply> {
        let backend = self.debug_backend()?;
        analyze_hang(backend.as_ref(), params.samples, params.interval_ms)
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
    }

    fn debug_raw(&self, params: DebugRawParams) -> Result<serde_json::Value, Reply> {
        self.debug_backend()?
            .raw(&params.command, params.hmp)
            .map_err(|e| Reply::err(ErrorKind::Engine, e))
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

fn validate_guest_path(remote_path: &str) -> Result<(), Reply> {
    if remote_path.is_empty()
        || remote_path.contains('\0')
        || remote_path.contains('\r')
        || remote_path.contains('\n')
    {
        return Err(Reply::err(ErrorKind::BadRequest, "invalid remote path"));
    }
    Ok(())
}

fn sh_quote(s: &str) -> String {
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

fn mkdir_parent_stmt(remote_path: &str) -> String {
    match Path::new(remote_path).parent().and_then(|p| p.to_str()) {
        Some(parent) if !parent.is_empty() && parent != "/" && parent != "." => {
            format!("mkdir -p {} || exit 1\n", sh_quote(parent))
        }
        _ => String::new(),
    }
}

fn nfs_mount_snippet(share_name: &str, q_share: &str) -> String {
    let pat = sh_quote(&format!(":/{share_name} "));
    format!(
        "_mp=`mount 2>/dev/null | grep {pat} | sed -n 's/^.* on \\([^ ]*\\) .*$/\\1/p' | sed -n '1p'`\n\
         _um=0\n\
         if [ -z \"$_mp\" ]; then\n\
           _mp=/tmp/.origami-nfs\n\
           mkdir -p \"$_mp\"\n\
           mount {q_share} \"$_mp\" || {{ rmdir \"$_mp\" 2>/dev/null; exit 1; }}\n\
           _um=1\n\
         fi\n"
    )
}

fn verify_remote_cksum(stdout: &str, crc: u32, bytes: u64, remote_path: &str) -> Result<(), Reply> {
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(c), Some(n)) = (parts.next(), parts.next()) {
            if let (Ok(rc), Ok(rn)) = (c.parse::<u32>(), n.parse::<u64>()) {
                if (rc, rn) == (crc, bytes) {
                    return Ok(());
                }
                return Err(Reply::err(
                    ErrorKind::Engine,
                    format!("checksum mismatch for {remote_path}: expected {crc} {bytes}, guest reported {rc} {rn}"),
                ));
            }
        }
    }
    Err(Reply::err(
        ErrorKind::Engine,
        format!(
            "missing cksum output for {remote_path}: {:?}",
            stdout.trim()
        ),
    ))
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

        // A client of the host's other server leaves this one's lease alone.
        let lease = Request::Lease { line: "l1".into() };
        c.call_data(&lease).unwrap();
        let second = Server::bind("127.0.0.1:0", host.clone()).unwrap();
        let mut probe =
            Client::connect(second.local_addr().port(), Duration::from_secs(3)).unwrap();
        probe.ping().unwrap();
        drop(probe);
        std::thread::sleep(Duration::from_millis(100));
        let list = c.call_data(&Request::SerialList {}).unwrap();
        assert!(list["lines"][0]["lease_holder"].is_u64(), "{list}");

        let ws_client = Client::connect(port, Duration::from_secs(3)).unwrap();
        let (_, mut ws_l1) = ws_client.console("l1", false, None).unwrap();
        let (mut l1_peer, _) = l1_listener.accept().unwrap();

        let ws_a_client = Client::connect(port, Duration::from_secs(3)).unwrap();
        let (_, mut ws_a) = ws_a_client.console("ioc3_a", false, None).unwrap();
        let (mut a_peer, _) = a_listener.accept().unwrap();

        // A line bound while the machine runs is the user's from then on.
        let start = [("l1".to_string(), vec![4]), ("ioc3_a".to_string(), vec![])];
        let bound = dir.path().join("bound.sock").display().to_string();
        host.bind_port("l1", &bound, "raw").unwrap();
        host.start_lines(&start);
        host.unbind_port("l1").unwrap();
        host.start_lines(&[("l1".to_string(), vec![5])]);
        let mut sent = [0; 1];
        l1_peer.read_exact(&mut sent).unwrap();
        assert_eq!(sent, [5]);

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
        let tap_info =
            crate::client::drive_load_from(dir.path(), &src_dir, Some("tape5"), Some("tap"), None)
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

    #[test]
    fn guest_http_endpoints_boot_exec_staged_lease_and_cp_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let console_sock = dir.path().join("console.sock");
        let listener = UnixListener::bind(&console_sock).unwrap();

        let (link, tail) = Link::new_for_line(dir.path(), "console", true);
        let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
        link.set_writer(writer);
        link.set_socket(console_sock.clone());

        let fake = FakeEngine::new();
        let plan = LaunchPlan::new("fake", dir.path().to_path_buf(), json!({}));
        let session = fake.launch(plan, Arc::new(|_| {})).unwrap();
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
            vec![],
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

        // Spawn simulated multi-OS serial responder over the console Unix socket.
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_cb = stop_flag.clone();
        let wm_running = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wm_cb = wm_running.clone();
        let responder = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            peer.write_all(b"System Maintenance Menu\r\n\r\nEnter Choice: ")
                .unwrap();

            let mut state = "arcs-menu";
            let mut dm_running = false;
            let mut stty_disabled = false;
            let mut heredoc: Option<(String, String, String)> = None;
            let mut files: HashMap<String, Vec<u8>> = HashMap::new();
            let mut pending = String::new();
            let mut buf = [0u8; 4096];

            while !stop_cb.load(Ordering::Acquire) {
                match peer.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => pending.push_str(&String::from_utf8_lossy(&buf[..n])),
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }

                // Process interactive lines terminated by CR or LF.
                while let Some(pos) = pending.find(['\r', '\n']) {
                    let line = pending[..pos].to_owned();
                    pending.drain(..=pos);
                    if let Some((eof, cmd_line, mut payload)) = heredoc.take() {
                        if line == eof {
                            let target = cmd_line
                                .split("> '")
                                .nth(1)
                                .unwrap()
                                .split('\'')
                                .next()
                                .unwrap()
                                .to_owned();
                            let raw = crate::serial_xfer::decode_base64(&payload).unwrap();
                            files.insert(target, raw);
                            peer.write_all(b"$ ").unwrap();
                        } else {
                            payload.push_str(&line);
                            payload.push('\n');
                            peer.write_all(b"> ").unwrap();
                            heredoc = Some((eof, cmd_line, payload));
                        }
                        continue;
                    }
                    if line.is_empty() && state == "shell" {
                        continue;
                    }
                    let mut out = if stty_disabled {
                        String::new()
                    } else {
                        format!("{line}\r\n")
                    };
                    match state {
                        "arcs-menu" if line.trim() == "5" => {
                            state = "arcs-monitor";
                            out.push_str(">> ");
                        }
                        "arcs-monitor" if line.trim() == "boot" => {
                            state = "login";
                            out.push_str("IRIX login: ");
                        }
                        "login" => {
                            state = "tset";
                            out.push_str("TERM = (vt100) ");
                        }
                        "tset" => {
                            state = "shell";
                            out.push_str("iris# ");
                        }
                        "shell" => {
                            let stripped = line.replace("''", "");
                            if line.trim() == "/bin/sh" {
                                out.push_str("$ ");
                            } else if line.trim() == "exit" {
                                out.push_str(crate::guest::NORMALIZED_PROMPT);
                            } else if line.starts_with("mkdir -p ") {
                                out.push_str("$ ");
                            } else if line.contains("PS1='ORIGAMI''sh> '") {
                                if stripped.contains("_OP_") {
                                    let op = extract_guest_marker(&stripped, "_OP_");
                                    out.push_str(&format!("{op}\r\n"));
                                }
                                out.push_str(crate::guest::NORMALIZED_PROMPT);
                            } else if line.starts_with("uname -s") {
                                out.push_str(&format!(
                                    "IRIX64\r\n{}",
                                    crate::guest::NORMALIZED_PROMPT
                                ));
                            } else if line.contains("&&echo GZIP=1") {
                                out.push_str(&format!(
                                    "GZIP=0\r\n{}",
                                    crate::guest::NORMALIZED_PROMPT
                                ));
                            } else if line.contains("&&echo UU=1") {
                                out.push_str(&format!(
                                    "UU=1\r\n{}",
                                    crate::guest::NORMALIZED_PROMPT
                                ));
                            } else if line.contains("&&echo B64=1") {
                                out.push_str(&format!(
                                    "B64=1\r\n{}",
                                    crate::guest::NORMALIZED_PROMPT
                                ));
                            } else if line.contains("&&echo CKSUM=1") {
                                out.push_str(&format!(
                                    "CKSUM=1\r\n{}",
                                    crate::guest::NORMALIZED_PROMPT
                                ));
                            } else if line.contains("stty -echo") {
                                stty_disabled = true;
                                if stripped.contains("__ORIGAMI_ST_") {
                                    let st = extract_guest_marker(&stripped, "__ORIGAMI_ST_");
                                    out.push_str(&format!("{st}\r\n"));
                                }
                            } else if line.contains("stty echo") {
                                stty_disabled = false;
                                if stripped.contains("__ORIGAMI_RS_") {
                                    let rs = extract_guest_marker(&stripped, "__ORIGAMI_RS_");
                                    out.push_str(&format!("{rs}\r\n"));
                                }
                            } else if line.starts_with("base64 -d <<'") {
                                let after = line.split("<<'").nth(1).unwrap();
                                let eof = after.split('\'').next().unwrap().to_owned();
                                heredoc = Some((eof, line, String::new()));
                            } else if line.starts_with("base64 '") {
                                let target = line.split('\'').nth(1).unwrap();
                                let raw = files.get(target).cloned().unwrap_or_default();
                                out.push_str(&crate::serial_xfer::encode_base64(&raw));
                            } else if line.starts_with("cksum '") {
                                let target = line.split('\'').nth(1).unwrap();
                                let raw = files.get(target).cloned().unwrap_or_default();
                                let (crc, len) = origami_media::cksum::cksum_bytes(&raw);
                                out.push_str(&format!("{crc} {len} {target}\r\n"));
                                if stripped.contains("__ORIGAMI_CKE_") {
                                    let m = extract_guest_marker(&stripped, "__ORIGAMI_CKE_");
                                    out.push_str(&format!("{m}\r\n"));
                                    out.push_str(crate::guest::NORMALIZED_PROMPT);
                                }
                            } else if stripped.starts_with("echo __ORIGAMI_") {
                                let m = extract_guest_marker(&stripped, "__ORIGAMI_");
                                out.push_str(&format!("{m}\r\n"));
                                if m.starts_with("__ORIGAMI_CKE_")
                                    || m.starts_with("__ORIGAMI_SHX_")
                                {
                                    out.push_str(crate::guest::NORMALIZED_PROMPT);
                                }
                            } else if stripped.contains("_OB_") {
                                let xb = extract_guest_marker(&stripped, "_OB_");
                                let xe = extract_guest_marker(&stripped, "_OE_");
                                if line.contains("ps -ef") {
                                    let mut ps_out = String::from("root 1 0 0 init\r\n");
                                    if dm_running {
                                        ps_out.push_str("root 100 1 0 /usr/bin/X11/xdm\r\n");
                                        ps_out.push_str("root 101 100 0 /usr/bin/X11/Xsgi -bs\r\n");
                                    }
                                    if wm_cb.load(Ordering::Acquire) {
                                        ps_out.push_str("root 200 100 0 /usr/bin/X11/4Dwm\r\n");
                                    }
                                    out.push_str(&format!(
                                        "{xb}\r\n{ps_out}{xe}0\r\n{}",
                                        crate::guest::NORMALIZED_PROMPT
                                    ));
                                } else if line.contains("chkconfig windowsystem ||") {
                                    out.push_str(&format!(
                                        "{xb}\r\n{xe}0\r\n{}",
                                        crate::guest::NORMALIZED_PROMPT
                                    ));
                                } else if line.contains("/etc/init.d/xdm start") {
                                    dm_running = true;
                                    out.push_str(&format!(
                                        "{xb}\r\n{xe}0\r\n{}",
                                        crate::guest::NORMALIZED_PROMPT
                                    ));
                                } else if line.contains("/tmp/.origami-") {
                                    let path = line
                                        .split("/bin/sh '")
                                        .nth(1)
                                        .unwrap()
                                        .split('\'')
                                        .next()
                                        .unwrap()
                                        .to_owned();
                                    let script = String::from_utf8_lossy(files.get(&path).unwrap())
                                        .into_owned();
                                    files.remove(&path);
                                    assert!(script.len() >= crate::guest::INLINE_CMD_LIMIT);
                                    out.push_str(&format!(
                                        "{xb}\r\nmultiline-ok\r\n{xe}7\r\n{}",
                                        crate::guest::NORMALIZED_PROMPT
                                    ));
                                } else if line.contains("exit 42") {
                                    out.push_str(&format!(
                                        "{xb}\r\ninline-fail\r\n{xe}42\r\n{}",
                                        crate::guest::NORMALIZED_PROMPT
                                    ));
                                }
                            }
                        }
                        _ => {}
                    }
                    let _ = peer.write_all(out.as_bytes());
                }
            }
        });

        // Wait for initial banner to enter broker ring.
        let mut c = Client::connect(port, Duration::from_secs(3)).unwrap();
        let openapi = c.openapi().unwrap();
        assert!(openapi["paths"]["/v1/guest/state"].is_object());
        assert!(openapi["paths"]["/v1/guest/boot"].is_object());
        assert!(openapi["paths"]["/v1/guest/exec"].is_object());
        assert!(openapi["paths"]["/v1/guest/files"].is_object());

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let st = c.guest_state("").unwrap();
            if st["state"] == "arcs-menu" {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "last state: {st}");
            std::thread::sleep(Duration::from_millis(20));
        }

        // Open an interactive console viewer holding the lease + SSE listener.
        let ws_client = Client::connect(port, Duration::from_secs(3)).unwrap();
        let (ws_meta, _ws) = ws_client.console("", true, None).unwrap();
        let viewer_conn = ws_meta["conn"].as_u64().unwrap();
        let mut sse = Client::connect(port, Duration::from_secs(3)).unwrap();
        sse.subscribe_events().unwrap();

        // Without take_lease, guest boot must return 409 LeaseHeld.
        let conflict = c
            .guest_boot(&json!({ "to": "prom" }), Duration::from_secs(3))
            .unwrap_err();
        assert!(
            matches!(
                conflict,
                origami_protocol::ClientError::Remote {
                    kind: ErrorKind::LeaseHeld,
                    ..
                }
            ),
            "expected LeaseHeld, got {conflict:?}"
        );

        // With take_lease: true, guest boot succeeds and notifies the displaced viewer.
        let prom = c
            .guest_boot(
                &json!({ "to": "prom", "take_lease": true }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(prom["state"], "arcs-monitor");

        let ev = sse.next_event(Duration::from_secs(2)).unwrap().unwrap();
        assert!(
            matches!(ev, Event::LeaseLost { conn, .. } if conn == viewer_conn),
            "expected LeaseLost for viewer {viewer_conn}, got {ev:?}"
        );

        // Boot to shell and desktop.
        let shell = c
            .guest_boot(&json!({ "to": "shell" }), Duration::from_secs(5))
            .unwrap();
        assert_eq!(shell["state"], "unix-shell");
        assert_eq!(shell["os"], "IRIX64");

        // Without a screen source, desktop boot must fail with Unsupported.
        let no_disp = c
            .guest_boot(&json!({ "to": "desktop" }), Duration::from_secs(5))
            .unwrap_err();
        assert!(
            matches!(
                no_disp,
                origami_protocol::ClientError::Remote {
                    kind: ErrorKind::Unsupported,
                    ..
                }
            ),
            "expected Unsupported without display, got {no_disp:?}"
        );

        struct LoopbackScreen {
            wm: Arc<std::sync::atomic::AtomicBool>,
            keys: Mutex<Vec<origami_engine::Key>>,
        }
        impl ScreenSource for LoopbackScreen {
            fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
                let px = if self.wm.load(Ordering::Acquire) {
                    [20u8, 80, 160]
                } else {
                    [10u8, 10, self.keys.lock().unwrap().len() as u8]
                };
                RgbFrame::new(2, 2, px.repeat(4))
            }
            fn send_input(&self, events: &[origami_engine::InputEvent]) -> Result<(), String> {
                let mut keys = self.keys.lock().unwrap();
                for ev in events {
                    if let origami_engine::InputEvent::Key { key, down: true } = *ev {
                        if key == origami_engine::Key::Backspace {
                            keys.pop();
                        } else if key != origami_engine::Key::ShiftLeft {
                            keys.push(key);
                        }
                        if key == origami_engine::Key::Enter {
                            self.wm.store(true, Ordering::Release);
                        }
                    }
                }
                Ok(())
            }
        }
        let lb_screen = Arc::new(LoopbackScreen {
            wm: wm_running.clone(),
            keys: Mutex::new(Vec::new()),
        });
        host.set_screen_source(lb_screen.clone());

        let desk = c
            .guest_boot(&json!({ "to": "desktop" }), Duration::from_secs(10))
            .unwrap();
        assert_eq!(desk["state"], "desktop");
        assert_eq!(desk["display_manager"], "running");
        assert_eq!(desk["desktop_ready"], true);
        assert_eq!(desk["visual_stable"], true);
        assert_eq!(desk["wm_process"], "4Dwm");
        assert_eq!(desk["logged_in_user"], "root");
        assert!(desk["frame_hash"].as_str().is_some_and(|h| h.len() == 16));
        assert_eq!(
            *lb_screen.keys.lock().unwrap(),
            vec![
                origami_engine::Key::R,
                origami_engine::Key::O,
                origami_engine::Key::O,
                origami_engine::Key::T,
                origami_engine::Key::Enter,
                origami_engine::Key::Enter,
            ]
        );

        // Short inline exec returning exact stdout and nonzero exit code.
        let short = c
            .guest_exec(
                &json!({ "command": "echo inline-fail; exit 42" }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(short["stdout"], "inline-fail\n");
        assert_eq!(short["exit_code"], 42);
        assert_eq!(short["staged"], false);

        // Long multi-line script (>= 200 bytes) staged through serial_xfer.
        let mut long_script = String::from("#!/bin/sh\n");
        for i in 0..10 {
            long_script.push_str(&format!("echo step-{i}-padding-to-exceed-limit\n"));
        }
        long_script.push_str("exit 7\n");
        assert!(long_script.len() >= crate::guest::INLINE_CMD_LIMIT);
        let staged = c
            .guest_exec(&json!({ "command": long_script }), Duration::from_secs(10))
            .unwrap();
        assert_eq!(staged["stdout"], "multiline-ok\n");
        assert_eq!(staged["exit_code"], 7);
        assert_eq!(staged["staged"], true);

        // PUT /v1/guest/files and GET /v1/guest/files raw round-trip with cksum verification.
        let payload = b"hello guest cp\x00\xff\n".repeat(4);
        let (want_crc, _) = origami_media::cksum::cksum_bytes(&payload);
        let put = c
            .guest_put_file(
                "/tmp/roundtrip.bin",
                "auto",
                "",
                false,
                None,
                None,
                &mut std::io::Cursor::new(&payload),
            )
            .unwrap();
        assert_eq!(put["transport"], "serial");
        assert_eq!(put["crc"], want_crc);

        let mut got = Vec::new();
        let (bytes, transport, got_crc) = c
            .guest_get_file(
                "/tmp/roundtrip.bin",
                "auto",
                "",
                false,
                None,
                None,
                &mut got,
            )
            .unwrap();
        assert_eq!(transport, "serial");
        assert_eq!(bytes, payload.len() as u64);
        assert_eq!(got_crc, Some(want_crc));
        assert_eq!(got, payload);

        stop_flag.store(true, Ordering::Release);
        drop(_ws);
        drop(server);
        responder.join().unwrap();
        drop(host);
        session.stop(Stop::Force).unwrap();
    }

    fn extract_guest_marker(cmd: &str, prefix: &str) -> String {
        let stripped = cmd.replace("''", "");
        let start = stripped.find(prefix).unwrap();
        let rest = &stripped[start..];
        let end = rest
            .find(';')
            .or_else(|| rest.find('$'))
            .or_else(|| rest.find('\r'))
            .or_else(|| rest.find('\n'))
            .unwrap_or(rest.len());
        rest[..end].trim().to_owned()
    }

    #[test]
    fn a_head_the_shared_display_does_not_carry_is_dumped_by_the_engine() {
        struct NoFrame;
        impl ScreenSource for NoFrame {
            fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
                Err("no frame received".into())
            }
            fn send_input(&self, _events: &[origami_engine::InputEvent]) -> Result<(), String> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("logs")).unwrap();
        let (link, tail) = Link::new(dir.path());
        let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
        link.set_writer(writer);
        let plan = LaunchPlan::new("fake", dir.path().into(), json!({"display": true}));
        let session = FakeEngine::new().launch(plan, Arc::new(|_| {})).unwrap();
        let host = Host::with_dir("fake", dir.path(), session, broker, link, vec![]);
        let dumped = host.capture_rgb_frame(0).unwrap();
        host.set_screen_source(Arc::new(NoFrame));
        assert_eq!(host.capture_rgb_frame(0).unwrap().to_png(), dumped.to_png());
    }

    #[test]
    fn screen_and_input_http_endpoints_work_end_to_end() {
        use crate::input::{PacingPolicy, SteerOpts};
        use origami_engine::{InputEvent, Key};

        struct FakeScreen {
            frames: Vec<RgbFrame>,
            idx: std::sync::atomic::AtomicUsize,
            cursor: Mutex<(i32, i32)>,
            events: Mutex<Vec<InputEvent>>,
        }
        impl ScreenSource for FakeScreen {
            fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
                let i = self.idx.fetch_add(1, Ordering::Relaxed);
                Ok(self.frames[i.min(self.frames.len() - 1)].clone())
            }
            fn cursor_pos(&self, _head: u32) -> Option<(i32, i32)> {
                Some(*self.cursor.lock().unwrap())
            }
            fn send_input(&self, events: &[InputEvent]) -> Result<(), String> {
                let mut cur = self.cursor.lock().unwrap();
                let mut log = self.events.lock().unwrap();
                for &ev in events {
                    if let InputEvent::PointerMove { dx, dy } = ev {
                        cur.0 = (cur.0 + dx).max(0);
                        cur.1 = (cur.1 + dy).max(0);
                    }
                    log.push(ev);
                }
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        std::fs::create_dir_all(dir.path().join("logs")).unwrap();
        let (link, tail) = Link::new(dir.path());
        let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
        link.set_writer(writer);
        let fake = FakeEngine::new();
        let plan = LaunchPlan::new("fake", dir.path().to_path_buf(), json!({}));
        let session = fake.launch(plan, Arc::new(|_| {})).unwrap();
        let host = Host::with_dir("fake", dir.path(), session.clone(), broker, link, vec![]);

        let mut grad = Vec::with_capacity(8 * 4 * 3);
        for y in 0..4u8 {
            for x in 0..8u8 {
                grad.extend_from_slice(&[x * 30, y * 60, x + y]);
            }
        }
        let frame_a = RgbFrame::new(8, 4, vec![0; 8 * 4 * 3]).unwrap();
        let frame_b = RgbFrame::new(8, 4, grad).unwrap();
        let golden_b64 = crate::serial_xfer::encode_base64(&frame_b.to_png().unwrap());
        let screen = Arc::new(FakeScreen {
            frames: vec![frame_a.clone(), frame_b.clone()],
            idx: std::sync::atomic::AtomicUsize::new(0),
            cursor: Mutex::new((10, 10)),
            events: Mutex::new(Vec::new()),
        });
        host.set_screen_source(screen.clone());
        let mut exec = InputExecutor::default();
        exec.pacing = PacingPolicy {
            max_keys_per_burst: 4,
            burst_pause: Duration::from_millis(10),
            press_hold: Duration::ZERO,
        };
        exec.steer = SteerOpts {
            tolerance: 1,
            max_iters: 16,
            settle: Duration::ZERO,
        };
        host.set_input_executor(exec);

        let server = Server::bind("127.0.0.1:0", host.clone()).unwrap();
        let mut c = Client::connect(server.local_addr().port(), Duration::from_secs(5)).unwrap();

        let schema = c.openapi().unwrap();
        assert!(schema["paths"]["/v1/screen/pixel"].is_object());
        assert!(schema["paths"]["/v1/screen/wait"].is_object());
        assert!(schema["paths"]["/v1/input"].is_object());

        // First frame is black; subsequent frames are frame_b.
        let px0 = c.screen_pixel(0, 0, 0).unwrap();
        assert_eq!(
            (px0["r"].as_u64(), px0["g"].as_u64(), px0["b"].as_u64()),
            (Some(0), Some(0), Some(0))
        );
        assert_eq!(px0["frame_hash"], frame_a.hash_hex());

        let px1 = c.screen_pixel(0, 2, 1).unwrap();
        assert_eq!(
            (px1["r"].as_u64(), px1["g"].as_u64(), px1["b"].as_u64()),
            (Some(60), Some(60), Some(3))
        );
        assert_eq!(px1["frame_hash"], frame_b.hash_hex());

        // Crop 2,1,4,2 -> max_width 2 => 2x1 PNG.
        let shot = c.screenshot_png_opts(0, Some("2,1,4,2"), Some(2)).unwrap();
        let decoded = RgbFrame::from_png(&shot).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.pixel(0, 0).unwrap(), (60, 60, 3));
        assert_eq!(decoded.pixel(1, 0).unwrap(), (120, 60, 5));

        let wait_stable = c
            .screen_wait(
                &json!({ "head": 0, "quiet_ms": 20, "timeout_ms": 500 }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(wait_stable["stable"], true);
        assert_eq!(wait_stable["frame_hash"], frame_b.hash_hex());

        let wait_match = c
            .screen_wait(
                &json!({ "head": 0, "quiet_ms": 0, "timeout_ms": 200, "golden_png_base64": golden_b64, "max_diff": 0.0 }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(wait_match["matched"], true);

        let inp = c
            .input(
                &json!({
                    "head": 0,
                    "steps": [
                        { "action": "type", "text": "ok" },
                        { "action": "move", "x": 120, "y": 85 }
                    ]
                }),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(inp["woken"], true);
        assert_eq!(inp["cursor"]["x"], 120);
        assert_eq!(inp["cursor"]["y"], 85);
        assert!(screen.events.lock().unwrap().contains(&InputEvent::Key {
            key: Key::ShiftLeft,
            down: true
        }));

        drop(server);
        session.stop(Stop::Force).unwrap();
    }
}
