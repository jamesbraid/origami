//! The QEMU engine a viewer hands to `origami_core::facade::Core`.
//!
//! [`QemuEngine`] starts QEMU as a child of the caller, so
//! a machine would die with the viewer and would run without the runner's
//! private switch and NFS. Until the runner hosts sessions for every front
//! end, this engine delegates everything but `launch` to it and launches the
//! way the viewer always has: it starts (or finds) the product's own runner
//! with `display-shm`, then attaches to it. Pictures come from QEMU's
//! shared-memory display, and input goes back on the same socket. A QEMU
//! that has the `display-shm` device speaks protocol version 4, and an older
//! one version 3.
//!
//! Where the GPU can import memory ([`Importer`]), version 3 asks QEMU to
//! allocate scanout memory the GPU imports and the UI draws from it in
//! place, and version 4 imports the slots QEMU lends; otherwise the changed
//! lines are copied.

use crate::engine::screendump_target;
use crate::{control as qemu_control, runtime, QemuEngine, Runtime, ENGINE};
use origami_display::v4::session::SessionError;
use origami_display::v4::viewer::{Viewer, ViewerInput};
use origami_display::{Display, Taken};
use origami_engine::status::Facts as DisplayFacts;
use origami_engine::{
    Catalogue, ConsoleInfo, ConsoleIo, ConsoleKind, Control, CpuReading, CursorInfo,
    DisplayEndpoint, Engine, EngineInfo, Facts, Frame, FrameSource, HeadInfo, InputEvent,
    InputSink, LaunchPlan, MachineId, Report, Result, RunState, RunnerOptions, Session, Stop, Wake,
    Wiring,
};
use origami_machine::control as machine_control;
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::stores::FirmwareSet;
use origami_machine::Offering;
use qapi::qmp;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct AndroidLaunchContract {
    pub engine: String,
    pub product: String,
    pub topology: Option<String>,
    pub nodes: u32,
    pub memory_per_node_mib: u32,
}

impl AndroidLaunchContract {
    pub fn from_model(model: &Machine) -> Self {
        Self {
            engine: model.engine.id.clone(),
            product: model.product.clone(),
            topology: model.topology.clone(),
            nodes: model.nodes,
            memory_per_node_mib: model.memory.per_node_mib,
        }
    }
}

pub fn verify_android_launch_contract(
    expected: &AndroidLaunchContract,
    catalogue: &Catalogue,
    file: &origami_machine::MachineFile,
) -> std::result::Result<(), String> {
    let actual = Machine::from_file(catalogue, file).map_err(|error| error.to_string())?;
    let actual = AndroidLaunchContract::from_model(&actual);
    if &actual == expected {
        Ok(())
    } else {
        Err("machine settings changed after Android memory admission".into())
    }
}

pub use origami_display::{Importer, Stats};

pub struct RunnerEngine {
    inner: QemuEngine,
    /// The `origami` executable that runs machines in the background.
    runner: PathBuf,
    options: RunnerOptions,
    /// Whether each start carries the machine's memory contract to the runner.
    check_admission: bool,
    #[cfg(target_os = "android")]
    allow_copy: AtomicBool,
    importer: Mutex<Option<Arc<dyn Importer>>>,
    next: AtomicU32,
    /// The latest session of each machine, by directory, for the calls the
    /// facade has no name for: visibility, counters, why there is no picture.
    shown: Mutex<HashMap<PathBuf, Arc<Shown>>>,
}

/// Which protocol a session's pictures arrive by.
enum Backend {
    V3 {
        display: Box<Display>,
        uplink: origami_display::Uplink,
    },
    V4(Arc<Viewer>),
}

/// One attached session's display, input and liveness.
struct Shown {
    id: MachineId,
    dir: PathBuf,
    socket: PathBuf,
    /// Each graphic head's display device id and head number there.
    heads: Vec<(String, u32)>,
    backend: Backend,
    wake: Wake,
    stop: AtomicBool,
    /// Set once the machine is gone.
    gone: AtomicBool,
    /// How the machine ended, kept once the runner's note has been read.
    ended: std::sync::OnceLock<machine_control::Exit>,
    /// Why the host GPU could not show the picture; the machine was stopped for it.
    gpu_fault: std::sync::OnceLock<String>,
    paused: AtomicBool,
    runner_name: Option<String>,
    /// Ask the runner whether a disk write has failed for lack of space.
    detect_disk_full: bool,
    disk_write_failed: AtomicBool,
    /// The resets the run record last gave; a failed read keeps it.
    resets: AtomicU32,
    input: Mutex<Option<Sender<QueuedInput>>>,
    input_batch_pending: Arc<AtomicBool>,
    /// Ends the display thread's blocked read when the session drops.
    interrupt: Mutex<Option<origami_display::Interrupt>>,
}

impl Shown {
    fn accepts_paced_input(&self) -> bool {
        !self.stop.load(Ordering::Acquire) && !self.gone.load(Ordering::Acquire)
    }

    fn set_visible(&self, visible: bool) {
        let wake = match &self.backend {
            Backend::V3 { display, .. } => {
                let was = display.visible();
                display.set_visible(visible);
                visible && !was && display.arm_all()
            }
            Backend::V4(viewer) => viewer.set_visible(visible),
        };
        if wake {
            (self.wake)(self.id);
        }
    }

    fn heads(&self) -> Vec<HeadInfo> {
        match &self.backend {
            Backend::V3 { display, .. } => display.heads(),
            Backend::V4(viewer) => viewer.heads(),
        }
    }

    fn stats(&self) -> Stats {
        match &self.backend {
            Backend::V3 { display, .. } => display.stats(),
            Backend::V4(viewer) => viewer.stats(),
        }
    }

    fn backend_name(&self) -> Option<String> {
        match &self.backend {
            Backend::V3 { display, .. } => display.backend(),
            Backend::V4(viewer) => viewer.backend(),
        }
    }

