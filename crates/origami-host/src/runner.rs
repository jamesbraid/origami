//! The runner: starts a machine and hosts it until it exits.
//!
//! It is the one client of the engine's console line, serves the machine's
//! control socket and the legacy raw console port, and writes the run
//! record that tells every other process where they are. QMP stays with
//! QEMU: requests open a connection each, so a user's own QMP session is
//! never locked out by the runner. [`host`] runs any engine's session;
//! [`serve`] is QEMU's.

use crate::broker::{Broker, Config, InputSink, RawPort};
use crate::host::{state_text, Host};
use crate::link::{Link, LinkSink};
use origami_engine::{RunState, Session, Stop, Wake};
use origami_machine::control as record;
use origami_machine::{Build, Description, MachineFile, PortBinding, Result};
use origami_protocol::Server;
use origami_qemu::runtime::{self, Display, LaunchOptions, Runtime};
use origami_qemu::QemuEngine;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How often the runner asks QEMU for its run state.
const POLL: Duration = Duration::from_secs(1);

pub struct ServeArgs<'a> {
    pub rt: &'a Runtime,
    pub machines: &'a Description,
    pub dir: &'a Path,
    pub file: &'a MachineFile,
    pub build: &'a Build,
    pub display: Display,
    pub once: &'a [String],
    /// `cli` or `app`, for the run record.
    pub started_by: &'a str,
    /// The terminal is the console too: a run in the foreground.
    pub foreground: bool,
    /// What the launch is asked for besides the machine: `hold` starts QEMU
    /// paused, until a client sends `cont`.
    pub options: LaunchOptions,
    /// Held on SIGINT and SIGTERM, which cancel the start until QEMU answers.
    pub interrupt: Option<origami_qemu::interrupt::Interrupt>,
}

/// How QEMU ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    /// None when a signal ended it.
    pub code: Option<i32>,
}

impl Exit {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(f, "exit status: {code}"),
            None => write!(f, "signal"),
        }
    }
}

/// An additional node-0 serial line beyond the primary console.
pub struct ExtraConsole {
    pub name: String,
    pub port: u16,
    pub socket: Option<std::path::PathBuf>,
}

/// What an engine's launch gives the runner to host.
pub struct Hosted {
    pub session: Arc<dyn Session>,
    /// The engine id the control socket reports.
    pub engine: &'static str,
    /// The loopback port of the engine's console line, which only the runner
    /// connects to; zero when `engine_socket` serves it.
    pub engine_console: u16,
    /// The engine's console endpoint, when it is a Unix socket.
    pub engine_socket: Option<std::path::PathBuf>,
    /// Name of the primary node-0 console line (`l1`, `ioc3_a`, ...).
    pub primary_console: Option<String>,
    /// Additional brokered node-0 serial lines.
    pub extra_consoles: Vec<ExtraConsole>,
    /// Peripheral port bindings configured in `machine.toml`.
    pub port_bindings: Vec<origami_machine::PortBinding>,
    /// QMP's port; zero for an engine without one or one on `qmp_socket`.
    pub qmp_port: u16,
    pub qmp_socket: Option<std::path::PathBuf>,
    pub events_port: u16,
    pub events_socket: Option<std::path::PathBuf>,
    /// Discovered loopback TCP port for the guest GDB stub, when enabled.
    pub gdb_port: Option<u16>,
    /// Optional engine-specific live debugger backend.
    pub debug_backend: Option<Arc<dyn crate::debug::DebugBackend>>,
    pub name: String,
    /// The engine process's id for the run record; zero when the engine runs
    /// inside the runner.
    pub engine_pid: u32,
    /// The shared-memory display protocol, 3 or 4, or 0 for none.
    pub display_protocol: u32,
    /// Path to the live `display.sock` endpoint when running with shared-memory display.
    pub display_socket: Option<std::path::PathBuf>,
    /// The engine's own version, if it says one, for the run record.
    pub engine_version: Option<String>,
    /// The engine's program and arguments; empty when it runs inside the runner.
    pub command_line: Vec<String>,
    /// Resolved loopback port forwards (with ephemeral host ports bound).
    pub forwards: Vec<origami_machine::PortForward>,
    /// Optional live pcap stream factory when the userspace switch is active.
    pub pcap: Option<origami_protocol::PcapSource>,
    /// Removable drives, by guest name.
    pub removable: Vec<String>,
    /// Connect the console lines at once and log their output, for an engine
    /// that keeps no log itself.
    pub connect_console: bool,
    /// What to send on each serial line, by its name, at the start and after each reset.
    pub line_input: Vec<(String, Vec<u8>)>,
    /// Held until the machine exits: the machine lock, the share switch.
    pub keep: Box<dyn std::any::Any + Send>,
}

/// Apply host-side tuning before launching an emulator (disable THP on Linux
/// so compaction does not stall TCG translation buffers).
pub fn apply_host_tuning() {
    #[cfg(target_os = "linux")]
    // SAFETY: PR_SET_THP_DISABLE takes only scalar flag arguments.
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
}

