//! [`FakeEngine`]: an engine that runs no emulator, for tests of everything
//! above the engine boundary (the facade, the bindings, the front ends).
//!
//! It is deterministic and in-process. Its description has a few configurations;
//! a launched machine has synthetic frames that change when the test says
//! so, a console that prints a banner and then echoes what is written to it,
//! controls and media changes that are recorded, and an exit that the test
//! can cause with [`FakeSession::crash`]. The contract suite in
//! [`crate::contract`] passes on it.

use crate::{
    Capabilities, ConsoleInfo, ConsoleIo, ConsoleTransport, Control, CpuReading, CpuTimes,
    CursorInfo, Description, DiskFormat, DisplayEndpoint, DisplayKind, DisplayRequest,
    DriveFormats, DriveKind, Engine, EngineInfo, Facts, Frame, FrameSource, FrameUpdate, HeadInfo,
    IdentityKind, InputEvent, LaunchPlan, MachineId, Report, Result, RunProblem, RunState, Session,
    Stop, Wake, Wiring,
};
use origami_machine::control::{self, lock_to_start};
use origami_machine::dir::MachineDir;
use origami_machine::files::Texts;
use origami_machine::model::Machine;
use origami_machine::stores::FirmwareSet;
use origami_machine::{read_machine, Build, Drive};
use serde_json::json;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// The engine id, and the key of the engine's data in the description.
pub const ID: &str = "fake";

/// The one console of a fake session.
pub const CONSOLE: &str = "console";

const WIDTH: u32 = 64;
const HEIGHT: u32 = 48;

/// What the fake console prints when opened.
const BANNER: &[u8] = b"fake console\r\nlogin: ";

pub struct FakeEngine {
    id: String,
    /// The PROM it falls back on; the first fake has none.
    prom: Option<tempfile::NamedTempFile>,
    machines: Arc<Description>,
    next_id: AtomicU32,
    sessions: Mutex<Vec<Arc<FakeSession>>>,
    validations: AtomicU32,
    validate_hook: Mutex<Option<ValidateHook>>,
    launch_hook: Mutex<Option<LaunchHook>>,
    cancel_wait: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    start_mute: Mutex<crate::StartMute>,
}

/// Called with the number of each `validate` call; an error text fails it.
/// It may block, to hold a caller inside the call.
pub type ValidateHook = Arc<dyn Fn(u32) -> Option<String> + Send + Sync>;

/// Called at the start of each `launch`. It may block, to hold a start inside the call.
pub type LaunchHook = Arc<dyn Fn() + Send + Sync>;

impl Default for FakeEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeEngine {
    pub fn new() -> Self {
        Self {
            id: ID.into(),
            prom: None,
            machines: Arc::new(machines()),
            next_id: AtomicU32::new(1),
            sessions: Mutex::new(Vec::new()),
            validations: AtomicU32::new(0),
            validate_hook: Mutex::new(None),
            launch_hook: Mutex::new(None),
            cancel_wait: Mutex::new(None),
            start_mute: Mutex::new(crate::StartMute::No),
        }
    }

    /// Another engine, called `id`: it builds the same machines but for what
    /// `change` makes of them, and brings its own PROM.
    pub fn second(id: &str, change: impl FnOnce(&mut Description)) -> Self {
        let mut engine = Self::new();
        let mut machines = machines();
        machines.engine = id.into();
        change(&mut machines);
        engine.id = id.into();
        engine.prom = Some(tempfile::NamedTempFile::new().expect("a temporary PROM"));
        engine.machines = Arc::new(machines);
        engine
    }

    /// Run `hook` at the start of every later `launch`.
    pub fn set_launch_hook(&self, hook: LaunchHook) {
        *self.launch_hook.lock().unwrap() = Some(hook);
    }

    /// Make later launches wait for a cancel, as for a machine that never
    /// answers. The receiver hears each launch begin waiting.
    pub fn wait_for_cancel_in_launch(&self) -> std::sync::mpsc::Receiver<()> {
        let (waiting, heard) = std::sync::mpsc::channel();
        *self.cancel_wait.lock().unwrap() = Some(waiting);
        heard
    }

