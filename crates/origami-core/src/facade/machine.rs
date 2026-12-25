//! One machine of the library: its state, display, input and console, and
//! the long calls that start and stop it.
//!
//! Every method may be called from any thread. Fast calls (`view`, `heads`,
//! `take_frame`, `send_*`, `console_*`) are safe on a UI thread; `start` and
//! `stop` return an [`Operation`].

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) mod archive;

pub(super) mod media;

mod repair;

#[cfg(test)]
mod media_tests;

#[cfg(test)]
mod android_memory_tests;

#[cfg(test)]
mod repair_tests;

use super::android_machines;
use super::android_machines::AndroidHostMemory;
use super::console::Console;
use super::cpu::{self, CpuLoadReport, CpuMonitor};
use super::error::{CoreError, CoreResult, ErrorKind};
use super::event::{EventKind, Slot};
use super::install::GuideSeen;
use super::operation::{self, Control as OpControl, Operation};
use super::osview::Osview;
use super::settings::{self, EngineRow, MachineSettings, Named};
use super::{
    not_enough_memory, AndroidError, CpuUse, DiagnosticsGroup, MachineFacts, Redactor, UiString,
};
use crate::Change;
use origami_engine::{
    ConsoleIo, Control, CursorInfo, DisplayEndpoint, DisplayRequest, Engine, Frame, FrameSource,
    FrameStats, InputEvent, Key, LaunchPlan, PointerButton, RunProblem, RunState, Session,
    StartMute, Stop, Wiring,
};
use origami_machine::describe::{Problem, Problems};
use origami_machine::dir::MachineDir;
use origami_machine::model;
use origami_machine::vocabulary::{self, Shipped};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

/// Called from an engine thread when a head has a new picture. It must be
/// cheap and must not block.
pub type FrameHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineState {
    NotRunning,
    Starting,
    Running,
    Paused,
    Stopping,
    /// The engine's program is gone; the view says how.
    Exited,
    /// Another process runs it, such as a runner left by an earlier session.
    /// Only the library listing says so; `start` attaches to it.
    LeftRunning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopKind {
    /// Ask the guest to quit and wait, up to the core's `stop_patience`; then
    /// the operation fails and the machine is left running.
    Clean,
    /// End the machine at once.
    Force,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadView {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleView {
    pub connected: bool,
    /// Why the console is not connected, when it is not.
    pub down_reason: Option<String>,
    /// Bytes the guest has printed since the machine started.
    pub total: u64,
}

/// One way to connect this machine, as the host offers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineNetworkChoice {
    pub choice: super::NetworkChoice,
    pub selected: bool,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartProblemKind {
    /// The machine is up, starting or stopping.
    Running,
    /// A long call is running on the machine.
    OperationInFlight,
    /// The host's memory budget does not fit it.
    Memory,
    /// Its network mode is not one this host starts.
    NetworkMode,
}

/// Why a machine cannot be started now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartProblem {
    pub kind: StartProblemKind,
    pub message: String,
}

/// Why the CD drive cannot be changed now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CdProblemKind {
    /// A long call, or an earlier CD change, is still running.
    Busy,
    /// Only a stopped machine can take this change.
    PowerOff,
    /// The machine has no CD drive and room for none.
    NoDrive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdProblem {
    pub kind: CdProblemKind,
    pub message: String,
}

/// What a shell may do with a machine's CD drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdChange {
    /// The CD drive's name, when the machine has one.
    pub drive: Option<String>,
    /// Where a CD drive could be added, when it has none.
    pub target: Option<crate::ScsiAddress>,
    /// A CD can be inserted or swapped.
    pub can_insert: bool,
    pub can_eject: bool,
    pub problem: Option<CdProblem>,
}

/// The reasons that only repeat the state pill; see [`MachineView::note`].
const STARTING: &str = "The machine is starting.";
const STOPPING: &str = "The machine is stopping.";
const NOT_RUNNING: &str = "The machine is not running.";
const RUNNING: &str = "The machine is running.";
const WAIT_FOR_THE_MACHINE: &str = "Wait for the machine to finish what it is doing.";
const PAUSED: &str = "The machine is paused.";
const SHUT_DOWN: &str = "The machine has shut down.";
const STOPPED: &str = "The machine was stopped.";
const ENDED: &str = "The machine was ended.";
const PLAIN: [&str; 8] = [
    STARTING,
    STOPPING,
    NOT_RUNNING,
    RUNNING,
    PAUSED,
    SHUT_DOWN,
    STOPPED,
    ENDED,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineView {
    pub key: String,
    pub name: String,
    pub product: String,
    pub engine: String,
    /// Whether the machine has a graphics head by its configuration, so a
    /// serial-only machine is told from a display that is not up yet.
    pub has_display: bool,
    pub state: MachineState,
    /// Whether the Core's startup deadline elapsed while the selected screen stayed blank.
    pub no_picture: bool,
    pub exit_code: Option<i32>,
    /// Why the engine's program ended, once it has.
    pub exit_reason: Option<ExitReason>,
    /// What it said or how it ended, such as `signal 9` or its last error.
    pub exit_detail: Option<String>,
    pub last_error: Option<String>,
    pub problem: Option<RunProblem>,
    /// Why the last start failed, or why the machine could not move, for its card.
    pub start_error: Option<CoreError>,
    /// One sentence for a status line.
    pub reason: String,
    pub heads: Vec<HeadView>,
    pub console: ConsoleView,
    /// Whether host audio is muted for this run; false once the machine stops.
    pub host_audio_muted: bool,
    /// The long call in flight on this machine.
    pub operation: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleChunk {
    pub bytes: Vec<u8>,
    /// Pass as `from` to continue.
    pub next: u64,
    /// Bytes between `from` and the oldest kept that were lost.
    pub dropped: u64,
    /// Changes when the machine restarts and the offsets begin again.
    pub generation: u64,
    /// Offset where output printed after the console connected begins;
    /// bytes below it are history (a replay), which must not be answered.
    pub live_from: u64,
}

impl MachineView {
    /// The reason, when it says more than the state pill already does.
    pub fn note(&self) -> Option<&str> {
        Some(self.reason.as_str()).filter(|r| !PLAIN.contains(r))
    }
}

/// A previous private run that ended without an exit record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interruption {
    pub count: u64,
    pub detail: String,
}

/// Why the engine's program ended; `MachineView::exit_detail` says more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// The guest shut itself down: a clean stop, not an unexpected one.
    GuestPoweredOff,
    /// This core asked: Power Off, Force Quit or the power button.
    HostStopped,
    /// A signal or a non-zero exit status, nobody having asked.
    Crashed,
    /// The engine or its runner left no word of how the machine ended.
    RunnerError,
}

/// Why a program that exited did, and what it said or how it ended.
pub(crate) fn classify_exit(
    code: Option<i32>,
    signal: Option<i32>,
    last_error: Option<String>,
    requested: Option<StopKind>,
) -> (ExitReason, Option<String>) {
    let how = match (code, signal) {
        (Some(0), _) => None,
        (Some(code), _) => Some(format!("exit status {code}")),
        (None, Some(signal)) => Some(format!("signal {signal}")),
        (None, None) => None,
    };
    let reason = match (code, signal) {
        // A forced stop kills QEMU: a signal on Unix, exit status 1 on Windows.
        (Some(_), _) | (None, Some(_)) if requested == Some(StopKind::Force) => {
            ExitReason::HostStopped
        }
        (Some(0), _) if requested.is_some() => ExitReason::HostStopped,
        (Some(0), _) => ExitReason::GuestPoweredOff,
        (None, None) => ExitReason::RunnerError,
        _ => ExitReason::Crashed,
    };
    (reason, last_error.or(how))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Starting,
    Stopping,
    /// An edit is writing the file and reloading the model; a start waits.
    Editing,
}

/// How long after the power button a guest's own shutdown still counts as
/// the answer to it.
const POWER_BUTTON_PATIENCE: Duration = Duration::from_secs(300);

/// Which output the PROM's console uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootConsole {
    Serial,
    Screen,
}

/// Puts the phase back to `Idle` when an edit ends, however it ends.
struct Editing<'a>(&'a Mutex<Run>);

impl Drop for Editing<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).phase = Phase::Idle;
    }
}

pub(crate) struct Run {
    pub(crate) phase: Phase,
    pub(crate) start_requested_at: Option<Instant>,
    pub(crate) session: Option<Arc<dyn Session>>,
    pub(crate) reservation: Option<super::android_reservations::Reservation>,
    pub(crate) frames: Option<Arc<dyn FrameSource>>,
    /// The session has a display that is not in this process.
    remote_display: bool,
    operation: Option<u64>,
    /// The start in flight, so a stop can cancel it; set while `phase` is `Starting`.
    start_op: Option<Operation>,
    /// This core's stop in flight or done since the last start; a failed stop
    /// takes it back.
    stop_requested: Option<StopKind>,
    /// When the power button was last pressed; a guest may ignore it, so it
    /// counts for a while only.
    power_button: Option<Instant>,
    /// How the runner says the machine ended, read once when it exits.
    exit_note: Option<origami_machine::control::Exit>,
    /// Samples the session's CPU threads; made by the first `cpu_load`.
    cpu: Option<Arc<CpuMonitor>>,
    /// The activity view last returned, which the next one glides from.
    osview: Option<Osview>,
    /// Which run the frames are from; see `RUNS`.
    pub(crate) serial: u64,
    start_error: Option<CoreError>,
    /// The last copy of its drives, which quitting would cut short.
    copy: Option<Operation>,
}

#[derive(Default, Clone)]
struct Held {
    keys: Vec<(Key, u64)>,
    buttons: Vec<(PointerButton, u64)>,
    sequence: u64,
}

impl Held {
    fn track_press<T: Copy + Eq>(pressed: &mut Vec<(T, u64)>, value: T, down: bool, sequence: u64) {
        if down {
            if let Some(press) = pressed.iter_mut().find(|(held, _)| *held == value) {
                press.1 = sequence;
            } else {
                pressed.push((value, sequence));
            }
        } else {
            pressed.retain(|&(held, _)| held != value);
        }
    }
}

struct Hook {
    id: u64,
    run: FrameHook,
}