    fn link_facts(&self) -> origami_engine::status::LinkFacts {
        match &self.backend {
            Backend::V3 { display, .. } => display.link_facts(),
            Backend::V4(viewer) => viewer.link_facts(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl RunnerEngine {
    pub fn new(runtime: Runtime, runner: PathBuf) -> RunnerEngine {
        RunnerEngine {
            inner: QemuEngine::new(runtime),
            runner,
            options: RunnerOptions::default(),
            check_admission: false,
            #[cfg(target_os = "android")]
            allow_copy: AtomicBool::new(false),
            importer: Mutex::new(None),
            next: AtomicU32::new(1),
            shown: Mutex::new(HashMap::new()),
        }
    }

    /// An engine whose runners start with `options`.
    pub fn with_options(runtime: Runtime, runner: PathBuf, options: RunnerOptions) -> RunnerEngine {
        let mut engine = Self::new(runtime, runner);
        engine.options = options;
        engine
    }

    /// The engine the Android app runs: its runner options, and the memory
    /// contract checked at every start.
    pub fn for_android(runtime: Runtime, runner: PathBuf, socket_root: PathBuf) -> RunnerEngine {
        Self::with_options(runtime, runner, RunnerOptions::android(socket_root))
            .checking_admission()
    }

    /// Have the runner check each machine against its memory contract.
    pub fn checking_admission(mut self) -> RunnerEngine {
        self.check_admission = true;
        self
    }

    /// Permit the Android copy renderer for sessions started after this call.
    #[cfg(target_os = "android")]
    pub fn allow_android_copy(&self, allow: bool) {
        self.allow_copy.store(allow, Ordering::Release);
    }

    /// Take regions into the GPU with `importer`, for machines started after
    /// this. Where it imports exported memory, QEMU is told to export on its
    /// adapter.
    pub fn set_importer(&self, importer: Arc<dyn Importer>) {
        *lock(&self.importer) = Some(importer);
    }

    /// The `origami` beside this executable or in the sibling `bin`, or the one
    /// `ORIGAMI_BIN` names.
    pub fn locate_runner() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("ORIGAMI_BIN") {
            return Ok(path.into());
        }
        let exe = std::env::current_exe()?;
        let found =
            runtime::product_program(exe.parent().ok_or("no executable directory")?, "origami");
        if found.is_file() {
            Ok(found)
        } else {
            Err(format!(
                "no origami beside {} or in its sibling bin; set ORIGAMI_BIN",
                exe.display()
            )
            .into())
        }
    }

    fn shown(&self, dir: &Path) -> Option<Arc<Shown>> {
        lock(&self.shown).get(dir).cloned()
    }

    /// Start the machine in `dir` in the background with the shared-memory
    /// display, exporting its scanout memory on the viewer's GPU where it can.
    fn start_runner(&self, dir: &Path, admission: Option<String>) -> Result<u32> {
        let gpu = lock(&self.importer)
            .as_ref()
            .and_then(|i| i.export_uuid())
            .map(runtime::GpuUuid);
        let start = |gpu| {
            runtime::start_background_configured(
                &self.runner,
                dir,
                runtime::Display::Shm { gpu },
                &[],
                self.inner.runtime(),
                &self.options.with_admission(admission.clone()),
            )
            .map_err(|e| e.to_string())
        };
        match start(gpu) {
            Ok(pid) => Ok(pid),
            Err(e) if gpu.is_some() && e.contains("display-shm-gpu") => {
                eprintln!("origami: this QEMU cannot export GPU memory; copying instead");
                Ok(start(None)?)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Run the product's `nvram` command on `dir`. Another origami, such as a
    /// `get` typed at a shell, can hold the edit lock for an instant; that
    /// looks like a running machine, so try again before believing it.
    fn nvram(&self, dir: &Path, args: &[&str]) -> Result<String> {
        let mut last = String::new();
        for _ in 0..20 {
            let out = runtime::packaged_command(&self.runner)
                .arg("nvram")
                .arg(dir)
                .args(args)
                .stdin(std::process::Stdio::null())
                .output()?;
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
            }
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.trim().trim_start_matches("error: ").to_string();
            if !err.contains("stop the machine before") {
                return Err(err.into());
            }
            last = err;
            if runner_alive(dir) {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err(last.into())
    }

    /// The console the PROM uses. Readable only while the machine is stopped.
    pub fn console_kind(&self, dir: &Path) -> Result<ConsoleKind> {
        let text = self.nvram(dir, &["get", "console"])?;
        match text.trim().rsplit('=').next() {
            Some("g") => Ok(ConsoleKind::Graphics),
            Some("d") => Ok(ConsoleKind::Serial),
            other => Err(format!("the PROM's console is {other:?}").into()),
        }
    }

    /// Choose the console the PROM uses. Only a stopped machine takes it.
    pub fn set_console_kind(&self, dir: &Path, kind: ConsoleKind) -> Result<()> {
        let value = match kind {
            ConsoleKind::Graphics => "console=g",
            ConsoleKind::Serial => "console=d",
        };
        self.nvram(dir, &["set", value])?;
        Ok(())
    }

    /// Tell the display whether anyone is looking, so it can skip work for a
    /// machine nobody sees. Changes keep accumulating while invisible; the
    /// next frame taken returns them.
    pub fn set_visible(&self, dir: &Path, visible: bool) {
        if let Some(s) = self.shown(dir) {
            s.set_visible(visible);
        }
    }

    pub fn stats(&self, dir: &Path) -> Option<Stats> {
        Some(self.shown(dir)?.stats())
    }

    pub fn is_running(&self, dir: &Path) -> bool {
        self.shown(dir)
            .is_some_and(|s| !s.gone.load(Ordering::Acquire))
    }

    /// How the machine's pictures reach the GPU, in a few words, or None
    /// before it has any.
    pub fn display_backend(&self, dir: &Path) -> Option<String> {
        self.shown(dir)?.backend_name()
    }

    /// Where the machine's display connection stands, for naming why there
    /// is no picture. The runner log's error is not here: the caller reads
    /// that file and adds it.
    pub fn facts(&self, dir: &Path) -> DisplayFacts {
        let Some(s) = self.shown(dir) else {
            return DisplayFacts::default();
        };
        let socket = s.socket.clone();
        let picture = s
            .heads()
            .into_iter()
            .find(|h| h.active)
            .map(|h| (h.width, h.height));
        DisplayFacts {
            running: runner_alive(dir),
            socket_exists: socket.exists(),
            socket,
            link: s.link_facts(),
            runner_error: None,
            picture,
        }
    }

    /// Lines for a debug display: the protocol's state and counters.
    pub fn debug(&self, dir: &Path) -> Vec<String> {
        let Some(s) = self.shown(dir) else {
            return Vec::new();
        };
        let l = s.link_facts();
        let st = s.stats();
        let mut out = vec![
            format!(
                "protocol: socket {} | connected {} | welcomed {} | regions {} | messages {}",
                if s.socket.exists() {
                    "present"
                } else {
                    "absent"
                },
                l.connected,
                l.welcomed,
                l.regions,
                l.messages
            ),
            format!(
                "link: {} connects, {} failed attempts{}{}",
                l.connects,
                l.connect_failures,
                l.connect_error
                    .map_or(String::new(), |e| format!(", last: {e}")),
                l.protocol_error
                    .map_or(String::new(), |e| format!(", dropped: {e}")),
            ),
            format!(
                "frames: {} taken, {} lines ({} imported), {} bytes copied | backend: {}",
                st.frames,
                st.lines,
                st.imported_lines,
                st.copied_bytes,
                s.backend_name().unwrap_or_else(|| "none yet".into())
            ),
        ];
        for (i, h) in s.heads().iter().enumerate() {
            out.push(format!(
                "head {i}: {}x{} seq {} {}",
                h.width,
                h.height,
                h.seq,
                if h.active { "active" } else { "no picture" }
            ));
        }
        out
    }
}

fn owns_runner(record: &machine_control::Record, pid: u32) -> bool {
    record.pid == pid
}

struct LaunchGuard {
    dir: PathBuf,
    pid: u32,
    armed: bool,
}

impl Drop for LaunchGuard {
    fn drop(&mut self) {
        if self.armed
            && machine_control::read(&self.dir).is_ok_and(|record| owns_runner(&record, self.pid))
        {
            if let Err(error) = qemu_control::force_stop(&self.dir) {
                eprintln!("origami: cannot stop runner after failed attachment: {error}");
            }
        }
    }
}

impl Engine for RunnerEngine {
    fn info(&self) -> EngineInfo {
        self.inner.info()
    }

    fn program_version(&self) -> Option<String> {
        self.inner.program_version()
    }

    fn catalogue(&self) -> Result<Arc<Catalogue>> {
        self.inner.catalogue()
    }

    fn firmware(
        &self,
        offering: &Offering,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<FirmwareSet> {
        self.inner.firmware(offering, boot_prom, io_prom)
    }

    fn validate(&self, m: &Machine, dir: &MachineDir) -> Report {
        self.inner.validate(m, dir)
    }

    fn prepare_stores(&self, o: &Offering, proms: &FirmwareSet, state: &Path) -> Result<()> {
        self.inner.prepare_stores(o, proms, state)
    }

    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        self.inner.create_disk(stem, size_mib)
    }

    fn rebind_imported_overlay(&self, overlay: &Path, old_base: &Path, base: &Path) -> Result<()> {
        self.inner.rebind_imported_overlay(overlay, old_base, base)
    }

    /// The runner plans its own launch, so the plan names the directory and
    /// the display device of each head, which screendump needs.
    fn plan(&self, m: &Machine, dir: &MachineDir, _w: &Wiring) -> Result<LaunchPlan> {
        let catalogue = self.inner.catalogue()?;
        let file = m.to_file();
        let offering = origami_machine::offering(&catalogue, &file.machine)?;
        let heads = runtime::head_devices(&catalogue, offering, &file);
        let mut payload = serde_json::json!({ "heads": heads });
        if self.check_admission {
            payload["android_admission"] =
                serde_json::to_value(AndroidLaunchContract::from_model(m))?;
        }
        Ok(LaunchPlan::new(ENGINE, dir.path().to_path_buf(), payload))
    }

    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>> {
        let dir = plan.dir().canonicalize()?;
        let heads = serde_json::from_value(plan.payload()["heads"].clone()).unwrap_or_default();
        let running = qemu_control::running(&dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let (Some(root), Some(record)) = (self.options.sockets.private_dir(), &running) {
            let paths = machine_control::PrivatePaths::new(root, &dir)?;
            if record.control_socket.as_deref() != Some(paths.control.as_path())
                || record.qmp_socket.as_deref() != Some(paths.qmp.as_path())
            {
                return Err("running machine does not use the configured private sockets".into());
            }
        }
        let started = if running.is_none() {
            let admission = match &plan.payload()["android_admission"] {
                serde_json::Value::Null => None,
                contract => {
                    Some(serde_json::to_string(contract).map_err(|error| error.to_string())?)
                }
            };
            Some(self.start_runner(&dir, admission)?)
        } else {
            None
        };
        let mut launch_guard = started.map(|pid| LaunchGuard {
            dir: dir.clone(),
            pid,
            armed: true,
        });
        #[cfg(unix)]
        let socket = match self.options.sockets.private_dir() {
            Some(root) => machine_control::PrivatePaths::new(root, &dir)?.display,
            None => runtime::display_socket(&dir),
        };
        #[cfg(not(unix))]
        let socket = runtime::display_socket(&dir);
        let id = MachineId(self.next.fetch_add(1, Ordering::Relaxed));
        let importer = lock(&self.importer).clone();
        let v4 = runs_protocol_4(&dir)?;
        let (backend, sink): (Backend, Box<dyn InputSink>) = if v4 {
            #[allow(unused_mut)]
            let mut viewer = Viewer::new();
            #[cfg(target_os = "android")]
            if self.allow_copy.load(Ordering::Acquire) {
                viewer = viewer.allow_android_copy();
            }
            let viewer = Arc::new(viewer);
            if let Some(importer) = importer {
                viewer.set_importer(importer);
            }
            let sink = Box::new(ViewerInput(viewer.clone()));
            (Backend::V4(viewer), sink)
        } else {
            let display = Display::default();
            if let Some(importer) = importer {
                display.set_importer(importer);
            }
            let uplink: origami_display::Uplink = Arc::new(Mutex::new(None));
            let sink = Box::new(origami_display::SocketInput::new(uplink.clone()));
            (
                Backend::V3 {
                    display: Box::new(display),
                    uplink,
                },
                sink,
            )
        };
        let (tx, rx) = mpsc::channel();
        let shown = Arc::new(Shown {
            id,
            dir: dir.clone(),
            socket,
            heads,
            backend,
            wake,
            stop: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            ended: std::sync::OnceLock::new(),
            gpu_fault: std::sync::OnceLock::new(),
            paused: AtomicBool::new(false),
            runner_name: machine_control::read(&dir)
                .ok()
                .filter(|record| {
                    Some(record.pid) == started.or_else(|| running.as_ref().map(|r| r.pid))
                })
                .map(|record| record.name),
            detect_disk_full: self.options.disk_full_detection,
            disk_write_failed: AtomicBool::new(false),
            resets: AtomicU32::new(0),
            input: Mutex::new(Some(tx)),
            input_batch_pending: Arc::new(AtomicBool::new(false)),
            interrupt: Mutex::new(None),
        });
        let input_shown = Arc::downgrade(&shown);
        let input = std::thread::Builder::new()
            .name("display-input".into())
            .spawn(move || {
                input_worker(sink, rx, || {
                    input_shown
                        .upgrade()
                        .is_some_and(|shown| shown.accepts_paced_input())
                })
            })?;
        let reader = {
            let reader_shown = shown.clone();
            match std::thread::Builder::new()
                .name("shm-display".into())
                .spawn(move || reader_thread(&reader_shown))
            {
                Ok(reader) => reader,
                Err(error) => {
                    shown.stop.store(true, Ordering::Release);
                    *lock(&shown.input) = None;
                    let _ = input.join();
                    return Err(error.into());
                }
            }
        };
        let watcher = {
            let watched = shown.clone();
            let spawned = std::thread::Builder::new()
                .name("runner-watch".into())
                .spawn(move || watch_runner(&watched, Duration::from_secs(1)));
            match spawned {
                Ok(watcher) => watcher,
                Err(error) => {
                    // End the threads already running before giving up.
                    shown.stop.store(true, Ordering::Release);
                    if let Backend::V4(viewer) = &shown.backend {
                        viewer.close();
                    }
                    *lock(&shown.input) = None;
                    if let Some(interrupt) = lock(&shown.interrupt).as_ref() {
                        interrupt();
                    }
                    let _ = (input.join(), reader.join());
                    return Err(error.into());
                }
            }
        };
        // A runner paused by an earlier session stays paused.
        let status = machine_control::read(&dir)
            .map_err(|e| e.to_string())
            .and_then(|run| qemu_control::verified_qmp(&run).map_err(|e| e.to_string()))
            .and_then(|mut qmp| {
                qmp.execute(&qmp::query_status {})
                    .map_err(|e| e.to_string())
            });
        if let Ok(info) = status {
            let paused = !info.running && !matches!(info.status, qmp::RunState::prelaunch);
            shown.paused.store(paused, Ordering::Release);
        }
        lock(&self.shown).insert(dir, shown.clone());
        if let Some(guard) = &mut launch_guard {
            guard.armed = false;
        }
        Ok(Arc::new(RunnerSession {
            shown,
            cpus: Default::default(),
            threads: Mutex::new(vec![input, reader, watcher]),
            qmp_timeout: qemu_control::COMMAND_TIMEOUT,
        }))
    }
}

struct RunnerSession {
    shown: Arc<Shown>,
    cpus: crate::cpus::VcpuThreads,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// How long a QMP read waits; a field so a test need not wait 10 s.
    qmp_timeout: Duration,
}

/// How long a Pause or Resume whose reply was lost waits to learn the outcome.
const SYNC_WINDOW: Duration = Duration::from_secs(15);

impl Drop for RunnerSession {
    fn drop(&mut self) {
        self.shown.stop.store(true, Ordering::Release);
        if let Backend::V4(viewer) = &self.shown.backend {
            viewer.close();
        }
        if let Some(interrupt) = lock(&self.shown.interrupt).as_ref() {
            interrupt();
        }
        *lock(&self.shown.input) = None;
        for t in lock(&self.threads).drain(..) {
            let _ = t.join();
        }
    }
}

impl RunnerSession {
    fn request_host_audio_mute(&self, muted: bool) -> Result<()> {
        let record = machine_control::read(&self.shown.dir)?;
        let mut client = origami_protocol::Client::connect_endpoint(
            record.control_port,
            record.control_socket.as_deref(),
            Duration::from_secs(2),
        )?;
        client.ping()?;
        client.call_data_timeout(
            &origami_protocol::Request::SetAudioMuted { muted },
            self.qmp_timeout,
        )?;
        Ok(())
    }

    /// QMP is single-client, so each request connects and disconnects.
    fn qmp(&self) -> Result<qemu_control::Qmp> {
        self.qmp_within(self.qmp_timeout)
    }

    fn qmp_within(&self, timeout: Duration) -> Result<qemu_control::Qmp> {
        if self.shown.gone.load(Ordering::Acquire) {
            return Err("the machine has exited".into());
        }
        let record = machine_control::read(&self.shown.dir)?;
        qemu_control::verified_qmp_within(&record, timeout)
    }

    /// Whether QEMU says it is paused. Its main loop answers only after a
    /// pending stop or cont has run, so this also waits that out, up to
    /// `SYNC_WINDOW`; None when it never answers or is gone.
    fn sync_paused(&self) -> Option<bool> {
        let deadline = Instant::now() + SYNC_WINDOW;
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            match self.qmp_within(left.min(self.qmp_timeout)) {
                Ok(mut qmp) => {
                    if let Ok(info) = qmp.execute(&qmp::query_status {}) {
                        let prelaunch = matches!(info.status, qmp::RunState::prelaunch);
                        return Some(!info.running && !prelaunch);
                    }
                }
                Err(error) if machine_is_gone(&*error) => return None,
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// An exited machine, or a QMP port nobody listens on: retrying cannot help.
fn machine_is_gone(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error.to_string() == "the machine has exited"
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
}

impl Session for RunnerSession {
    fn id(&self) -> MachineId {
        self.shown.id
    }

    fn display(&self) -> DisplayEndpoint {
        DisplayEndpoint::Frames(self.shown.clone())
    }

    fn consoles(&self) -> Vec<ConsoleInfo> {
        vec![ConsoleInfo {
            name: "console".into(),
            primary: true,
        }]
    }

    fn open_console(&self, _name: &str) -> Result<Box<dyn ConsoleIo>> {
        let dir = &self.shown.dir;
        let record = machine_control::read(dir)?;
        if record.control_socket.is_some() {
            let mut client = origami_protocol::Client::connect_endpoint(
                record.control_port,
                record.control_socket.as_deref(),
                Duration::from_secs(2),
            )?;
            client.ping()?;
            let (data, stream) = client.console("", false, None)?;
            let data: origami_protocol::ConsoleData = serde_json::from_value(data)?;
            return Ok(Box::new(crate::RunnerConsole::new(
                stream,
                data.live_from.saturating_sub(data.start),
            )));
        }
        // The runner replays the run's log only to its first client, and
        // this connection is what makes it, unless it has already.
        let replay = !machine_control::console_attached_path(dir).exists();
        let stream = std::net::TcpStream::connect(("127.0.0.1", record.console_port))?;
        // The console socket carries only what is written while someone is
        // connected, so a login prompt printed earlier would never show.
        let prime = serial_log_tail(
            &dir.join("logs/serial.log"),
            CONSOLE_PRIME,
            record.serial_from,
        )
        .unwrap_or_default();
        Ok(Box::new(PrimedConsole::new(prime, stream, replay)))
    }

    fn set_host_audio_muted(&self, muted: bool) -> Result<()> {
        self.request_host_audio_mute(muted)
    }

    fn control(&self, c: Control) -> Result<()> {
        let mut qmp = self.qmp()?;
        match c {
            Control::Reset => qmp.execute(&qmp::system_reset {}).map(drop)?,
            Control::PowerButton => qmp.execute(&qmp::system_powerdown {}).map(drop)?,
            Control::Nmi => qmp.execute(&qmp::inject_nmi {}).map(drop)?,
            Control::Pause | Control::Resume => {
                let pause = c == Control::Pause;
                let sent = if pause {
                    qmp.execute(&qmp::stop {}).map(drop)
                } else {
                    qmp.execute(&qmp::cont {}).map(drop)
                };
                // A reply that timed out does not mean QEMU ignored the command.
                // QMP is single-client: let go before asking again.
                drop(qmp);
                if let Err(error) = sent {
                    if self.sync_paused() != Some(pause) {
                        return Err(error.into());
                    }
                }
                self.shown.paused.store(pause, Ordering::Release);
            }
        }
        Ok(())
    }

    fn send_input(&self, events: &[InputEvent]) -> Result<()> {
        let tx = lock(&self.shown.input);
        let tx = tx.as_ref().ok_or("the machine is stopping")?;
        for &event in events {
            tx.send(QueuedInput::Event(event))
                .map_err(|_| "the input channel is closed")?;
        }
        Ok(())
    }

    fn send_input_batch(&self, events: &[InputEvent]) -> Result<()> {
        let (acknowledge, receipt) = mpsc::sync_channel(1);
        let pending = Arc::new(AtomicBool::new(true));
        {
            let input = lock(&self.shown.input);
            let tx = input.as_ref().ok_or("the machine is stopping")?;
            if !self.shown.accepts_paced_input() {
                return Err("the machine is stopping".into());
            }
            let permit = InputBatchPermit::acquire(&self.shown.input_batch_pending)
                .ok_or("another input report is still waiting to be sent")?;
            let batch = InputBatch {
                events: events.to_vec(),
                pending: pending.clone(),
                acknowledge,
                permit,
            };
            tx.send(QueuedInput::Batch(batch))
                .map_err(|_| "the input channel is closed")?;
        }
        match receipt.recv_timeout(INPUT_BATCH_TIMEOUT) {
            Ok(result) => result,
            Err(error) => {
                pending.store(false, Ordering::Release);
                Err(format!("guest input did not finish: {error}").into())
            }
        }
    }

    // The runner started QEMU from this file, whose drive order names the devices.
    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()> {
        let file = origami_machine::read_machine(&self.shown.dir)?;
        let at = file
            .drive
            .iter()
            .position(|d| d.kind == "cdrom" && d.name == drive);
        let Some(at) = at else {
            return Err(format!("{drive} is not a removable drive of this machine").into());
        };
        crate::engine::change_medium(&mut self.qmp()?, &format!("drive{at}"), image)
    }

    fn screendump(&self, head: usize, path: &Path) -> Result<()> {
        let (device, head) = screendump_target(&self.shown.heads, head)?;
        self.qmp()?.execute(&qmp::screendump {
            filename: path.display().to_string(),
            device,
            head,
            format: None,
        })?;
        Ok(())
    }

    fn stop(&self, how: Stop) -> Result<()> {
        let dir = &self.shown.dir;
        let stopped = match how {
            Stop::Clean { .. } => qemu_control::stop(dir),
            Stop::Force => qemu_control::force_stop(dir),
        };
        // A machine that already ended has nothing to stop: that is done.
        if let Err(error) = stopped {
            if runner_alive(dir) {
                return Err(error.to_string().into());
            }
        }
        self.shown.gone.store(true, Ordering::Release);
        (self.shown.wake)(self.shown.id);
        Ok(())
    }

    fn status(&self) -> Facts {
        let ended = self
            .shown
            .gone
            .load(Ordering::Acquire)
            .then(|| self.shown.ended())
            .flatten()
            .map(|mut ended| {
                ended.last_error = self.shown.gpu_fault.get().cloned().or(ended.last_error);
                ended
            });
        let state = if let Some(ended) = ended {
            RunState::Exited {
                code: ended.code,
                signal: ended.signal,
                last_error: ended.last_error,
            }
        } else if self.run_problem().is_some() || self.shown.paused.load(Ordering::Acquire) {
            RunState::Paused
        } else {
            RunState::Running
        };
        Facts { state, pid: None }
    }

    fn run_problem(&self) -> Option<origami_engine::RunProblem> {
        (!self.shown.gone.load(Ordering::Acquire)
            && self.shown.disk_write_failed.load(Ordering::Acquire))
        .then_some(origami_engine::RunProblem::DiskWriteNoSpace)
    }

    fn resets(&self) -> u32 {
        if let Ok(record) = machine_control::read(&self.shown.dir) {
            self.shown.resets.store(record.resets, Ordering::Release);
        }
        self.shown.resets.load(Ordering::Acquire)
    }

    /// The run record is the runner's own account, so a machine left running
    /// by an older app still names the QEMU it runs.
    fn run_info(&self) -> origami_engine::RunInfo {
        let Ok(record) = machine_control::read(&self.shown.dir) else {
            return Default::default();
        };
        origami_engine::RunInfo {
            version: record.engine_version,
            started: (record.started != 0)
                .then(|| std::time::UNIX_EPOCH + Duration::from_secs(record.started)),
            command_line: record.command_line,
        }
    }

    /// QEMU's process, or the runner's own where the engine runs inside it.
    fn process_times(&self) -> Result<Option<origami_engine::CpuTimes>> {
        let record = machine_control::read(&self.shown.dir)?;
        let pid = if record.qemu_pid != 0 {
            record.qemu_pid
        } else {
            record.pid
        };
        Ok(Some(origami_engine::process_times(pid)?))
    }

    fn cpu_times(&self) -> Result<CpuReading> {
        let record = machine_control::read(&self.shown.dir)?;
        self.cpus.read(record.qemu_pid, || self.qmp())
    }
}

impl Shown {
    fn poll_run_problem(&self) {
        if self.detect_disk_full {
            self.refresh_run_problem();
        }
    }

    fn refresh_run_problem(&self) {
        let Some(name) = self.runner_name.as_deref() else {
            return;
        };
        let Ok(record) = machine_control::read(&self.dir) else {
            return;
        };
        if record.name != name {
            return;
        }
        let Ok(Some(status)) = crate::engine::query_runner_disk_status(&record) else {
            return;
        };
        let failed = matches!(status, crate::engine::RunnerDiskStatus::WriteFailed);
        if self.disk_write_failed.load(Ordering::Acquire) != failed {
            if !failed {
                self.paused.store(false, Ordering::Release);
            }
            self.disk_write_failed.store(failed, Ordering::Release);
            (self.wake)(self.id);
        }
    }

    /// How the machine ended, or None while its runner still holds the
    /// machine lock: QEMU can stop answering minutes before it exits.
    fn ended(&self) -> Option<machine_control::Exit> {
        if let Some(ended) = self.ended.get() {
            return Some(ended.clone());
        }
        let note = match machine_control::read_exit(&self.dir) {
            Some(note) => note,
            None if machine_control::is_locked(&self.dir).unwrap_or(true) => return None,
            // The runner writes its note before it lets go of the lock.
            None => machine_control::read_exit(&self.dir).unwrap_or_default(),
        };
        Some(self.ended.get_or_init(|| note).clone())
    }
}

impl FrameSource for Shown {
    fn android_display_head(&self, head: usize) -> Option<origami_engine::AndroidDisplayHead> {
        match &self.backend {
            Backend::V4(viewer) => viewer.android_display_head(head),
            Backend::V3 { .. } => None,
        }
    }

    fn android_terminal_error(&self) -> Option<String> {
        match &self.backend {
            Backend::V4(viewer) => viewer.android_terminal_error(),
            Backend::V3 { .. } => None,
        }
    }

    fn begin_android_display_drain(&self) -> std::io::Result<()> {
        match &self.backend {
            Backend::V4(viewer) => viewer.begin_android_drain().map_err(std::io::Error::other),
            Backend::V3 { .. } => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Android display drain unavailable",
            )),
        }
    }

    fn finish_android_display_drain(&self, timeout: Duration) -> std::io::Result<()> {
        match &self.backend {
            Backend::V4(viewer) => viewer
                .finish_android_drain(timeout)
                .map_err(std::io::Error::other),
            Backend::V3 { .. } => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Android display drain unavailable",
            )),
        }
    }

    fn set_android_renderer_ready(&self, ready: bool) {
        if let Backend::V4(viewer) = &self.backend {
            viewer.set_android_renderer_ready(ready);
        }
    }

    fn take_pending_import(&self) -> Option<Arc<dyn origami_engine::GpuMemory>> {
        match &self.backend {
            Backend::V4(viewer) => viewer.take_pending_import(),
            Backend::V3 { .. } => None,
        }
    }

    fn heads(&self) -> Vec<HeadInfo> {
        Shown::heads(self)
    }

    fn take_frame(&self, head: usize, pixels: &mut Vec<u8>) -> Option<Frame> {
        let display = match &self.backend {
            Backend::V3 { display, .. } => display,
            // A version 4 frame needs no re-arming: the next one is already asked for.
            Backend::V4(viewer) => {
                return match viewer.take(head, pixels) {
                    Taken::Frame(update) => Some(Frame::Rows(update)),
                    Taken::Imported(imported) => Some(Frame::Imported(imported)),
                    _ => None,
                };
            }
        };
        let taken = match display.take(head, pixels) {
            Ok(taken) => taken,
            Err(e) => {
                eprintln!("origami: {}: {e}", self.dir.display());
                return None;
            }
        };
        match taken {
            Taken::Retry => {
                // Ask again from the UI thread rather than spin here.
                (self.wake)(self.id);
                return None;
            }
            // Armed again for the next change, then check it did not
            // already happen.
            _ if display.visible() && display.arm(head) => (self.wake)(self.id),
            _ => {}
        }
        match taken {
            Taken::Frame(update) => Some(Frame::Rows(update)),
            Taken::Imported(imported) => Some(Frame::Imported(imported)),
            _ => None,
        }
    }

    fn cursor(&self, head: usize, known_gen: u32) -> Option<CursorInfo> {
        match &self.backend {
            Backend::V3 { display, .. } => display.cursor(head, known_gen),
            Backend::V4(viewer) => viewer.cursor(head, known_gen),
        }
    }

    fn set_visible(&self, visible: bool) {
        Shown::set_visible(self, visible);
    }

    fn lit(&self, head: usize) -> Option<bool> {
        match &self.backend {
            Backend::V3 { display, .. } => display.lit(head),
            Backend::V4(viewer) => viewer.lit(head),
        }
    }

    fn why_blank(&self) -> Option<String> {
        let picture = Shown::heads(self)
            .into_iter()
            .find(|h| h.active)
            .map(|h| (h.width, h.height));
        if picture.is_some() {
            return None;
        }
        let socket = self.socket.clone();
        Some(origami_engine::status::reason(&DisplayFacts {
            running: true,
            socket_exists: socket.exists(),
            socket,
            link: self.link_facts(),
            runner_error: None,
            picture,
        }))
    }

    fn gpu_fault(&self, why: &str) {
        if let Backend::V4(viewer) = &self.backend {
            if viewer.gpu_slots_lent() {
                viewer.gpu_failed(why);
            }
        }
    }

    fn display_device_lost(&self, why: &str) {
        if let Backend::V4(viewer) = &self.backend {
            viewer.device_lost(why);
        }
    }

    fn backend_name(&self) -> Option<String> {
        Shown::backend_name(self)
    }

    fn stats(&self) -> Option<origami_engine::FrameStats> {
        let s = Shown::stats(self);
        Some(origami_engine::FrameStats {
            frames: s.frames,
            lines: s.lines,
            imported_lines: s.imported_lines,
            copied_bytes: s.copied_bytes,
        })
    }
}

/// Whether the runner started the machine on display protocol 4, as its run
/// record says. A record that cannot be read is an error: guessing would
/// attach the wrong protocol to a running machine.
fn runs_protocol_4(dir: &Path) -> Result<bool> {
    let record = machine_control::read(dir)
        .map_err(|e| format!("cannot read the run record of {}: {e}", dir.display()))?;
    Ok(record.display_protocol == 4)
}

/// How much of `serial.log` primes a console; the runner replays the same
/// cap to its first client, which `PrimedConsole` relies on to drop it.
const CONSOLE_PRIME: u64 = 1 << 20;

/// How long a partly matched replay is held before it counts as live output.
const REPLAY_WAIT: Duration = Duration::from_millis(100);

/// The console socket, preceded by what the serial log already holds.
struct PrimedConsole {
    prime: Vec<u8>,
    at: usize,
    stream: std::net::TcpStream,
    /// How much of `prime` the stream's replay of it has repeated; the
    /// replay is dropped while it matches (None when none is expected).
    matched: Option<usize>,
    /// Stream bytes ready to hand out after a mismatch.
    out: Vec<u8>,
}

impl PrimedConsole {
    fn new(prime: Vec<u8>, stream: std::net::TcpStream, replay: bool) -> Self {
        let matched = (replay && !prime.is_empty()).then_some(0);
        PrimedConsole {
            prime,
            at: 0,
            stream,
            matched,
            out: Vec::new(),
        }
    }

    /// Stop matching, keeping the `held` part of the prime that did.
    fn give_up(&mut self, held: usize) {
        self.out.extend_from_slice(&self.prime[..held]);
        self.matched = None;
        let _ = self.stream.set_read_timeout(None);
    }

    /// Take stream bytes: those repeating the prime are dropped, and on the
    /// first byte that differs the repeated part so far is kept after all.
    fn filter(&mut self, data: &[u8]) {
        for (i, &b) in data.iter().enumerate() {
            let Some(m) = self.matched else {
                self.out.extend_from_slice(&data[i..]);
                return;
            };
            if self.prime[m] != b {
                self.give_up(m);
                self.out.extend_from_slice(&data[i..]);
                return;
            }
            if m + 1 == self.prime.len() {
                // The whole replay arrived; what follows is live.
                self.matched = None;
                let _ = self.stream.set_read_timeout(None);
            } else {
                self.matched = Some(m + 1);
            }
        }
    }
}

impl Read for PrimedConsole {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at < self.prime.len() {
            let n = buf.len().min(self.prime.len() - self.at);
            buf[..n].copy_from_slice(&self.prime[self.at..self.at + n]);
            self.at += n;
            return Ok(n);
        }
        loop {
            if !self.out.is_empty() {
                let n = buf.len().min(self.out.len());
                buf[..n].copy_from_slice(&self.out[..n]);
                self.out.drain(..n);
                return Ok(n);
            }
            let Some(held) = self.matched else {
                return self.stream.read(buf);
            };
            // Only a partial match holds bytes back, and only for a moment.
            let wait = (held > 0).then_some(REPLAY_WAIT);
            let _ = self.stream.set_read_timeout(wait);
            let mut chunk = [0u8; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    // The stream ended mid-repeat: what matched was real output.
                    self.give_up(held);
                    if self.out.is_empty() {
                        return Ok(0);
                    }
                }
                Ok(n) => self.filter(&chunk[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    self.give_up(held);
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for PrimedConsole {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

impl ConsoleIo for PrimedConsole {
    fn history_len(&self) -> u64 {
        self.prime.len() as u64
    }

    fn split(self: Box<Self>) -> std::io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
        let writer = self.stream.try_clone()?;
        Ok((Box::new(*self), Box::new(writer)))
    }
}

/// Whether the machine's runner is up: it has written its run record and the
/// process lives. This does not probe the machine lock, which a probe holds
/// for an instant and so can make a start, a stop or `origami status` at the
/// same moment see a machine that is not there. A runner that is still
/// starting has no record yet and counts as not running. A reused pid reads as
/// alive; the record's removal at exit is what normally ends it.
fn runner_alive(dir: &Path) -> bool {
    let Ok(record) = machine_control::read(dir) else {
        return false;
    };
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        let r = unsafe { libc::kill(record.pid as libc::pid_t, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    qemu_control::process_alive(record.pid)
}

/// The last `len` bytes of a log from offset `since` on, starting at a line.
fn serial_log_tail(path: &Path, len: u64, since: u64) -> Option<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    let from = size.saturating_sub(len).max(since.min(size));
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    if from > since {
        let start = buf.iter().position(|&b| b == b'\n').map_or(0, |p| p + 1);
        buf.drain(..start);
    }
    Some(buf)
}

/// The real link: the socket the product's runtime gave QEMU, the machine's
/// liveness from the product's own QMP check.
struct SocketLink {
    /// Where QEMU listens, as the runtime told it to (`display-shm-socket`).
    socket: PathBuf,
    dir: PathBuf,
    shown: Arc<Shown>,
}

impl origami_display::Link for SocketLink {
    fn connect(&mut self) -> std::io::Result<origami_display::Conn> {
        let (conn, interrupt) = origami_display::connect_socket_blocking(&self.socket)?;
        *lock(&self.shown.interrupt) = Some(interrupt);
        // A drop that came before the interrupt was stored would wait forever.
        if self.shown.stop.load(Ordering::Acquire) {
            if let Some(interrupt) = lock(&self.shown.interrupt).as_ref() {
                interrupt();
            }
        }
        Ok(conn)
    }

    fn alive(&mut self) -> bool {
        qemu_control::running(&self.dir).is_ok_and(|r| r.is_some())
    }
}

/// The display thread: keep the connection, wake the UI when something moves,
/// and mark the machine gone when it ends.
fn reader_thread(m: &Arc<Shown>) {
    let (display, uplink) = match &m.backend {
        Backend::V3 { display, uplink } => (display, uplink),
        Backend::V4(viewer) => return reader_thread_v4(m, viewer),
    };
    let mut link = SocketLink {
        socket: m.socket.clone(),
        dir: m.dir.clone(),
        shown: m.clone(),
    };
    let wake = || {
        if display.visible() {
            (m.wake)(m.id);
        }
    };
    loop {
        let exit = origami_display::run(
            &mut link,
            display,
            uplink,
            &m.stop,
            origami_display::Timing::default(),
            &wake,
        );
        if exit == origami_display::Exit::Stopped {
            return;
        }
        if exit == origami_display::Exit::NeverCame {
            eprintln!(
                "origami: no shared-memory display from {} after 300 s",
                m.dir.display()
            );
        }
        if !origami_display::Link::alive(&mut link) {
            m.gone.store(true, Ordering::Release);
            // The UI shows the state even for a machine nobody is looking at.
            (m.wake)(m.id);
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The version 4 display thread: connect, serve sessions, and mark the
/// machine gone once QMP goes quiet or its runner has exited. The runner holds the listening
/// socket, so a connection waits for QEMU to accept it.
fn reader_thread_v4(m: &Arc<Shown>, viewer: &Arc<Viewer>) {
    let socket = m.socket.clone();
    let started = std::time::Instant::now();
    let (mut ever, mut misses) = (false, 0u32);
    let wake = || {
        if viewer.visible() {
            (m.wake)(m.id);
        }
    };
    while !m.stop.load(Ordering::Acquire) && !m.gone.load(Ordering::Acquire) {
        match origami_display::v4::sys::UnixStream::connect(&socket) {
            Ok(stream) => {
                misses = 0;
                ever = true;
                if let Ok(end) = stream.try_clone() {
                    let interrupt: origami_display::Interrupt =
                        Box::new(move || drop(end.shutdown(std::net::Shutdown::Both)));
                    *lock(&m.interrupt) = Some(interrupt);
                }
                // A drop that came before the interrupt was stored would wait forever.
                if m.stop.load(Ordering::Acquire) {
                    return;
                }
                let ran = viewer.run(stream, &wake);
                if let Some(why) = viewer.gpu_fault() {
                    stop_for_gpu_fault(m, &why);
                    return;
                }

                if let Err(e) = ran {
                    if m.stop.load(Ordering::Acquire) {
                        return;
                    }
                    eprintln!("origami: display: {e}");
                    // A producer that breaks the protocol will do it again; one
                    // that says it is quitting leads to the exit check below.
                    if terminal_display_failure(&e) {
                        return;
                    }
                    // A private QMP cannot say QEMU is quitting; the producer does.
                    if producer_quitting(&e) && has_private_qmp(&m.dir) {
                        m.gone.store(true, Ordering::Release);
                        (m.wake)(m.id);
                        return;
                    }
                }
                // The viewer ended its own session over a GPU path: no pause.
                if viewer.take_reconnect_now() {
                    continue;
                }
            }
            Err(e) => {
                misses += 1;
                viewer.connect_failed(e.to_string());
            }
        }
        if m.stop.load(Ordering::Acquire) || m.gone.load(Ordering::Acquire) {
            return;
        }
        // QMP gone quiet means QEMU is quitting, minutes before the runner ends
        // if a CHD disk folds. Asking takes the QMP port other clients want.
        if (misses == 0 || misses % 10 == 1) && qmp_quiet(&m.dir) {
            m.gone.store(true, Ordering::Release);
            (m.wake)(m.id);
            return;
        }
        // A runner that is gone has quit; the runner watcher takes two ticks to
        // see it, and QMP may be unreachable while it lives.
        if !runner_alive(&m.dir) {
            m.gone.store(true, Ordering::Release);
            (m.wake)(m.id);
            return;
        }
        if !ever && started.elapsed() > Duration::from_secs(300) {
            eprintln!(
                "origami: no shared-memory display from {} after 300 s",
                m.dir.display()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(if misses > 0 { 200 } else { 1000 }));
    }
}

/// The host GPU cannot show what QEMU's GPU drew. There is no copying path to
/// fall back on, so the machine stops and its exit says why.
fn stop_for_gpu_fault(m: &Arc<Shown>, why: &str) {
    let mut message = format!(
        "the host GPU cannot show the machine's picture ({why}); restart it with the host GPU off"
    );
    eprintln!("origami: display: {message}");
    // A clean quit gets a minute; after that, or if it cannot be asked, QEMU is killed.
    let stopped = qemu_control::stop_within(&m.dir, GPU_STOP_LIMIT)
        .map_err(|e| e.to_string())
        .or_else(|e| {
            eprintln!("origami: display: clean stop failed ({e}); killing QEMU");
            qemu_control::force_stop(&m.dir).map_err(|k| format!("{e}; then {k}"))
        });
    if let Err(e) = stopped {
        message = format!("{message}; QEMU could not be stopped: {e}");
        eprintln!("origami: display: {e}");
    }
    let _ = m.gpu_fault.set(message);
    m.gone.store(true, Ordering::Release);
    (m.wake)(m.id);
}

const GPU_STOP_LIMIT: Duration = Duration::from_secs(60);

/// QEMU no longer answers QMP. A private QMP socket takes one client and may
/// stay silent while QEMU lives; today only the Android build creates one.
fn qmp_quiet(dir: &Path) -> bool {
    if has_private_qmp(dir) {
        return false;
    }
    !qemu_control::running(dir).is_ok_and(|record| record.is_some())
}

fn has_private_qmp(dir: &Path) -> bool {
    machine_control::read(dir).is_ok_and(|record| record.qmp_socket.is_some())
}

fn terminal_display_failure(error: &SessionError) -> bool {
    matches!(
        error,
        SessionError::Unavailable(_) | SessionError::Protocol(_)
    ) || matches!(error, SessionError::Producer(_)) && !producer_quitting(error)
}

/// The producer sent its shutdown error: QEMU is quitting, not misbehaving.
fn producer_quitting(error: &SessionError) -> bool {
    matches!(error, SessionError::Producer(e) if e.code == origami_display::v4::wire::err::SHUTDOWN)
}

const NOTE_POLL: Duration = Duration::from_millis(50);

/// Mark the machine gone when its runner dies, however the display thread is
/// placed, and wake the UI then: only now has the runner left its exit note.
fn watch_runner(m: &Arc<Shown>, tick: Duration) {
    let mut missed = 0;
    while !m.stop.load(Ordering::Acquire) {
        // Once the display has seen QEMU go, poll for the note to wake the UI at once.
        if m.gone.load(Ordering::Acquire) {
            if m.ended().is_some() {
                (m.wake)(m.id);
                return;
            }
            std::thread::sleep(NOTE_POLL);
            continue;
        }
        for _ in 0..10 {
            if m.stop.load(Ordering::Acquire) || m.gone.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(tick / 10);
        }
        if m.stop.load(Ordering::Acquire) || m.gone.load(Ordering::Acquire) {
            continue;
        }
        missed = if runner_alive(&m.dir) { 0 } else { missed + 1 };
        if missed == 0 {
            m.poll_run_problem();
        }
        // Two misses in a row: a runner is never in between for a second.
        if missed == 2 {
            m.gone.store(true, Ordering::Release);
            (m.wake)(m.id);
            return;
        }
    }
}

const INPUT_BATCH_TIMEOUT: Duration = Duration::from_secs(2);

enum QueuedInput {
    Event(InputEvent),
    Batch(InputBatch),
}

struct InputBatch {
    events: Vec<InputEvent>,
    pending: Arc<AtomicBool>,
    acknowledge: SyncSender<Result<()>>,
    permit: InputBatchPermit,
}

struct InputBatchPermit(Arc<AtomicBool>);

impl InputBatchPermit {
    fn acquire(slot: &Arc<AtomicBool>) -> Option<Self> {
        if slot.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(Self(slot.clone()))
    }
}

impl Drop for InputBatchPermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn input_worker(
    mut sink: Box<dyn InputSink>,
    rx: Receiver<QueuedInput>,
    accepts_paced_input: impl Fn() -> bool,
) {
    let mut next = None;
    while let Some(input) = next.take().or_else(|| rx.recv().ok()) {
        match input {
            QueuedInput::Event(first) => {
                // Coalesce ordinary input without crossing a paced report.
                let mut events = vec![first];
                while let Ok(input) = rx.try_recv() {
                    match input {
                        QueuedInput::Event(event) => events.push(event),
                        batch => {
                            next = Some(batch);
                            break;
                        }
                    }
                }
                if let Err(error) = sink.send(&events) {
                    eprintln!("origami: input: {error}");
                }
            }
            QueuedInput::Batch(InputBatch {
                events,
                pending,
                acknowledge,
                permit,
            }) => {
                let result = if pending.swap(false, Ordering::AcqRel) && accepts_paced_input() {
                    sink.send(&events)
                } else {
                    Err("the guest input report was cancelled".into())
                };
                // Keep the one slot occupied even if its caller has timed out.
                drop(permit);
                let _ = acknowledge.send(result);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn shown(dir: &Path) -> Arc<Shown> {
        Arc::new(Shown {
            id: MachineId(1),
            dir: dir.to_path_buf(),
            socket: runtime::display_socket(dir),
            heads: vec![],
            backend: Backend::V4(Arc::new(Viewer::new())),
            wake: Arc::new(|_| {}),
            stop: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            ended: std::sync::OnceLock::new(),
            gpu_fault: std::sync::OnceLock::new(),
            paused: AtomicBool::new(false),
            runner_name: None,
            detect_disk_full: true,
            disk_write_failed: AtomicBool::new(false),
            resets: AtomicU32::new(0),
            input: Mutex::new(None),
            input_batch_pending: Arc::new(AtomicBool::new(false)),
            interrupt: Mutex::new(None),
        })
    }

    #[test]
    fn queued_typing_keeps_its_report_boundary_and_skips_cancelled_input() {
        struct Reports(Arc<Mutex<Vec<Vec<InputEvent>>>>);

        impl InputSink for Reports {
            fn send(&mut self, events: &[InputEvent]) -> Result<()> {
                lock(&self.0).push(events.to_vec());
                Ok(())
            }
        }

        use origami_engine::Key;
        let ordinary = InputEvent::Key {
            key: Key::A,
            down: true,
        };
        let following = InputEvent::Key {
            key: Key::A,
            down: false,
        };
        let report = vec![
            InputEvent::Key {
                key: Key::B,
                down: true,
            },
            InputEvent::Key {
                key: Key::B,
                down: false,
            },
        ];
        for (pending, live) in [(true, true), (false, true), (true, false)] {
            let (tx, rx) = mpsc::channel();
            let (acknowledge, receipt) = mpsc::sync_channel(1);
            let slot = Arc::new(AtomicBool::new(false));
            let permit = InputBatchPermit::acquire(&slot).unwrap();
            assert!(InputBatchPermit::acquire(&slot).is_none());

            assert!(tx.send(QueuedInput::Event(ordinary)).is_ok());
            let batch = InputBatch {
                events: report.clone(),
                pending: Arc::new(AtomicBool::new(pending)),
                acknowledge,
                permit,
            };
            assert!(tx.send(QueuedInput::Batch(batch)).is_ok());
            assert!(tx.send(QueuedInput::Event(following)).is_ok());
            drop(tx);

            let reports = Arc::new(Mutex::new(Vec::new()));
            input_worker(Box::new(Reports(reports.clone())), rx, || live);

            let mut expected = vec![vec![ordinary]];
            if pending && live {
                expected.push(report.clone());
            }
            expected.push(vec![following]);
            assert_eq!(*lock(&reports), expected);
            assert_eq!(receipt.try_recv().unwrap().is_ok(), pending && live);
            assert!(InputBatchPermit::acquire(&slot).is_some());
        }
    }

    #[test]
    fn android_drain_is_forwarded_to_the_v4_viewer() {
        let dir = tempfile::tempdir().unwrap();
        let frame_source = shown(dir.path());
        assert!(frame_source.begin_android_display_drain().is_ok());
        assert_ne!(
            frame_source
                .finish_android_display_drain(Duration::ZERO)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::Unsupported,
        );
    }

    #[test]
    fn runner_write_failure_stays_with_its_machine_until_status_clears() {
        use origami_engine::RunProblem;
        use std::io::{BufRead, BufReader};

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let record = machine_control::Record {
            pid: std::process::id(),
            control_port: listener.local_addr().unwrap().port(),
            name: "this-run".into(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        let mut failed = shown(dir.path());
        Arc::get_mut(&mut failed).unwrap().runner_name = Some(record.name.clone());
        let mut other = shown(dir.path());
        Arc::get_mut(&mut other).unwrap().runner_name = Some("previous-run".into());

        let uncertain = [
            None,
            Some(serde_json::json!({"pid": record.pid, "state": "paused", "problem": null})),
            Some(serde_json::json!({"pid": record.pid, "state": "prelaunch", "problem": null})),
            Some(serde_json::json!({"pid": record.pid, "state": "running"})),
            Some(serde_json::json!({"pid": record.pid, "state": "running", "problem": "invalid"})),
        ];
        let uncertain_count = uncertain.len();
        let fixture = std::thread::spawn(move || {
            let failed = Some(serde_json::json!({
                "pid": record.pid, "state": "paused", "problem": "disk-write-no-space"
            }));
            let recovered = Some(serde_json::json!({
                "pid": record.pid, "state": "running", "problem": null
            }));
            for data in std::iter::once(failed)
                .chain(uncertain)
                .chain(std::iter::once(recovered))
            {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = String::new();
                BufReader::new(&stream).read_line(&mut request).unwrap();
                let request: serde_json::Value = serde_json::from_str(&request).unwrap();
                assert_eq!(request["cmd"], "status");
                if let Some(data) = data {
                    writeln!(stream, r#"{{"ok":true,"data":{data}}}"#).unwrap();
                }
            }
        });
        let session = RunnerSession {
            shown: failed,
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        other.refresh_run_problem();
        assert!(!other.disk_write_failed.load(Ordering::Acquire));
        session.shown.refresh_run_problem();
        assert_eq!(session.status().state, RunState::Paused);
        assert_eq!(session.run_problem(), Some(RunProblem::DiskWriteNoSpace));
        for _ in 0..uncertain_count {
            session.shown.refresh_run_problem();
            assert_eq!(session.status().state, RunState::Paused);
            assert_eq!(session.run_problem(), Some(RunProblem::DiskWriteNoSpace));
        }
        session.shown.refresh_run_problem();
        assert_eq!(session.status().state, RunState::Running);
        assert_eq!(session.run_problem(), None);
        fixture.join().unwrap();
    }

    #[test]
    fn a_machine_has_not_ended_until_its_runner_says_how() {
        let attach = |dir: &Path| RunnerSession {
            shown: shown(dir),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        let exited = |code| RunState::Exited {
            code,
            signal: None,
            last_error: None,
        };
        // QEMU has stopped answering, as while it folds a CHD disk after a
        // guest's power-off, but the runner holds the lock and has no note yet.
        let dir = tempfile::tempdir().unwrap();
        let runner = machine_control::lock_for_edit(dir.path(), "run").unwrap();
        let session = attach(dir.path());
        session.shown.gone.store(true, Ordering::Release);
        assert_eq!(session.status().state, RunState::Running);
        let note = machine_control::Exit {
            code: Some(0),
            ..Default::default()
        };
        machine_control::write_exit(dir.path(), &note).unwrap();
        drop(runner);
        assert_eq!(session.status().state, exited(Some(0)));
        // Once read it stays, whatever happens to the file.
        machine_control::clear_exit(dir.path());
        assert_eq!(session.status().state, exited(Some(0)));

        // A runner that let go of the machine without a note never wrote one.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let session = attach(dir.path());
        session.shown.gone.store(true, Ordering::Release);
        assert_eq!(session.status().state, exited(None));
    }

    #[test]
    fn a_session_says_how_its_runner_started_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        assert_eq!(session.run_info(), Default::default());
        // A record an older origami wrote has none of it either.
        let record = machine_control::Record {
            pid: std::process::id(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        assert_eq!(session.run_info(), Default::default());
        let record = machine_control::Record {
            started: 1_800_000_000,
            engine_version: Some("(sgi-origami 11.1.90-6)".into()),
            command_line: vec!["qemu".into(), "-S".into()],
            ..record
        };
        machine_control::write(dir.path(), &record).unwrap();
        let info = session.run_info();
        assert_eq!(info.version.as_deref(), Some("(sgi-origami 11.1.90-6)"));
        assert_eq!(
            info.started,
            Some(std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000))
        );
        assert_eq!(info.command_line, ["qemu", "-S"]);
    }

    #[test]
    fn a_session_measures_the_process_its_record_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        assert!(session.process_times().is_err(), "no record, no process");
        let mut record = machine_control::Record {
            pid: u32::MAX - 1,
            qemu_pid: std::process::id(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        assert!(session.process_times().unwrap().is_some());
        // An engine inside the runner is the runner's own process.
        record.qemu_pid = 0;
        record.pid = std::process::id();
        machine_control::write(dir.path(), &record).unwrap();
        assert!(session.process_times().unwrap().is_some());
    }

    #[test]
    fn a_gpu_fault_is_the_reason_the_machine_exited() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        // No runner holds the machine: the stop has nothing to wait for.
        stop_for_gpu_fault(&session.shown, "another adapter");
        match session.status().state {
            RunState::Exited {
                last_error: Some(why),
                ..
            } => {
                assert!(
                    why.contains("another adapter") && why.contains("host GPU off"),
                    "{why}"
                )
            }
            other => panic!("expected an exit with a reason, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_viewer_fault_stops_the_machine_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let socket = runtime::display_socket(dir.path());
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let m = shown(dir.path());
        let Backend::V4(viewer) = &m.backend else {
            unreachable!()
        };
        viewer.gpu_failed("device lost");
        // A producer that takes the connection and hangs up: the session ends
        // at once, and the thread must see the fault and stop the machine.
        let accepting = std::thread::spawn(move || drop(listener.accept()));
        let thread = {
            let (m, viewer) = (m.clone(), viewer.clone());
            std::thread::spawn(move || reader_thread_v4(&m, &viewer))
        };
        let t = std::time::Instant::now();
        while !m.gone.load(Ordering::Acquire) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "the machine was not stopped"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        thread.join().unwrap();
        accepting.join().unwrap();
        // No runner or record exists here, so the stop itself failed, and that shows.
        let why = m.gpu_fault.get().expect("the fault is the exit reason");
        assert!(
            why.contains("device lost") && why.contains("could not be stopped"),
            "{why}"
        );
    }

    #[test]
    fn android_admission_contract_rejects_machine_file_changes_after_planning() {
        let catalogue = crate::test_machines();
        let text = include_str!("../../../tests/fixtures/machines/format5-octane2-everything.toml");
        let file = origami_machine::MachineFile::parse(text).unwrap();
        let model = origami_machine::model::Machine::from_file(&catalogue, &file).unwrap();
        let contract = AndroidLaunchContract::from_model(&model);

        assert!(verify_android_launch_contract(&contract, &catalogue, &file).is_ok());
        let mut changed_memory = file.clone();
        changed_memory.machine.memory_per_node = "1024MiB".into();
        assert!(verify_android_launch_contract(&contract, &catalogue, &changed_memory).is_err());
        let mut changed_product = file.clone();
        changed_product.machine.model = "o2".into();
        assert!(verify_android_launch_contract(&contract, &catalogue, &changed_product).is_err());
        let mut changed_engine = file.clone();
        changed_engine.engine.id = "iris".into();
        assert!(verify_android_launch_contract(&contract, &catalogue, &changed_engine).is_err());
        let mut changed_nodes = file.clone();
        changed_nodes.machine.nodes = 2;
        assert!(verify_android_launch_contract(&contract, &catalogue, &changed_nodes).is_err());
    }

    #[test]
    fn the_android_engine_has_the_android_options_and_checks_admission() {
        let engine = RunnerEngine::for_android(
            Runtime::with_paths("/q", "/q", None),
            "x".into(),
            "/s".into(),
        );
        assert_eq!(engine.options, RunnerOptions::android("/s"));
        assert!(engine.check_admission);
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_carries_the_memory_contract_only_when_the_engine_checks_it() {
        let root = tempfile::tempdir().unwrap();
        let runtime = crate::test_support::fake_runtime(root.path());
        let text = include_str!("../../../tests/fixtures/machines/format5-octane2-everything.toml");
        let file = origami_machine::MachineFile::parse(text).unwrap();
        let model =
            origami_machine::model::Machine::from_file(&crate::test_machines(), &file).unwrap();
        let wiring = Wiring {
            display: origami_engine::DisplayRequest::None,
            console_port: 0,
            control_port: 0,
            name: "m".into(),
            paused: false,
            shares: None,
            once: vec![],
        };
        let dir = MachineDir::new(root.path());
        let engine = RunnerEngine::new(Runtime::with_paths(&runtime, &runtime, None), "x".into());
        let plain = engine.plan(&model, &dir, &wiring).unwrap();
        assert!(plain.payload()["android_admission"].is_null());
        let checked = engine
            .checking_admission()
            .plan(&model, &dir, &wiring)
            .unwrap();
        assert!(!checked.payload()["android_admission"].is_null());
    }

    #[test]
    fn a_runner_is_asked_about_a_full_disk_only_when_detection_is_on() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let record = machine_control::Record {
            pid: std::process::id(),
            control_port: listener.local_addr().unwrap().port(),
            name: "this-run".into(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        let mut off = shown(dir.path());
        Arc::get_mut(&mut off).unwrap().runner_name = Some(record.name.clone());
        Arc::get_mut(&mut off).unwrap().detect_disk_full = false;
        off.poll_run_problem();
        assert!(
            listener.accept().is_err(),
            "a runner was asked with detection off"
        );
        let mut on = shown(dir.path());
        Arc::get_mut(&mut on).unwrap().runner_name = Some(record.name.clone());
        listener.set_nonblocking(false).unwrap();
        let asked = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
        });
        on.poll_run_problem();
        asked.join().unwrap();
    }

    #[test]
    fn a_producer_that_says_it_is_quitting_is_not_a_protocol_break() {
        use origami_display::v4::wire::{err, ErrorMsg};
        let said = |code| {
            SessionError::Producer(ErrorMsg {
                code,
                major_min: 0,
                major_max: 0,
                reserved: 0,
                text: String::new(),
            })
        };
        assert!(producer_quitting(&said(err::SHUTDOWN)));
        assert!(!producer_quitting(&said(err::INTERNAL)));
        assert!(!producer_quitting(&SessionError::Closed));
    }

    #[test]
    fn launch_cleanup_targets_only_the_runner_it_started() {
        let old = machine_control::Record {
            pid: 1,
            name: "old".into(),
            ..Default::default()
        };
        let new = machine_control::Record {
            pid: 2,
            name: "new".into(),
            ..Default::default()
        };
        assert!(owns_runner(&old, 1));
        assert!(!owns_runner(&new, 1));
    }

    #[test]
    fn unavailable_display_is_terminal_without_stopping_the_machine() {
        assert!(terminal_display_failure(&SessionError::Unavailable(
            "copy disabled".into()
        )));
        assert!(!terminal_display_failure(&SessionError::Closed));
    }

    #[cfg(unix)]
    #[test]
    fn the_display_retries_when_qmp_is_unavailable_and_the_runner_is_alive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let runner = machine_control::lock_for_edit(path, "run").unwrap();
        let record = machine_control::Record {
            pid: std::process::id(),
            qmp_socket: Some(path.join("unavailable-qmp")),
            ..Default::default()
        };
        machine_control::write(path, &record).unwrap();
        let m = shown(path);
        let reader = {
            let m = m.clone();
            std::thread::spawn(move || reader_thread(&m))
        };

        let deadline = Instant::now() + Duration::from_secs(3);
        while m.link_facts().connect_failures < 2
            && !m.gone.load(Ordering::Acquire)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        m.stop.store(true, Ordering::Release);
        reader.join().unwrap();

        assert!(!m.gone.load(Ordering::Acquire));
        assert!(m.link_facts().connect_failures >= 2);
        drop(runner);
    }

    /// The display link drops while the runner, which holds the machine lock,
    /// is still alive; QMP's TCP port has nobody on it, as when QEMU has quit
    /// and is folding a CHD disk. Whether the session reads as gone after
    /// `wait` is what differs between a public and a private QMP. `quitting`
    /// has the producer say so before it hangs up.
    #[cfg(unix)]
    fn session_after_the_display_link_drops(
        private_qmp: bool,
        quitting: bool,
        wait: Duration,
    ) -> (RunnerSession, machine_control::EditLock) {
        let dir = tempfile::tempdir().unwrap().keep();
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let runner = machine_control::lock_for_edit(&dir, "run").unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let record = machine_control::Record {
            pid: std::process::id(),
            qmp_port: port,
            qmp_socket: private_qmp.then(|| dir.join("unavailable-qmp")),
            ..Default::default()
        };
        machine_control::write(&dir, &record).unwrap();
        let listener =
            std::os::unix::net::UnixListener::bind(runtime::display_socket(&dir)).unwrap();
        let session = RunnerSession {
            shown: shown(&dir),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_secs(5),
        };
        let reader = {
            let m = session.shown.clone();
            std::thread::spawn(move || reader_thread(&m))
        };
        let (mut producer, _) = listener.accept().unwrap();
        if quitting {
            use std::io::{Read, Write};
            // Take the viewer's hello first, as a real producer does: a close
            // before it lands turns the viewer's write into EPIPE, not the error.
            let mut head = [0u8; 8];
            producer.read_exact(&mut head).unwrap();
            let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
            producer
                .read_exact(&mut vec![0u8; len - head.len()])
                .unwrap();
            let said = origami_display::v4::wire::ErrorMsg::new(
                origami_display::v4::wire::err::SHUTDOWN,
                "quitting",
            );
            producer.write_all(&said.encode()).unwrap();
            producer.shutdown(std::net::Shutdown::Write).unwrap();
        }
        drop(producer);
        let deadline = Instant::now() + wait;
        while !session.shown.gone.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        session.shown.stop.store(true, Ordering::Release);
        // A reader that reconnected waits on the listener's backlog.
        if let Some(interrupt) = lock(&session.shown.interrupt).as_ref() {
            interrupt();
        }
        reader.join().unwrap();
        (session, runner)
    }

    #[cfg(unix)]
    #[test]
    fn a_machine_whose_qemu_has_quit_is_gone_while_its_runner_folds() {
        let (session, _runner) =
            session_after_the_display_link_drops(false, false, Duration::from_secs(5));
        assert!(session.shown.gone.load(Ordering::Acquire));
        assert!(!session.shown.accepts_paced_input());
        let started = Instant::now();
        let error = session.qmp().err().expect("QMP of a gone machine");
        assert!(machine_is_gone(&*error), "{error}");
        assert!(started.elapsed() < Duration::from_secs(1));
        // The runner's note, not the link, says how it ended.
        assert_eq!(session.status().state, RunState::Running);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_qmp_that_does_not_answer_does_not_make_a_machine_gone() {
        let (session, _runner) =
            session_after_the_display_link_drops(true, false, Duration::from_millis(800));
        assert!(!session.shown.gone.load(Ordering::Acquire));
    }

    #[cfg(unix)]
    #[test]
    fn a_private_qmp_machine_whose_producer_says_it_is_quitting_is_gone() {
        let (session, _runner) =
            session_after_the_display_link_drops(true, true, Duration::from_secs(5));
        assert!(session.shown.gone.load(Ordering::Acquire));
        assert!(!session.shown.accepts_paced_input());
        let started = Instant::now();
        let error = session.qmp().err().expect("QMP of a gone machine");
        assert!(machine_is_gone(&*error), "{error}");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_runner_that_died_marks_the_machine_gone_and_a_live_one_does_not() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let record = machine_control::Record {
            pid: std::process::id(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        assert!(runner_alive(dir.path()));
        let m = shown(dir.path());
        let watch = {
            let m = m.clone();
            std::thread::spawn(move || watch_runner(&m, Duration::from_millis(50)))
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!m.gone.load(Ordering::Acquire));
        // The runner removes its record when it ends.
        std::fs::remove_file(machine_control::path(dir.path())).unwrap();
        watch.join().unwrap();
        assert!(m.gone.load(Ordering::Acquire));
    }

    #[cfg(windows)]
    #[test]
    fn a_runner_that_crashed_leaving_its_record_reads_as_gone() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit"])
            .spawn()
            .unwrap();
        let record = machine_control::Record {
            pid: child.id(),
            ..Default::default()
        };
        child.wait().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        machine_control::write(dir.path(), &record).unwrap();
        assert!(!runner_alive(dir.path()));
    }

    #[test]
    fn stopping_a_machine_that_already_ended_is_done_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        for how in [Stop::Clean { timeout: None }, Stop::Force] {
            session.stop(how).unwrap();
        }
        assert!(session.shown.gone.load(Ordering::Acquire));
    }

    #[test]
    fn the_console_reads_the_serial_log_before_the_socket() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.write_all(b"live").unwrap();
        let console = Box::new(PrimedConsole::new(b"login: ".to_vec(), stream, true));
        let (mut reader, mut writer) = console.split().unwrap();
        let mut got = [0u8; 11];
        reader.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"login: live");
        writer.write_all(b"root").unwrap();
        let mut sent = [0u8; 4];
        peer.read_exact(&mut sent).unwrap();
        assert_eq!(&sent, b"root");
    }

    #[test]
    fn the_viewer_follows_the_run_record_and_an_unreadable_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        assert!(runs_protocol_4(dir.path()).is_err());
        let write = |text: &str| std::fs::write(machine_control::path(dir.path()), text).unwrap();
        let base = r#""pid": 1, "qmp_port": 2, "console_port": 3, "name": "m""#;
        // A record an older origami wrote has no protocol: version 3.
        write(&format!("{{{base}}}"));
        assert!(!runs_protocol_4(dir.path()).unwrap());
        write(&format!("{{{base}, \"display_protocol\": 3}}"));
        assert!(!runs_protocol_4(dir.path()).unwrap());
        write(&format!("{{{base}, \"display_protocol\": 4}}"));
        assert!(runs_protocol_4(dir.path()).unwrap());
        write("not json");
        assert!(runs_protocol_4(dir.path()).is_err());
    }

    #[test]
    fn audio_mute_waits_for_a_slow_runner_reply() {
        use origami_protocol::{Conn, Handler, Outcome, Reply, Request, Server};

        struct AudioRunner;
        impl Handler for AudioRunner {
            fn engine(&self) -> String {
                "qemu".into()
            }

            fn handle(&self, _: &Conn, request: Request) -> Outcome {
                assert_eq!(request, Request::SetAudioMuted { muted: false });
                std::thread::sleep(Duration::from_secs(3));
                Outcome::Reply(Reply::ok())
            }
        }

        let server = Server::bind("127.0.0.1:0", Arc::new(AudioRunner)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let record = machine_control::Record {
            control_port: server.local_addr().port(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: qemu_control::COMMAND_TIMEOUT,
        };
        session.request_host_audio_mute(false).unwrap();
    }

    #[test]
    fn a_pause_whose_reply_is_lost_still_shows_as_paused() {
        use std::io::{BufRead, BufReader, Write};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let paused = Arc::new(AtomicBool::new(false));
        let server = paused.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut out = stream.unwrap();
                // writeln! sends the reply and its newline separately.
                out.set_nodelay(true).unwrap();
                let mut lines = BufReader::new(out.try_clone().unwrap()).lines();
                let version = r#"{"qemu":{"major":9,"minor":0,"micro":0},"package":""}"#;
                writeln!(
                    out,
                    r#"{{"QMP":{{"version":{version},"capabilities":[]}}}}"#
                )
                .unwrap();
                while let Some(Ok(line)) = lines.next() {
                    let reply = if line.contains("query-name") {
                        r#"{"return":{"name":"m"}}"#.to_string()
                    } else if line.contains("query-status") {
                        let (status, running) = match server.load(Ordering::SeqCst) {
                            true => ("paused", false),
                            false => ("running", true),
                        };
                        format!(
                            r#"{{"return":{{"status":"{status}","running":{running},"singlestep":false}}}}"#
                        )
                    } else if line.contains("\"stop\"") {
                        // QEMU stops, but the reply is late; it serves one client at a time.
                        server.store(true, Ordering::SeqCst);
                        continue;
                    } else {
                        "{\"return\":{}}".to_string()
                    };
                    writeln!(out, "{reply}").unwrap();
                }
            }
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let record = machine_control::Record {
            qmp_port: port,
            name: "m".into(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        session.control(Control::Pause).unwrap();
        assert_eq!(session.status().state, RunState::Paused);
    }

    #[test]
    fn a_cd_is_changed_by_the_device_its_position_in_the_file_names() {
        use std::io::{BufRead, BufReader, Write};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, commands) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut out = stream.unwrap();
                // writeln! sends the reply and its newline separately.
                out.set_nodelay(true).unwrap();
                let mut lines = BufReader::new(out.try_clone().unwrap()).lines();
                let version = r#"{"qemu":{"major":9,"minor":0,"micro":0},"package":""}"#;
                writeln!(
                    out,
                    r#"{{"QMP":{{"version":{version},"capabilities":[]}}}}"#
                )
                .unwrap();
                while let Some(Ok(line)) = lines.next() {
                    let reply = if line.contains("query-name") {
                        r#"{"return":{"name":"m"}}"#
                    } else {
                        if line.contains("change-medium") || line.contains("eject") {
                            seen.send(line).unwrap();
                        }
                        r#"{"return":{}}"#
                    };
                    writeln!(out, "{reply}").unwrap();
                }
            }
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let file = "format = 5\n[machine]\nmodel = \"octane2\"\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"256MiB\"\n[engine]\nid = \"qemu\"\n";
        let drive = |name: &str, kind: &str, target: u32| {
            format!("[[drive]]\nname = \"{name}\"\ntype = \"{kind}\"\nbus = 0\ntarget = {target}\nimage = \"x\"\n")
        };
        let text = [
            file.into(),
            drive("system", "disk", 1),
            drive("cdrom4", "cdrom", 4),
        ]
        .concat();
        std::fs::write(dir.path().join("machine.toml"), text).unwrap();
        let record = machine_control::Record {
            qmp_port: port,
            name: "m".into(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        session.media("cdrom4", Some(Path::new("/a.iso"))).unwrap();
        // The disk is drive0, so the CD is drive1.
        let sent = commands.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            sent.contains("blockdev-change-medium")
                && sent.contains("drive1")
                && sent.contains("/a.iso"),
            "{sent}"
        );
        assert!(session.media("system", None).is_err());
    }

    #[test]
    fn a_pause_that_cannot_reach_qmp_fails_at_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        // Nothing listens on the port the listener just released.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let record = machine_control::Record {
            qmp_port: port,
            name: "m".into(),
            ..Default::default()
        };
        machine_control::write(dir.path(), &record).unwrap();
        let session = RunnerSession {
            shown: shown(dir.path()),
            cpus: Default::default(),
            threads: Mutex::new(vec![]),
            qmp_timeout: Duration::from_millis(300),
        };
        let started = Instant::now();
        assert!(session.control(Control::Pause).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_log_tail_starts_at_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("serial.log");
        std::fs::write(&log, "one\ntwo\nthree\n").unwrap();
        assert_eq!(serial_log_tail(&log, 8, 0).unwrap(), b"three\n");
        assert_eq!(serial_log_tail(&log, 100, 0).unwrap(), b"one\ntwo\nthree\n");
    }

    #[test]
    fn the_log_tail_leaves_out_earlier_runs() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("serial.log");
        std::fs::write(&log, "old login\nnew one\nnew two\n").unwrap();
        // The run began after "old login\n" (10 bytes), and it fits the cap.
        assert_eq!(
            serial_log_tail(&log, 100, 10).unwrap(),
            b"new one\nnew two\n"
        );
        // Nothing yet from this run, and a log shorter than the offset.
        assert_eq!(serial_log_tail(&log, 100, 27).unwrap(), b"");
        assert_eq!(serial_log_tail(&log, 100, 999).unwrap(), b"");
    }

    /// A console over a loopback socket whose peer is returned.
    fn console(prime: &[u8], replay: bool) -> (Box<dyn Read + Send>, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        let console = Box::new(PrimedConsole::new(prime.to_vec(), stream, replay));
        assert_eq!(console.history_len(), prime.len() as u64);
        (console.split().unwrap().0, peer)
    }

    fn read_n(r: &mut dyn Read, n: usize) -> Vec<u8> {
        let mut got = vec![0u8; n];
        r.read_exact(&mut got).unwrap();
        got
    }

    #[test]
    fn a_first_clients_replay_of_the_prime_is_dropped() {
        let prime = b"boot\r\nlogin: \x1b[c";
        let (mut r, mut peer) = console(prime, true);
        peer.write_all(&prime[..6]).unwrap();
        peer.write_all(&prime[6..]).unwrap();
        peer.write_all(b"live").unwrap();
        assert_eq!(
            read_n(&mut *r, prime.len() + 4),
            [&prime[..], b"live"].concat()
        );
    }

    #[test]
    fn output_that_is_not_the_replay_is_kept() {
        let (mut r, mut peer) = console(b"login: ", true);
        peer.write_all(b"xyz").unwrap();
        assert_eq!(read_n(&mut *r, 7 + 3), b"login: xyz");
    }

    #[test]
    fn a_partial_match_then_a_mismatch_comes_back_intact() {
        let (mut r, mut peer) = console(b"login: ", true);
        peer.write_all(b"logout").unwrap();
        assert_eq!(read_n(&mut *r, 7 + 6), b"login: logout");
    }

    #[test]
    fn the_stream_ending_mid_match_keeps_what_matched() {
        let (mut r, peer) = console(b"login: ", true);
        let mut peer = peer;
        peer.write_all(b"log").unwrap();
        drop(peer);
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"login: log");
    }

    #[test]
    fn a_partial_match_is_released_after_a_short_wait() {
        let (mut r, mut peer) = console(b"login: ", true);
        peer.write_all(b"l").unwrap();
        // The lone byte is live output that happens to start like the prime.
        let t = std::time::Instant::now();
        assert_eq!(read_n(&mut *r, 7 + 1), b"login: l");
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_later_client_holds_nothing_back() {
        let (mut r, mut peer) = console(b"login: ", false);
        peer.write_all(b"login: ").unwrap();
        // No replay is expected, so even output equal to the prime is live.
        assert_eq!(read_n(&mut *r, 14), b"login: login: ");
    }
}