    /// Run `hook` on every later `validate`, numbered from the count so far.
    pub fn set_validate_hook(&self, hook: ValidateHook) {
        *self.validate_hook.lock().unwrap() = Some(hook);
    }

    /// Whether later launches start with host audio muted.
    pub fn set_start_mute(&self, mute: crate::StartMute) {
        *self.start_mute.lock().unwrap() = mute;
    }

    /// How many times `validate` has been called.
    pub fn validations(&self) -> u32 {
        self.validations.load(Ordering::SeqCst)
    }

    /// Every session launched so far, oldest first, for a test to drive.
    pub fn sessions(&self) -> Vec<Arc<FakeSession>> {
        self.sessions.lock().unwrap().clone()
    }

    /// The most recent session launched from the machine directory `dir`.
    pub fn session_in(&self, dir: &Path) -> Option<Arc<FakeSession>> {
        let sessions = self.sessions.lock().unwrap();
        sessions.iter().rev().find(|s| s.dir == dir).cloned()
    }
}

/// One head on one or two nodes, two heads, none, and one 1280x1024 head
/// so a front end can lay out a workstation-sized picture.
fn machines() -> Description {
    let machine = |name: &str, processor: &str| {
        json!({
            "name": name,
            "hostid-source": "text",
            "processors": [{
                "id": processor, "default": true, "cpu-type": "FAKE1", "clock-hz": 100_000_000,
                "cache-mib": 1, "cpus-per-node": [1],
                "memory": {"accepted-mib": [64, 128, 256], "default-mib": 128},
            }],
        })
    };
    let configuration = |name: &str, processor: &str, population: &[u32], heads: u32| {
        json!({
            "machine": name,
            "population": population,
            "processor": processor,
            "stores": [
                {"name": "nvram0", "size": 256, "initial": "zero"},
                {"name": "flash0", "size": 4096, "initial": "boot-prom"},
            ],
            "scsi-buses": [{"bus": "scsi.0", "targets": [1, 2, 3, 4]}],
            "serial-lines": [
                {"kind": "console", "node": 0, "chardev": "ttyS0", "serial": 0},
                {"kind": "second-port", "node": 0, "chardev": "ttyS1", "serial": 1},
            ],
            "engine": {ID: {"heads": heads, "display": heads > 0}},
        })
    };
    let one = |name: &str, heads: u32| configuration(name, "fake-cpu", &[1], heads);
    let mut blank = one("fakeblank", 1);
    blank["engine"][ID]["start-blank"] = json!(true);
    blank["graphics"] = json!({
        "max-pipes": 1,
        "headless": false,
        "slots": [{
            "name": "display",
            "description": "Synthetic display",
            "placement": [],
            "default": {"family": "fake", "product": "fake-graphics", "settings": []},
            "changeable": false,
            "families": [{
                "family": "fake", "device": "fake",
                "products": [{
                    "product": "fake-graphics",
                    "description": "Starts before its first frame",
                    "fidelity": "synthetic", "settings": [],
                }],
            }],
        }],
    });
    let mut origin200 = one("origin200", 0);
    let bus = json!({"bus": "scsi.1", "targets": [1, 2]});
    origin200["scsi-buses"].as_array_mut().unwrap().push(bus);
    let mut big = one("fakebig", 1);
    big["engine"][ID]["size"] = json!([1280, 1024]);
    let names = ["fake", "fakeview", "fakeblind", "fakeblank", "fakebig"];
    let mut machines = names.map(|name| machine(name, "fake-cpu")).to_vec();
    // The product of the format 4 machine fixtures, so they can be upgraded here.
    machines.push(machine("origin200", "fake-cpu"));
    // An Indy, whose last IRIX is 6.5.22, with the processor its preset names.
    machines.push(machine("indy", "r4400-150mhz"));
    // One of several modules, to change.
    let mut rack = machine("fakerack", "fake-cpu");
    rack["modules"] = json!(["fake-node", "fake-io"]);
    machines.push(rack);
    let rack = |listed: bool, places: &[&str], cables: serde_json::Value| {
        let nodes = places.iter();
        let nodes = nodes.map(|at| json!({"type": "fake-node", "at": at, "nodes": [1]}));
        let io = json!({"type": "fake-io", "at": "001i14"});
        let mut whole = configuration("fakerack", "fake-cpu", &vec![1; places.len()], 1);
        whole["listed"] = json!(listed);
        whole["modules"] = nodes.chain([io]).collect();
        whole["cables"] = cables;
        whole
    };
    let xio = json!({"ends": ["001c04/xio", "001i14/a"]});
    let link = json!({"ends": ["001c04/link", "001c07/link"]});
    let module = |name: &str, letter: &str, nodes: u32, ports: &[&str]| {
        json!({
            "name": name, "description": name, "letter": letter, "nodes": nodes,
            "ports": ports, "processors": [],
        })
    };
    let reply = json!({
        "machines": machines,
        "modules": [
            module("fake-node", "c", 1, &["link", "xio"]),
            module("fake-io", "i", 0, &["a"]),
        ],
        "configurations": [
            one("fake", 1),
            configuration("fake", "fake-cpu", &[1, 1], 1),
            one("fakeview", 2),
            one("fakeblind", 0),
            blank,
            big,
            origin200,
            configuration("indy", "r4400-150mhz", &[1], 0),
            rack(false, &["001c04"], json!([xio])),
            rack(true, &["001c04"], json!([xio])),
            rack(true, &["001c04", "001c07"], json!([xio, link])),
        ],
    });
    Description::read(ID, reply).expect("the fake description is well formed")
}