pub(crate) struct Shared {
    /// Every engine of the core, in its order of preference.
    pub(crate) engines: Vec<Arc<dyn Engine>>,
    pub(crate) slot: Arc<Slot>,
    pub(crate) next_operation: Arc<AtomicU64>,
    pub(crate) ring_bytes: usize,
    pub(crate) stop_patience: Duration,
    pub(crate) timing: super::surface::StageTiming,
    pub(crate) android_memory: super::android_reservations::Reservations,
    pub(crate) startable_modes: Option<&'static [crate::NetworkMode]>,
    pub(crate) profile: super::HostProfile,
    #[cfg(test)]
    pub(crate) fail_watch_spawn: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(crate) fail_watch_handoff: std::sync::atomic::AtomicBool,
}

pub(crate) struct MachineInner {
    removed: AtomicBool,
    key: String,
    name: String,
    dir: MachineDir,
    /// Reloaded after each edit, so the next start launches what the file says.
    pub(crate) model: Mutex<model::Machine>,
    /// The one it runs on, which a start may change.
    engine: Mutex<Arc<dyn Engine>>,
    pub(crate) shared: Shared,
    pub(crate) run: Mutex<Run>,
    pub(crate) console: Arc<Console>,
    held: Mutex<Held>,
    hooks: Mutex<Arc<Vec<Hook>>>,
    next_hook: AtomicU64,
    /// How far the install guide is seen on this run's console.
    guide: Mutex<GuideSeen>,
    /// A picture a front end left behind for the next view, tied to the run it is from.
    kept: Mutex<Option<Kept>>,
    pub(crate) stage: Mutex<super::surface::Stage>,
    /// Holds a stage step from its facts to its result, so steps run in order.
    pub(crate) step: Mutex<()>,
    /// When the last step ran and what it found, so a UI's calls do no disk reads.
    pub(crate) stepped: Mutex<Option<(Instant, super::Surface)>>,
    /// What Diagnostics read from disk, so its refresh does not read it each second.
    pub(crate) diag: Mutex<super::diagnostics::DiagCache>,
    /// Resets this core asked for, which count for an engine that reports none.
    pub(crate) asked_resets: AtomicU32,
    /// The live run's host audio: the person's mute, a silence the host holds
    /// (audio focus lost), and whether the engine was last told to be muted.
    host_audio: HostAudio,
    pub(crate) app_visible: AtomicBool,
    /// The stage needs pictures to decide, shown or not.
    pub(crate) watching: AtomicBool,
}

#[derive(Default)]
struct HostAudio {
    user: AtomicBool,
    silenced: AtomicBool,
    engine: AtomicBool,
    /// One change at a time, so the engine ends up as the two flags say.
    gate: Mutex<()>,
}

struct Kept {
    run: u64,
    head: u32,
    picture: Box<dyn std::any::Any + Send>,
}

/// Numbers each run of any machine, so a kept picture cannot outlive its run.
static RUNS: AtomicU64 = AtomicU64::new(1);

/// A handle on a machine of the library. Clones share it. Dropping every
/// handle leaves a running guest running.
#[derive(Clone)]
pub struct Machine {
    pub(crate) inner: Arc<MachineInner>,
}

impl Machine {
    pub(super) fn while_stopped<T>(&self, work: impl FnOnce() -> CoreResult<T>) -> CoreResult<T> {
        self.inner.claim_edit()?;
        let _editing = Editing(&self.inner.run);
        let result = work();
        if result.is_ok() {
            self.inner.removed.store(true, Ordering::Release);
        }
        result
    }

