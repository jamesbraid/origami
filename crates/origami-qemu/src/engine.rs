//! [`QemuEngine`]: QEMU behind the product's engine interface.

use crate::audio::HostAudio;
use crate::control::{self, verified_qmp, Qmp};
use crate::ready;
use crate::runtime::{self, Display, GpuUuid, Runtime};
use crate::ENGINE;
use origami_engine::{
    Cancelled, Capabilities, ConsoleInfo, ConsoleIo, ConsoleTransport, Control, CpuReading,
    Description, DiskFormat, DisplayEndpoint, DisplayKind, DisplayRequest, DriveFormats, DriveKind,
    Engine, EngineInfo, Facts, IdentityKind, LaunchPlan, MachineId, Polled, Report, Result,
    RunProblem, RunState, Session, Stop, Wake, Wiring,
};
use origami_machine::control::Record;
use origami_machine::describe::Problem;
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::stores::{FirmwareSet, StorePreparer};
use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
use origami_machine::{Build, Drive};
use origami_protocol::Stream;
use qapi::qmp;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[cfg(all(test, unix))]
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The only console name a QEMU session has: the primary serial line.
pub const CONSOLE: &str = "console";

/// Display v3 carries up to this many heads.
const MAX_HEADS: u32 = 8;

/// How often the monitor looks at the QEMU process.
const POLL: Duration = Duration::from_millis(25);

pub struct QemuEngine {
    rt: Runtime,
    machines: Mutex<Option<Arc<Description>>>,
    next_id: AtomicU32,
    /// What `qemu --version` said. A failed ask is made again.
    version: Mutex<Option<String>>,
}

impl QemuEngine {
    /// An engine that asks the runtime's QEMU for its machine list when
    /// first needed.
    pub fn new(rt: Runtime) -> Self {
        Self {
            rt,
            machines: Mutex::new(None),
            next_id: AtomicU32::new(1),
            version: Mutex::new(None),
        }
    }

    /// An engine with a machine list the caller already has.
    pub fn with_catalogue(rt: Runtime, machines: Arc<Description>) -> Self {
        let engine = Self::new(rt);
        *engine.machines.lock().unwrap() = Some(machines);
        engine
    }

    pub fn runtime(&self) -> &Runtime {
        &self.rt
    }
}

/// What a QEMU launch needs, as the plan's payload.
#[derive(Debug, Serialize, Deserialize)]
struct QemuPlan {
    program: PathBuf,
    args: Vec<String>,
    /// None when QEMU finds its own data.
    keymap: Option<PathBuf>,
    /// QEMU's QMP and console sockets.
    qmp: PathBuf,
    console: PathBuf,
    name: String,
    /// The display v3 socket, when the plan has one.
    display: Option<PathBuf>,
    /// The drives that take media: guest name and QEMU block device id.
    removable: Vec<(String, String)>,
    /// Each graphic head's display device id and head number there.
    heads: Vec<(String, u32)>,
}

fn display_of(request: DisplayRequest) -> Display {
    match request {
        DisplayRequest::Window => Display::Local,
        DisplayRequest::Vnc { port } => Display::Vnc { port },
        DisplayRequest::Shared { gpu } => Display::Shm {
            gpu: gpu.map(GpuUuid),
        },
        DisplayRequest::None => Display::None,
    }
}

impl Engine for QemuEngine {
    fn program_version(&self) -> Option<String> {
        let mut known = self.version.lock().unwrap_or_else(|e| e.into_inner());
        if known.is_none() {
            *known = runtime::version(&self.rt.qemu());
        }
        known.clone()
    }

    fn info(&self) -> EngineInfo {
        let formats = |kind, formats: &[DiskFormat], preferred| DriveFormats {
            kind,
            formats: formats.to_vec(),
            preferred,
        };
        EngineInfo {
            id: ENGINE.into(),
            version: None,
            source: None,
            program: Some(self.rt.qemu()),
            capabilities: Capabilities {
                display: DisplayKind::Socket,
                max_heads: MAX_HEADS,
                gpu_regions: true,
                host_dns: false,
                controls: vec![
                    Control::Reset,
                    Control::PowerButton,
                    Control::Nmi,
                    Control::Pause,
                    Control::Resume,
                ],
                disk_formats: vec![
                    formats(
                        DriveKind::Disk,
                        &[DiskFormat::Raw, DiskFormat::Qcow2, DiskFormat::Chd],
                        DiskFormat::Qcow2,
                    ),
                    formats(DriveKind::Cdrom, &[DiskFormat::Raw], DiskFormat::Raw),
                    formats(DriveKind::Tape, &[DiskFormat::Raw], DiskFormat::Raw),
                ],
                console: ConsoleTransport::RawTcp,
                identity: IdentityKind::Qemu,
                attach: false,
                audio: vec!["octane".into(), "octane2".into(), "o2".into()],
            },
        }
    }

    fn describe(&self) -> Result<Arc<Description>> {
        let mut cached = self.machines.lock().unwrap();
        if let Some(machines) = &*cached {
            return Ok(machines.clone());
        }
        let machines = Arc::new(crate::machines(&self.rt)?);
        *cached = Some(machines.clone());
        Ok(machines)
    }