fn heads_of(build: &Build) -> u32 {
    build.engine[ID]["heads"].as_u64().unwrap_or(1) as u32
}

fn size_of(build: &Build) -> serde_json::Value {
    build.engine[ID]
        .get("size")
        .cloned()
        .unwrap_or(json!([WIDTH, HEIGHT]))
}

impl Engine for FakeEngine {
    fn starts_muted(&self) -> crate::StartMute {
        *self.start_mute.lock().unwrap()
    }

    fn info(&self) -> EngineInfo {
        EngineInfo {
            id: self.id.clone(),
            version: Some("fake".into()),
            source: None,
            program: None,
            capabilities: Capabilities {
                display: DisplayKind::InProcess,
                max_heads: 2,
                gpu_regions: false,
                host_dns: false,
                controls: vec![
                    Control::Reset,
                    Control::PowerButton,
                    Control::Nmi,
                    Control::Pause,
                    Control::Resume,
                ],
                disk_formats: vec![
                    DriveFormats {
                        kind: DriveKind::Disk,
                        formats: vec![DiskFormat::Raw],
                        preferred: DiskFormat::Raw,
                    },
                    DriveFormats {
                        kind: DriveKind::Cdrom,
                        formats: vec![DiskFormat::Raw],
                        preferred: DiskFormat::Raw,
                    },
                ],
                console: ConsoleTransport::RawTcp,
                identity: IdentityKind::Qemu,
                attach: false,
                audio: vec![],
            },
        }
    }

    fn describe(&self) -> Result<Arc<Description>> {
        Ok(self.machines.clone())
    }