    pub(super) fn check_not_removed(&self) -> CoreResult<()> {
        if self.inner.removed.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorKind::NotFound,
                "The machine was removed.",
            ));
        }
        Ok(())
    }

    pub(crate) fn new(
        key: String,
        dir: MachineDir,
        model: model::Machine,
        engine: Arc<dyn Engine>,
        shared: Shared,
    ) -> Machine {
        let name = dir
            .path()
            .file_name()
            .map_or_else(|| key.clone(), |n| n.to_string_lossy().into_owned());
        Machine {
            inner: Arc::new(MachineInner {
                removed: AtomicBool::new(false),
                console: Console::new(shared.ring_bytes),
                key,
                name,
                dir,
                model: Mutex::new(model),
                engine: Mutex::new(engine),
                shared,
                run: Mutex::new(Run {
                    phase: Phase::Idle,
                    start_requested_at: None,
                    session: None,
                    reservation: None,
                    frames: None,
                    remote_display: false,
                    operation: None,
                    start_op: None,
                    stop_requested: None,
                    power_button: None,
                    exit_note: None,
                    cpu: None,
                    osview: None,
                    serial: 0,
                    start_error: None,
                    copy: None,
                }),
                held: Mutex::default(),
                hooks: Mutex::new(Arc::new(Vec::new())),
                next_hook: AtomicU64::new(1),
                guide: Mutex::default(),
                kept: Mutex::new(None),
                stage: Mutex::default(),
                step: Mutex::new(()),
                stepped: Mutex::new(None),
                diag: Mutex::default(),
                asked_resets: AtomicU32::new(0),
                host_audio: HostAudio::default(),
                app_visible: AtomicBool::new(true),
                watching: AtomicBool::new(false),
            }),
        }
    }

    /// Whether two handles share the same in-process machine.
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// The machine's canonical directory: its identity in the library.
    pub fn key(&self) -> &str {
        &self.inner.key
    }

    /// Check whether this machine's configured guest memory fits Android's
    /// latest host-memory budget.
    pub fn android_memory_admission(&self) -> android_machines::AndroidMemoryAdmission {
        let memory = self.inner.shared.android_memory.memory();
        let cached = self.inner.model.lock().unwrap().clone();
        let current = (|| -> CoreResult<model::Machine> {
            let _lock = origami_machine::control::try_lock_for_edit(self.inner.dir.path())
                .map_err(CoreError::machine)?
                .ok_or_else(|| CoreError::new(ErrorKind::Busy, "the machine is changing"))?;
            let file =
                origami_machine::read_machine(self.inner.dir.path()).map_err(CoreError::machine)?;
            if file.engine.id != self.inner.engine().info().id {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The machine's engine changed. Open the machine again before starting it.",
                ));
            }
            let machines = self.inner.engine().describe().map_err(CoreError::engine)?;
            model::Machine::from_file(&machines, &file).map_err(CoreError::machine)
        })();
        let model = match current {
            Ok(model) => model,
            Err(_) => {
                return android_machines::memory_admission(
                    None,
                    cached.boards().count() as u32,
                    cached.memory.per_node_mib,
                )
            }
        };
        if self
            .inner
            .shared
            .android_memory
            .enforces(&self.inner.engine().info().id)
            && !android_machines::is_supported_machine(
                &self.inner.engine().info().id,
                &model.product,
            )
        {
            return android_machines::unsupported_admission(
                model.boards().count() as u32,
                model.memory.per_node_mib,
            );
        }
        let mut option = android_machines::memory_admission(
            memory,
            model.boards().count() as u32,
            model.memory.per_node_mib,
        );
        if self
            .inner
            .shared
            .android_memory
            .enforces(&self.inner.engine().info().id)
            && memory.is_some()
        {
            let result = self.inner.shared.android_memory.admission(
                Some(&self.inner.key),
                model.boards().count() as u32,
                model.memory.per_node_mib,
            );
            option.budget_bytes = result.budget;
            option.allowed = result.allowed;
            if !option.allowed && option.problem.is_none() {
                option.problem = android_machines::memory_admission(
                    Some(AndroidHostMemory::default()),
                    model.boards().count() as u32,
                    model.memory.per_node_mib,
                )
                .problem;
            }
        }
        option
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// The network modes this host offers for this machine, each marked
    /// selected where the machine's file has it and enabled where the host
    /// starts machines in it. Reads the machine's file: off the UI thread.
    pub fn network_choices(&self) -> CoreResult<Vec<MachineNetworkChoice>> {
        let current = self.settings()?.network.mode;
        let startable = self.inner.shared.startable_modes;
        let profile = self.inner.shared.profile;
        Ok(super::network::network_modes(&profile)
            .into_iter()
            .map(|choice| MachineNetworkChoice {
                selected: choice.mode == current,
                enabled: startable.is_none_or(|modes| modes.contains(&choice.mode)),
                choice,
            })
            .collect())
    }

    /// Why this machine cannot be started now, in the core's words, or none
    /// when it can: it is up, a long call is running on it, this host's memory
    /// budget does not fit it, or its network mode is not one the host starts.
    /// Reads the machine's file: off the UI thread.
    pub fn start_problem(&self) -> Option<StartProblem> {
        let view = self.view();
        let problem = |kind, message: &str| {
            Some(StartProblem {
                kind,
                message: message.into(),
            })
        };
        if !matches!(
            view.state,
            MachineState::NotRunning | MachineState::Exited | MachineState::LeftRunning
        ) {
            return problem(StartProblemKind::Running, &view.reason);
        }
        let editing = self.inner.run.lock().unwrap().phase == Phase::Editing;
        if view.operation.is_some() || editing {
            return problem(StartProblemKind::OperationInFlight, WAIT_FOR_THE_MACHINE);
        }
        let engine = self.inner.engine().info().id;
        if self.inner.shared.android_memory.enforces(&engine) {
            let admission = self.android_memory_admission();
            if !admission.allowed {
                let why = admission
                    .problem
                    .unwrap_or_else(|| super::not_enough_memory(self.name()));
                return problem(StartProblemKind::Memory, &why);
            }
        }
        if let Some(modes) = self.inner.shared.startable_modes {
            match self.settings() {
                Ok(settings) if modes.contains(&settings.network.mode) => {}
                _ => {
                    return problem(
                        StartProblemKind::NetworkMode,
                        super::LibraryLabel::ChooseANetworkMode.text(),
                    )
                }
            }
        }
        None
    }

    pub(crate) fn slot(&self) -> Arc<Slot> {
        self.inner.shared.slot.clone()
    }

    pub(crate) fn engine(&self) -> Arc<dyn Engine> {
        self.inner.engine()
    }

    /// Read the retained interruption receipt without acknowledging it.
    pub fn interruption(&self) -> CoreResult<Option<Interruption>> {
        let dir = self.inner.dir.path();
        if let Some(lock) =
            origami_machine::control::try_lock_for_edit(dir).map_err(CoreError::machine)?
        {
            origami_machine::control::recover_interrupted(dir, &lock)
                .map_err(CoreError::machine)?;
        }
        Ok(
            origami_machine::control::read_interruption(self.inner.dir.path())
                .map_err(CoreError::machine)?
                .map(|note| Interruption {
                    count: note.count,
                    detail: if note.count == 1 {
                        note.detail
                    } else {
                        format!(
                            "{} runs were interrupted before they could report an exit.",
                            note.count
                        )
                    },
                }),
        )
    }

    pub fn view(&self) -> MachineView {
        self.inner.view()
    }

    /// The machine's Diagnostics group for the window and its copy button; see
    /// [`diagnostics_report`](super::diagnostics_report). Reads the machine's folder
    /// but never waits on the engine, so a timer on the UI thread may call it.
    pub fn diagnostics_report(&self, status: &str, updates: u64, shown: u64) -> DiagnosticsGroup {
        self.diagnostics_report_with_frame_counts(status, Some((updates, shown)))
    }

    /// The machine's Diagnostics group when frame update counts are unavailable.
    pub fn diagnostics_report_without_frame_counts(&self, status: &str) -> DiagnosticsGroup {
        self.diagnostics_report_with_frame_counts(status, None)
    }

    fn diagnostics_report_with_frame_counts(
        &self,
        status: &str,
        counts: Option<(u64, u64)>,
    ) -> DiagnosticsGroup {
        let model = {
            let model = self.inner.model.lock().unwrap();
            vocabulary::get().product_label(&model.product).to_string()
        };
        let session = self.inner.session().ok();
        let serial = self.run_serial();
        let info = session.as_ref().map_or_else(Default::default, |s| {
            self.inner
                .diag
                .lock()
                .unwrap()
                .run_info(serial, || s.run_info())
        });
        let facts = MachineFacts {
            at: SystemTime::now(),
            engine_version: info.version,
            started: info.started,
            resets: session
                .as_ref()
                .map(|s| s.resets() + self.inner.asked_resets.load(Ordering::Acquire)),
            cpu: session.is_some().then(|| match self.cpu_monitor() {
                Ok(monitor) => CpuUse {
                    emulated: monitor.latest(),
                    process_pct: monitor.process_pct(),
                },
                Err(none) => CpuUse {
                    emulated: none,
                    process_pct: None,
                },
            }),
            folder: self.inner.dir.path().to_path_buf(),
            logs: self
                .inner
                .diag
                .lock()
                .unwrap()
                .logs(serial, Instant::now(), || {
                    super::diagnostics::log_files(&self.inner.dir.logs())
                }),
            command_line: info.command_line,
        };
        super::labels::diagnostics_report_with_frame_counts(
            &self.view(),
            &model,
            status,
            counts,
            &facts,
            &Redactor::here(),
        )
    }

    /// Start the guest. Returns at once; the state moves to `Starting`, then
    /// `Running`, and an `Operation` event reports the end. `stop` while it
    /// starts cancels it, and the operation ends cancelled.
    pub fn start(&self) -> CoreResult<Operation> {
        self.start_on(None, &[])
    }

    /// What each engine makes of the machine: what [`start_on`](Self::start_on)
    /// would refuse, leave out or replace. May start the engines' programs.
    pub fn engine_rows(&self) -> CoreResult<Vec<EngineRow>> {
        let engines: Vec<_> = self.inner.shared.engines.iter().map(|e| &**e).collect();
        let dir = self.inner.dir.path();
        let mut options = crate::engine_options(&engines, dir, &[]).map_err(CoreError::machine)?;
        let product = self.inner.model.lock().unwrap().product.clone();
        for option in &mut options {
            // Android would move the machine there and then refuse to start it.
            let held = self.inner.shared.android_memory.enforces(&option.engine);
            if held && !android_machines::is_supported_machine(&option.engine, &product) {
                let message = android_machines::unsupported_problem();
                option
                    .problems
                    .push(Problem::new("product", "system", message));
            }
        }
        let titles = self.inner.drive_titles()?;
        let row = |option| EngineRow::new(option, &titles);
        Ok(options.into_iter().map(row).collect())
    }

    /// Whether SGI sold the machine this way. May start the engine's program.
    pub fn shipped(&self) -> CoreResult<Shipped> {
        let loaded = crate::open(self.inner.engine().as_ref(), self.inner.dir.path());
        let shipped = loaded
            .and_then(|loaded| vocabulary::get().shipped_machine(&loaded.build()?, &loaded.file));
        shipped.map_err(CoreError::machine)
    }

    /// Move the stopped machine to `engine`, which must be able to run it
    /// without stand-ins: those are accepted for one start at a time.
    pub fn set_engine(&self, engine: &str) -> CoreResult<()> {
        self.inner.claim_edit()?;
        let _editing = Editing(&self.inner.run);
        self.inner.on_engine(Some(engine), &[], || Ok(()))
    }

    /// Copy the drives [`EngineRow::drives`] names with the guest's writes, and move the
    /// stopped machine to `engine`, unless it is on it. Until all are copied it can be
    /// cancelled and changes none.
    pub fn fold_and_move(&self, engine: &str, drives: &[String]) -> CoreResult<Operation> {
        self.inner.claim_edit()?;
        let machine = self.inner.clone();
        let (engine, drives) = (engine.to_string(), drives.to_vec());
        let moves = machine.engine().info().id != engine;
        let copy = self.spawn("Copy and move", true, move |control| {
            let _editing = Editing(&machine.run);
            let result = machine.fold_and_move(control, &engine, &drives);
            if let Err(error) = &result {
                if moves && error.kind != ErrorKind::Cancelled {
                    let mut error = error.clone();
                    error.kind = ErrorKind::NotMoved;
                    machine.run.lock().unwrap().start_error = Some(error);
                }
            }
            machine.finish_operation();
            result.map(|()| None)
        });
        self.inner.run.lock().unwrap().copy = Some(copy.clone());
        Ok(copy)
    }

    /// The copy of its drives, while it runs.
    pub(super) fn copying(&self) -> Option<Operation> {
        let copy = self.inner.run.lock().unwrap().copy.clone();
        copy.filter(|copy| !copy.state().is_finished())
    }

    /// [`start`](Self::start) on `engine`, and stay there if it succeeds, taking
    /// another part for each that `stand_ins` names.
    pub fn start_on(&self, engine: Option<&str>, stand_ins: &[String]) -> CoreResult<Operation> {
        let inner = &self.inner;
        let mut run = inner.run.lock().unwrap();
        self.check_not_removed()?;
        if run.phase != Phase::Idle || inner.live(&run) {
            let message = if run.phase == Phase::Editing {
                "the machine's settings are being changed"
            } else {
                "the machine is already running"
            };
            return Err(CoreError::new(ErrorKind::Busy, message));
        }
        run.phase = Phase::Starting;
        run.start_requested_at = Some(Instant::now());
        run.start_error = None;
        run.stop_requested = None;
        run.power_button = None;
        run.exit_note = None;
        let machine = self.inner.clone();
        let engine = engine.map(str::to_owned);
        let stand_ins = stand_ins.to_vec();
        let operation = self.spawn_locked(&mut run, "Start", true, move |control| {
            let result = machine.start_chosen(control, engine.as_deref(), &stand_ins);
            {
                let mut run = machine.run.lock().unwrap();
                run.phase = Phase::Idle;
                run.start_op = None;
                run.start_error = result
                    .as_ref()
                    .err()
                    .filter(|e| e.kind != ErrorKind::Cancelled)
                    .cloned();
            }
            machine.finish_operation();
            result.map(|()| Some(machine.key.clone()))
        });
        // Held across the spawn so the start cannot end before a stop can find it.
        run.start_op = Some(operation.clone());
        drop(run);
        inner.shared.slot.raise(&[EventKind::State]);
        Ok(operation)
    }

    /// Stop the guest. A clean stop cannot be cancelled and cannot be
    /// repeated while it runs; a forced one may follow it. A clean stop that
    /// outlasts `stop_patience` fails with `Busy` and leaves the machine up.
    /// While a start has no session yet, either kind cancels it and returns
    /// the start operation, which ends cancelled with the machine stopped.
    pub fn stop(&self, how: StopKind) -> CoreResult<Operation> {
        let inner = &self.inner;
        let session = {
            let mut run = inner.run.lock().unwrap();
            let session = match inner.live_session(&run) {
                Ok(session) => session,
                Err(error) => {
                    let starting = run
                        .start_op
                        .clone()
                        .filter(|_| run.phase == Phase::Starting);
                    return match starting {
                        Some(start) => {
                            start.cancel();
                            Ok(start)
                        }
                        None if run.phase == Phase::Idle
                            && super::core::left_running(inner.dir.path()) =>
                        {
                            drop(run);
                            self.stop_left_running(how)
                        }
                        None => Err(error),
                    };
                }
            };
            if run.phase == Phase::Editing && how == StopKind::Clean {
                return Err(CoreError::new(ErrorKind::Busy, "The machine is busy."));
            }
            if run.phase == Phase::Stopping && how == StopKind::Clean {
                return Err(CoreError::new(
                    ErrorKind::Busy,
                    "the machine is already stopping",
                ));
            }
            if how == StopKind::Clean {
                run.phase = Phase::Stopping;
            }
            run.stop_requested = Some(how);
            session
        };
        inner.shared.slot.raise(&[EventKind::State]);
        let machine = self.inner.clone();
        Ok(self.spawn(
            if how == StopKind::Clean {
                "Stop"
            } else {
                "Force stop"
            },
            false,
            move |_| {
                let result = match how {
                    StopKind::Clean => stop_within(session, machine.shared.stop_patience),
                    StopKind::Force => session.stop(Stop::Force).map_err(CoreError::engine),
                };
                {
                    let mut run = machine.run.lock().unwrap();
                    if how == StopKind::Clean {
                        run.phase = Phase::Idle;
                    }
                    if result.is_err() {
                        run.stop_requested = None;
                    }
                }
                machine.finish_operation();
                result?;
                Ok(None)
            },
        ))
    }

    /// Attach to a run another process started, then stop it.
    fn stop_left_running(&self, how: StopKind) -> CoreResult<Operation> {
        let attach = self.start()?;
        let machine = self.clone();
        Ok(self.spawn("Stop", false, move |_| {
            if let super::operation::OperationState::Failed(error) = attach.wait(None) {
                return Err(error);
            }
            match machine.stop(how)?.wait(None) {
                super::operation::OperationState::Failed(error) => Err(error),
                _ => Ok(None),
            }
        }))
    }

    pub fn control(&self, control: Control) -> CoreResult<()> {
        self.inner
            .session()?
            .control(control)
            .map_err(CoreError::engine)?;
        if control == Control::PowerButton {
            self.inner.run.lock().unwrap().power_button = Some(Instant::now());
        }
        if control == Control::Reset {
            self.inner.asked_resets.fetch_add(1, Ordering::AcqRel);
        }
        self.inner.shared.slot.raise(&[EventKind::State]);
        Ok(())
    }

    /// Silence the machine's host output, or restore it; the guest's sound hardware is untouched.
    pub fn set_host_audio_muted(&self, muted: bool) -> CoreResult<()> {
        self.change_host_audio(Some(muted), None)
    }

    /// Silence the machine's host output for a reason that is not the person's
    /// choice, such as lost audio focus. The view still reports only the person's
    /// mute, and the output is silent while either is set.
    pub fn set_host_audio_silenced(&self, silenced: bool) -> CoreResult<()> {
        self.change_host_audio(None, Some(silenced))
    }

    fn change_host_audio(&self, user: Option<bool>, silenced: Option<bool>) -> CoreResult<()> {
        let session = self.inner.session()?;
        let audio = &self.inner.host_audio;
        let _one = audio.gate.lock().unwrap_or_else(|e| e.into_inner());
        let user = user.unwrap_or_else(|| audio.user.load(Ordering::Acquire));
        let silenced = silenced.unwrap_or_else(|| audio.silenced.load(Ordering::Acquire));
        let wanted = user || silenced;
        if wanted != audio.engine.load(Ordering::Acquire) {
            session
                .set_host_audio_muted(wanted)
                .map_err(CoreError::engine)?;
            audio.engine.store(wanted, Ordering::Release);
        }
        audio.user.store(user, Ordering::Release);
        audio.silenced.store(silenced, Ordering::Release);
        self.inner.shared.slot.raise(&[EventKind::State]);
        Ok(())
    }

    /// Copy a raw CD into private storage and attach it to a stopped machine.
    fn import_copied_cd(&self, source: &Path, target: crate::ScsiAddress) -> CoreResult<Operation> {
        media::valid_source(source)?;
        self.inner.claim_edit()?;
        let machine = self.inner.clone();
        let source = source.to_path_buf();
        Ok(self.spawn("Add CD", true, move |control| {
            let _editing = Editing(&machine.run);
            let result = (|| -> CoreResult<()> {
                let root = machine.dir.path().join("drives");
                std::fs::create_dir_all(&root)?;
                if !std::fs::symlink_metadata(&root)?.is_dir() {
                    return Err(CoreError::new(ErrorKind::Invalid, "The machine's drives directory is invalid."));
                }
                let _slot_lock = lock_android_cd(&root, target)?;
                let file = origami_machine::read_machine(machine.dir.path()).map_err(CoreError::machine)?;
                if file.drive.iter().any(|d| d.kind == "cdrom") {
                    return Err(CoreError::new(ErrorKind::Invalid, super::AndroidError::TheCdIsAlreadyAttached.text()));
                }
                discard_leftover_cd(machine.dir.path(), &root, target)?;
                let folder = root.join(format!(".android-cd-{target}"));
                std::fs::create_dir(&folder).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        CoreError::new(ErrorKind::Busy, "This CD slot has an existing private copy. Remove it before importing another.")
                    } else { error.into() }
                })?;
                let mut copied_file = None;
                let mut committed = false;
                let result = (|| -> CoreResult<()> {
                    std::fs::write(folder.join("owner"), b"origami-android-cd-v1\n")?;
                    let copied = super::disks::copy_into(&source, &folder, control)?;
                    copied_file = Some(copied.clone());
                    let request = crate::DriveRequest::new(copied, crate::DriveKind::Cdrom, target);
                    control.publish(|| {
                        crate::apply_changes(machine.engine().as_ref(), machine.dir.path(), &[Change::AttachDrive(request)]).map_err(CoreError::machine)?;
                        committed = true;
                        Ok(())
                    })?;
                    machine.reload()?;
                    Ok(())
                })();
                if result.is_err() && !committed { remove_android_cd_folder(&folder, copied_file.as_deref()); }
                result
            })();
            machine.finish_operation();
            result.map(|()| None)
        }))
    }

    /// Detach a stopped machine's CD and remove only an owned private copy.
    fn detach_copied_cd(&self, drive: &str) -> CoreResult<()> {
        self.inner.claim_edit()?;
        let _editing = Editing(&self.inner.run);
        let dir = self.inner.dir.path();
        if !std::fs::symlink_metadata(dir.join("drives"))?.is_dir() {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The machine's drives directory is invalid.",
            ));
        }
        let cleanup = |original: &origami_machine::MachineFile| {
            let Some(found) = original
                .drive
                .iter()
                .find(|d| d.name == drive && d.kind == "cdrom")
            else {
                return;
            };
            let image = origami_machine::resolve(dir, &found.image);
            let folder = image.parent().and_then(Path::parent).map(Path::to_path_buf);
            let Ok(file) = origami_machine::read_machine(dir) else {
                return;
            };
            let canonical = dunce::canonicalize(&image).ok();
            let shared = canonical.as_ref().is_some_and(|path| {
                file.drive.iter().any(|other| {
                    dunce::canonicalize(origami_machine::resolve(dir, &other.image))
                        .ok()
                        .as_ref()
                        == Some(path)
                })
            });
            if !shared {
                if let Some(folder) = folder {
                    if folder.parent() == Some(dir.join("drives").as_path())
                        && folder
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with(".android-cd-"))
                    {
                        remove_android_cd_folder(&folder, Some(&image));
                    }
                }
            }
        };
        crate::change::apply_changes_with(
            self.inner.engine().as_ref(),
            dir,
            &[Change::DetachDrive(drive.into())],
            |file| {
                if file
                    .drive
                    .iter()
                    .any(|d| d.name == drive && d.kind == "cdrom")
                {
                    Ok(())
                } else {
                    Err("There is no CD drive to remove.".into())
                }
            },
            || Ok(()),
            cleanup,
            &|_, _, _| Ok(()),
        )
        .map_err(CoreError::machine)?;
        self.inner.reload()?;
        Ok(())
    }

    /// Copy or use the disk image in `request` as a new drive of the stopped
    /// machine. A copy is cancellable and leaves no partial file. A host that
    /// copies media in always copies a CD, into a slot it can tell is its own.
    pub fn import_drive(&self, request: crate::DriveRequest, copy: bool) -> CoreResult<Operation> {
        if self.inner.shared.profile.media_copied_in && request.kind == crate::DriveKind::Cdrom {
            return self.import_copied_cd(
                &request.file,
                crate::ScsiAddress {
                    bus: request.bus,
                    target: request.target,
                },
            );
        }
        self.inner.claim_edit()?;
        let machine = self.inner.clone();
        Ok(self.spawn("Add disk", true, move |control| {
            let _editing = Editing(&machine.run);
            let result = (|| {
                let mut request = request;
                let mut copied = None;
                if copy {
                    let file = super::disks::copy_into(&request.file, machine.dir.path(), control)?;
                    request.file = file.clone();
                    copied = Some(file);
                }
                machine
                    .apply_locked(&[Change::AttachDrive(request)])
                    .map(|_| ())
                    .inspect_err(|_| {
                        if let Some(file) = &copied {
                            let _ = std::fs::remove_file(file);
                        }
                    })
            })();
            machine.finish_operation();
            result.map(|()| None)
        }))
    }

    /// What the disk in `drive` holds, such as `IRIX 6.5.30`, or none when it is
    /// not recognised; off the UI thread. A running machine is not read, since
    /// its guest writes the disk.
    pub fn drive_os(&self, drive: &str) -> CoreResult<Option<String>> {
        let file =
            origami_machine::read_machine(self.inner.dir.path()).map_err(CoreError::machine)?;
        let found = file.drive.iter().find(|d| d.name == drive).ok_or_else(|| {
            CoreError::new(ErrorKind::NotFound, format!("there is no drive {drive}"))
        })?;
        let image = origami_machine::resolve(self.inner.dir.path(), &found.image);
        if let Some(label) = super::disks::cached_label(&image) {
            return Ok(super::disks::recognised(label));
        }
        let live = self.inner.live(&self.inner.run.lock().unwrap());
        if live {
            return Err(CoreError::new(
                ErrorKind::Busy,
                "Power off the machine to read its disks",
            ));
        }
        super::disks::label(&image).map(super::disks::recognised)
    }

    /// The Drives list: a title and caption for each drive. Blocking, off the
    /// UI thread; a running machine's disks are not read for their OS.
    pub fn drive_rows(&self) -> CoreResult<Vec<super::DriveRow>> {
        let dir = self.inner.dir.path();
        let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
        let live = self.inner.live(&self.inner.run.lock().unwrap());
        Ok(super::settings::drive_rows(dir, &file, !live))
    }

    #[cfg(test)]
    pub(super) fn pressed_power_button_at(&self, at: Instant) {
        self.inner.run.lock().unwrap().power_button = Some(at);
    }

    /// What the machine's file says. Reads the disk and may start the
    /// engine's program: off the UI thread.
    pub fn settings(&self) -> CoreResult<MachineSettings> {
        let loaded = crate::open(self.inner.engine().as_ref(), self.inner.dir.path())
            .map_err(CoreError::machine)?;
        let mut settings = settings::read(&loaded).map_err(CoreError::machine)?;
        let info = self.inner.engine().info();
        let engine = info.id;
        settings.network.host_dns =
            settings.network.mode == crate::NetworkMode::User && info.capabilities.host_dns;
        settings.memory_choices = settings
            .memory_allowed_mib
            .iter()
            .map(|&mib| {
                super::core::memory_choice(
                    &self.inner.shared.android_memory,
                    &engine,
                    settings.nodes,
                    mib,
                )
            })
            .collect();
        Ok(settings)
    }

    /// Move the stopped machine to `mode`. `device` is the Bridged field's
    /// text; the core builds the change from the machine's file, so a mode keeps
    /// only what it uses. The device and share address go in together, as one
    /// edit, so a settings pane has one Apply. Off the UI thread.
    pub fn set_network(
        &self,
        mode: crate::NetworkMode,
        device: &str,
        share_address: Option<&str>,
        subnet: Option<&str>,
    ) -> CoreResult<crate::Report> {
        let file =
            origami_machine::read_machine(self.inner.dir.path()).map_err(CoreError::machine)?;
        let change = super::network::change(
            &self.inner.shared.profile,
            &file,
            mode,
            device,
            share_address,
            subnet,
        )
        .map_err(|text| CoreError::new(ErrorKind::Invalid, text))?;
        self.apply_change(&Change::SetNetwork(change))
    }

    /// Edit the machine's file: `Busy` unless it is stopped and no other edit
    /// runs, and a start waits out an edit. Off the UI thread. The report
    /// carries advice the person may need, such as a lease to clear.
    pub fn apply_change(&self, change: &Change) -> CoreResult<crate::Report> {
        self.edit(std::slice::from_ref(change))
    }

    /// The machine's modules and cables, or None where its engine cannot
    /// change them.
    pub(super) fn modules(&self) -> CoreResult<Option<crate::modules::ModuleSettings>> {
        crate::open(self.inner.engine().as_ref(), self.inner.dir.path())
            .and_then(|loaded| crate::modules::ModuleSettings::read(&loaded))
            .map_err(CoreError::machine)
    }

    /// The changes in order, all or none, under the same guard.
    fn edit(&self, changes: &[Change]) -> CoreResult<crate::Report> {
        self.inner.claim_edit()?;
        let _editing = Editing(&self.inner.run);
        self.inner.apply_locked(changes)
    }

    /// Change the modules, or say what is wrong with the machine that would make.
    pub(super) fn edit_modules(
        &self,
        change: &Change,
    ) -> CoreResult<Result<crate::Report, Vec<Problem>>> {
        self.inner.claim_edit()?;
        let _editing = Editing(&self.inner.run);
        let (engine, dir) = (self.inner.engine(), self.inner.dir.path());
        match crate::apply_change(&*engine, dir, change) {
            Ok(report) => self.inner.reload().map(|()| Ok(report)),
            Err(error) => match error.downcast::<Problems>() {
                Ok(problems) => Ok(Err(problems.0)),
                Err(error) => Err(CoreError::machine(error)),
            },
        }
    }

    /// Where the PROM prints: the NVRAM's console variable, else the screen
    /// when the machine has graphics. A RAD4 has no PROM console.
    pub fn boot_console(&self) -> CoreResult<BootConsole> {
        self.inner.boot_console()
    }

    pub fn stage(&self, platform: super::Platform) -> super::StageView {
        self.inner.stage_view(platform)
    }

    pub fn show_surface(&self, surface: super::Surface) {
        // A start the stage has not seen yet would otherwise begin again over this choice.
        // Under the step lock, so no step that began earlier can write the old surface back.
        let _ordered = self.inner.step.lock().unwrap();
        self.inner.step_locked();
        self.inner.stage.lock().unwrap().show(surface);
        self.inner.step_locked();
        *self.inner.stepped.lock().unwrap() = None;
        self.inner.apply_visible();
        self.inner.shared.slot.raise(&[EventKind::State]);
    }

    pub fn set_console_use(&self, in_use: super::ConsoleUse) {
        self.inner.stage.lock().unwrap().set_use(in_use);
    }

    /// What the apps last reported for the console, for a test of that path.
    pub fn console_use(&self) -> super::ConsoleUse {
        self.inner.stage.lock().unwrap().console_use()
    }

    pub fn console_keyed(&self) {
        self.inner.stage.lock().unwrap().key(Instant::now());
    }

    pub fn screen_ready_shown(&self) {
        self.inner.stage.lock().unwrap().screen_ready_shown();
    }

    /// Run `work` on the stopped machine's directory under the edit guard,
    /// then reload the machine from its file.
    pub(crate) fn edit_files<T>(
        &self,
        work: impl FnOnce(&dyn Engine, &Path) -> origami_machine::Result<T>,
    ) -> CoreResult<T> {
        self.inner.claim_edit()?;
        let _editing = Editing(&self.inner.run);
        let inner = &self.inner;
        let out = work(inner.engine().as_ref(), inner.dir.path()).map_err(CoreError::machine)?;
        inner.reload()?;
        Ok(out)
    }

    pub fn screendump(&self, head: usize, path: &Path) -> CoreResult<()> {
        self.inner
            .session()?
            .screendump(head, path)
            .map_err(CoreError::engine)
    }

    pub fn send_input(&self, events: &[InputEvent]) -> CoreResult<()> {
        let session = self.inner.session()?;
        session.send_input(events).map_err(CoreError::engine)?;
        self.inner.track(events);
        Ok(())
    }

    pub fn send_key(&self, key: Key, down: bool) -> CoreResult<()> {
        self.send_input(&[InputEvent::Key { key, down }])
    }

    /// Lift every key and button the guest believes is down, for a window
    /// that lost focus mid-press. Returns how many it released.
    pub fn release_all_keys(&self) -> CoreResult<u32> {
        self.release_all_keys_matching(None)
    }

    pub(super) fn release_all_keys_for_run(
        &self,
        serial: u64,
        session: &Arc<dyn Session>,
    ) -> CoreResult<u32> {
        self.release_all_keys_matching(Some((serial, session)))
    }

    fn release_all_keys_matching(
        &self,
        expected: Option<(u64, &Arc<dyn Session>)>,
    ) -> CoreResult<u32> {
        let (serial, session, held) = {
            let run = self.inner.run.lock().unwrap();
            let session = self.inner.live_session(&run)?;
            if expected.is_some_and(|(serial, original)| {
                serial != run.serial || !Arc::ptr_eq(original, &session)
            }) {
                return Err(CoreError::new(
                    ErrorKind::NotRunning,
                    "the machine restarted",
                ));
            }
            (run.serial, session, self.inner.held.lock().unwrap().clone())
        };
        let events: Vec<InputEvent> = held
            .keys
            .iter()
            .map(|&(key, _)| InputEvent::Key { key, down: false })
            .chain(held.buttons.iter().map(|&(button, _)| InputEvent::Button {
                button,
                down: false,
            }))
            .collect();
        if events.is_empty() {
            return Ok(0);
        }
        session.send_input(&events).map_err(CoreError::engine)?;
        let run = self.inner.run.lock().unwrap();
        if run.serial == serial {
            // A press recorded during the send may have used the same key.
            let mut current = self.inner.held.lock().unwrap();
            current.keys.retain(|press| !held.keys.contains(press));
            current
                .buttons
                .retain(|press| !held.buttons.contains(press));
        }
        Ok(events.len() as u32)
    }

    pub fn heads(&self) -> Vec<HeadView> {
        self.inner.heads()
    }

    /// The activity view for the latest [`cpu_load`](Self::cpu_load), gliding
    /// from the one this returned last. Same polling rules as `cpu_load`.
    pub fn osview(&self) -> Osview {
        let report = self.cpu_load();
        let mut run = self.inner.run.lock().unwrap();
        let view = Osview::from_cpu_load(&report, run.osview.as_ref());
        run.osview = Some(view.clone());
        view
    }

    /// The latest per-CPU load, measured on the host (see [`CpuLoadReport`]).
    /// Never blocks: a background thread samples while this is being called,
    /// and stops a few seconds after the last call. Empty with a reason when
    /// the machine is not running or the engine cannot measure it.
    pub fn cpu_load(&self) -> CpuLoadReport {
        match self.cpu_monitor() {
            Ok(monitor) => monitor.latest(),
            Err(none) => none,
        }
    }

    /// The monitor sampling the running session, started by the first ask, or
    /// the report that says why there is none.
    fn cpu_monitor(&self) -> Result<Arc<CpuMonitor>, CpuLoadReport> {
        let Ok(session) = self.inner.session() else {
            return Err(CpuLoadReport::none("the machine is not running"));
        };
        let mut run = self.inner.run.lock().unwrap();
        match run.cpu.clone().filter(|m| m.serves(&session)) {
            Some(monitor) => Ok(monitor),
            None => match CpuMonitor::start(&session, cpu::INTERVAL) {
                Some(monitor) => Ok(run.cpu.insert(Arc::new(monitor)).clone()),
                None => Err(CpuLoadReport::none("the sampler thread did not start")),
            },
        }
    }

    /// The rows of `head` that changed since the last call, copied into
    /// `pixels` (cleared first), or None. One consumer per head.
    pub fn take_frame(&self, head: usize, pixels: &mut Vec<u8>) -> CoreResult<Option<Frame>> {
        Ok(self.inner.frames()?.take_frame(head, pixels))
    }

    #[cfg(target_os = "android")]
    pub fn take_pending_import(&self) -> CoreResult<Option<Arc<dyn origami_engine::GpuMemory>>> {
        Ok(self.inner.frames()?.take_pending_import())
    }

    #[cfg(any(target_os = "android", test))]
    pub fn has_frame_source(&self) -> bool {
        self.inner.frames().is_ok()
    }

    #[cfg(target_os = "android")]
    pub fn android_frame_source(&self) -> CoreResult<Arc<dyn FrameSource>> {
        self.inner.frames()
    }

    /// Leave `picture` of `head` for the next view of this machine: a view that
    /// goes away takes the display client's only copy of the picture with it.
    /// Wakes the frame hooks so a view that attached first draws it. Dropped when
    /// the run ends; refused when `run` is not the run going or the machine is not up.
    pub fn keep_picture(&self, run: u64, head: u32, picture: Box<dyn std::any::Any + Send>) {
        // Only the run now going, and only while it is up: a view that drops late
        // (after a stop, or after a restart) must not leave its picture for the next one.
        if run != self.run_serial()
            || !matches!(
                self.inner.view().state,
                MachineState::Running | MachineState::Paused
            )
        {
            return;
        }
        *self.inner.kept.lock().unwrap() = Some(Kept { run, head, picture });
        let hooks = self.inner.hooks.lock().unwrap().clone();
        for hook in hooks.iter() {
            (hook.run)();
        }
    }

    /// Which run of this machine is going, to hand to [`Machine::keep_picture`]: a view
    /// reads it when it first shows the run's picture.
    pub fn run_serial(&self) -> u64 {
        self.inner.run.lock().unwrap().serial
    }

    /// The picture left for `head` by [`Machine::keep_picture`], once, if it is
    /// of the run now going and the machine still runs it.
    pub fn take_kept_picture(&self, head: u32) -> Option<Box<dyn std::any::Any + Send>> {
        let serial = self.inner.run.lock().unwrap().serial;
        let mut kept = self.inner.kept.lock().unwrap();
        match kept.take() {
            Some(k) if k.run == serial && k.head == head => Some(k.picture),
            other => {
                *kept = other.filter(|k| k.run == serial);
                None
            }
        }
    }

    pub fn cursor(&self, head: usize, known_gen: u32) -> CoreResult<Option<CursorInfo>> {
        Ok(self.inner.frames()?.cursor(head, known_gen))
    }

    /// How the machine's pictures reach the GPU, in a few words, or None
    /// before the first one.
    pub fn display_backend(&self) -> Option<String> {
        self.inner.frames().ok()?.backend_name()
    }

    /// Frame counters of the display client, for tests of zero copy.
    pub fn frame_stats(&self) -> Option<FrameStats> {
        self.inner.frames().ok()?.stats()
    }

    /// Say the view's GPU device was lost and rebuilt: the display client
    /// offers what the new device imports and reconnects. Nothing stops.
    pub fn display_device_lost(&self, why: &str) {
        if let Ok(frames) = self.inner.frames() {
            frames.display_device_lost(why);
        }
    }

    /// Tell the engine whether any view shows the machine. While hidden it
    /// sends no frame wake-ups; showing it again wakes once if it changed.
    pub fn set_visible(&self, visible: bool) -> CoreResult<()> {
        let frames = self.inner.frames()?;
        self.inner.app_visible.store(visible, Ordering::Release);
        frames.set_visible(visible || self.inner.watching.load(Ordering::Acquire));
        Ok(())
    }

    /// Call `hook` from an engine thread whenever a head has news, with no
    /// allocation per call.
    pub fn add_frame_hook(&self, hook: FrameHook) -> HookId {
        let id = self.inner.next_hook.fetch_add(1, Ordering::Relaxed);
        let mut hooks = self.inner.hooks.lock().unwrap();
        let mut next: Vec<Hook> = hooks
            .iter()
            .map(|h| Hook {
                id: h.id,
                run: h.run.clone(),
            })
            .collect();
        next.push(Hook { id, run: hook });
        *hooks = Arc::new(next);
        HookId(id)
    }

    pub fn remove_frame_hook(&self, id: HookId) {
        let mut hooks = self.inner.hooks.lock().unwrap();
        let next: Vec<Hook> = hooks
            .iter()
            .filter(|h| h.id != id.0)
            .map(|h| Hook {
                id: h.id,
                run: h.run.clone(),
            })
            .collect();
        *hooks = Arc::new(next);
    }

    /// What the guest printed from byte `from` on, at most `max` bytes.
    pub fn console_read(&self, from: u64, max: usize) -> ConsoleChunk {
        self.inner.console.read(from, max)
    }

    /// How many leading steps of the install guide the console shows done.
    /// It only goes up while this run's console lasts; ask again on each
    /// console event.
    pub fn guide_seen(&self, steps: &[super::GuideStep]) -> usize {
        let mut seen = self.inner.guide.lock().unwrap();
        loop {
            let mut chunk = self.console_read(seen.cursor, 1 << 20);
            if chunk.generation != seen.generation {
                // The machine started again: its console begins over.
                seen.restart(chunk.generation);
                chunk = self.console_read(0, 1 << 20);
            }
            if chunk.bytes.is_empty() {
                return seen.feed(steps, &[]);
            }
            seen.cursor = chunk.next;
            seen.feed(steps, &chunk.bytes);
        }
    }

    pub fn console_send(&self, bytes: &[u8]) -> CoreResult<()> {
        self.inner.console.send(bytes)
    }

    pub fn console_send_generation(&self, generation: u64, bytes: &[u8]) -> CoreResult<()> {
        self.inner.console.send_generation(generation, bytes)
    }

    pub fn console_reply_position(&self, generation: u64) -> Option<u64> {
        self.inner.console.reply_position(generation)
    }

    pub fn console_mark_replies(&self, generation: u64, offset: u64) {
        self.inner.console.mark_replies(generation, offset)
    }

    fn spawn<F>(&self, title: &str, cancellable: bool, work: F) -> Operation
    where
        F: FnOnce(&OpControl) -> CoreResult<Option<String>> + Send + 'static,
    {
        let mut run = self.inner.run.lock().unwrap();
        self.spawn_locked(&mut run, title, cancellable, work)
    }

    fn spawn_locked<F>(&self, run: &mut Run, title: &str, cancellable: bool, work: F) -> Operation
    where
        F: FnOnce(&OpControl) -> CoreResult<Option<String>> + Send + 'static,
    {
        let inner = &self.inner;
        let id = inner.shared.next_operation.fetch_add(1, Ordering::Relaxed);
        run.operation = Some(id);
        operation::spawn(
            id,
            title,
            Some(inner.key.clone()),
            cancellable,
            inner.shared.slot.clone(),
            work,
        )
    }
}