    fn firmware(
        &self,
        build: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<FirmwareSet> {
        let (boot_prom, io_prom) = self.rt.firmware(build, boot_prom, io_prom)?;
        Ok(FirmwareSet { boot_prom, io_prom })
    }

    fn validate(&self, m: &Machine, dir: &MachineDir) -> Report {
        let machines = match self.describe() {
            Ok(machines) => machines,
            Err(error) => return Report::error(error.to_string()),
        };
        match crate::validate(&machines, dir.path(), &m.to_file()) {
            Ok(_) => Report::default(),
            Err(error) => Report::error_of(&*error),
        }
    }

    fn problems(&self, m: &Machine, build: &Build) -> Vec<Problem> {
        if crate::describe_v3::launch_data(build).is_ok_and(|data| data.is_some()) {
            return vec![];
        }
        crate::describe::check(&self.rt.qemu_for_build(build), m, build)
    }

    fn guest_writes(&self, dir: &MachineDir, drive: &Drive) -> Vec<PathBuf> {
        dir.guest_writes("overlays", &[".diff.chd"], drive)
    }

    fn preflight_create(&self) -> Result<()> {
        let tool = self.rt.machine_init();
        if !tool.is_file() {
            return Err(format!("packaged machine init tool missing: {}", tool.display()).into());
        }
        Ok(())
    }

    fn check_options(&self, m: &Machine) -> Result<()> {
        runtime::check_extra_args(&m.engine.extra_args())
    }

    fn prepare_stores(&self, o: &Build, proms: &FirmwareSet, state: &Path) -> Result<()> {
        let staged = self.rt.stage_boot_prom(o, &proms.boot_prom)?;
        let boot_prom = staged.as_ref().map_or(proms.boot_prom.as_path(), |p| p);
        self.rt
            .create_stores(o, boot_prom, proms.io_prom.as_deref(), state)
    }

    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        let mut name = stem.as_os_str().to_owned();
        name.push(".");
        name.push(DiskFormat::Qcow2.extension());
        let path = PathBuf::from(name);
        if path.exists() {
            return Err(format!("disk exists: {}", path.display()).into());
        }
        let output = origami_machine::supervisor::output(
            runtime::packaged_command(&self.rt.qemu_img())
                .args(["create", "-f", "qcow2"])
                .arg(&path)
                .arg(format!("{size_mib}M")),
        )?;
        if !output.status.success() {
            return Err(format!("qemu-img: {}", String::from_utf8_lossy(&output.stderr)).into());
        }
        Ok(path)
    }

    fn rebind_imported_overlay(&self, overlay: &Path, old_base: &Path, base: &Path) -> Result<()> {
        #[cfg(unix)]
        {
            crate::overlay::rebind_imported(&self.rt.qemu_img(), overlay, old_base, base)
        }
        #[cfg(not(unix))]
        {
            let _ = (overlay, old_base, base);
            Err("overlay migration is unavailable".into())
        }
    }

    fn plan(&self, m: &Machine, dir: &MachineDir, w: &Wiring) -> Result<LaunchPlan> {
        let machines = self.describe()?;
        let file = m.to_file();
        let build = &machines.build(&file.machine)?;
        let display = display_of(w.display);
        let mut args = runtime::arguments_with(
            &machines,
            dir.path(),
            &file,
            build,
            display,
            w.shares.as_ref(),
            None,
        )?;
        args.splice(0..0, self.rt.data_arguments());
        // A plan touches no program, so it cannot ask QEMU for a backend.
        args.extend(["-audio".into(), "none".into()]);
        let sockets = runtime::RunSockets::of(dir.path())?;
        runtime::background_arguments(
            &mut args, &file, build, &w.once, &sockets, false, &w.name, w.paused,
        )?;
        // QEMU scsi-tape is not a removable tray device (`blockdev-change-medium` returns ENOTSUP).
        let removable = file
            .drive
            .iter()
            .enumerate()
            .filter(|(_, drive)| drive.kind.as_str() == "cdrom")
            .map(|(index, drive)| (drive.name.clone(), format!("drive{index}")))
            .collect();
        let plan = QemuPlan {
            program: self.rt.qemu_for_build(build),
            args,
            keymap: self.rt.data().map(|data| data.join("keymaps/en-us")),
            qmp: sockets.qmp,
            console: sockets.console,
            name: w.name.clone(),
            display: matches!(display, Display::Shm { .. })
                .then(|| runtime::display_socket(dir.path())),
            removable,
            heads: runtime::head_devices(&machines, build, &file),
        };
        Ok(LaunchPlan::new(
            ENGINE,
            dir.path().to_path_buf(),
            serde_json::to_value(plan)?,
        ))
    }

    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>> {
        self.launch_cancellable(plan, wake, Arc::new(|| false))
    }