/// Reap exited orphan children when running as PID 1 without stealing the
/// engine child's exit status before `Session::status()` reads it.
#[cfg(unix)]
fn reap_orphans_if_pid1(engine_pid: u32) {
    if std::process::id() != 1 {
        return;
    }
    loop {
        // SAFETY: siginfo_t is valid when zero-initialized.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: WNOWAIT peeks without reaping so engine_pid stays intact.
        let rc = unsafe {
            libc::waitid(
                libc::P_ALL,
                0,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc != 0 {
            break;
        }
        // SAFETY: si_pid is populated by waitid when rc == 0.
        let pid = unsafe { info.si_pid() };
        if pid <= 0 || pid as u32 == engine_pid {
            break;
        }
        // SAFETY: pid is a specific exited orphan child, not engine_pid.
        unsafe {
            libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG);
        }
    }
}

#[cfg(unix)]
fn reap_all_if_pid1() {
    if std::process::id() != 1 {
        return;
    }
    // SAFETY: called only after the engine child has already exited.
    unsafe { while libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) > 0 {} }
}

/// Run the machine in this process until it exits. The background runner
/// and `origami run` in the foreground are this same function.
pub fn serve(a: ServeArgs) -> Result<Exit> {
    apply_host_tuning();
    // Hold SIGINT/SIGTERM for the runner's full lifetime so exit flushes disks.
    let _signals = origami_qemu::interrupt::Interrupt::catch();
    let ephemeral = if let Some(path) = &a.options.ephemeral_dir {
        Some(record::EphemeralDir::attach(path)?)
    } else if a.options.ephemeral {
        record::reap_orphaned_ephemerals();
        Some(record::EphemeralDir::create()?)
    } else {
        None
    };
    let state_dir = ephemeral.as_ref().map_or(a.dir, |e| e.path.as_path());
    let mut options = a.options.clone();
    if let Some(eph) = &ephemeral {
        options.ephemeral = true;
        options.ephemeral_dir = Some(eph.path.clone());
    }
    #[cfg(unix)]
    let paths = options
        .runner
        .sockets
        .private_dir()
        .map(|root| record::PrivatePaths::new(root, state_dir))
        .transpose()?;
    let start = |wake| {
        let mut launched = runtime::launch(
            a.rt,
            a.machines,
            a.dir,
            a.file,
            a.build,
            a.display,
            a.once,
            &options,
            a.interrupt,
        )?;
        let session = QemuEngine::new(a.rt.clone()).adopt(&mut launched, wake);
        // Asked of the program just started, so a record names the QEMU that runs.
        let engine_version = runtime::version(&a.rt.qemu());
        Ok(Hosted {
            session,
            engine: "qemu",
            engine_console: 0,
            engine_socket: Some(launched.sockets.console.clone()),
            primary_console: Some(launched.primary_console.clone()),
            extra_consoles: launched
                .extra_consoles
                .iter()
                .map(|(name, port, socket)| ExtraConsole {
                    name: name.clone(),
                    port: *port,
                    socket: socket.clone(),
                })
                .collect(),
            port_bindings: a.file.port.clone(),
            qmp_port: 0,
            qmp_socket: Some(launched.sockets.qmp.clone()),
            events_port: 0,
            events_socket: Some(launched.sockets.events.clone()),
            gdb_port: launched.gdb_port,
            debug_backend: None,
            name: launched.name.clone(),
            engine_pid: launched.pid(),
            display_protocol: launched.display_protocol,
            display_socket: launched.display.clone(),
            engine_version,
            command_line: launched.command_line.clone(),
            forwards: launched.forwards.clone(),
            pcap: launched.pcap.clone(),
            removable: launched.removable.iter().map(|(n, _)| n.clone()).collect(),
            connect_console: false,
            line_input: origami_machine::serial::console_choices(a.build)
                .into_iter()
                .map(|line| (line.name, line.start_input))
                .collect(),
            keep: Box::new(launched),
        })
    };
    let is_ephemeral = ephemeral.is_some();
    #[cfg(unix)]
    if let Some(paths) = paths {
        let result = host_impl(
            a.dir,
            state_dir,
            is_ephemeral,
            a.started_by,
            false,
            Some(&paths.control),
            true,
            false,
            start,
        );
        if is_ephemeral {
            close_runner_log_fds(state_dir, result.as_ref().err());
        }
        drop(ephemeral);
        return result;
    }
    let result = host_impl(
        a.dir,
        state_dir,
        is_ephemeral,
        a.started_by,
        a.foreground,
        None,
        true,
        true,
        start,
    );
    if is_ephemeral {
        close_runner_log_fds(state_dir, result.as_ref().err());
    }
    drop(ephemeral);
    result
}

/// The lines that need input before they are consoles. Origami sends nothing on
/// one the user connects to a socket.
fn lines_to_start<'a>(
    lines: &'a [(String, Vec<u8>)],
    bound: &'a [PortBinding],
) -> impl Iterator<Item = &'a (String, Vec<u8>)> {
    let bound = |name: &str| bound.iter().any(|port| port.name == name);
    let needs = move |(name, input): &&(String, Vec<u8>)| !input.is_empty() && !bound(name);
    lines.iter().filter(needs)
}