/// Wait for a clean stop for at most `patience`. The engine's own wait goes on
/// in the background: QEMU may be folding a disk image and must not be killed.
fn stop_within(session: Arc<dyn Session>, patience: Duration) -> CoreResult<()> {
    let (done, result) = mpsc::channel();
    std::thread::Builder::new()
        .name("origami-stop".into())
        .spawn(move || {
            let _ = done.send(session.stop(Stop::Clean { timeout: None }));
        })
        .map_err(|e| CoreError::new(ErrorKind::Internal, e.to_string()))?;
    match result.recv_timeout(patience) {
        Ok(result) => result.map_err(CoreError::engine),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(CoreError::new(
            ErrorKind::Internal,
            "the stop thread ended without an answer",
        )),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(CoreError::new(
            ErrorKind::Busy,
            format!(
                "The machine did not power off within {} seconds. The guest may be ignoring the request, or QEMU may still be saving a disk. Wait, or use Force quit.",
                patience.as_secs()
            ),
        )),
    }
}

fn lock_android_cd(
    root: &Path,
    target: crate::ScsiAddress,
) -> CoreResult<origami_machine::control::HeldLock> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(root.join(format!(".origami-cd-lock-{target}")))?;
    if !file.metadata()?.is_file() {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD slot lock is invalid.",
        ));
    }
    file.try_lock()
        .map_err(|_| CoreError::new(ErrorKind::Busy, "A CD import is already using this slot."))?;
    Ok(origami_machine::control::HeldLock::new(file))
}