    fn launch_cancellable(
        &self,
        plan: LaunchPlan,
        wake: Wake,
        cancelled: Cancelled,
    ) -> Result<Arc<dyn Session>> {
        if plan.engine() != ENGINE {
            return Err(format!("a {} plan is not a QEMU plan", plan.engine()).into());
        }
        let spec: QemuPlan = serde_json::from_value(plan.payload().clone())?;
        if !spec.program.is_file() {
            return Err(format!("packaged QEMU missing: {}", spec.program.display()).into());
        }
        if let Some(keymap) = spec.keymap.as_ref().filter(|path| !path.is_file()) {
            return Err(format!("packaged QEMU keymap missing: {}", keymap.display()).into());
        }
        for sub in ["logs", "state"] {
            std::fs::create_dir_all(plan.dir().join(sub))?;
        }
        let mut command = runtime::packaged_command(&spec.program);
        command.args(&spec.args).current_dir(plan.dir());
        let io = ChildIo::new(Io::Null, Io::Inherit, Io::Pipe);
        let mut child = ManagedChild::spawn(command, io, false)?;
        let last_error = Arc::new(Mutex::new(None));
        let pump = child.take_stderr().map(|stderr| {
            let last_error = last_error.clone();
            std::thread::spawn(move || {
                let mut collapse = crate::quiet::Collapse::default();
                let mut out = |line: &str| eprintln!("{line}");
                crate::quiet::lines_lossy(stderr, |line| {
                    collapse.line(&line, &mut out);
                    if !line.trim().is_empty() {
                        *last_error.lock().unwrap() = Some(line);
                    }
                });
                collapse.flush(&mut out);
            })
        });
        let record = Record {
            pid: std::process::id(),
            qmp_socket: Some(spec.qmp.clone()),
            engine_socket: Some(spec.console.clone()),
            name: spec.name.clone(),
            qemu_pid: child.id(),
            ..Default::default()
        };
        let wait = ready::wait_for_qmp(
            || control::verified_qmp_starting(&record).is_ok(),
            || child.try_wait().map_err(Into::into),
            || cancelled(),
        )?;
        match wait {
            ready::Wait::Ready => {}
            ready::Wait::Exited(status) => {
                if let Some(pump) = pump {
                    let _ = pump.join();
                }
                let last = last_error.lock().unwrap().clone().unwrap_or_default();
                let detail = if last.is_empty() {
                    String::new()
                } else {
                    format!(": {last}")
                };
                return Err(format!("QEMU exited before QMP was ready ({status}){detail}").into());
            }
            ready::Wait::Cancelled => {
                // Nothing has greeted yet, so QMP cannot ask QEMU to quit.
                let _ = child.kill();
                let _ = child.wait();
                return Err("the start was cancelled".into());
            }
        }
        Ok(self.start_session(
            child,
            pump,
            last_error,
            record,
            spec.display,
            spec.removable,
            spec.heads,
            wake,
            None,
            HostAudio::of(&spec.args),
            runtime::RunSockets::of(plan.dir())?,
        ))
    }
}

impl QemuEngine {
    /// A session over a QEMU the runner started with [`runtime::launch`].
    /// Its console is the private chardev the runner alone connects to.
    pub fn adopt(&self, launched: &mut runtime::Launched, wake: Wake) -> Arc<dyn Session> {
        let record = Record {
            pid: std::process::id(),
            qmp_socket: Some(launched.sockets.qmp.clone()),
            engine_socket: Some(launched.sockets.console.clone()),
            name: launched.name.clone(),
            qemu_pid: launched.pid(),
            ..Default::default()
        };
        self.start_session(
            launched.take_child(),
            None,
            Arc::new(Mutex::new(None)),
            record,
            launched.display.clone(),
            launched.removable.clone(),
            launched.heads.clone(),
            wake,
            launched.take_display_guard(),
            launched.host_audio,
            launched.sockets.clone(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_session(
        &self,
        child: ManagedChild,
        pump: Option<std::thread::JoinHandle<()>>,
        last_error: Arc<Mutex<Option<String>>>,
        record: Record,
        display: Option<PathBuf>,
        removable: Vec<(String, String)>,
        heads: Vec<(String, u32)>,
        wake: Wake,
        guard: Option<Box<dyn std::any::Any + Send>>,
        host_audio: crate::audio::HostAudio,
        sockets: runtime::RunSockets,
    ) -> Arc<dyn Session> {
        let id = MachineId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let inner = Arc::new(Inner {
            child: Mutex::new(child),
            exit: Mutex::new(None),
            exited: Condvar::new(),
            // Asked once here, off any UI thread, so the first status is true.
            polled: Polled::new(query_state(&record).unwrap_or((RunState::Running, None))),
            gate: Mutex::new(()),
        });
        let poller = (inner.clone(), record.clone(), wake.clone());
        std::thread::spawn(move || poll_state(&poller.0, &poller.1, &poller.2, id));
        let session = Arc::new(QemuSession {
            id,
            inner: inner.clone(),
            record,
            display,
            removable,
            heads,
            console_taken: AtomicBool::new(false),
            cpus: Default::default(),
            host_audio,
            quit_asked: Mutex::new(false),
        });
        std::thread::spawn(move || {
            monitor(&inner, pump, &last_error, &sockets, &wake, id);
            // Nothing may connect to a machine that has exited.
            drop(guard);
        });
        session
    }
}

struct Exit {
    code: Option<i32>,
    signal: Option<i32>,
    last_error: Option<String>,
}

struct Inner {
    child: Mutex<ManagedChild>,
    exit: Mutex<Option<Exit>>,
    exited: Condvar,
    /// QEMU's run state, kept by [`poll_state`] so `status` never waits on QMP.
    polled: Polled<(RunState, Option<RunProblem>)>,
    /// QMP takes one client at a time: a command holds this, and the poller
    /// skips a round rather than take the connection from it.
    gate: Mutex<()>,
}

/// QMP with the gate held, so the poller stays off the single connection.
struct Leased<'a> {
    qmp: Qmp,
    _gate: std::sync::MutexGuard<'a, ()>,
}

impl std::ops::Deref for Leased<'_> {
    type Target = Qmp;
    fn deref(&self) -> &Qmp {
        &self.qmp
    }
}

impl std::ops::DerefMut for Leased<'_> {
    fn deref_mut(&mut self) -> &mut Qmp {
        &mut self.qmp
    }
}

