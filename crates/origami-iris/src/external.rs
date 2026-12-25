//! Subprocess driver for running an external `iris` fork binary under `origami`.
//!
//! Avoids linking the pinned `iris` crate so newer local forks work without
//! updating `runtime.lock` or breaking default/Android builds.

use crate::config;
use crate::describe::{self, Console, Iris, Model};
use crate::SOCKET_PATH_MAX;
use origami_engine::{
    ConsoleInfo, ConsoleIo, Control, DisplayEndpoint, Facts, MachineId, Result, RunState, Session,
    Stop, Wake,
};
use origami_machine::dir::MachineDir;
use origami_machine::{stores, Build, MachineFile, PortForward};
use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// CLI flags advertised by `<bin> --help`.
#[derive(Clone, Debug, Default)]
pub struct FlagSet {
    pub flags: BTreeSet<String>,
}

impl FlagSet {
    pub fn probe(bin: &Path) -> Result<Self> {
        let out = Command::new(bin)
            .arg("--help")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("failed to run {} --help: {e}", bin.display()))?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(Self::parse(&text))
    }

    pub fn parse(help: &str) -> Self {
        let mut flags = BTreeSet::new();
        for token in help.split(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '=')) {
            if let Some(rest) = token.strip_prefix("--") {
                let name = rest.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
                if !name.is_empty() {
                    flags.insert(format!("--{name}"));
                }
            }
        }
        Self { flags }
    }

    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }
}

/// The machine in `file` as an external iris builds it, or why it cannot. The
/// settings of another engine's machine say nothing to iris and are left out.
pub fn resolve(file: &MachineFile) -> Result<Build> {
    let machines = describe::description(Iris::External);
    let problems = machines.check(file).into_iter();
    let problems: Vec<_> = problems
        .filter(|problem| problem.code != "setting")
        .map(|problem| problem.message)
        .collect();
    if !problems.is_empty() {
        return Err(format!("iris cannot run this machine: {}", problems.join("; ")).into());
    }
    let build = machines.build(&file.machine)?;
    for drive in file.drive.iter().filter(|drive| drive.kind != "tape") {
        config::check_disk(Model::of(&build)?, drive)?;
    }
    Ok(build)
}

/// Options for launching an external `iris` binary.
#[derive(Clone, Debug)]
pub struct ExternalOptions {
    pub bin: PathBuf,
    pub display: bool,
    pub hold: bool,
    pub no_audio: bool,
    pub ephemeral: bool,
    pub prom_only: bool,
    pub gdb_port: Option<u16>,
    /// Optional network switch guest stream (`unix:...` or `tcp:...`).
    pub guest_stream: Option<String>,
    pub extra_args: Vec<String>,
}

/// A serial line, on a Unix socket or, without one, a loopback port.
pub struct Line {
    pub name: String,
    pub socket: Option<PathBuf>,
    pub port: u16,
}

/// Handles returned to the runner host after spawning the external `iris` child.
pub struct ExternalLaunched {
    pub session: Arc<ExternalIrisSession>,
    /// The serial lines, the PROM's console first.
    pub lines: Vec<Line>,
    pub monitor_port: Arc<AtomicU16>,
    pub gdb_port: Option<u16>,
    pub pid: u32,
    pub command_line: Vec<String>,
    pub removable: Vec<String>,
    /// Port forwards iris was given, with their host ports.
    pub forwards: Vec<PortForward>,
    pub keep: Box<dyn std::any::Any + Send>,
}

fn quote(path: &Path) -> String {
    quote_str(&path.display().to_string())
}