/// Clear what an interrupted private CD import left in `target`'s slot, when
/// no drive uses it. The caller holds the slot's lock.
fn discard_leftover_cd(dir: &Path, root: &Path, target: crate::ScsiAddress) -> CoreResult<()> {
    let folder = root.join(format!(".android-cd-{target}"));
    let meta = match std::fs::symlink_metadata(&folder) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let _lock = origami_machine::control::lock_for_edit(dir, "discarding a CD import")
        .map_err(CoreError::machine)?;
    if !meta.is_dir() {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD import folder is invalid.",
        ));
    }
    let real = dunce::canonicalize(&folder)?;
    let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
    for drive in &file.drive {
        let path = origami_machine::resolve(dir, &drive.image);
        if dunce::canonicalize(&path).is_ok_and(|path| path.starts_with(&real)) {
            return Err(CoreError::new(
                ErrorKind::Busy,
                "A drive still uses this CD import.",
            ));
        }
    }
    let marker = folder.join("owner");
    let entries: Vec<_> = std::fs::read_dir(&folder)?.collect::<std::io::Result<_>>()?;
    if entries.is_empty() {
        std::fs::remove_dir(&folder)?;
        return Ok(());
    }
    let marker_bytes = std::fs::symlink_metadata(&marker)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|_| std::fs::read(&marker).ok());
    if entries.len() == 1
        && entries[0].file_name() == "owner"
        && marker_bytes
            .as_deref()
            .is_some_and(|bytes| b"origami-android-cd-v1\n".starts_with(bytes))
    {
        std::fs::remove_file(&marker)?;
        std::fs::remove_dir(&folder)?;
        return Ok(());
    }
    if marker_bytes.as_deref() != Some(b"origami-android-cd-v1\n") {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD import folder is not recognised.",
        ));
    }
    if entries
        .iter()
        .any(|e| e.file_name() != "owner" && e.file_name() != "drives")
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD import folder contains unexpected files.",
        ));
    }
    let drives = folder.join("drives");
    let image = match std::fs::symlink_metadata(&drives) {
        Ok(meta) if meta.is_dir() => {
            let entries: Vec<_> = std::fs::read_dir(&drives)?.collect::<std::io::Result<_>>()?;
            if entries.len() > 1
                || entries
                    .iter()
                    .any(|e| !e.file_type().is_ok_and(|t| t.is_file()))
            {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The CD import folder contains unexpected files.",
                ));
            }
            entries.first().map(|e| e.path())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The CD import folder is invalid.",
            ))
        }
    };
    remove_android_cd_folder(&folder, image.as_deref());
    if folder.exists() {
        return Err(CoreError::new(
            ErrorKind::Io,
            "Could not remove the CD import.",
        ));
    }
    Ok(())
}