/// How often the run state is asked of QMP, and the longest back-off after a
/// failed connection.
const STATE_POLL: Duration = Duration::from_secs(1);
const STATE_BACKOFF: Duration = Duration::from_secs(8);

fn query_state(record: &Record) -> Result<(RunState, Option<RunProblem>)> {
    let mut qmp = verified_qmp(record)?;
    let info = qmp.execute(&qmp::query_status {})?;
    let state = if matches!(info.status, qmp::RunState::prelaunch) {
        RunState::Prelaunch
    } else if info.running {
        RunState::Running
    } else {
        RunState::Paused
    };
    // QEMU's default read policy reports errors to the guest. The disk write
    // policy stops the VM on ENOSPC and keeps that status until it resumes.
    let problem = if !info.running
        && matches!(info.status, qmp::RunState::io_error)
        && qmp.execute(&qmp::query_block {})?.iter().any(|disk| {
            !disk.removable && disk.io_status == Some(qmp::BlockDeviceIoStatus::nospace)
        }) {
        Some(RunProblem::DiskWriteNoSpace)
    } else {
        None
    };
    Ok((state, problem))
}

pub(crate) enum RunnerDiskStatus {
    WriteFailed,
    Running,
}

pub(crate) fn query_runner_disk_status(record: &Record) -> Result<Option<RunnerDiskStatus>> {
    let mut client = origami_protocol::Client::connect_endpoint(
        record.control_port,
        record.control_socket.as_deref(),
        Duration::from_millis(250),
    )?;
    let data = client.call_data(&origami_protocol::Request::Status {})?;
    if data["pid"].as_u64() != Some(u64::from(record.pid)) {
        return Ok(None);
    }
    match (data["state"].as_str(), data.get("problem")) {
        (Some("paused"), Some(problem)) => {
            let problem = serde_json::from_value::<Option<RunProblem>>(problem.clone())?;
            Ok(problem.map(|RunProblem::DiskWriteNoSpace| RunnerDiskStatus::WriteFailed))
        }
        (Some("running"), Some(serde_json::Value::Null)) => Ok(Some(RunnerDiskStatus::Running)),
        _ => Ok(None),
    }
}

/// Keep `inner.polled` current until QEMU exits, only while someone reads
/// it, backing off when QMP will not connect. A hung QMP stalls this thread.
fn poll_state(inner: &Inner, record: &Record, wake: &Wake, id: MachineId) {
    let mut wait = STATE_POLL;
    loop {
        if inner.polled.wanted() {
            if let Ok(_gate) = inner.gate.try_lock() {
                let generation = inner.polled.begin();
                match query_state(record) {
                    Ok(state) => {
                        wait = STATE_POLL;
                        if inner.polled.finish(generation, state) {
                            wake(id);
                        }
                    }
                    Err(_) => wait = (wait * 2).min(STATE_BACKOFF),
                }
            }
        }
        let exit = inner.exit.lock().unwrap();
        if exit.is_some() || inner.exited.wait_timeout(exit, wait).unwrap().0.is_some() {
            return;
        }
    }
}

/// Watch the QEMU process until it exits, record how, and say so.
fn monitor(
    inner: &Inner,
    pump: Option<std::thread::JoinHandle<()>>,
    last_error: &Mutex<Option<String>>,
    sockets: &runtime::RunSockets,
    wake: &Wake,
    id: MachineId,
) {
    let status = loop {
        match inner.child.lock().unwrap().try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => break Some(status),
            Err(_) => break None,
        }
        std::thread::sleep(POLL);
    };
    // The error output ends when the process does; join it for the last line.
    if let Some(pump) = pump {
        let _ = pump.join();
    }
    let success = status.is_some_and(|status| status.success());
    let exit = Exit {
        code: status.and_then(|status| status.code()),
        signal: status.and_then(signal_of),
        last_error: last_error.lock().unwrap().take().filter(|_| !success),
    };
    // The runner's stderr is runner.log: say why QEMU ended, not only what it printed.
    eprintln!("origami: {}", exit_text(&exit));
    // QEMU leaves its listening sockets behind, and Windows tools cannot even stat one.
    // Removed before the exit is told, so a restart's new sockets are never the ones removed.
    for path in [&sockets.console, &sockets.qmp, &sockets.events] {
        let _ = std::fs::remove_file(path);
    }
    *inner.exit.lock().unwrap() = Some(exit);
    inner.exited.notify_all();
    wake(id);
}

#[cfg(unix)]
fn signal_of(status: std::process::ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(&status)
}

#[cfg(not(unix))]
fn signal_of(_: std::process::ExitStatus) -> Option<i32> {
    None
}