    fn firmware(
        &self,
        _offering: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<FirmwareSet> {
        let own = self.prom.as_ref().map(|prom| prom.path());
        let boot_prom = boot_prom.or(own).ok_or("supply --prom FILE")?;
        Ok(FirmwareSet {
            boot_prom: boot_prom.into(),
            io_prom: io_prom.map(Into::into),
        })
    }

    fn validate(&self, m: &Machine, dir: &MachineDir) -> Report {
        let mut report = Report::default();
        let call = self.validations.fetch_add(1, Ordering::SeqCst) + 1;
        let hook = self.validate_hook.lock().unwrap().clone();
        if let Some(error) = hook.and_then(|hook| hook(call)) {
            report.push(crate::Severity::Error, error);
            return report;
        }
        if m.engine.id != self.id {
            report.push(
                crate::Severity::Error,
                format!("the machine is for {}, not {}", m.engine.id, self.id),
            );
        }
        let build = match self.machines.build(&m.to_file().machine) {
            Ok(build) => build,
            Err(error) => {
                report.push(crate::Severity::Error, error.to_string());
                return report;
            }
        };
        if !build.memory.accepted.contains(&m.memory.per_node_mib) {
            report.push(
                crate::Severity::Error,
                format!("{} MiB per node is not offered", m.memory.per_node_mib),
            );
        }
        for item in &build.stores {
            if !dir.state().join(item.file()).is_file() {
                report.push(
                    crate::Severity::Error,
                    format!("missing machine state {}", item.name),
                );
            }
        }
        let mut taken = Vec::new();
        for drive in &m.drives {
            let spot = (drive.bus, drive.target);
            let known = build
                .scsi_bus(drive.bus)
                .is_some_and(|bus| bus.targets.contains(&drive.target));
            if !known {
                report.push(
                    crate::Severity::Error,
                    format!(
                        "unsupported SCSI target {} on bus {}",
                        drive.target, drive.bus
                    ),
                );
            } else if taken.contains(&spot) {
                report.push(
                    crate::Severity::Error,
                    format!(
                        "duplicate SCSI target {} on bus {}",
                        drive.target, drive.bus
                    ),
                );
            }
            taken.push(spot);
            if !dir.resolve(&drive.image).is_file() {
                report.push(
                    crate::Severity::Error,
                    format!("missing drive image {}", drive.image),
                );
            }
        }
        report
    }

    fn guest_writes(&self, dir: &MachineDir, drive: &Drive) -> Vec<PathBuf> {
        dir.guest_writes(&format!("{}-overlays", self.id), &[], drive)
    }

    fn prepare_stores(&self, o: &Build, proms: &FirmwareSet, state: &Path) -> Result<()> {
        for prom in std::iter::once(&proms.boot_prom).chain(&proms.io_prom) {
            if !prom.is_file() {
                return Err(format!("cannot read {}", prom.display()).into());
            }
        }
        fs::create_dir(state)?;
        let result = o
            .stores
            .iter()
            .try_for_each(|item| fs::File::create(state.join(item.file()))?.set_len(item.size));
        if let Err(error) = result {
            let _ = fs::remove_dir_all(state);
            return Err(error.into());
        }
        Ok(())
    }

    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        let mut name = stem.as_os_str().to_owned();
        name.push(".");
        name.push(DiskFormat::Raw.extension());
        let path = PathBuf::from(name);
        if path.exists() {
            return Err(format!("disk exists: {}", path.display()).into());
        }
        fs::File::create(&path)?.set_len(size_mib << 20)?;
        Ok(path)
    }

    fn plan(&self, m: &Machine, dir: &MachineDir, w: &Wiring) -> Result<LaunchPlan> {
        let build = &self.machines.build(&m.to_file().machine)?;
        let removable: Vec<&str> = m
            .drives
            .iter()
            .filter(|drive| drive.kind == "cdrom")
            .map(|drive| drive.name.as_str())
            .collect();
        Ok(LaunchPlan::new(
            &self.id,
            dir.path().to_path_buf(),
            json!({
                "heads": heads_of(build),
                "size": size_of(build),
                "start-blank": build.engine[ID]["start-blank"].as_bool().unwrap_or(false),
                "memory_mib": m.memory.per_node_mib,
                "name": w.name,
                "paused": w.paused,
                "display": !matches!(w.display, DisplayRequest::None),
                "removable": removable,
                "machine": read_machine(dir.path()).ok().map(|file| Texts::of(&file)).transpose()?,
            }),
        ))
    }