pub(super) fn remove_android_cd_folder(folder: &Path, image: Option<&Path>) {
    let marker = folder.join("owner");
    if !std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir())
        || !std::fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file())
        || std::fs::read(&marker).ok().as_deref() != Some(b"origami-android-cd-v1\n")
    {
        return;
    }
    let drives = folder.join("drives");
    if std::fs::symlink_metadata(&drives).is_ok_and(|m| !m.is_dir()) {
        return;
    }
    if let Some(image) = image {
        if image.parent() != Some(drives.as_path())
            || !std::fs::symlink_metadata(image).is_ok_and(|m| m.is_file())
        {
            return;
        }
        if std::fs::remove_file(image).is_err() {
            return;
        }
    }
    if std::fs::remove_dir(&drives).is_ok() || !drives.exists() {
        let _ = std::fs::remove_file(marker);
        let _ = std::fs::remove_dir(folder);
    }
}

fn shows_the_prom(pipe: &origami_machine::graphics::Pipe) -> bool {
    !vocabulary::get()
        .graphics_board(&pipe.family, &pipe.product)
        .is_some_and(|board| board.no_prom_console)
}

impl MachineInner {
    pub(crate) fn boot_console(&self) -> CoreResult<BootConsole> {
        let dir = self.dir.path();
        let loaded = crate::open(self.engine().as_ref(), dir).map_err(CoreError::machine)?;
        let offering = loaded.build().map_err(CoreError::machine)?;
        Ok(
            match origami_machine::nvram::console_choice(dir, &offering, &loaded.file).as_deref() {
                Some("g") => BootConsole::Screen,
                Some(_) => BootConsole::Serial,
                None if loaded.file.pipe.iter().any(shows_the_prom) => BootConsole::Screen,
                None => BootConsole::Serial,
            },
        )
    }