fn exit_text(exit: &Exit) -> String {
    let how = match (exit.code, exit.signal) {
        (Some(0), _) => "QEMU exited cleanly".to_string(),
        (Some(code), _) => format!("QEMU exited with code {code}"),
        (None, Some(signal)) => format!("QEMU was ended by signal {signal}"),
        (None, None) => "QEMU ended and the system gave no status".to_string(),
    };
    match &exit.last_error {
        Some(error) => format!("{how}; its last error: {error}"),
        None => how,
    }
}

/// QMP takes `head` only with `device`; a machine with no named display
/// device has just its primary console.
pub(crate) fn screendump_target(
    heads: &[(String, u32)],
    head: usize,
) -> Result<(Option<String>, Option<i64>)> {
    match heads.get(head) {
        Some((device, head)) => Ok((Some(device.clone()), Some(i64::from(*head)))),
        None if heads.is_empty() && head == 0 => Ok((None, None)),
        None => Err(format!("head {head} does not exist").into()),
    }
}

/// QEMU's console chardev, which serves one client.
struct SocketConsole(Stream);

impl std::io::Read for SocketConsole {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl std::io::Write for SocketConsole {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl ConsoleIo for SocketConsole {
    fn split(
        self: Box<Self>,
    ) -> std::io::Result<(
        Box<dyn std::io::Read + Send>,
        Box<dyn std::io::Write + Send>,
    )> {
        let reader = self.0.try_clone()?;
        Ok((Box::new(SocketConsole(reader)), self))
    }
}

struct QemuSession {
    id: MachineId,
    inner: Arc<Inner>,
    record: Record,
    display: Option<PathBuf>,
    removable: Vec<(String, String)>,
    heads: Vec<(String, u32)>,
    console_taken: AtomicBool,
    cpus: crate::cpus::VcpuThreads,
    host_audio: crate::audio::HostAudio,
    /// Whether QEMU has been told to quit; held across the ask so a second
    /// stop waits for the first's answer instead of asking again.
    quit_asked: Mutex<bool>,
}

impl QemuSession {
    fn exited(&self) -> bool {
        self.inner.exit.lock().unwrap().is_some()
    }

    fn set_host_audio_muted(&self, muted: bool) -> Result<()> {
        match self.host_audio {
            HostAudio::Silent => Ok(()),
            HostAudio::Mutable => crate::control::set_host_audio_muted(&mut *self.qmp()?, muted),
        }
    }

    /// QMP is single-client, so each request connects and disconnects.
    fn qmp(&self) -> Result<Leased<'_>> {
        if self.exited() {
            return Err("the machine has exited".into());
        }
        let gate = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Leased {
            qmp: verified_qmp(&self.record)?,
            _gate: gate,
        })
    }

    fn ask_quit(&self) -> Result<()> {
        let mut asked = self.quit_asked.lock().unwrap_or_else(|e| e.into_inner());
        if *asked {
            return Ok(());
        }
        // One quit: send_quit waits for the reply, so a failed ask is reported, not repeated.
        let sent = self
            .qmp()
            .and_then(|mut qmp| crate::control::send_quit(&mut qmp));
        if let Err(error) = sent {
            // The monitor sees an exit on its next poll, so a quit that raced it is no failure.
            if !self.wait_exit(Some(Duration::from_secs(1))) {
                return Err(format!("could not ask QEMU to quit: {error}").into());
            }
        }
        *asked = true;
        Ok(())
    }

    /// Wait for the exit up to `timeout`; true when it happened.
    fn wait_exit(&self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        let mut exit = self.inner.exit.lock().unwrap();
        while exit.is_none() {
            let wait = match deadline {
                None => Duration::from_secs(3600),
                Some(deadline) => match deadline.checked_duration_since(Instant::now()) {
                    Some(left) => left,
                    None => return false,
                },
            };
            exit = self.inner.exited.wait_timeout(exit, wait).unwrap().0;
        }
        true
    }
}

impl Session for QemuSession {
    fn id(&self) -> MachineId {
        self.id
    }

    fn display(&self) -> DisplayEndpoint {
        match &self.display {
            Some(socket) => DisplayEndpoint::Socket(socket.clone()),
            None => DisplayEndpoint::None,
        }
    }

    fn consoles(&self) -> Vec<ConsoleInfo> {
        vec![ConsoleInfo {
            name: CONSOLE.into(),
            primary: true,
        }]
    }

    fn open_console(&self, name: &str) -> Result<Box<dyn ConsoleIo>> {
        if name != CONSOLE {
            return Err(format!("no console named {name}").into());
        }
        if self.console_taken.swap(true, Ordering::SeqCst) {
            return Err("the console is already open".into());
        }
        let socket = self
            .record
            .engine_socket
            .as_deref()
            .ok_or("no console socket")?;
        match Stream::connect_unix(socket, Duration::from_secs(5)) {
            Ok(stream) => Ok(Box::new(SocketConsole(stream))),
            Err(error) => {
                self.console_taken.store(false, Ordering::SeqCst);
                Err(error.into())
            }
        }
    }

    fn set_host_audio_muted(&self, muted: bool) -> Result<()> {
        QemuSession::set_host_audio_muted(self, muted)
    }

    fn can_mute_host_audio(&self) -> bool {
        true
    }