    fn launch_cancellable(
        &self,
        plan: LaunchPlan,
        wake: Wake,
        cancelled: crate::Cancelled,
    ) -> Result<Arc<dyn Session>> {
        if let Some(waiting) = self.cancel_wait.lock().unwrap().clone() {
            let _ = waiting.send(());
            while !cancelled() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            return Err("the start was cancelled".into());
        }
        self.launch(plan, wake)
    }

    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>> {
        let hook = self.launch_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook();
        }
        if plan.engine() != self.id {
            return Err(format!("a {} plan is not a fake plan", plan.engine()).into());
        }
        let payload = plan.payload();
        let read: Option<Texts> = serde_json::from_value(payload["machine"].clone())?;
        // A machine another process runs is joined, as the real engines do.
        let joined = control::read(plan.dir()).is_ok() && control::is_locked(plan.dir())?;
        if let Some(read) = read.filter(|_| !joined) {
            lock_to_start(plan.dir(), plan.dir(), &read.parse()?)?;
        }
        let heads = payload["heads"].as_u64().unwrap_or(1) as usize;
        let dim = |i: usize, or: u32| payload["size"][i].as_u64().map_or(or, |v| v as u32);
        let size = (dim(0, WIDTH), dim(1, HEIGHT));
        let start_blank = payload["start-blank"].as_bool().unwrap_or(false);
        let removable = payload["removable"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|name| name.as_str().map(str::to_owned))
            .collect();
        let state = if payload["paused"].as_bool() == Some(true) {
            RunState::Prelaunch
        } else {
            RunState::Running
        };
        let console = Arc::new(ConsoleCore::default());
        console.write_out(BANNER);
        let session = Arc::new(FakeSession {
            ignores_stop: AtomicBool::new(false),
            stop_ask_error: Mutex::new(None),
            id: MachineId(self.next_id.fetch_add(1, Ordering::Relaxed)),
            dir: plan.dir().to_path_buf(),
            wake,
            has_display: payload["display"].as_bool() == Some(true),
            frames: Arc::new(Frames::new(heads, size, start_blank)),
            console,
            console_taken: AtomicBool::new(false),
            removable,
            born: std::time::Instant::now(),
            started: std::time::SystemTime::now(),
            resets: AtomicU32::new(0),
            run_info_reads: AtomicU32::new(0),
            process_times_fail: AtomicBool::new(false),
            host_audio_muted: AtomicBool::new(self.starts_muted() != crate::StartMute::No),
            record: Mutex::new(Record {
                state,
                problem: None,
                controls: vec![],
                media: vec![],
                screendumps: vec![],
                input: vec![],
            }),
        });
        self.sessions.lock().unwrap().push(session.clone());
        Ok(session)
    }
}

/// What a session was asked to do, and where it stands.
struct Record {
    state: RunState,
    problem: Option<RunProblem>,
    controls: Vec<Control>,
    media: Vec<(String, Option<PathBuf>)>,
    screendumps: Vec<(usize, PathBuf)>,
    input: Vec<InputEvent>,
}

pub struct FakeSession {
    ignores_stop: AtomicBool,
    stop_ask_error: Mutex<Option<String>>,
    id: MachineId,
    dir: PathBuf,
    wake: Wake,
    has_display: bool,
    frames: Arc<Frames>,
    console: Arc<ConsoleCore>,
    console_taken: AtomicBool,
    removable: Vec<String>,
    record: Mutex<Record>,
    born: std::time::Instant,
    started: std::time::SystemTime,
    resets: AtomicU32,
    run_info_reads: AtomicU32,
    process_times_fail: AtomicBool,
    host_audio_muted: AtomicBool,
}

impl FakeSession {
    /// Whether the host asked for this machine's output to be silenced.
    pub fn host_audio_muted(&self) -> bool {
        self.host_audio_muted.load(Ordering::Acquire)
    }

    pub fn pause_for_problem(&self, problem: RunProblem) {
        let mut record = self.record.lock().unwrap();
        record.state = RunState::Paused;
        record.problem = Some(problem);
        drop(record);
        (self.wake)(self.id);
    }

    pub fn set_lit(&self, lit: bool) {
        self.frames.blank.store(!lit, Ordering::Release);
        (self.wake)(self.id);
    }

    /// Make reading the process's CPU time fail, as it does when the process just exited.
    pub fn fail_process_times(&self, fail: bool) {
        self.process_times_fail.store(fail, Ordering::Release);
    }

    /// How many times the front end asked how the engine was started.
    pub fn run_info_reads(&self) -> u32 {
        self.run_info_reads.load(Ordering::Acquire)
    }

    pub fn reset_guest(&self) {
        self.resets.fetch_add(1, Ordering::AcqRel);
        (self.wake)(self.id);
    }

    /// Change the picture of every head: the next `take_frame` of each
    /// returns a frame, and the session's `Wake` is called.
    pub fn advance_frame(&self) {
        self.frames.advance();
        (self.wake)(self.id);
    }

    /// Whether the front end last told the frame source it is shown.
    pub fn frames_visible(&self) -> bool {
        self.frames.visible.load(Ordering::Acquire)
    }