fn quote_str(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

/// The PROM iris runs, or none for the one built into it. It takes a PROM of
/// up to 8 MiB, so not the whole flash of an IP35 node board.
fn find_prom(dir: &Path, build: &Build) -> Option<PathBuf> {
    let files = ["iris-prom.bin", &build.boot_flash_file(), "prom.bin"];
    let mut files = files.into_iter().map(|name| dir.join("state").join(name));
    let taken = |file: &PathBuf| {
        fs::metadata(file).is_ok_and(|data| data.is_file() && data.len() <= 8 << 20)
    };
    files.find(taken)
}

/// The file iris keeps each store of `build` in: the machine's own, or a copy
/// where the run has a state directory of its own.
fn prepare_stores(dir: &Path, state_dir: &Path, build: &Build) -> Result<Vec<(String, PathBuf)>> {
    let mut stores = vec![];
    for item in &build.stores {
        let from = stores::state_path(dir, item);
        let used = stores::state_path(state_dir, item);
        // iris fills a store that is missing, not one that is blank.
        let filled_by_iris = matches!(item.initial.as_str(), "boot-prom" | "controller-nvram");
        if filled_by_iris && fs::read(&from).is_ok_and(|b| b.iter().all(|&b| b == 0)) {
            if from == used {
                fs::remove_file(&used)?;
            }
        } else if from != used && from.is_file() {
            fs::copy(&from, &used)?;
        }
        stores.push((item.name.clone(), used));
    }
    Ok(stores)
}

fn is_qcow2(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == *b"QFI\xfb"
}

/// QEMU's overlay for `drive`, when it holds anything written.
fn qemu_writes(dir: &MachineDir, drive: &origami_machine::Drive) -> Result<Option<PathBuf>> {
    let slot = format!("{}:{}", drive.bus, drive.target);
    for key in [format!("{slot}:{}", drive.name), slot] {
        let path = dir
            .resolve("state/overlays")
            .join(origami_machine::sha256_hex(key.as_bytes()))
            .join("disk.qcow2");
        if !path.is_file() {
            continue;
        }
        // A new qcow2's top-level table is all zeros until a cluster is written.
        let mut file = fs::File::open(&path)?;
        let mut header = [0u8; 48];
        file.read_exact(&mut header)?;
        let entries = u32::from_be_bytes(header[36..40].try_into()?);
        let offset = u64::from_be_bytes(header[40..48].try_into()?);
        file.seek(SeekFrom::Start(offset))?;
        let mut table = Vec::new();
        file.take(u64::from(entries) * 8).read_to_end(&mut table)?;
        if table.iter().any(|&b| b != 0) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The disks to give a separate iris, with their writes sent to `state_dir`.
#[cfg(unix)]
fn stage_disks(inp: &TomlInputs<'_>) -> Result<MachineFile> {
    let machine = inp.dir.path();
    if inp.ephemeral {
        return Ok(crate::overlay::disposable(inp.state_dir, machine, inp.file, true)?.file);
    }
    crate::overlay::external_disks(machine, inp.file)
}

#[cfg(not(unix))]
fn stage_disks(inp: &TomlInputs<'_>) -> Result<MachineFile> {
    let mut file = inp.file.clone();
    let disk_dir = inp.state_dir.join("state/disks");
    for drive in &mut file.drive {
        if drive.kind != "disk" || !(inp.ephemeral || drive.overlay) {
            continue;
        }
        let base = inp.dir.resolve(&drive.image);
        let ext = base.extension().and_then(|e| e.to_str()).unwrap_or("raw");
        fs::create_dir_all(&disk_dir)?;
        let copy = disk_dir.join(format!("disk-{}.{ext}", config::drive_id(drive)));
        fs::copy(&base, &copy)?;
        drive.image = copy.to_string_lossy().into_owned();
        drive.overlay = true;
    }
    Ok(file)
}

/// Whether a run must write, or start from, a raw disk's overlay. iris `--ci`
/// gives each start a new one in TMPDIR instead, unless told to keep them.
fn needs_own_overlay(
    file: &MachineFile,
    dir: &Path,
    state_dir: &Path,
    ephemeral: bool,
) -> Result<bool> {
    for drive in &file.drive {
        let base = origami_machine::resolve(dir, &drive.image);
        if drive.kind == "disk"
            && drive.overlay
            && !origami_machine::is_chd(&base)
            && (!ephemeral || !origami_machine::iris_disk_writes(state_dir, drive)?.is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub struct TomlInputs<'a> {
    pub file: &'a MachineFile,
    pub build: &'a Build,
    pub dir: &'a MachineDir,
    pub state_dir: &'a Path,
    pub serial_a: &'a Path,
    pub serial_b: &'a Path,
    /// The system controller's port, for a machine that has one.
    pub l1_port: Option<u16>,
    /// Each store and its file.
    pub stores: &'a [(String, PathBuf)],
    pub prom_path: Option<&'a Path>,
    pub display: bool,
    pub no_audio: bool,
    pub ephemeral: bool,
    pub prom_only: bool,
    pub guest_stream: Option<&'a str>,
}

/// The forwards iris's NAT serves, each with its host port chosen. iris only
/// logs a port it cannot bind, so that is refused here.
fn resolve_forwards(file: &MachineFile, guest_stream: Option<&str>) -> Result<Vec<PortForward>> {
    // Other modes leave forwards inactive, as they do on QEMU.
    if file.network.mode != "user" {
        return Ok(Vec::new());
    }
    if guest_stream.is_some() && !file.network.forward.is_empty() {
        return Err(
            "external iris cannot forward ports on a machine with shares; \
                    remove the shares or the forwards, or run it with QEMU"
                .into(),
        );
    }
    let mut resolved = file.network.forward.clone();
    for rule in &mut resolved {
        if rule.host_port == 0 {
            rule.host_port = origami_machine::control::free_port()?;
            continue;
        }
        let address = ("127.0.0.1", rule.host_port);
        let bound = if rule.protocol == "udp" {
            std::net::UdpSocket::bind(address).map(drop)
        } else {
            std::net::TcpListener::bind(address).map(drop)
        };
        bound.map_err(|e| {
            format!(
                "port forward {}: host port {} is not available: {e}",
                rule.name, rule.host_port
            )
        })?;
    }
    Ok(resolved)
}

/// Generate a verified `iris.toml` for the external `iris` binary.
pub fn render_external_toml(inp: &TomlInputs<'_>) -> Result<String> {
    let memory = inp
        .file
        .machine
        .memory_per_node
        .strip_suffix("MiB")
        .ok_or("memory_per_node must use MiB")?
        .parse::<u32>()?;
    let model = Model::of(inp.build)?;
    let banks = config::banks_line(inp.build, memory)?;

    let mut t = String::new();
    match inp.prom_path {
        Some(p) => writeln!(t, "prom = {}", quote(p))?,
        None => writeln!(t, "prom = \"(embedded)\"")?,
    }
    let state = inp.state_dir.join("state");
    let (lines, controller) = config::store_lines(inp.build, inp.stores, &state)?;
    t += &lines;
    writeln!(t, "{banks}")?;
    writeln!(t, "headless = {}", !inp.display)?;
    writeln!(t, "no_audio = {}", inp.no_audio)?;
    let subnet = origami_machine::addressing::Addresses::of(inp.file)?;
    writeln!(t, "nat_subnet = {}", quote_str(&subnet.cidr()))?;
    // Port 0 lets Iris bind a free loopback port and print it on stdout.
    writeln!(t, "monitor_port = 0")?;
    writeln!(t, "serial_socket_a = {}", quote(inp.serial_a))?;
    writeln!(t, "serial_socket_b = {}", quote(inp.serial_b))?;
    t += &config::machine_tables(inp.build, inp.l1_port, controller)?;
    let board = if !inp.display && model.runs_bare() {
        Some("none".into())
    } else {
        model.board(&inp.file.pipe)
    };
    t += &config::graphics_table(board.as_deref());

    match (
        inp.file.network.mode.as_str(),
        inp.file.network.endpoint.as_deref(),
        inp.guest_stream,
    ) {
        ("user" | "private", _, Some(stream)) => {
            writeln!(
                t,
                "\n[network]\nmode = \"stream\"\nstream = {}",
                quote_str(stream)
            )?;
        }
        ("none", _, _) => {
            writeln!(t, "\n[network]\nmode = \"off\"")?;
        }
        ("private", Some(endpoint), _) => {
            let peer = if endpoint.starts_with("tcp:") {
                endpoint.to_owned()
            } else {
                format!("unix:{}", inp.dir.resolve(endpoint).display())
            };
            writeln!(
                t,
                "\n[network]\nmode = \"stream\"\nstream = {}",
                quote_str(&peer)
            )?;
        }
        _ => {
            writeln!(t, "\n[network]\nmode = \"nat\"")?;
        }
    }
    let mac = inp
        .file
        .identity
        .as_ref()
        .map_or(crate::nvram::DEFAULT_MAC, |i| &i.mac);
    writeln!(t, "mac = {}", quote_str(mac))?;
    if inp.file.network.mode == "user" {
        for rule in &inp.file.network.forward {
            writeln!(
                t,
                "\n[[port_forward]]\nproto = {}\nhost_port = {}\nguest_port = {}",
                quote_str(&rule.protocol),
                rule.host_port,
                rule.guest_port
            )?;
        }
    }

    t += config::drives_table(Iris::External, model);
    if !inp.prom_only {
        for drive in &inp.file.drive {
            if drive.kind == "tape" {
                continue;
            }
            let base = inp.dir.resolve(&drive.image);
            if is_qcow2(&base) {
                return Err(format!(
                    "external iris does not support qcow2 image {}; attach a raw or CHD image",
                    base.display()
                )
                .into());
            }
            if drive.kind == "disk" && drive.overlay {
                if let Some(saved) = qemu_writes(inp.dir, drive)? {
                    return Err(format!(
                        "external iris cannot read what QEMU saved for {0} in {1}; run this \
                         machine with QEMU, or put it in a new image that both read with \
                         `origami drive fold {0}`",
                        drive.name,
                        saved.display()
                    )
                    .into());
                }
            }
        }
        for drive in &stage_disks(inp)?.drive {
            if drive.kind == "tape" {
                continue;
            }
            let path = inp.dir.resolve(&drive.image);
            t += &config::drive_table(Iris::External, model, drive, &path);
            if drive.kind == "cdrom" {
                writeln!(t, "cdrom = true")?;
            } else if inp.ephemeral || drive.overlay {
                writeln!(t, "overlay = true")?;
            }
        }
    }
    Ok(t)
}

fn pick_socket_dir(state_dir: &Path) -> Result<(PathBuf, Option<tempfile::TempDir>)> {
    let candidate = state_dir.join("state");
    let longest = candidate.join("serial-a.sock");
    if longest.as_os_str().len() <= SOCKET_PATH_MAX {
        fs::create_dir_all(&candidate)?;
        return Ok((candidate, None));
    }
    // Fall back to runtime_dir (never host /tmp when XDG_RUNTIME_DIR is set).
    let base = origami_machine::control::runtime_dir().unwrap_or_else(|_| std::env::temp_dir());
    let _ = fs::create_dir_all(&base);
    let tmp = tempfile::Builder::new().prefix("oi-").tempdir_in(&base)?;
    Ok((tmp.path().to_path_buf(), Some(tmp)))
}

fn parse_monitor_port(line: &str) -> Option<u16> {
    let rest = line.split("Monitor listening on ").nth(1)?;
    let addr = rest.split_whitespace().next()?;
    addr.rsplit(':').next()?.parse::<u16>().ok()
}

fn send_monitor_cmd(port: u16, cmd: &str) -> Result<String> {
    if port == 0 {
        return Err("Iris monitor port is not ready".into());
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    read_until_prompt(&mut stream)?;
    writeln!(stream, "{cmd}")?;
    stream.flush()?;
    let out = read_until_prompt(&mut stream)?;
    let _ = writeln!(stream, "quit");
    let _ = stream.flush();
    Ok(out)
}

fn read_until_prompt(stream: &mut TcpStream) -> Result<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut iac = 0u8;
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        for &b in &chunk[..n] {
            match iac {
                1 => iac = if matches!(b, 251..=254) { 2 } else { 0 },
                2 => iac = 0,
                _ if b == 255 => iac = 1,
                _ => buf.push(b),
            }
        }
        if buf.ends_with(b"> ") {
            buf.truncate(buf.len() - 2);
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).replace("\r\n", "\n"))
}

fn ci_call(socket: Option<&Path>, cmd: &str, args: Value) -> Result<Value> {
    let path = socket.ok_or("Iris CI control socket is not enabled")?;
    #[cfg(unix)]
    {
        let mut stream = std::os::unix::net::UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let req = json!({ "cmd": cmd, "args": args });
        writeln!(stream, "{req}")?;
        stream.flush()?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        let resp: Value = serde_json::from_str(&line)?;
        if resp.get("ok").and_then(Value::as_bool) != Some(true) {
            let msg = resp
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("iris CI command failed");
            return Err(msg.to_owned().into());
        }
        Ok(resp.get("data").cloned().unwrap_or(Value::Null))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, cmd, args);
        Err("Iris CI Unix sockets are not supported on this platform".into())
    }
}

struct ExitInfo {
    code: Option<i32>,
    last_error: Option<String>,
}

struct Inner {
    child: Mutex<Child>,
    exit: Mutex<Option<ExitInfo>>,
    exited: Condvar,
}

/// Live session wrapping an external `iris` subprocess.
pub struct ExternalIrisSession {
    inner: Arc<Inner>,
    monitor_port: Arc<AtomicU16>,
    ci_socket: Option<PathBuf>,
    removable: Vec<(String, u32)>,
    paused: Mutex<bool>,
    resets: AtomicU32,
    wake: Wake,
}

impl ExternalIrisSession {
    fn is_exited(&self) -> bool {
        self.inner
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn wait_exit(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut exit = self.inner.exit.lock().unwrap_or_else(|e| e.into_inner());
        while exit.is_none() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            exit = self
                .inner
                .exited
                .wait_timeout(exit, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

impl Session for ExternalIrisSession {
    fn id(&self) -> MachineId {
        MachineId(0)
    }

    fn display(&self) -> DisplayEndpoint {
        DisplayEndpoint::None
    }

    fn consoles(&self) -> Vec<ConsoleInfo> {
        vec![ConsoleInfo {
            name: "console".into(),
            primary: true,
        }]
    }

    fn open_console(&self, _name: &str) -> Result<Box<dyn ConsoleIo>> {
        Err("the runner serves the console through its broker".into())
    }

    fn control(&self, c: Control) -> Result<()> {
        let port = self.monitor_port.load(Ordering::Acquire);
        match c {
            Control::Pause => {
                send_monitor_cmd(port, "machine-stop")?;
                *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = true;
                (self.wake)(MachineId(0));
            }
            Control::Resume => {
                send_monitor_cmd(port, "machine-start")?;
                *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = false;
                (self.wake)(MachineId(0));
            }
            Control::Reset => {
                send_monitor_cmd(port, "reset")?;
                // iris leaves the CPU stopped after a reset.
                if !*self.paused.lock().unwrap_or_else(|e| e.into_inner()) {
                    send_monitor_cmd(port, "machine-start")?;
                }
                self.resets.fetch_add(1, Ordering::Release);
            }
            Control::PowerButton => return Err("iris does not model a power button".into()),
            Control::Nmi => return Err("iris does not model an NMI".into()),
        }
        Ok(())
    }

    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()> {
        let Some(&(_, target)) = self.removable.iter().find(|(n, _)| n == drive) else {
            return Err(format!("{drive} is not a removable drive of this machine").into());
        };
        match image {
            Some(path) => {
                ci_call(
                    self.ci_socket.as_deref(),
                    "cdrom-load",
                    json!({ "id": target, "path": path.display().to_string() }),
                )?;
            }
            None => {
                ci_call(
                    self.ci_socket.as_deref(),
                    "cdrom-eject",
                    json!({ "id": target }),
                )?;
            }
        }
        Ok(())
    }

    fn screendump(&self, head: usize, path: &Path) -> Result<()> {
        ci_call(
            self.ci_socket.as_deref(),
            "screenshot",
            json!({ "head": head, "path": path.display().to_string() }),
        )?;
        Ok(())
    }

    fn stop(&self, how: Stop) -> Result<()> {
        if self.is_exited() {
            return Ok(());
        }
        match how {
            Stop::Clean { timeout } => {
                let wait = timeout.unwrap_or(Duration::from_secs(10));
                let asked = ci_call(self.ci_socket.as_deref(), "quit", json!({})).is_ok();
                if !asked {
                    #[cfg(unix)]
                    if let Ok(child) = self.inner.child.lock() {
                        // SAFETY: sends SIGTERM to our own child pid.
                        unsafe {
                            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
                        }
                    }
                    #[cfg(not(unix))]
                    if let Ok(mut child) = self.inner.child.lock() {
                        let _ = child.kill();
                    }
                }
                if !self.wait_exit(wait) {
                    if let Ok(mut child) = self.inner.child.lock() {
                        let _ = child.kill();
                    }
                    let _ = self.wait_exit(Duration::from_secs(5));
                }
            }
            Stop::Force => {
                if let Ok(mut child) = self.inner.child.lock() {
                    let _ = child.kill();
                }
                let _ = self.wait_exit(Duration::from_secs(5));
            }
        }
        Ok(())
    }

    fn resets(&self) -> u32 {
        self.resets.load(Ordering::Acquire)
    }

    fn status(&self) -> Facts {
        let pid = self.inner.child.lock().ok().map(|c| c.id());
        if let Some(exit) = self
            .inner
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return Facts {
                state: RunState::Exited {
                    code: exit.code,
                    signal: None,
                    last_error: exit.last_error.clone(),
                },
                pid: None,
            };
        }
        let state = if *self.paused.lock().unwrap_or_else(|e| e.into_inner()) {
            RunState::Paused
        } else {
            RunState::Running
        };
        Facts { state, pid }
    }
}

/// Keep the newest lines of iris's output.
fn keep_line(tail: &Mutex<VecDeque<String>>, line: String) {
    let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
    if tail.len() == 10 {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// Generate `iris.toml`, spawn the external `iris` binary, and wait for its sockets.
pub fn launch(
    dir: &Path,
    state_dir: &Path,
    file: &MachineFile,
    opts: &ExternalOptions,
    wake: Wake,
) -> Result<ExternalLaunched> {
    origami_machine::peripherals::refuse(file)?;
    if !opts.bin.is_file() {
        return Err(format!("iris binary not found: {}", opts.bin.display()).into());
    }
    let flags = FlagSet::probe(&opts.bin)?;
    let build = resolve(file)?;
    let model = Model::of(&build)?;
    fs::create_dir_all(state_dir.join("state"))?;
    let (sock_dir, sock_tmp) = pick_socket_dir(state_dir)?;
    let serial_a = sock_dir.join("serial-a.sock");
    let serial_b = sock_dir.join("serial-b.sock");
    for s in [&serial_a, &serial_b] {
        let _ = fs::remove_file(s);
    }

    let stores = prepare_stores(dir, state_dir, &build)?;
    let clocks = crate::clock::Clocks::take(dir, state_dir, &build)?;
    let l1_port = match model.console {
        Console::L1 => Some(origami_machine::control::free_port()?),
        _ => None,
    };
    let prom_path = find_prom(dir, &build);
    let mut file = file.clone();
    file.network.forward = resolve_forwards(&file, opts.guest_stream.as_deref())?;
    let file = &file;
    let toml_text = render_external_toml(&TomlInputs {
        file,
        build: &build,
        dir: &MachineDir::new(dir),
        state_dir,
        serial_a: &serial_a,
        serial_b: &serial_b,
        l1_port,
        stores: &stores,
        prom_path: prom_path.as_deref(),
        display: opts.display,
        no_audio: opts.no_audio,
        ephemeral: opts.ephemeral,
        prom_only: opts.prom_only,
        guest_stream: opts.guest_stream.as_deref(),
    })?;
    let config_path = state_dir.join("state/iris.toml");
    fs::write(&config_path, &toml_text)?;
    let keep_overlays = !opts.prom_only && needs_own_overlay(file, dir, state_dir, opts.ephemeral)?;
    let ci = !keep_overlays || flags.has("--ci-keep-overlays");
    if !ci {
        eprintln!(
            "origami: this iris has no --ci-keep-overlays, so its --ci would discard \
             --overlay writes; running without it, with no screenshot or media change"
        );
    }
    let ci_socket = (ci && flags.has("--ci-socket")).then(|| sock_dir.join("ci.sock"));
    if let Some(ci) = &ci_socket {
        let _ = fs::remove_file(ci);
    }

    // Allocate an ephemeral GDB port by default so `debug regs`/`mem` work out of the box.
    let gdb_port = if flags.has("--gdb-port") {
        match opts.gdb_port {
            Some(0) | None => Some(origami_machine::control::free_port()?),
            Some(p) => Some(p),
        }
    } else {
        None
    };

    let mut cmd = Command::new(&opts.bin);
    let mut cmdline = vec![opts.bin.display().to_string()];
    let mut push = |arg: String| {
        cmd.arg(&arg);
        cmdline.push(arg);
    };
    push("--config".into());
    push(config_path.display().to_string());
    if !opts.display && flags.has("--headless") {
        push("--headless".into());
    }
    if opts.no_audio && flags.has("--noaudio") {
        push("--noaudio".into());
    }
    if ci && flags.has("--ci") {
        push("--ci".into());
        if keep_overlays {
            push("--ci-keep-overlays".into());
        }
    }
    if let (true, Some(ci)) = (flags.has("--ci-socket"), &ci_socket) {
        push("--ci-socket".into());
        push(ci.display().to_string());
    }
    if flags.has("--monitor-port") {
        push("--monitor-port".into());
        push("0".into());
    }
    if let Some(port) = gdb_port {
        push("--gdb-port".into());
        push(port.to_string());
    }
    for extra in &opts.extra_args {
        push(extra.clone());
    }

    crate::clock::forget_flash_record(dir, state_dir, &build)?;
    // Keep Iris's CI overlay files inside state_dir instead of host /tmp.
    let mut child = cmd
        .env("TMPDIR", state_dir.join("state"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", opts.bin.display()))?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let monitor_port = Arc::new(AtomicU16::new(0));
    let last_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    // For the report of a failed start; iris may say why on either stream.
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    let mut readers = Vec::new();

    if let Some(out) = stdout {
        let mon = monitor_port.clone();
        let tail = tail.clone();
        let reader = thread::Builder::new()
            .name("iris-stdout".into())
            .spawn(move || {
                for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
                    if let Some(p) = parse_monitor_port(&line) {
                        mon.store(p, Ordering::Release);
                    }
                    eprintln!("[iris] {line}");
                    keep_line(&tail, line);
                }
            })
            .ok();
        readers.extend(reader);
    }
    if let Some(err) = stderr {
        let le = last_err.clone();
        let tail = tail.clone();
        let reader = thread::Builder::new()
            .name("iris-stderr".into())
            .spawn(move || {
                for line in BufReader::new(err).lines().map_while(|l| l.ok()) {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        *le.lock().unwrap_or_else(|e| e.into_inner()) = Some(trimmed.to_owned());
                    }
                    eprintln!("[iris] {line}");
                    keep_line(&tail, line);
                }
            })
            .ok();
        readers.extend(reader);
    }

    let inner = Arc::new(Inner {
        child: Mutex::new(child),
        exit: Mutex::new(None),
        exited: Condvar::new(),
    });
    let watcher_inner = inner.clone();
    let watcher_wake = wake.clone();
    let watcher_err = last_err.clone();
    thread::Builder::new()
        .name("iris-wait".into())
        .spawn(move || {
            let status = loop {
                let waited = watcher_inner
                    .child
                    .lock()
                    .ok()
                    .and_then(|mut c| c.try_wait().ok());
                match waited {
                    Some(Some(s)) => break Some(s),
                    Some(None) => thread::sleep(Duration::from_millis(50)),
                    None => break None,
                }
            };
            let code = status.and_then(|s| s.code());
            let err = if code == Some(0) {
                None
            } else {
                watcher_err
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            };
            *watcher_inner.exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(ExitInfo {
                code,
                last_error: err,
            });
            watcher_inner.exited.notify_all();
            watcher_wake(MachineId(0));
        })
        .ok();

    let line = |channel, socket: Option<&PathBuf>, port| Line {
        name: model.line(channel).into(),
        socket: socket.cloned(),
        port,
    };
    let mut lines = vec![
        line(Console::A, Some(&serial_a), 0),
        line(Console::B, Some(&serial_b), 0),
    ];
    match model.console {
        Console::A => (),
        Console::B => lines.reverse(),
        Console::L1 => lines.insert(0, line(Console::L1, None, l1_port.unwrap_or(0))),
    }
    // Wait until iris binds its serial sockets, B the last, or exits early.
    let deadline = Instant::now() + READY_TIMEOUT;
    while !serial_b.exists() {
        if inner
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            // Its last lines may still be in the pipes.
            let drained = Instant::now() + Duration::from_secs(1);
            while !readers.iter().all(|r| r.is_finished()) && Instant::now() < drained {
                thread::sleep(Duration::from_millis(10));
            }
            let status = inner
                .child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok().flatten())
                .map_or_else(|| "unknown status".into(), |s| s.to_string());
            let lines = tail.lock().unwrap_or_else(|e| e.into_inner());
            let mut msg = format!(
                "external iris failed to start: it ended ({status}) before binding its serial socket"
            );
            for line in lines.iter() {
                write!(msg, "\n  {line}")?;
            }
            return Err(msg.into());
        }
        if Instant::now() >= deadline {
            if let Ok(mut c) = inner.child.lock() {
                let _ = c.kill();
            }
            return Err(format!(
                "external iris did not bind {} within {}s",
                serial_b.display(),
                READY_TIMEOUT.as_secs()
            )
            .into());
        }
        thread::sleep(Duration::from_millis(50));
    }

    let removable: Vec<(String, u32)> = file
        .drive
        .iter()
        .filter(|d| d.kind == "cdrom")
        .map(|d| (d.name.clone(), config::drive_id(d)))
        .collect();
    let session = Arc::new(ExternalIrisSession {
        inner,
        monitor_port: monitor_port.clone(),
        ci_socket: ci_socket.clone(),
        removable: removable.clone(),
        paused: Mutex::new(opts.hold),
        resets: AtomicU32::new(0),
        wake,
    });
    // Iris --ci boots into "starting" state and waits for explicit CI `start`.
    if let (false, Some(sock)) = (opts.hold, ci_socket.as_deref()) {
        let ci_deadline = Instant::now() + Duration::from_secs(10);
        while !sock.exists() && Instant::now() < ci_deadline {
            thread::sleep(Duration::from_millis(25));
        }
        ci_call(Some(sock), "start", json!({}))?;
    } else if opts.hold {
        let port_deadline = Instant::now() + Duration::from_secs(5);
        while monitor_port.load(Ordering::Acquire) == 0 && Instant::now() < port_deadline {
            thread::sleep(Duration::from_millis(25));
        }
        let port = monitor_port.load(Ordering::Acquire);
        if port != 0 {
            let _ = send_monitor_cmd(port, "machine-stop");
        }
    }

    Ok(ExternalLaunched {
        forwards: file.network.forward.clone(),
        session,
        lines,
        monitor_port,
        gdb_port,
        pid,
        command_line: cmdline,
        removable: removable.into_iter().map(|(n, _)| n).collect(),
        keep: Box::new((clocks, sock_tmp)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_machine::model::Machine;
    use origami_machine::Drive;

    #[test]
    fn flag_probe_extracts_long_options() {
        let flags = FlagSet::parse(
            "  --config <FILE>\n  --headless\n  --ci-socket <PATH>\n  --gdb-port <P>\n",
        );
        assert!(flags.has("--config"));
        assert!(flags.has("--headless"));
        assert!(flags.has("--ci-socket"));
        assert!(flags.has("--gdb-port"));
        assert!(!flags.has("--bogus"));
    }

    fn machine(product: &str, population: &[u32], processor: &str) -> MachineFile {
        let machines = describe::description(Iris::External);
        let id = format!(
            "{product}.{}.{processor}",
            population
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join("-")
        );
        let build = machines.configuration(&id.parse().unwrap()).expect(&id);
        let pipes = origami_machine::graphics::select(&build, &Default::default());
        Machine::from_build(&build, None, None, pipes.unwrap(), Default::default()).to_file()
    }

    fn drive(bus: u32, target: u32, image: &Path) -> Drive {
        Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus,
            target,
            image: image.display().to_string(),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }
    }

    fn render(file: &MachineFile, dir: &Path, state: &Path, ephemeral: bool) -> String {
        let text = render_in(dir, state, file, ephemeral).unwrap();
        text.parse::<toml::Table>().unwrap();
        text
    }

    fn render_in(dir: &Path, state: &Path, file: &MachineFile, ephemeral: bool) -> Result<String> {
        let build = resolve(file)?;
        fs::create_dir_all(state.join("state"))?;
        let stores = prepare_stores(dir, state, &build)?;
        let l1 = Model::of(&build)?.console == Console::L1;
        render_external_toml(&TomlInputs {
            file,
            build: &build,
            dir: &MachineDir::new(dir),
            state_dir: state,
            serial_a: Path::new("/s/a.sock"),
            serial_b: Path::new("/s/b.sock"),
            l1_port: l1.then_some(9001),
            stores: &stores,
            prom_path: None,
            display: true,
            no_audio: true,
            ephemeral,
            prom_only: false,
            guest_stream: None,
        })
    }

    /// iris would run the first module and leave out the files of the others.
    #[test]
    fn an_origin_2000_runs_with_one_module_wherever_it_is_and_not_with_two() {
        let file = |modules: &[u32]| {
            let mut text = "format = 6\nproduct = \"origin2000-rack\"\n\
                 memory_per_node = \"256MiB\"\n"
                .to_owned();
            for at in modules {
                text +=
                    &format!("[[module]]\nat = \"{at}\"\ntype = \"origin2000\"\nnodes = [1, 1]\n");
            }
            MachineFile::parse(&text).unwrap()
        };
        for iris in [Iris::External, Iris::Linked] {
            let build = |modules| describe::description(iris).build(&file(modules).machine);
            let error = build(&[1, 2]).unwrap_err().to_string();
            assert!(error.contains("from one module alone"), "{error}");
            let stores = build(&[2]).unwrap().stores;
            let files: Vec<_> = stores.iter().map(|store| store.file()).collect();
            assert_eq!(files, ["2-nvram0.raw", "2-module0-nvram.raw"]);
        }
        let error = resolve(&file(&[1, 2])).unwrap_err().to_string();
        assert!(error.contains("from one module alone"), "{error}");
    }

    #[test]
    fn a_drive_with_its_own_identity_is_refused() {
        let mut file = machine("origin200", &[2], "r10000-180mhz-1mb");
        file.drive.push(drive(0, 1, Path::new("/disk.raw")));
        resolve(&file).unwrap();
        file.drive[0].product = Some("ST39103LC".into());
        let refused = resolve(&file).unwrap_err().to_string();
        assert!(
            refused.contains("cannot give disk1 its own vendor"),
            "{refused}"
        );
    }

    #[test]
    fn an_origin200_from_qemu_becomes_valid_toml() {
        let (dir, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let raw = dir.path().join("disk.raw");
        fs::write(&raw, vec![0u8; 512]).unwrap();
        let mut file = machine("origin200", &[2], "r10000-180mhz-1mb");
        file.engine.id = "qemu".into();
        file.machine.memory_per_node = "256MiB".into();
        file.drive.push(drive(1, 3, &raw));
        let text = render(&file, dir.path(), state.path(), true);
        for line in [
            "banks = [128, 128, 0, 0]",
            "monitor_port = 0",
            "nat_subnet = \"10.98.0.0/24\"",
            "serial_socket_a = \"/s/a.sock\"",
            "serial_socket_b = \"/s/b.sock\"",
            "cpu = \"r10000_180\"\ncpus = 2",
            "\n[origin200]\ncontroller_store = ",
            "\n[scsi.19]\n",
            "overlay = true",
        ] {
            assert!(text.contains(line), "{line}\n{text}");
        }
        assert!(
            !text.contains(&raw.display().to_string()),
            "ephemeral must symlink into state_dir"
        );
    }

    #[test]
    fn a_c_brick_machine_has_its_disks_on_the_loop_and_its_console_on_the_l1() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = machine("origin3200", &[4, 4], "r12000-400mhz-8mb");
        file.drive.push(drive(0, 1, Path::new("/d.raw")));
        let text = render(&file, dir.path(), dir.path(), false);
        for line in [
            "cpus = 4\n\n[origin3200]\nc_bricks = 2\nl1_port = 9001\n",
            "type = \"hdd\"\nat = \"xio15/pci0/1/loop1\"\npath = \"/d.raw\"",
        ] {
            assert!(text.contains(line), "{line}\n{text}");
        }
        file.drive[0].kind = "cdrom".into();
        assert!(resolve(&file).is_err());
    }

    /// The machine's own PROM, under the name its file has where the module is listed.
    #[test]
    fn iris_runs_the_flash_of_a_node_board_that_it_can_hold() {
        let listed = "format = 6\nproduct = \"origin2000-deskside\"\n\
                      memory_per_node = \"256MiB\"\n[[module]]\nat = \"1\"\n\
                      type = \"origin2000\"\nnodes = [1, 1]\n";
        for (file, name) in [
            (
                machine("origin2000-deskside", &[1, 1], "r10000-180mhz-1mb"),
                "node0-flash.raw",
            ),
            (MachineFile::parse(listed).unwrap(), "1-node0-flash.raw"),
        ] {
            let build = resolve(&file).unwrap();
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("state")).unwrap();
            assert_eq!(find_prom(dir.path(), &build), None);
            let flash = dir.path().join("state").join(name);
            let file = fs::File::create(&flash).unwrap();
            file.set_len(1 << 20).unwrap();
            assert_eq!(find_prom(dir.path(), &build), Some(flash));
            // An IP35 board's is too big, and iris has a PROM of its own.
            file.set_len(16 << 20).unwrap();
            assert_eq!(find_prom(dir.path(), &build), None);
        }
    }

    #[test]
    fn iris_uses_the_flash_of_an_o2_of_qemus() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("state")).unwrap();
        fs::write(dir.path().join("state/node0-flash.raw"), [1u8; 16]).unwrap();
        let mut file = machine("o2", &[1], "r12000-400mhz-2mb");
        file.engine.id = "qemu".into();
        let text = render(&file, dir.path(), dir.path(), false);
        let nvram: Vec<_> = text.lines().filter(|l| l.starts_with("nvram")).collect();
        assert_eq!(nvram.len(), 1, "{text}");
        assert!(nvram[0].ends_with("/state/node0-flash.raw\""), "{text}");
    }

    #[test]
    fn what_iris_lacks_is_refused_with_what_it_has() {
        let mut file = machine("octane2", &[1], "r12000-360mhz-2mb");
        file.pipe[0].family = "mgras".into();
        file.pipe[0].product = "ssi".into();
        let error = resolve(&file).unwrap_err().to_string();
        assert!(
            error.contains("offers no graphics product ssi; choose si,"),
            "{error}"
        );
        file.machine.product = "origin300".into();
        assert!(resolve(&file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn reset_starts_the_cpu_again_unless_paused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(|s| s.ok()) {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                stream.write_all(b"> ").unwrap();
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                log.lock().unwrap().push(line.trim().to_owned());
                stream.write_all(b"> ").unwrap();
                let _ = reader.read_line(&mut line);
            }
        });
        let session = ExternalIrisSession {
            inner: Arc::new(Inner {
                child: Mutex::new(Command::new("true").spawn().unwrap()),
                exit: Mutex::new(None),
                exited: Condvar::new(),
            }),
            monitor_port: Arc::new(AtomicU16::new(port)),
            ci_socket: None,
            removable: vec![],
            paused: Mutex::new(false),
            resets: AtomicU32::new(0),
            wake: Arc::new(|_| {}),
        };
        session.control(Control::Reset).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["reset", "machine-start"]);
        seen.lock().unwrap().clear();
        session.control(Control::Pause).unwrap();
        session.control(Control::Reset).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["machine-stop", "reset"]);
    }

    #[test]
    fn a_disk_with_writes_in_qemus_overlay_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let folder = dir
            .path()
            .join("state/overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        fs::create_dir_all(&folder).unwrap();
        // A qcow2 header whose one-entry top-level table follows it.
        let mut overlay = [0u8; 56];
        overlay[..4].copy_from_slice(b"QFI\xfb");
        overlay[39] = 1;
        overlay[47] = 48;
        fs::write(folder.join("disk.qcow2"), overlay).unwrap();
        let file = origin200_with_disk("disk.raw", true);
        try_render(dir.path(), &file).unwrap();
        overlay[55] = 1;
        fs::write(folder.join("disk.qcow2"), overlay).unwrap();
        let error = try_render(dir.path(), &file).unwrap_err().to_string();
        assert!(error.contains("QEMU saved for disk1"), "{error}");
    }

    fn origin200_with_disk(image: &str, overlay: bool) -> MachineFile {
        let mut file = machine("origin200", &[1], "r10000-180mhz-1mb");
        file.drive.push(Drive {
            overlay,
            ..drive(0, 1, Path::new(image))
        });
        file
    }

    fn try_render(dir: &Path, file: &MachineFile) -> Result<String> {
        let state = tempfile::tempdir().unwrap();
        render_in(dir, state.path(), file, false)
    }

    #[test]
    fn port_forwards_reach_iris_or_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let mut file = origin200_with_disk("disk.raw", false);
        file.network.mode = "user".into();
        file.network.forward.push(PortForward {
            name: "telnet".into(),
            protocol: "tcp".into(),
            host_port: 0,
            guest_port: 23,
        });
        file.network.forward = resolve_forwards(&file, None).unwrap();
        let port = file.network.forward[0].host_port;
        assert_ne!(port, 0);
        let text = try_render(dir.path(), &file).unwrap();
        let toml: toml::Table = text.parse().unwrap();
        let rule = &toml["port_forward"][0];
        assert_eq!(rule["host_port"].as_integer(), Some(port.into()), "{text}");
        assert_eq!(rule["guest_port"].as_integer(), Some(23), "{text}");

        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        file.network.forward[0].host_port = taken.local_addr().unwrap().port();
        let error = resolve_forwards(&file, None).unwrap_err().to_string();
        assert!(error.contains("is not available"), "{error}");
        let error = resolve_forwards(&file, Some("unix:/s")).unwrap_err();
        assert!(error.to_string().contains("shares"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_start_reports_the_status_and_last_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let bin = dir.path().join("iris");
        fs::write(
            &bin,
            "#!/bin/sh\n[ \"$1\" = --help ] && exit 0\necho no PROM here\nexit 3\n",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let options = ExternalOptions {
            bin,
            display: false,
            hold: false,
            no_audio: true,
            ephemeral: false,
            prom_only: true,
            gdb_port: None,
            guest_stream: None,
            extra_args: vec![],
        };
        let file = origin200_with_disk("disk.raw", false);
        let error = launch(dir.path(), dir.path(), &file, &options, Arc::new(|_| {}))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("exit status: 3"), "{error}");
        assert!(error.contains("no PROM here"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn saved_overlay_writes_stay_with_their_image() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::write(dir.join("a.raw"), [1u8; 512]).unwrap();
        fs::write(dir.join("b.raw"), [2u8; 512]).unwrap();
        let file = origin200_with_disk("a.raw", true);
        render_in(dir, dir, &file, false).unwrap();
        assert!(dir.join("state/disks/disk-1.raw.base/base.json").is_file());
        let writes = dir.join("state/disks/disk-1.raw.overlay");
        fs::write(&writes, b"saved").unwrap();
        render_in(dir, dir, &file, false).unwrap();

        let other = origin200_with_disk("b.raw", true);
        for ephemeral in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let state = if ephemeral { scratch.path() } else { dir };
            let error = render_in(dir, state, &other, ephemeral).unwrap_err();
            assert!(error.to_string().contains("a.raw"), "{error}");
        }

        let scratch = tempfile::tempdir().unwrap();
        render_in(dir, scratch.path(), &file, true).unwrap();
        let copy = scratch.path().join("state/disks/disk-1.raw.overlay");
        assert_eq!(fs::read(&copy).unwrap(), b"saved");
        fs::write(&copy, b"thrown away").unwrap();
        assert_eq!(fs::read(&writes).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn disks_with_one_id_on_two_buses_keep_their_writes_apart() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::write(dir.join("a.raw"), [1u8; 512]).unwrap();
        fs::write(dir.join("b.raw"), [2u8; 512]).unwrap();
        let mut file = origin200_with_disk("a.raw", true);
        let mut second = origin200_with_disk("b.raw", true).drive.remove(0);
        (second.name, second.bus) = ("disk2".into(), 1);
        file.drive.push(second);
        let text: toml::Table = render(&file, dir, dir, false).parse().unwrap();
        // iris takes a key of 16 and the id as that id on its second controller.
        for (key, image) in [("1", "a.raw"), ("17", "b.raw")] {
            let path = Path::new(text["scsi"][key]["path"].as_str().unwrap());
            assert_eq!(path, dir.join(format!("state/disks/disk-{key}.raw")));
            assert_eq!(fs::read(path).unwrap(), fs::read(dir.join(image)).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn chd_writes_of_the_built_in_engine_are_not_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::create_dir(dir.join("state")).unwrap();
        fs::write(dir.join("base.chd"), b"base").unwrap();
        let file = origin200_with_disk("base.chd", true);
        let built_in = crate::overlay::machine_disks(dir, &file, false).unwrap();
        fs::write(&built_in.diffs[0].1, b"built-in").unwrap();
        built_in.attached().unwrap();

        let error = render_in(dir, dir, &file, false).unwrap_err();
        assert!(error.to_string().contains("built-in"), "{error}");
        let scratch = tempfile::tempdir().unwrap();
        render_in(dir, scratch.path(), &file, true).unwrap();
        let copy = scratch.path().join("state/disks/disk-1.chd.diff.chd");
        assert_eq!(fs::read(copy).unwrap(), b"built-in");
    }

    #[cfg(unix)]
    #[test]
    fn ci_mode_is_used_only_if_it_keeps_a_disks_writes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let bin = dir.path().join("iris");
        let args = dir.path().join("args");
        let plain = format!(
            "#!/bin/sh\nif [ \"$1\" = --help ]; then echo '  --ci'; echo '  --ci-socket <P>'; exit; fi\necho \"$@\" > {}\nexit 1\n",
            args.display()
        );
        fs::write(&bin, &plain).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let options = ExternalOptions {
            bin: bin.clone(),
            display: false,
            hold: false,
            no_audio: true,
            ephemeral: false,
            prom_only: false,
            gdb_port: None,
            guest_stream: None,
            extra_args: vec![],
        };
        const KEEP: &str = "--ci-keep-overlays";
        for (overlay, supported, ci, keep) in [
            (true, "", false, false),
            (true, KEEP, true, true),
            (false, KEEP, true, false),
        ] {
            let help = format!("echo '  --ci'; echo '  {supported}';");
            fs::write(&bin, plain.replace("echo '  --ci';", &help)).unwrap();
            let file = origin200_with_disk("disk.raw", overlay);
            assert!(launch(dir.path(), dir.path(), &file, &options, Arc::new(|_| {})).is_err());
            let passed = fs::read_to_string(&args).unwrap();
            assert_eq!(passed.contains("--ci-socket"), ci, "{passed}");
            assert_eq!(passed.contains(KEEP), keep, "{passed}");
        }
    }

    #[test]
    fn parses_the_monitor_port() {
        assert_eq!(
            parse_monitor_port("Monitor listening on 127.0.0.1:41234"),
            Some(41234)
        );
        assert_eq!(parse_monitor_port("other line"), None);
    }

    #[cfg(all(unix, feature = "runner"))]
    #[test]
    fn origami_finds_what_iris_writes_to_an_overlay() {
        use origami_engine::Engine;
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("disk.raw");
        fs::write(&image, [0; 1024]).unwrap();
        let mut file = machine("origin200", &[2], "r10000-180mhz-1mb");
        file.drive.push(drive(0, 1, &image));
        file.drive[0].overlay = true;
        let text = render(&file, root.path(), root.path(), false);
        let config: toml::Table = text.parse().unwrap();
        let path = config["scsi"]["1"]["path"].as_str().unwrap();
        let engine = crate::IrisEngine::new("origami");
        let (dir, drive) = (MachineDir::new(root.path()), &file.drive[0]);
        assert_eq!(engine.guest_writes(&dir, drive), Vec::<PathBuf>::new());
        let overlay = format!("{path}.overlay");
        let mut disk = iris::cow_disk::CowDisk::new(path, &overlay).unwrap();
        disk.write_sectors(1, &[7; 512]).unwrap();
        disk.flush().unwrap();
        // The iris built into Origami reads them too, so a move leaves nothing behind.
        assert_eq!(engine.guest_writes(&dir, drive), [PathBuf::from(&overlay)]);
        assert_eq!(dir.external_iris_writes(drive, true), Vec::<PathBuf>::new());
        let disks = crate::overlay::machine_disks(root.path(), &file, false).unwrap();
        assert_eq!(format!("{}.overlay", disks.file.drive[0].image), overlay);

        // Nor does it take those with no record, or a CHD's.
        fs::remove_dir_all(format!("{path}.base")).unwrap();
        assert_eq!(engine.guest_writes(&dir, drive), Vec::<PathBuf>::new());
        assert_eq!(
            dir.external_iris_writes(drive, true),
            [PathBuf::from(overlay)]
        );
        let mut chd = drive.clone();
        chd.image = root.path().join("disk.chd").display().to_string();
        let diff = root.path().join("state/disks/disk-1.chd.diff.chd");
        fs::write(&diff, b"diff").unwrap();
        assert!(dir.external_iris_writes(&chd, true).contains(&diff));
        assert_eq!(engine.guest_writes(&dir, &chd), Vec::<PathBuf>::new());
    }
}