    fn control(&self, c: Control) -> Result<()> {
        let mut qmp = self.qmp()?;
        match c {
            Control::Reset => qmp.execute(&qmp::system_reset {})?,
            Control::PowerButton => qmp.execute(&qmp::system_powerdown {})?,
            Control::Nmi => qmp.execute(&qmp::inject_nmi {})?,
            Control::Pause => qmp.execute(&qmp::stop {})?,
            Control::Resume => qmp.execute(&qmp::cont {})?,
        };
        // Only a fresh QMP status clears a disk write failure.
        let state = match c {
            Control::Pause => Some(RunState::Paused),
            Control::Resume => Some(RunState::Running),
            _ => None,
        };
        if let Some(state) = state {
            self.inner
                .polled
                .set_now_if((state, None), |(_, problem)| problem.is_none());
        }
        Ok(())
    }

    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()> {
        let Some((_, device)) = self.removable.iter().find(|(name, _)| name == drive) else {
            return Err(format!("{drive} is not a removable drive of this machine").into());
        };
        let mut qmp = self.qmp()?;
        change_medium(&mut qmp, device, image)
    }

    fn screendump(&self, head: usize, path: &Path) -> Result<()> {
        let (device, head) = screendump_target(&self.heads, head)?;
        self.qmp()?.execute(&qmp::screendump {
            filename: path.display().to_string(),
            device,
            head,
            format: None,
        })?;
        Ok(())
    }

    fn ask_stop(&self) -> Result<()> {
        self.ask_quit()
    }

    fn stop(&self, how: Stop) -> Result<()> {
        match how {
            Stop::Clean { timeout } => {
                let deadline = timeout.map(|timeout| Instant::now() + timeout);
                self.ask_quit()?;
                let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
                if self.wait_exit(left) {
                    Ok(())
                } else {
                    Err("QEMU is still exiting; it was not killed".into())
                }
            }
            Stop::Force => {
                {
                    let mut child = self.inner.child.lock().unwrap();
                    if child.try_wait()?.is_none() {
                        child.kill()?;
                    }
                }
                if self.wait_exit(Some(Duration::from_secs(30))) {
                    Ok(())
                } else {
                    Err("QEMU was killed but has not exited after 30 seconds".into())
                }
            }
        }
    }

    fn status(&self) -> Facts {
        if let Some(exit) = &*self.inner.exit.lock().unwrap() {
            return Facts {
                state: RunState::Exited {
                    code: exit.code,
                    signal: exit.signal,
                    last_error: exit.last_error.clone(),
                },
                pid: None,
            };
        }
        Facts {
            state: self.inner.polled.get().0,
            pid: Some(self.record.qemu_pid),
        }
    }

    fn run_problem(&self) -> Option<RunProblem> {
        if self.inner.exit.lock().unwrap().is_some() {
            return None;
        }
        self.inner.polled.get().1
    }

    fn cpu_times(&self) -> Result<CpuReading> {
        // Hold the QMP gate so the state poller stays off the connection.
        let _gate = self.inner.gate.lock().unwrap_or_else(|e| e.into_inner());
        self.cpus.read(self.record.qemu_pid, || {
            if self.exited() {
                return Err("the machine has exited".into());
            }
            verified_qmp(&self.record)
        })
    }
}