/// Redirect stdout/stderr off `logs/runner.log` before deleting an ephemeral dir so NFS does not silly-rename it.
/// `error` is logged first, for the starter that still has the log open.
#[cfg(unix)]
fn close_runner_log_fds(state_dir: &Path, error: Option<&origami_machine::Error>) {
    use std::os::unix::fs::MetadataExt;
    let Ok(log_md) = std::fs::metadata(state_dir.join("logs/runner.log")) else {
        return;
    };
    let dev = log_md.dev();
    let ino = log_md.ino();
    let Ok(null_file) = std::fs::OpenOptions::new().write(true).open("/dev/null") else {
        return;
    };
    use std::os::unix::io::AsRawFd;
    let null_fd = null_file.as_raw_fd();
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        // SAFETY: fstat inspects our own standard descriptors into a valid stat buffer.
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::fstat(fd, st.as_mut_ptr()) } == 0 {
            let st = unsafe { st.assume_init() };
            if i128::from(st.st_dev) == i128::from(dev) && i128::from(st.st_ino) == i128::from(ino)
            {
                if let Some(error) = error.filter(|_| fd == libc::STDERR_FILENO) {
                    eprintln!("origami: {error}");
                }
                // SAFETY: redirecting matched runner.log fd to open /dev/null fd.
                unsafe {
                    libc::dup2(null_fd, fd);
                }
            }
        }
    }
}

#[cfg(not(unix))]
fn close_runner_log_fds(_state_dir: &Path, _error: Option<&origami_machine::Error>) {}

/// Host an external or in-process session with optional ephemeral state dir,
/// interrupt watching, and session registration.
pub fn host_session(
    dir: &Path,
    state_dir: &Path,
    ephemeral: bool,
    started_by: &str,
    foreground: bool,
    watch_interrupt: bool,
    start: impl FnOnce(Wake) -> Result<Hosted>,
) -> Result<Exit> {
    apply_host_tuning();
    let result = host_impl(
        dir,
        state_dir,
        ephemeral,
        started_by,
        foreground,
        None,
        watch_interrupt,
        true,
        start,
    );
    if ephemeral {
        close_runner_log_fds(state_dir, result.as_ref().err());
    }
    result
}

/// Host the session `start` launches until it exits: the console broker,
/// the control socket and the run record. `start` gets the wake to hand its
/// engine.
pub fn host(
    dir: &Path,
    started_by: &str,
    foreground: bool,
    start: impl FnOnce(Wake) -> Result<Hosted>,
) -> Result<Exit> {
    apply_host_tuning();
    host_impl(
        dir, dir, false, started_by, foreground, None, false, true, start,
    )
}

#[cfg(unix)]
pub fn host_private(
    dir: &Path,
    started_by: &str,
    control_socket: &Path,
    start: impl FnOnce(Wake) -> Result<Hosted>,
) -> Result<Exit> {
    host_impl(
        dir,
        dir,
        false,
        started_by,
        false,
        Some(control_socket),
        false,
        false,
        start,
    )
}