    /// Takes the edit phase, or says why not. `Editing` gives it back.
    fn claim_edit(&self) -> CoreResult<()> {
        let mut run = self.run.lock().unwrap();
        if self.removed.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorKind::NotFound,
                "The machine was removed.",
            ));
        }
        if run.phase != Phase::Idle || self.live(&run) {
            let busy = match run.phase {
                Phase::Editing => {
                    "The machine's settings are being changed. Try again when that is done."
                }
                _ => UiString::PowerOffToChangeHardwareSettings.text(),
            };
            return Err(CoreError::new(ErrorKind::Busy, busy));
        }
        run.phase = Phase::Editing;
        // The card stops saying that a move failed once the machine changes.
        run.start_error
            .take_if(|error| error.kind == ErrorKind::NotMoved);
        Ok(())
    }

    /// Writes the changes and reloads the model, with the edit phase held.
    fn apply_locked(&self, changes: &[Change]) -> CoreResult<crate::Report> {
        let (engine, dir) = (self.engine(), self.dir.path());
        let report = crate::apply_changes(&*engine, dir, changes).map_err(CoreError::machine)?;
        self.reload()?;
        Ok(report)
    }

    /// Reads the file again after it changed, and tells the library.
    fn reload(&self) -> CoreResult<()> {
        let (engine, dir) = (self.engine(), self.dir.path());
        self.shared.slot.raise(&[EventKind::Library]);
        let stale = |error: Box<dyn std::error::Error + Send + Sync>| {
            CoreError::new(
                ErrorKind::Internal,
                format!("the change was saved, but the machine could not be reloaded ({error}); open it again"),
            )
        };
        let loaded = crate::open(&*engine, dir).map_err(stale)?;
        let mut model = model::Machine::from_file(&loaded.machines, &loaded.file).map_err(stale)?;
        model.engine.id = engine.info().id;
        *self.model.lock().unwrap() = model;
        Ok(())
    }

    pub(crate) fn live(&self, run: &Run) -> bool {
        run.session
            .as_ref()
            .is_some_and(|s| !matches!(s.status().state, RunState::Exited { .. }))
    }

    fn live_session(&self, run: &Run) -> CoreResult<Arc<dyn Session>> {
        match &run.session {
            Some(s) if self.live(run) => Ok(s.clone()),
            _ => Err(CoreError::new(
                ErrorKind::NotRunning,
                "the machine is not running",
            )),
        }
    }

    fn session(&self) -> CoreResult<Arc<dyn Session>> {
        let run = self.run.lock().unwrap();
        self.live_session(&run)
    }

    fn frames(&self) -> CoreResult<Arc<dyn FrameSource>> {
        let run = self.run.lock().unwrap();
        match (&run.frames, run.remote_display) {
            (Some(frames), _) => Ok(frames.clone()),
            (None, true) => Err(CoreError::new(
                ErrorKind::Unsupported,
                "this machine's display is a socket, which needs the display client",
            )),
            (None, false) => Err(CoreError::new(
                ErrorKind::NotRunning,
                "the machine has no display",
            )),
        }
    }

    fn heads(&self) -> Vec<HeadView> {
        let frames = self.run.lock().unwrap().frames.clone();
        frames.map_or_else(Vec::new, |frames| {
            frames
                .heads()
                .iter()
                .enumerate()
                .map(|(index, head)| HeadView {
                    index: index as u32,
                    width: head.width,
                    height: head.height,
                    seq: head.seq,
                    active: head.active,
                })
                .collect()
        })
    }

    fn track(&self, events: &[InputEvent]) {
        let mut held = self.held.lock().unwrap();
        for event in events {
            let sequence = held.sequence.wrapping_add(1);
            match *event {
                InputEvent::Key { key, down } => {
                    Held::track_press(&mut held.keys, key, down, sequence);
                }
                InputEvent::Button { button, down } => {
                    Held::track_press(&mut held.buttons, button, down, sequence);
                }
                _ => continue,
            }
            held.sequence = sequence;
        }
    }

    /// The stop asked for: this core's, a recent power button, or the runner's
    /// note of another process's (read once, at the exit).
    fn stop_requested(&self) -> Option<StopKind> {
        let mut run = self.run.lock().unwrap();
        let dir = self.dir.path();
        let note = run
            .exit_note
            .get_or_insert_with(|| origami_machine::control::read_exit(dir).unwrap_or_default());
        let asked = match note.requested.as_deref() {
            Some("force") => Some(StopKind::Force),
            Some(_) => Some(StopKind::Clean),
            None => None,
        };
        let button = run
            .power_button
            .filter(|at| at.elapsed() < POWER_BUTTON_PATIENCE)
            .map(|_| StopKind::Clean);
        run.stop_requested.or(asked).or(button)
    }

    fn view(&self) -> MachineView {
        let (phase, session, operation, frames, start_error, serial) = {
            let run = self.run.lock().unwrap();
            (
                run.phase,
                run.session.clone(),
                run.operation,
                run.frames.clone(),
                run.start_error.clone(),
                run.serial,
            )
        };
        let facts = session.as_ref().map(|s| s.status().state);
        let problem = if matches!(facts, Some(RunState::Paused)) {
            session.as_ref().and_then(|s| s.run_problem())
        } else {
            None
        };
        let requested = if matches!(facts, Some(RunState::Exited { .. })) {
            self.stop_requested()
        } else {
            None
        };
        let (exit_code, last_error) = match &facts {
            Some(RunState::Exited {
                code, last_error, ..
            }) => (*code, last_error.clone()),
            Some(RunState::Unknown(why)) => (None, Some(why.clone())),
            _ => (
                None,
                problem.map(|problem| match problem {
                    RunProblem::DiskWriteNoSpace => {
                        UiString::TheMachinePausedBecauseTheresNo.text().into()
                    }
                }),
            ),
        };
        let (exit_reason, exit_detail) = match &facts {
            Some(RunState::Exited {
                code,
                signal,
                last_error,
            }) => {
                let (reason, detail) = classify_exit(*code, *signal, last_error.clone(), requested);
                (Some(reason), detail)
            }
            _ => (None, None),
        };
        let (state, reason) = match (phase, &facts) {
            (Phase::Starting, _) => (MachineState::Starting, STARTING.to_string()),
            (Phase::Stopping, _) => (MachineState::Stopping, STOPPING.to_string()),
            (_, None) => (MachineState::NotRunning, NOT_RUNNING.to_string()),
            (_, Some(RunState::Running)) => {
                let blank = frames
                    .as_ref()
                    .filter(|frames| !frames.heads().iter().any(|h| h.active))
                    .and_then(|frames| frames.why_blank());
                let reason = match blank {
                    Some(why) => format!(
                        "The machine is running, with no picture: {}.",
                        why.trim_end_matches('.')
                    ),
                    None => RUNNING.to_string(),
                };
                (MachineState::Running, reason)
            }
            // The engine's program lives; the error says what it did not answer.
            (_, Some(RunState::Unknown(why))) => (
                MachineState::Running,
                format!("The machine's state is unknown: {why}"),
            ),
            (_, Some(RunState::Prelaunch | RunState::Paused)) => {
                (MachineState::Paused, PAUSED.to_string())
            }
            (_, Some(RunState::Exited { last_error, .. })) => {
                let how = match (&exit_reason, last_error, &exit_detail) {
                    (_, Some(error), _) => format!("The machine exited: {error}"),
                    (Some(ExitReason::GuestPoweredOff), ..) => SHUT_DOWN.into(),
                    (Some(ExitReason::HostStopped), ..) => STOPPED.into(),
                    (Some(ExitReason::Crashed), _, Some(how)) => {
                        format!("The machine ended: {how}.")
                    }
                    _ => ENDED.to_string(),
                };
                (MachineState::Exited, how)
            }
        };
        if !matches!(state, MachineState::Running | MachineState::Paused) {
            // A picture of a run that has ended is of no use to a view of the next one.
            *self.kept.lock().unwrap() = None;
        }
        let (product, has_display) = {
            let model = self.model.lock().unwrap();
            (model.product.clone(), model.has_display())
        };
        let heads = frames.as_ref().map_or_else(Vec::new, |frames| {
            frames
                .heads()
                .into_iter()
                .enumerate()
                .map(|(index, head)| HeadView {
                    index: index as u32,
                    width: head.width,
                    height: head.height,
                    seq: head.seq,
                    active: head.active,
                })
                .collect()
        });
        let resets = session.as_ref().map_or(0, |session| session.resets())
            + self.asked_resets.load(Ordering::Acquire);
        let blank =
            state == MachineState::Running && has_display && !heads.iter().any(|h| h.active);
        let no_picture = blank
            && (self.shared.timing.no_picture_after.is_none()
                || self.stage.lock().unwrap().no_picture_for((serial, resets)));
        let (connected, down_reason, total) = self.console.status();
        MachineView {
            key: self.key.clone(),
            name: self.name.clone(),
            product,
            engine: self.engine().info().id,
            has_display,
            state,
            no_picture,
            exit_code,
            exit_reason,
            exit_detail,
            last_error,
            problem,
            start_error,
            reason,
            heads,
            console: ConsoleView {
                connected,
                down_reason,
                total,
            },
            host_audio_muted: self.host_audio.user.load(Ordering::Acquire)
                && matches!(
                    state,
                    MachineState::Starting
                        | MachineState::Running
                        | MachineState::Paused
                        | MachineState::Stopping
                ),
            operation: operation
                .filter(|_| matches!(state, MachineState::Starting | MachineState::Stopping)),
        }
    }

    /// The engine has news: a new picture, or the exit.
    fn engine_woke(&self) {
        self.shared
            .slot
            .raise(&[EventKind::State, EventKind::Display]);
        let hooks = self.hooks.lock().unwrap().clone();
        for hook in hooks.iter() {
            (hook.run)();
        }
    }

    fn finish_operation(&self) {
        self.run.lock().unwrap().operation = None;
        self.shared.slot.raise(&[EventKind::State]);
    }

    fn plan_start(&self, model: &model::Machine) -> CoreResult<LaunchPlan> {
        if let Some(problem) = self.engine().validate(model, &self.dir).errors().next() {
            let missing = origami_machine::read_machine(self.dir.path())
                .ok()
                .and_then(|file| {
                    file.drive
                        .into_iter()
                        .find(|drive| {
                            !origami_machine::resolve(self.dir.path(), &drive.image).is_file()
                        })
                        .map(|drive| drive.kind)
                });
            return Err(super::error::plain_start(
                &self.name,
                CoreError::new(ErrorKind::Invalid, problem.message.clone()),
                missing.as_deref(),
                problem.kind == Some(origami_machine::error::Kind::Graphics),
            ));
        }
        let wiring = Wiring {
            display: DisplayRequest::Shared { gpu: None },
            name: format!("origami-{}", self.name),
            paused: false,
            shares: None,
            once: vec![],
        };
        self.engine()
            .plan(model, &self.dir, &wiring)
            .map_err(CoreError::engine)
    }

    fn engine(&self) -> Arc<dyn Engine> {
        self.engine.lock().unwrap().clone()
    }

    fn start_chosen(
        self: &Arc<Self>,
        control: &OpControl,
        engine: Option<&str>,
        stand_ins: &[String],
    ) -> CoreResult<()> {
        // A machine left running is only attached to, and its runner holds the lock.
        if engine.is_none() && super::core::left_running(self.dir.path()) {
            return self.launch(control);
        }
        {
            let _lock =
                origami_machine::control::lock_for_edit(self.dir.path(), "recovering a CD change")
                    .map_err(CoreError::machine)?;
            self.reconcile_start_media()?;
        }
        self.on_engine(engine, stand_ins, || self.launch(control))
    }

    /// Each drive's name and the title a person knows it by.
    fn drive_titles(&self) -> CoreResult<Vec<Named>> {
        let dir = self.dir.path();
        let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
        let named = |row: super::DriveRow| Named {
            id: row.name,
            title: row.title,
        };
        let rows = super::settings::drive_rows(dir, &file, false);
        Ok(rows.into_iter().map(named).collect())
    }

    fn fold_and_move(
        &self,
        control: &OpControl,
        engine: &str,
        drives: &[String],
    ) -> CoreResult<()> {
        let from = self.engine().info().id;
        let moves = from != engine;
        let from = super::engine_name(&from);
        let titles = self.drive_titles()?;
        let copied = |name: &str, done: u64, size: u64| {
            if control.is_cancelled() {
                return Err("the copy was cancelled".into());
            }
            if !done.is_multiple_of(4 << 20) && done != size {
                return Ok(());
            }
            let index = drives.iter().position(|drive| drive == name).unwrap_or(0);
            let part = done as f32 / size.max(1) as f32;
            control.fraction((index as f32 + part) / drives.len() as f32);
            let title = titles.iter().find(|drive| drive.id == name);
            let title = title.map_or(name, |drive| &drive.title);
            let (done, size) = (super::size_label(done), super::size_label(size));
            control.progress(format!("{title}: {done} of {size}"));
            Ok(())
        };
        let folds: Vec<_> = drives.iter().cloned().map(Change::FoldDrive).collect();
        let (current, dir) = (self.engine(), self.dir.path());
        // From here the disks are switched and Cancel is too late.
        let ready = || Ok(control.publish(|| Ok(()))?);
        crate::change::apply_changes_with(
            &*current,
            dir,
            &folds,
            |_| Ok(()),
            ready,
            |_| {},
            &copied,
        )
        .map_err(|error| {
            let mut error = CoreError::machine(error);
            if control.is_cancelled() {
                error.kind = ErrorKind::Cancelled;
            }
            let stays = match moves {
                true => format!(", and the machine stays on {from}"),
                false => String::new(),
            };
            error.message = format!("No disk was changed{stays}: {}", error.message);
            error
        })?;
        self.reload()?;
        if !moves {
            return Ok(());
        }
        self.on_engine(Some(engine), &[], || Ok(()))
            .map_err(|mut error| {
                let drives = titles.iter().filter(|drive| drives.contains(&drive.id));
                let drives: Vec<_> = drives.map(|drive| drive.title.as_str()).collect();
                error.message = format!(
                    "The machine now uses the copies of {}, but it stays on {from}: {}",
                    drives.join(", "),
                    error.message
                );
                error
            })
    }

    /// Put the machine on its engine and do `then`. If that fails the machine
    /// goes back, unless the guest wrote to it there.
    fn on_engine(
        &self,
        engine: Option<&str>,
        stand_ins: &[String],
        then: impl FnOnce() -> CoreResult<()>,
    ) -> CoreResult<()> {
        let engines: Vec<_> = self.shared.engines.iter().map(|e| &**e).collect();
        let mut chosen = crate::put_on_engine(&engines, self.dir.path(), engine, stand_ins)
            .map_err(CoreError::machine)?;
        for difference in &chosen.differences {
            eprintln!("note: {}", difference.message);
        }
        let before = self.engine();
        let now = self.shared.engines[chosen.engine].clone();
        let changed = now.info().id != before.info().id;
        if changed {
            *self.engine.lock().unwrap() = now;
        }
        let reloaded = if changed { self.reload() } else { Ok(()) };
        let result = reloaded.and_then(|()| then());
        if result.is_ok() {
            chosen.keep();
        } else if changed {
            let moved = engines[chosen.engine].info().id;
            drop(chosen);
            let left = origami_machine::read_machine(self.dir.path());
            if left.map_or(true, |file| file.engine.id != moved) {
                *self.engine.lock().unwrap() = before;
            }
            let _ = self.reload();
        }
        result
    }

    fn launch(self: &Arc<Self>, control: &OpControl) -> CoreResult<()> {
        let engine_id = self.engine().info().id;
        let android_policy = self.shared.android_memory.enforces(&engine_id);
        // A convenience setting must not keep the machine from starting.
        if let Err(error) = crate::apply_first_boot(self.engine().as_ref(), self.dir.path()) {
            eprintln!("warning: could not apply the first-boot settings: {error}");
        }
        let mut reservation = None;
        let plan = {
            if android_policy {
                // Reconcile again under the same lock as the fresh admission read.
                let _lock = origami_machine::control::lock_for_edit(
                    self.dir.path(),
                    "checking the machine before it starts",
                )
                .map_err(CoreError::machine)?;
                self.reconcile_start_media()?;
                let file =
                    origami_machine::read_machine(self.dir.path()).map_err(CoreError::machine)?;
                if file.engine.id != engine_id {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The machine's engine changed. Open the machine again before starting it.",
                    ));
                }
                let machines = self.engine().describe().map_err(CoreError::engine)?;
                let model =
                    model::Machine::from_file(&machines, &file).map_err(CoreError::machine)?;
                if !android_machines::is_supported_machine(&engine_id, &model.product) {
                    return Err(CoreError::new(
                        ErrorKind::Unsupported,
                        android_machines::unsupported_problem(),
                    ));
                }
                reservation = Some(
                    self.shared
                        .android_memory
                        .reserve(
                            &self.key,
                            model.boards().count() as u32,
                            model.memory.per_node_mib,
                        )
                        .map_err(|_| {
                            if self.shared.android_memory.memory().is_none() {
                                CoreError::new(
                                    ErrorKind::Invalid,
                                    AndroidError::OrigamiCouldntCheckTheMemoryAvailable.text(),
                                )
                            } else {
                                let message = not_enough_memory(&self.name);
                                CoreError::new(ErrorKind::Invalid, message)
                                    .with_fix(super::ErrorFix::OpenSettings)
                            }
                        })?,
                );
                let plan = self.plan_start(&model)?;
                *self.model.lock().unwrap() = model.clone();
                plan
            } else {
                let model = self.model.lock().unwrap().clone();
                self.plan_start(&model)?
            }
        };
        if control.is_cancelled() {
            return Err(CoreError::new(
                ErrorKind::Cancelled,
                "the start was cancelled",
            ));
        }
        let watch = if reservation.is_some() {
            Some(super::surface::prepare_watch(self).map_err(CoreError::from)?)
        } else {
            None
        };
        let weak: Weak<MachineInner> = Arc::downgrade(self);
        let session = self
            .engine()
            .launch_cancellable(
                plan,
                Arc::new(move |_| {
                    if let Some(machine) = weak.upgrade() {
                        machine.engine_woke();
                    }
                }),
                control.canceller(),
            )
            .map_err(|error| {
                if control.is_cancelled() {
                    CoreError::new(ErrorKind::Cancelled, "the start was cancelled")
                } else {
                    CoreError::engine(error)
                }
            })?;
        if let Some(lease) = &reservation {
            let weak = Arc::downgrade(&session);
            lease.watch(Arc::new(move || {
                weak.upgrade()
                    .is_none_or(|session| matches!(session.status().state, RunState::Exited { .. }))
            }));
        }
        let (frames, remote_display) = match session.display() {
            DisplayEndpoint::Frames(frames) => (Some(frames), false),
            DisplayEndpoint::Socket(_) => (None, true),
            DisplayEndpoint::None => (None, false),
        };
        self.console.reset();
        let opened = session
            .consoles()
            .into_iter()
            .find(|console| console.primary)
            .map(|console| session.open_console(&console.name));
        let has_frames = frames.is_some();
        let start = self.engine().starts_muted();
        let audio = &self.host_audio;
        audio
            .user
            .store(start == StartMute::User, Ordering::Release);
        audio
            .silenced
            .store(start == StartMute::Host, Ordering::Release);
        audio
            .engine
            .store(start != StartMute::No, Ordering::Release);
        {
            let mut run = self.run.lock().unwrap();
            // `stop` cancels under this lock: either it sees the cancel here or the session.
            if control.is_cancelled() {
                drop(run);
                let _ = session.stop(Stop::Force);
                return Err(CoreError::new(
                    ErrorKind::Cancelled,
                    "the start was cancelled",
                ));
            }
            run.session = Some(session);
            run.reservation = reservation;
            run.frames = frames;
            run.serial = RUNS.fetch_add(1, Ordering::Relaxed);
            *self.kept.lock().unwrap() = None;
            run.remote_display = remote_display;
        }
        // A wake that came before the frames were stored found nothing to take.
        if has_frames {
            self.engine_woke();
        }
        let serial = self.run.lock().unwrap().serial;
        if let Some(watch) = watch {
            if watch.send(serial).is_err() {
                eprintln!("warning: could not hand off the machine watcher");
                super::surface::spawn_watch(self, serial);
            }
        } else {
            super::surface::spawn_watch(self, serial);
        }
        *self.held.lock().unwrap() = Held::default();
        match opened {
            Some(Ok(io)) => self.attach_console(io),
            Some(Err(error)) => self.console.down(error.to_string()),
            None => self.console.down("the machine has no console".into()),
        }
        Ok(())
    }

    fn reconcile_start_media(&self) -> CoreResult<()> {
        media::reconcile(self.dir.path())?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        repair::reconcile(self.dir.path())?;
        Ok(())
    }

    fn attach_console(self: &Arc<Self>, io: Box<dyn ConsoleIo>) {
        let history = io.history_len();
        let (reader, writer) = match io.split() {
            Ok(halves) => halves,
            Err(error) => return self.console.down(error.to_string()),
        };
        self.console.connect(writer, history);
        let machine = self.clone();
        let spawned = std::thread::Builder::new()
            .name("origami-console".into())
            .spawn(move || {
                let console = machine.console.clone();
                console.pump(reader, || {
                    machine.shared.slot.raise(&[EventKind::Console]);
                });
                machine
                    .shared
                    .slot
                    .raise(&[EventKind::Console, EventKind::State]);
            });
        if let Err(error) = spawned {
            self.console.down(error.to_string());
        }
    }
}