/// Put `image` in the removable drive `device`, or eject. The drives have block
/// names (`drive0`) and no qdev ids, so `device`.
#[allow(deprecated)]
pub(crate) fn change_medium(qmp: &mut Qmp, device: &str, image: Option<&Path>) -> Result<()> {
    let changed = match image {
        Some(image) => {
            let format = image
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tap"))
                .then(|| "raw".into());
            qmp.execute(&qmp::blockdev_change_medium {
                device: Some(device.into()),
                id: None,
                filename: image.display().to_string(),
                format,
                force: None,
                read_only_mode: None,
            })
        }
        None => qmp.execute(&qmp::eject {
            device: Some(device.into()),
            id: None,
            force: None,
        }),
    };
    match changed {
        Err(error) if error.to_string().contains("is locked") => Err(
            "the guest has locked the drive; unmount and eject the disc in the guest first (on IRIX: umount /CDROM; eject)"
                .into(),
        ),
        changed => Ok(changed.map(drop)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn stopped_disk_write_reports_typed_storage_failure() {
        use std::io::{BufRead, BufReader, Write};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let record = Record {
            qmp_port: listener.local_addr().unwrap().port(),
            name: "disk-write".into(),
            ..Default::default()
        };
        let server = std::thread::spawn(move || {
            for (status, io_status) in [
                ("io-error", Some("nospace")),
                ("io-error", Some("failed")),
                ("running", None),
                ("paused", None),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                writeln!(
                    stream,
                    r#"{{"QMP":{{"version":{{"qemu":{{"major":10,"minor":0,"micro":0}},"package":""}},"capabilities":[]}}}}"#
                )
                .unwrap();
                let reader = BufReader::new(stream.try_clone().unwrap());
                // Windows resets a connection the client closed; that ends it like end-of-file.
                for line in reader.lines().map_while(|line| line.ok()) {
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let response = match request["execute"].as_str().unwrap() {
                        "qmp_capabilities" => serde_json::json!({}),
                        "query-name" => serde_json::json!({"name": "disk-write"}),
                        "query-status" => {
                            serde_json::json!({"running": status == "running", "singlestep": false, "status": status})
                        }
                        "query-block" => serde_json::json!([{
                            "device": "drive0",
                            "type": "unknown",
                            "removable": false,
                            "locked": false,
                            "io-status": io_status.expect("only query blocks for an I/O stop")
                        }]),
                        other => panic!("unexpected command {other}"),
                    };
                    writeln!(stream, r#"{{"return":{response}}}"#).unwrap();
                }
            }
        });
        assert_eq!(
            query_state(&record).unwrap(),
            (RunState::Paused, Some(RunProblem::DiskWriteNoSpace))
        );
        assert_eq!(query_state(&record).unwrap(), (RunState::Paused, None));
        assert_eq!(query_state(&record).unwrap(), (RunState::Running, None));
        assert_eq!(query_state(&record).unwrap(), (RunState::Paused, None));
        server.join().unwrap();
    }

    #[test]
    fn a_head_is_dumped_with_its_display_device() {
        let heads = vec![("io4".to_string(), 0), ("io4".to_string(), 1)];
        assert_eq!(
            screendump_target(&heads, 1).unwrap(),
            (Some("io4".into()), Some(1))
        );
        assert!(screendump_target(&heads, 2).is_err());
        // No named device: only the primary console, and no head to give.
        assert_eq!(screendump_target(&[], 0).unwrap(), (None, None));
        assert!(screendump_target(&[], 1).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn the_exit_monitor_removes_the_run_sockets_before_it_reports_the_exit() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = runtime::RunSockets {
            console: dir.path().join("console.sock"),
            qmp: dir.path().join("qmp.sock"),
            events: dir.path().join("events.sock"),
        };
        for path in [&sockets.console, &sockets.qmp, &sockets.events] {
            std::fs::write(path, b"").unwrap();
        }
        let inner = Inner {
            child: Mutex::new(Command::new("true").spawn().unwrap().into()),
            exit: Mutex::new(None),
            exited: Condvar::new(),
            polled: Polled::new((RunState::Running, None)),
            gate: Mutex::new(()),
        };
        let seen = Arc::new(Mutex::new(None));
        let wake: Wake = {
            let (seen, paths) = (seen.clone(), sockets.clone());
            Arc::new(move |_| {
                *seen.lock().unwrap() =
                    Some(paths.qmp.exists() || paths.console.exists() || paths.events.exists());
            })
        };

        monitor(
            &inner,
            None,
            &Mutex::new(None),
            &sockets,
            &wake,
            MachineId(1),
        );

        assert_eq!(*seen.lock().unwrap(), Some(false));
        assert!(inner.exit.lock().unwrap().is_some());
    }

    /// A UI thread asks for the status every frame, so a QMP that accepts and
    /// never answers must not hold it up.
    #[test]
    #[cfg(unix)]
    fn host_audio_mute_only_needs_qmp_when_output_is_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let child = Command::new("true").spawn().unwrap();
        let mut session = QemuSession {
            id: MachineId(1),
            inner: Arc::new(Inner {
                child: Mutex::new(child.into()),
                exit: Mutex::new(None),
                exited: Condvar::new(),
                polled: Polled::new((RunState::Running, None)),
                gate: Mutex::new(()),
            }),
            record: Record {
                qmp_socket: Some(dir.path().join("missing-qmp")),
                ..Default::default()
            },
            display: None,
            removable: vec![],
            heads: vec![],
            console_taken: AtomicBool::new(false),
            cpus: Default::default(),
            host_audio: HostAudio::Mutable,
            quit_asked: Mutex::new(false),
        };
        session.inner.child.lock().unwrap().wait().unwrap();

        assert!(session.set_host_audio_muted(true).is_err());
        session.host_audio = HostAudio::Silent;
        session.set_host_audio_muted(true).unwrap();
        session.set_host_audio_muted(false).unwrap();
        session.host_audio = HostAudio::Mutable;
        assert!(session.can_mute_host_audio());
    }

    #[test]
    #[cfg(unix)]
    fn status_does_not_wait_for_a_qmp_that_never_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let record = Record {
            qmp_port: listener.local_addr().unwrap().port(),
            name: "hung".into(),
            ..Default::default()
        };
        // Every connection is accepted and held, none answered, for the whole test.
        let held = Arc::new(Mutex::new(Vec::new()));
        let keep = held.clone();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                keep.lock().unwrap().push(stream);
            }
        });
        let child = ManagedChild::from(Command::new("sleep").arg("30").spawn().unwrap());
        let inner = Arc::new(Inner {
            child: Mutex::new(child),
            exit: Mutex::new(None),
            exited: Condvar::new(),
            polled: Polled::new((RunState::Running, None)),
            gate: Mutex::new(()),
        });
        let wake: Wake = Arc::new(|_| {});
        let poller = (inner.clone(), record.clone());
        std::thread::spawn(move || poll_state(&poller.0, &poller.1, &wake, MachineId(1)));
        let session = QemuSession {
            id: MachineId(1),
            inner: inner.clone(),
            record,
            display: None,
            removable: vec![],
            heads: vec![],
            console_taken: AtomicBool::new(false),
            cpus: Default::default(),
            host_audio: HostAudio::Mutable,
            quit_asked: Mutex::new(false),
        };
        // The poller is now stuck waiting on its first answer.
        let deadline = Instant::now() + Duration::from_secs(5);
        while held.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "the poller never connected");
            std::thread::sleep(Duration::from_millis(10));
        }
        // A regression would take two seconds a read, so bound the loop.
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..100 {
                assert_eq!(session.status().state, RunState::Running);
            }
            let _ = done.send(());
        });
        let result = finished.recv_timeout(Duration::from_secs(2));
        let _ = inner.child.lock().unwrap().kill();
        assert!(result.is_ok(), "status waited on the hung QMP");
    }

    /// A session over `dir`'s fake QMP endpoint whose QEMU is a `sleep`.
    #[cfg(unix)]
    fn session_over(dir: &Path) -> QemuSession {
        let child = ManagedChild::from(Command::new("sleep").arg("30").spawn().unwrap());
        QemuSession {
            id: MachineId(1),
            inner: Arc::new(Inner {
                child: Mutex::new(child),
                exit: Mutex::new(None),
                exited: Condvar::new(),
                polled: Polled::new((RunState::Running, None)),
                gate: Mutex::new(()),
            }),
            record: origami_machine::control::read(dir).unwrap(),
            display: None,
            removable: vec![],
            heads: vec![],
            console_taken: AtomicBool::new(false),
            cpus: Default::default(),
            host_audio: HostAudio::Mutable,
            quit_asked: Mutex::new(false),
        }
    }

    /// Stop `session` cleanly while QEMU takes `busy` to reach each quit, and
    /// refuses the first `refuse` connections: (quit arrived, connections, result).
    #[cfg(unix)]
    fn clean_stop_until_a_quit_arrives(
        dir: &Path,
        busy: Duration,
        refuse: usize,
    ) -> (bool, usize, Result<()>) {
        use crate::control::private_qmp_tests::quit_server_after;
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let _lock = origami_machine::control::lock_for_edit(dir, "test").unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let (server, quits) = {
            let connections = connections.clone();
            quit_server_after(dir, busy, move || {
                connections.fetch_add(1, SeqCst) >= refuse
            })
        };
        let session = Arc::new(session_over(dir));
        let worker = {
            let session = session.clone();
            std::thread::spawn(move || {
                session.stop(Stop::Clean {
                    timeout: Some(Duration::from_secs(5)),
                })
            })
        };
        let delivered = quits.recv_timeout(Duration::from_secs(5)).is_ok();
        *session.inner.exit.lock().unwrap() = Some(Exit {
            code: Some(0),
            signal: None,
            last_error: None,
        });
        session.inner.exited.notify_all();
        let result = worker.join().unwrap();
        server.join().unwrap();
        let _ = session.inner.child.lock().unwrap().kill();
        (delivered, connections.load(SeqCst), result)
    }

    #[test]
    #[cfg(unix)]
    fn clean_stop_stays_connected_until_qemu_takes_the_quit() {
        let dir = tempfile::tempdir().unwrap();
        let (delivered, _, result) =
            clean_stop_until_a_quit_arrives(dir.path(), Duration::from_millis(150), 0);
        assert!(delivered, "QEMU dropped a quit its client hung up on");
        assert!(result.is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn a_qemu_that_stalls_before_answering_is_asked_once() {
        let dir = tempfile::tempdir().unwrap();
        let (delivered, connections, result) =
            clean_stop_until_a_quit_arrives(dir.path(), Duration::from_secs(3), 0);
        assert!(delivered);
        assert_eq!(connections, 1);
        assert!(result.is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn a_quit_whose_ask_failed_is_not_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let (delivered, connections, result) =
            clean_stop_until_a_quit_arrives(dir.path(), Duration::ZERO, 1);
        assert!(!delivered, "the quit was asked again");
        assert_eq!(connections, 1);
        assert!(result.is_err());
    }

    /// The monitor sees an exit on its next poll, so a quit that failed because
    /// QEMU was already going is not a failure.
    #[test]
    #[cfg(unix)]
    fn an_exit_seen_just_after_a_failed_ask_is_not_a_failure() {
        use crate::control::private_qmp_tests::quit_server_after;
        let dir = tempfile::tempdir().unwrap();
        let _lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let refused = AtomicBool::new(false);
        let (server, _quits) = quit_server_after(dir.path(), Duration::ZERO, move || {
            refused.swap(true, Ordering::SeqCst)
        });
        let session = Arc::new(session_over(dir.path()));
        let exiting = {
            let session = session.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                *session.inner.exit.lock().unwrap() = Some(Exit {
                    code: Some(0),
                    signal: None,
                    last_error: None,
                });
                session.inner.exited.notify_all();
            })
        };
        let result = session.ask_quit();
        exiting.join().unwrap();
        server.join().unwrap();
        let _ = session.inner.child.lock().unwrap().kill();
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    #[cfg(unix)]
    fn a_second_stop_joins_the_first_instead_of_asking_again() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let (server, quits) = crate::control::private_qmp_tests::quit_server_after(
            dir.path(),
            Duration::ZERO,
            || true,
        );
        let session = session_over(dir.path());
        session.ask_stop().unwrap();
        // The fake QEMU took one connection and is gone: a second ask would fail.
        session.ask_stop().unwrap();
        assert!(quits.recv_timeout(Duration::from_secs(2)).is_ok());
        server.join().unwrap();
        let _ = session.inner.child.lock().unwrap().kill();
    }
}