    /// The guest shows a cursor: 8 by 8 opaque white, hot spot at its top
    /// left, with its hot spot at (`x`, `y`) in the picture.
    pub fn show_cursor(&self, x: i32, y: i32) {
        *self.frames.cursor.lock().unwrap() = Some((x, y));
        (self.wake)(self.id);
    }

    /// A clean stop is not acted on: it blocks until the session is forced
    /// or exits, as a guest that ignores the request does.
    pub fn ignore_clean_stop(&self) {
        self.ignores_stop.store(true, Ordering::Release);
    }

    /// Make telling the machine to quit fail with `message`.
    pub fn fail_stop_ask(&self, message: &str) {
        *self.stop_ask_error.lock().unwrap() = Some(message.into());
    }

    /// The guest dies with `code`, having said `message` last.
    pub fn crash(&self, code: i32, message: &str) {
        self.exit(Some(code), None, Some(message.into()));
    }

    /// The guest shuts itself down.
    pub fn shut_down(&self) {
        self.exit(Some(0), None, None);
    }

    /// The guest's program is gone and left no word of how.
    pub fn vanish(&self) {
        self.exit(None, None, None);
    }

    /// The guest's program is killed by `signal`.
    pub fn kill(&self, signal: i32) {
        self.exit(None, Some(signal), None);
    }

    /// Text the guest prints on its console.
    pub fn say(&self, text: &str) {
        self.console.write_out(text.as_bytes());
    }

    /// What the host has written to the console so far.
    pub fn typed(&self) -> Vec<u8> {
        self.console.inner.lock().unwrap().typed.clone()
    }

    /// The controls sent, in order.
    pub fn controls(&self) -> Vec<Control> {
        self.record.lock().unwrap().controls.clone()
    }

    /// The media changes made, in order: the drive and the image, None for
    /// an eject.
    pub fn media_changes(&self) -> Vec<(String, Option<PathBuf>)> {
        self.record.lock().unwrap().media.clone()
    }

    /// The input events sent, in order.
    pub fn input(&self) -> Vec<InputEvent> {
        self.record.lock().unwrap().input.clone()
    }

    pub fn screendumps(&self) -> Vec<(usize, PathBuf)> {
        self.record.lock().unwrap().screendumps.clone()
    }

    fn exit(&self, code: Option<i32>, signal: Option<i32>, last_error: Option<String>) {
        {
            let mut record = self.record.lock().unwrap();
            if matches!(record.state, RunState::Exited { .. }) {
                return;
            }
            record.problem = None;
            record.state = RunState::Exited {
                code,
                signal,
                last_error,
            };
        }
        self.console.close();
        (self.wake)(self.id);
    }

    fn running(&self) -> Result<()> {
        match self.record.lock().unwrap().state {
            RunState::Exited { .. } => Err("the machine has exited".into()),
            _ => Ok(()),
        }
    }
}

impl Session for FakeSession {
    fn id(&self) -> MachineId {
        self.id
    }