fn register_unix(dir: &Path, host: &Arc<Host>) -> Option<Server> {
    #[cfg(unix)]
    {
        let rt_dir = match record::runtime_dir() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("origami: cannot locate runtime directory: {e}");
                return None;
            }
        };
        if let Err(e) = record::prepare_runtime_dir(&rt_dir) {
            eprintln!("origami: cannot prepare runtime directory: {e}");
            return None;
        }
        let sock = match record::runtime_socket(&rt_dir, dir) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("origami: cannot register runner socket: {e}");
                return None;
            }
        };
        if let Err(e) = record::remove_if_stale_socket(&sock) {
            eprintln!("origami: cannot clear stale runner socket: {e}");
            return None;
        }
        // For `ps`, when this runner is too busy to answer it.
        let link = record::runtime_link(&sock);
        let _ = std::fs::remove_file(&link);
        if let Err(e) =
            std::fs::canonicalize(dir).and_then(|dir| std::os::unix::fs::symlink(dir, &link))
        {
            eprintln!("origami: cannot write {}: {e}", link.display());
        }
        match Server::bind_unix(&sock, host.clone()) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("origami: cannot bind runner socket {}: {e}", sock.display());
                None
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, host);
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn host_impl(
    dir: &Path,
    state_dir: &Path,
    ephemeral: bool,
    started_by: &str,
    foreground: bool,
    control_socket: Option<&Path>,
    watch_interrupt: bool,
    register: bool,
    start: impl FnOnce(Wake) -> Result<Hosted>,
) -> Result<Exit> {
    let mut link_and_broker: Option<(Arc<Link>, Arc<Broker<LinkSink>>)> = None;
    let woken = Arc::new((Mutex::new(false), Condvar::new()));
    let wake: Wake = {
        let woken = woken.clone();
        Arc::new(move |_| {
            *woken.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            woken.1.notify_all();
        })
    };
    let hosted = start(wake)?;
    let (link, tail) = match &hosted.primary_console {
        Some(name) if !name.is_empty() => Link::new_for_line(state_dir, name, true),
        _ => Link::new(state_dir),
    };
    let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
    link.set_writer(writer);
    let _ = link_and_broker.insert((link.clone(), broker.clone()));
    let session = hosted.session.clone();
    if let Some(path) = &hosted.engine_socket {
        link.set_socket(path.clone());
    } else {
        link.set_port(hosted.engine_console);
    }
    let primary_name = hosted
        .primary_console
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "console".into());
    let mut line_specs = vec![crate::host::SerialLineSpec {
        name: primary_name,
        primary: true,
        broker: broker.clone(),
        link: link.clone(),
    }];
    for extra in &hosted.extra_consoles {
        let (x_link, x_tail) = Link::new_for_line(state_dir, &extra.name, false);
        let (x_broker, x_writer) =
            Broker::new(Config::default(), &x_tail, LinkSink(x_link.clone()));
        x_link.set_writer(x_writer);
        if let Some(path) = &extra.socket {
            x_link.set_socket(path.clone());
        } else {
            x_link.set_port(extra.port);
        }
        line_specs.push(crate::host::SerialLineSpec {
            name: extra.name.clone(),
            primary: false,
            broker: x_broker,
            link: x_link,
        });
    }
    let lines: Vec<_> = line_specs.iter().map(|line| line.link.clone()).collect();
    let start_input: Vec<_> = lines_to_start(&hosted.line_input, &hosted.port_bindings)
        .filter_map(|(name, input)| {
            let line = line_specs.iter().find(|line| line.name == *name)?;
            Some((line.link.clone(), input.clone()))
        })
        .collect();
    let start_lines = move || {
        for (link, input) in &start_input {
            if let Err(e) = LinkSink(link.clone()).write_input(input, Duration::from_secs(2)) {
                eprintln!("origami: cannot start the console on a serial line: {e}");
            }
        }
    };
    let host = Host::with_lines(
        hosted.engine,
        dir,
        state_dir,
        ephemeral,
        session.clone(),
        line_specs,
        hosted.removable,
    );
    let mut static_ports = Vec::new();
    for binding in &hosted.port_bindings {
        // A UART the host does not broker is already on its socket, inside the engine.
        if binding.name == "plp0" || !host.has_line(&binding.name) {
            static_ports.push(binding.clone());
        } else if let Err(err) = host.bind_port(&binding.name, &binding.socket, &binding.protocol) {
            eprintln!(
                "origami: cannot bind port {}: {}",
                binding.name,
                err.error.unwrap_or_default()
            );
        }
    }
    host.set_static_ports(static_ports);
    if !hosted.forwards.is_empty() {
        host.set_forwards(hosted.forwards);
    }
    host.set_pcap(hosted.pcap);
    let _display_bridge = if hosted.display_protocol == 4 {
        hosted.display_socket.as_ref().and_then(|sock| {
            match crate::display_bridge::DisplayBridge::connect(sock.clone()) {
                Ok(bridge) => {
                    host.set_screen_source(bridge.clone());
                    Some(bridge)
                }
                Err(e) => {
                    eprintln!(
                        "origami: cannot connect display bridge {}: {e}",
                        sock.display()
                    );
                    None
                }
            }
        })
    } else {
        None
    };

    let bound = (|| -> std::io::Result<_> {
        if let Some(path) = control_socket {
            #[cfg(unix)]
            return Ok((None, Server::bind_unix(path, host.clone())?));
            #[cfg(not(unix))]
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!("Unix sockets are not supported: {}", path.display()),
            ));
        }
        let attach = link.clone();
        let raw = RawPort::bind_with((Ipv4Addr::LOCALHOST, 0), broker.clone(), move || {
            // A failure shows as a console that stays silent; the next client tries again.
            let _ = attach.ensure();
        })?;
        let server = Server::bind((Ipv4Addr::LOCALHOST, 0), host.clone())?;
        Ok((Some(raw), server))
    })();
    let (mut raw, mut server) = match bound {
        Ok(b) => b,
        Err(e) => {
            let _ = session.stop(Stop::Force);
            return Err(format!("cannot open the console and control sockets: {e}").into());
        }
    };
    let console_port = raw.as_ref().map_or(0, |raw| raw.local_addr().port());
    let control_port = server.local_addr().port();
    host.set_ports(control_port, console_port, hosted.qmp_port);
    host.set_gdb_port(hosted.gdb_port);
    if let Some(backend) = hosted.debug_backend {
        host.set_debug_backend(Some(backend));
    } else if hosted.engine == "qemu" && (hosted.qmp_port != 0 || hosted.qmp_socket.is_some()) {
        let dbg_record = record::Record {
            pid: std::process::id(),
            qmp_port: hosted.qmp_port,
            qmp_socket: hosted.qmp_socket.clone(),
            qemu_pid: hosted.engine_pid,
            name: hosted.name.clone(),
            ..Default::default()
        };
        let backend = crate::debug::QemuDebugBackend::new(
            dbg_record,
            hosted.gdb_port,
            "mips64",
            Some(state_dir.to_path_buf()),
        );
        host.set_debug_backend(Some(Arc::new(backend)));
    }
    host.set_events(server.events());
    let mut reg_server = register.then(|| register_unix(state_dir, &host)).flatten();
    #[cfg(windows)]
    let _win_reg = if register {
        match record::runtime_dir().and_then(|rt_dir| {
            let id = record::session_id(state_dir)?;
            record::register_windows_for_id(&rt_dir, &id, dir, control_port)
        }) {
            Ok(reg) => Some(reg),
            Err(e) => {
                eprintln!("origami: cannot register runner: {e}");
                None
            }
        }
    } else {
        None
    };
    let mut rec = record::Record {
        pid: std::process::id(),
        qmp_port: hosted.qmp_port,
        qmp_socket: hosted.qmp_socket,
        console_port,
        name: hosted.name,
        qemu_pid: hosted.engine_pid,
        control_port,
        control_socket: control_socket.map(Path::to_path_buf),
        engine_console: hosted.engine_console,
        engine_socket: hosted.engine_socket,
        started_by: started_by.into(),
        display_protocol: hosted.display_protocol,
        serial_from: link.serial_from(),
        resets: 0,
        started: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        engine_version: hosted.engine_version.clone(),
        command_line: hosted.command_line.clone(),
    };
    // Subscribed before the record says the machine is up, so no reset is missed.
    let events = (hosted.events_port != 0 || hosted.events_socket.is_some())
        .then(|| crate::resets::subscribe(hosted.events_port, hosted.events_socket.as_deref()))
        .flatten();
    start_lines();
    record::clear_exit(state_dir);
    if let Err(e) = record::write(state_dir, &rec) {
        let _ = session.stop(Stop::Force);
        return Err(e);
    }
    let counting = events.and_then(|events| {
        crate::resets::Watch::start(state_dir, events, rec.clone(), start_lines)
    });
    if hosted.connect_console {
        for line in &lines {
            line.keep_log();
            let _ = line.ensure();
        }
    }
    let terminal = foreground
        .then(|| crate::tty::attach(&broker, &link))
        .transpose()?;

    let mut shown = state_text(&session.status().state);
    let mut stopping = false;
    let ended = loop {
        let facts = session.status();
        #[cfg(unix)]
        reap_orphans_if_pid1(hosted.engine_pid);
        // An engine that counts its own guest resets (iris); QEMU's come as events.
        let resets = session.resets();
        if resets != rec.resets {
            rec.resets = resets;
            if let Err(e) = record::write(state_dir, &rec) {
                eprintln!("origami: cannot record a guest reset: {e}");
            }
        }
        if let RunState::Exited {
            code,
            signal,
            last_error,
        } = facts.state
        {
            break record::Exit {
                code,
                signal,
                last_error,
                requested: record::read_stop_note(state_dir),
            };
        }
        if watch_interrupt && !stopping && origami_qemu::interrupt::raised() {
            stopping = true;
            eprintln!("origami: signal received; stopping cleanly");
            record::note_stop(state_dir, "stop");
            let session = session.clone();
            let _ = std::thread::Builder::new()
                .name("signal-stop".into())
                .spawn(move || {
                    if let Err(error) = session.stop(Stop::Clean { timeout: None }) {
                        eprintln!("origami: clean stop failed: {error}");
                    }
                });
        }
        let now = state_text(&facts.state);
        if now != shown {
            shown = now;
            host.state_changed(now);
        }
        let mut flag = woken.0.lock().unwrap_or_else(|e| e.into_inner());
        if !*flag {
            flag = woken
                .1
                .wait_timeout(flag, POLL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *flag = false;
    };
    #[cfg(unix)]
    reap_all_if_pid1();
    if let Some(counting) = counting {
        counting.finish();
    }
    let _ = record::write_exit(state_dir, &ended);
    // Remove the record before the lock goes: anyone who sees the machine
    // stopped must not find a record of it.
    record::clear_if_current(state_dir, &rec);
    host.state_changed("exited");
    if let Some(mut reg) = reg_server.take() {
        reg.shutdown();
        #[cfg(unix)]
        if let Ok(sock) =
            record::runtime_dir().and_then(|rt| Ok(record::runtime_socket(&rt, state_dir)?))
        {
            let _ = std::fs::remove_file(record::runtime_link(&sock));
        }
    }
    server.shutdown();
    if let Some(raw) = &mut raw {
        raw.shutdown();
    }
    if let Some(t) = terminal {
        // An engine in this process leaves its console open when it stops.
        if hosted.engine_pid == 0 {
            link.close();
        }
        t.finish();
    }
    drop(hosted.keep);
    Ok(Exit { code: ended.code })
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_engine::fake::FakeEngine;
    use origami_engine::{Engine, LaunchPlan};
    use std::time::{Duration, Instant};

    #[test]
    fn a_line_the_user_connects_gets_no_input_from_origami() {
        let lines = [("l1".to_string(), vec![4]), ("ioc3_a".to_string(), vec![])];
        assert!(lines_to_start(&lines, &[]).eq(&lines[..1]));
        let bound = [PortBinding {
            name: "l1".into(),
            socket: "/run/l1".into(),
            protocol: "raw".into(),
        }];
        assert_eq!(lines_to_start(&lines, &bound).count(), 0);
    }

    #[test]
    fn the_run_record_says_when_and_how_the_engine_was_started() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let engine = FakeEngine::new();
        let plan = LaunchPlan::new("fake", dir.path().to_path_buf(), serde_json::json!({}));
        let (tx, rx) = std::sync::mpsc::channel();
        let path = dir.path().to_path_buf();
        let runner = std::thread::spawn(move || {
            host(&path, "test", false, |wake| {
                let session = engine.launch(plan, wake)?;
                tx.send(session.clone()).unwrap();
                Ok(Hosted {
                    session,
                    engine: "fake",
                    engine_console: 0,
                    engine_socket: None,
                    primary_console: None,
                    extra_consoles: Vec::new(),
                    port_bindings: Vec::new(),
                    qmp_port: 0,
                    qmp_socket: None,
                    events_port: 0,
                    events_socket: None,
                    gdb_port: None,
                    debug_backend: None,
                    name: "m".into(),
                    engine_pid: 0,
                    display_protocol: 0,
                    display_socket: None,
                    engine_version: Some("1.2".into()),
                    command_line: vec!["fake".into(), "-S".into()],
                    forwards: vec![],
                    pcap: None,
                    removable: vec![],
                    connect_console: false,
                    line_input: vec![],
                    keep: Box::new(()),
                })
            })
        });
        let session = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let deadline = Instant::now() + Duration::from_secs(10);
        let rec = loop {
            match record::read(dir.path()) {
                Ok(rec) => break rec,
                Err(e) => assert!(Instant::now() < deadline, "no run record: {e}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(rec.started + 10 >= before && rec.started <= before + 10);
        assert_eq!(rec.engine_version.as_deref(), Some("1.2"));
        assert_eq!(rec.command_line, ["fake", "-S"]);
        session.stop(Stop::Force).unwrap();
        runner.join().unwrap().unwrap();
    }
}

#[cfg(all(test, unix))]
mod private_tests {
    use super::*;
    use origami_engine::{Engine, LaunchPlan, RunProblem};
    use origami_protocol::{Client, Request};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_runner_serves_control_and_removes_its_record_on_stop() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        std::fs::create_dir(root.path().join("logs")).unwrap();
        let dir = root.path().to_path_buf();
        let socket = dir.join("control.sock");
        let serial = dir.join("serial.sock");
        let listener = std::os::unix::net::UnixListener::bind(&serial).unwrap();
        let runner_dir = dir.clone();
        let runner_socket = socket.clone();
        let (seen, session_seen) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            host_private(&runner_dir, "app", &runner_socket, |wake| {
                let fake = origami_engine::fake::FakeEngine::new();
                let plan = LaunchPlan::new(
                    "fake",
                    runner_dir.clone(),
                    serde_json::json!({ "removable": ["cd"] }),
                );
                let session = fake.launch(plan, wake)?;
                fake.sessions()[0].pause_for_problem(RunProblem::DiskWriteNoSpace);
                seen.send(fake.sessions()[0].clone()).unwrap();
                Ok(Hosted {
                    session,
                    engine: "fake",
                    engine_console: 0,
                    engine_socket: Some(serial),
                    primary_console: None,
                    extra_consoles: Vec::new(),
                    port_bindings: Vec::new(),
                    qmp_port: 0,
                    qmp_socket: None,
                    events_port: 0,
                    events_socket: None,
                    gdb_port: None,
                    debug_backend: None,
                    name: "test".into(),
                    engine_pid: 0,
                    display_protocol: 0,
                    display_socket: None,
                    engine_version: None,
                    command_line: Vec::new(),
                    forwards: Vec::new(),
                    pcap: None,
                    removable: vec!["cd".into()],
                    connect_console: false,
                    line_input: vec![("console".into(), vec![4]), ("bound".into(), vec![4])],
                    keep: Box::new(()),
                })
            })
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let rec = loop {
            if let Ok(rec) = record::read(&dir) {
                break rec;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        // A line that needs input before it is a console has had it by now.
        let mut sent = [0; 1];
        let (mut peer, _) = listener.accept().unwrap();
        std::io::Read::read_exact(&mut peer, &mut sent).unwrap();
        assert_eq!(sent, [4]);
        peer.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(
            std::io::Read::read(&mut peer, &mut sent).is_err(),
            "sent once"
        );
        assert_eq!(rec.control_port, 0);
        assert_eq!(rec.console_port, 0);
        assert_eq!(rec.control_socket.as_deref(), Some(socket.as_path()));
        let mut client = Client::connect_unix(&socket, Duration::from_secs(2)).unwrap();
        assert_eq!(client.ping().unwrap().engine, "fake");
        assert!(client.offers(origami_protocol::Verb::SetAudioMuted));
        assert_eq!(client.openapi().unwrap()["openapi"], "3.1.0");
        client
            .call(&Request::SetAudioMuted { muted: true })
            .unwrap();
        // A CD change reaches the running session through the runner.
        let session = session_seen.recv().unwrap();
        let iso = std::path::PathBuf::from("/a.iso");
        client
            .call(&Request::CdromLoad {
                path: iso.display().to_string(),
                drive: None,
            })
            .unwrap();
        client.call(&Request::CdromEject { drive: None }).unwrap();
        assert!(client
            .call_data(&Request::CdromEject {
                drive: Some("nope".into())
            })
            .is_err());
        assert_eq!(
            session.media_changes(),
            [("cd".into(), Some(iso)), ("cd".into(), None)]
        );
        let status = client.call_data(&Request::Status {}).unwrap();
        assert_eq!(status["state"], "paused");
        assert_eq!(
            serde_json::from_value::<RunProblem>(status["problem"].clone()).unwrap(),
            RunProblem::DiskWriteNoSpace
        );
        client.call(&Request::Resume {}).unwrap();
        let status = client.call_data(&Request::Status {}).unwrap();
        assert_eq!(status["state"], "running");
        assert_eq!(status.get("problem"), Some(&serde_json::Value::Null));
        let console_client = Client::connect_unix(&socket, Duration::from_secs(2)).unwrap();
        let (data, raw) = console_client.console("", false, None).unwrap();
        let data: origami_protocol::ConsoleData = serde_json::from_value(data).unwrap();
        let console =
            origami_qemu::RunnerConsole::new(raw, data.live_from.saturating_sub(data.start));
        assert_eq!(origami_engine::ConsoleIo::history_len(&console), 0);
        drop(console);
        drop(peer);
        client
            .call_data(&Request::Stop {
                clean: true,
                timeout: Some(5),
            })
            .unwrap();
        thread.join().unwrap().unwrap();
        assert!(!socket.exists());
        assert!(record::read(&dir).is_err());
    }

    #[test]
    fn a_clean_stop_whose_quit_could_not_be_sent_is_answered_with_the_error() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        std::fs::create_dir(root.path().join("logs")).unwrap();
        let dir = root.path().to_path_buf();
        let socket = dir.join("control.sock");
        let serial = dir.join("serial.sock");
        let listener = std::os::unix::net::UnixListener::bind(&serial).unwrap();
        let runner_dir = dir.clone();
        let runner_socket = socket.clone();
        let (seen, session_seen) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            host_private(&runner_dir, "app", &runner_socket, |wake| {
                let fake = origami_engine::fake::FakeEngine::new();
                let plan = LaunchPlan::new("fake", runner_dir.clone(), serde_json::json!({}));
                let session = fake.launch(plan, wake)?;
                seen.send(fake.sessions()[0].clone()).unwrap();
                Ok(Hosted {
                    session,
                    engine: "fake",
                    engine_console: 0,
                    engine_socket: Some(serial),
                    primary_console: None,
                    extra_consoles: Vec::new(),
                    port_bindings: Vec::new(),
                    qmp_port: 0,
                    qmp_socket: None,
                    events_port: 0,
                    events_socket: None,
                    gdb_port: None,
                    debug_backend: None,
                    name: "test".into(),
                    engine_pid: 0,
                    display_protocol: 0,
                    display_socket: None,
                    engine_version: None,
                    command_line: Vec::new(),
                    forwards: Vec::new(),
                    pcap: None,
                    removable: Vec::new(),
                    connect_console: false,
                    line_input: vec![("console".into(), vec![])],
                    keep: Box::new(()),
                })
            })
        });
        let session = session_seen.recv().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while record::read(&dir).is_err() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut client = Client::connect_unix(&socket, Duration::from_secs(2)).unwrap();
        session.fail_stop_ask("boom");
        let stop = Request::Stop {
            clean: true,
            timeout: None,
        };
        let error = client.call_data(&stop).unwrap_err().to_string();
        assert!(error.contains("boom"), "{error}");
        // Nothing waits for an exit that was never asked for.
        let status = client.call_data(&Request::Status {}).unwrap();
        assert_eq!(status["state"], "running");
        client
            .call_data(&Request::Stop {
                clean: false,
                timeout: None,
            })
            .unwrap();
        thread.join().unwrap().unwrap();
        // Nothing was sent on a line that starts as a console.
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn status_reports_resolved_forwards_and_pcap_streams_or_returns_501() {
        use std::io::{Read, Write};
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        std::fs::create_dir(root.path().join("logs")).unwrap();
        let dir = root.path().to_path_buf();
        let socket = dir.join("control.sock");
        let serial = dir.join("serial.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&serial).unwrap();

        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(Some(rx)));
        let pcap_src: origami_protocol::PcapSource = std::sync::Arc::new(move || {
            let rx = rx.lock().unwrap().take().expect("one subscriber");
            struct ChanReader(std::sync::mpsc::Receiver<Vec<u8>>, Vec<u8>, usize);
            impl Read for ChanReader {
                fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                    while self.2 >= self.1.len() {
                        match self.0.recv() {
                            Ok(next) => {
                                self.1 = next;
                                self.2 = 0;
                            }
                            Err(_) => return Ok(0),
                        }
                    }
                    let avail = &self.1[self.2..];
                    let n = avail.len().min(buf.len());
                    buf[..n].copy_from_slice(&avail[..n]);
                    self.2 += n;
                    Ok(n)
                }
            }
            Box::new(ChanReader(rx, Vec::new(), 0))
        });

        let runner_dir = dir.clone();
        let runner_socket = socket.clone();
        let thread = std::thread::spawn(move || {
            host_private(&runner_dir, "cli", &runner_socket, |wake| {
                let fake = origami_engine::fake::FakeEngine::new();
                let plan = LaunchPlan::new("fake", runner_dir.clone(), serde_json::json!({}));
                let session = fake.launch(plan, wake)?;
                Ok(Hosted {
                    session,
                    engine: "fake",
                    engine_console: 0,
                    engine_socket: Some(serial),
                    primary_console: None,
                    extra_consoles: Vec::new(),
                    port_bindings: Vec::new(),
                    qmp_port: 0,
                    qmp_socket: None,
                    events_port: 0,
                    events_socket: None,
                    gdb_port: None,
                    debug_backend: None,
                    name: "test".into(),
                    engine_pid: 0,
                    display_protocol: 0,
                    display_socket: None,
                    engine_version: None,
                    command_line: Vec::new(),
                    forwards: vec![origami_machine::PortForward {
                        name: "ssh".into(),
                        protocol: "tcp".into(),
                        host_port: 44122,
                        guest_port: 22,
                    }],
                    pcap: Some(pcap_src),
                    removable: Vec::new(),
                    connect_console: false,
                    line_input: vec![],
                    keep: Box::new(()),
                })
            })
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while record::read(&dir).is_err() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }

        let mut client = Client::connect_unix(&socket, Duration::from_secs(2)).unwrap();
        let status = client.call_data(&Request::Status {}).unwrap();
        assert_eq!(
            status["ports"]["forwards"],
            serde_json::json!(["44122->22/tcp"])
        );
        assert_eq!(status["ports"]["forward_rules"][0]["host_port"], 44122);

        let mut header = vec![0u8; 24];
        header[0..4].copy_from_slice(&0xa1b2_c3d4u32.to_le_bytes());
        let mut frame = vec![0xaa; 32];
        frame[0..4].copy_from_slice(&1u32.to_le_bytes());
        tx.send(header.clone()).unwrap();
        tx.send(frame.clone()).unwrap();
        drop(tx);

        let mut pcap_client = Client::connect_unix(&socket, Duration::from_secs(2)).unwrap();
        let mut got = Vec::new();
        pcap_client.stream_pcap(&mut got).unwrap();
        let mut expected = header;
        expected.extend_from_slice(&frame);
        assert_eq!(got, expected);

        client
            .call_data(&Request::Stop {
                clean: false,
                timeout: None,
            })
            .unwrap();
        thread.join().unwrap().unwrap();

        // Without a pcap source, GET /v1/net/pcap returns HTTP 501.
        let sock2 = dir.join("nopcap.sock");
        let ser2 = dir.join("nopcap-ser.sock");
        let _l2 = std::os::unix::net::UnixListener::bind(&ser2).unwrap();
        let d2 = dir.clone();
        let s2 = sock2.clone();
        let t2 = std::thread::spawn(move || {
            host_private(&d2, "cli", &s2, |wake| {
                let fake = origami_engine::fake::FakeEngine::new();
                let plan = LaunchPlan::new("fake", d2.clone(), serde_json::json!({}));
                let session = fake.launch(plan, wake)?;
                Ok(Hosted {
                    session,
                    engine: "fake",
                    engine_console: 0,
                    engine_socket: Some(ser2),
                    primary_console: None,
                    extra_consoles: Vec::new(),
                    port_bindings: Vec::new(),
                    qmp_port: 0,
                    qmp_socket: None,
                    events_port: 0,
                    events_socket: None,
                    gdb_port: None,
                    debug_backend: None,
                    name: "nopcap".into(),
                    engine_pid: 0,
                    display_protocol: 0,
                    display_socket: None,
                    engine_version: None,
                    command_line: Vec::new(),
                    forwards: Vec::new(),
                    pcap: None,
                    removable: Vec::new(),
                    connect_console: false,
                    line_input: vec![],
                    keep: Box::new(()),
                })
            })
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while record::read(&dir).is_err() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut raw = std::os::unix::net::UnixStream::connect(&sock2).unwrap();
        raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        raw.write_all(b"GET /v1/net/pcap HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut resp = String::new();
        raw.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 501"), "{resp}");
        let mut c2 = Client::connect_unix(&sock2, Duration::from_secs(2)).unwrap();
        c2.call_data(&Request::Stop {
            clean: false,
            timeout: None,
        })
        .unwrap();
        t2.join().unwrap().unwrap();
    }
}