    fn display(&self) -> DisplayEndpoint {
        if self.has_display {
            DisplayEndpoint::Frames(self.frames.clone())
        } else {
            DisplayEndpoint::None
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
        Ok(Box::new(FakeConsole(self.console.clone())))
    }

    fn control(&self, c: Control) -> Result<()> {
        self.running()?;
        let mut record = self.record.lock().unwrap();
        record.controls.push(c);
        match c {
            Control::Pause => record.state = RunState::Paused,
            Control::Resume => {
                record.state = RunState::Running;
                record.problem = None;
            }
            Control::Reset | Control::Nmi | Control::PowerButton => {}
        }
        drop(record);
        // The power button makes the guest shut down and exit.
        if c == Control::PowerButton {
            self.exit(Some(0), None, None);
        }
        Ok(())
    }

    fn set_host_audio_muted(&self, muted: bool) -> Result<()> {
        self.running()?;
        self.host_audio_muted.store(muted, Ordering::Release);
        Ok(())
    }

    fn can_mute_host_audio(&self) -> bool {
        true
    }

    fn send_input(&self, events: &[InputEvent]) -> Result<()> {
        self.running()?;
        self.record.lock().unwrap().input.extend_from_slice(events);
        Ok(())
    }

    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()> {
        self.running()?;
        if !self.removable.iter().any(|name| name == drive) {
            return Err(format!("{drive} is not a removable drive of this machine").into());
        }
        let mut record = self.record.lock().unwrap();
        record.media.push((drive.into(), image.map(Into::into)));
        Ok(())
    }

    fn screendump(&self, head: usize, path: &Path) -> Result<()> {
        self.running()?;
        let ppm = self.frames.ppm(head).ok_or("no such head")?;
        fs::write(path, ppm)?;
        self.record
            .lock()
            .unwrap()
            .screendumps
            .push((head, path.into()));
        Ok(())
    }

    fn ask_stop(&self) -> Result<()> {
        match &*self.stop_ask_error.lock().unwrap() {
            Some(message) => Err(message.clone().into()),
            None => Ok(()),
        }
    }

    fn stop(&self, how: Stop) -> Result<()> {
        match how {
            Stop::Clean { .. } if self.ignores_stop.load(Ordering::Acquire) => {
                while !matches!(self.record.lock().unwrap().state, RunState::Exited { .. }) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            Stop::Clean { .. } => self.exit(Some(0), None, None),
            Stop::Force => self.exit(None, Some(9), None),
        }
        Ok(())
    }

    fn status(&self) -> Facts {
        let state = self.record.lock().unwrap().state.clone();
        Facts { state, pid: None }
    }

    fn run_problem(&self) -> Option<RunProblem> {
        self.record.lock().unwrap().problem
    }

    fn resets(&self) -> u32 {
        self.resets.load(Ordering::Acquire)
    }

    fn run_info(&self) -> crate::RunInfo {
        self.run_info_reads.fetch_add(1, Ordering::AcqRel);
        crate::RunInfo {
            version: Some("0.1".into()),
            started: Some(self.started),
            command_line: vec![
                "fake-engine".into(),
                "-drive".into(),
                format!("file={}/drives/disk0.img", self.dir.display()),
                "-netdev".into(),
                "user,net=10.98.0.0/24,hostfwd=tcp:127.0.0.1:2222-:22".into(),
            ],
        }
    }

    /// The whole process at a steady 90% user and 20% system: 1.1 CPUs, more than
    /// the emulated CPUs' 105%, as a real engine's other threads make it.
    fn process_times(&self) -> Result<Option<CpuTimes>> {
        if self.process_times_fail.load(Ordering::Acquire) {
            return Err("the process cannot be read".into());
        }
        let up = self.born.elapsed();
        Ok(Some(CpuTimes {
            user: up.mul_f64(0.90),
            sys: up.mul_f64(0.20),
        }))
    }

    /// Two CPUs at a steady 30% user and 10% system, and 60% and 5%.
    fn cpu_times(&self) -> Result<CpuReading> {
        let up = self.born.elapsed();
        let at = |user: f64, sys: f64| CpuTimes {
            user: up.mul_f64(user),
            sys: up.mul_f64(sys),
        };
        Ok(CpuReading::Times(vec![at(0.30, 0.10), at(0.60, 0.05)]))
    }
}

/// The synthetic pictures: every head is `size`, and pixel (x, y) at
/// picture number `seq` is the bytes `[seq, y, x, 0]`.
struct Frames {
    size: (u32, u32),
    heads: Mutex<Vec<HeadState>>,
    cursor: Mutex<Option<(i32, i32)>>,
    visible: AtomicBool,
    blank: AtomicBool,
}

struct HeadState {
    seq: u64,
    taken: u64,
    sent: bool,
}

impl Frames {
    fn new(heads: usize, size: (u32, u32), start_blank: bool) -> Self {
        Self {
            size,
            cursor: Mutex::new(None),
            visible: AtomicBool::new(true),
            blank: AtomicBool::new(false),
            heads: Mutex::new(
                (0..heads)
                    .map(|_| HeadState {
                        seq: u64::from(!start_blank),
                        taken: 0,
                        sent: false,
                    })
                    .collect(),
            ),
        }
    }

    fn advance(&self) {
        for head in self.heads.lock().unwrap().iter_mut() {
            head.seq += 1;
        }
    }

    fn fill(&self, seq: u64, pixels: &mut Vec<u8>) {
        pixels.clear();
        for y in 0..self.size.1 {
            for x in 0..self.size.0 {
                pixels.extend_from_slice(&[seq as u8, y as u8, x as u8, 0]);
            }
        }
    }

    fn ppm(&self, head: usize) -> Option<Vec<u8>> {
        let seq = self.heads.lock().unwrap().get(head)?.seq;
        if seq == 0 {
            return None;
        }
        let mut pixels = Vec::new();
        self.fill(seq, &mut pixels);
        let mut ppm = format!("P6\n{} {}\n255\n", self.size.0, self.size.1).into_bytes();
        for bgrx in pixels.as_chunks::<4>().0 {
            ppm.extend_from_slice(&[bgrx[2], bgrx[1], bgrx[0]]);
        }
        Some(ppm)
    }
}

impl FrameSource for Frames {
    fn heads(&self) -> Vec<HeadInfo> {
        self.heads
            .lock()
            .unwrap()
            .iter()
            .map(|head| HeadInfo {
                width: self.size.0,
                height: self.size.1,
                seq: head.seq,
                active: head.seq != 0,
            })
            .collect()
    }

    fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::Release);
    }

    fn lit(&self, head: usize) -> Option<bool> {
        let heads = self.heads.lock().unwrap();
        Some(heads.get(head)?.seq != 0 && !self.blank.load(Ordering::Acquire))
    }

    fn why_blank(&self) -> Option<String> {
        let heads = self.heads.lock().unwrap();
        if heads.is_empty() {
            Some("the fake display has no head".into())
        } else if heads.iter().all(|head| head.seq == 0) {
            Some("the fake display is waiting for its first frame".into())
        } else {
            None
        }
    }

    fn cursor(&self, _head: usize, known_gen: u32) -> Option<CursorInfo> {
        let (x, y) = (*self.cursor.lock().unwrap())?;
        Some(CursorInfo {
            on: true,
            x,
            y,
            hot_x: 0,
            hot_y: 0,
            width: 8,
            height: 8,
            gen: 1,
            image: (known_gen != 1).then(|| vec![0xff; 8 * 8 * 4]),
        })
    }

    fn take_frame(&self, head: usize, pixels: &mut Vec<u8>) -> Option<Frame> {
        let mut heads = self.heads.lock().unwrap();
        let state = heads.get_mut(head)?;
        if state.taken == state.seq {
            return None;
        }
        let resized = !state.sent;
        state.sent = true;
        state.taken = state.seq;
        self.fill(state.seq, pixels);
        Some(Frame::Rows(FrameUpdate {
            seq: state.seq,
            width: self.size.0,
            height: self.size.1,
            runs: vec![(0, self.size.1)],
            resized,
        }))
    }
}

#[derive(Default)]
struct ConsoleCore {
    inner: Mutex<ConsoleBuffer>,
    ready: Condvar,
}

#[derive(Default)]
struct ConsoleBuffer {
    out: VecDeque<u8>,
    typed: Vec<u8>,
    closed: bool,
}

impl ConsoleCore {
    fn write_out(&self, bytes: &[u8]) {
        self.inner.lock().unwrap().out.extend(bytes);
        self.ready.notify_all();
    }

    fn close(&self) {
        self.inner.lock().unwrap().closed = true;
        self.ready.notify_all();
    }
}

/// The host's end of the fake console: reads block until the guest has
/// output, and end when the guest is gone; writes are echoed.
struct FakeConsole(Arc<ConsoleCore>);

impl ConsoleIo for FakeConsole {
    fn split(self: Box<Self>) -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
        Ok((Box::new(FakeConsole(self.0.clone())), self))
    }
}

impl Read for FakeConsole {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut inner = self.0.inner.lock().unwrap();
        while inner.out.is_empty() && !inner.closed {
            inner = self.0.ready.wait(inner).unwrap();
        }
        let count = buf.len().min(inner.out.len());
        for (slot, byte) in buf.iter_mut().zip(inner.out.drain(..count)) {
            *slot = byte;
        }
        Ok(count)
    }
}

impl Write for FakeConsole {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        {
            let mut inner = self.0.inner.lock().unwrap();
            inner.typed.extend_from_slice(buf);
            inner.out.extend(buf);
        }
        self.0.ready.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
