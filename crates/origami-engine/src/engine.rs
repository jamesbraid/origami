//! The interface between the product and a machine emulator.
//!
//! An [`Engine`] knows what machines it can run and how to prepare, check,
//! plan and launch one. Launching gives a [`Session`], the live machine.
//! Engines own their threads; every method may be called from any thread.

use crate::{
    Cancelled, Capabilities, ConsoleInfo, ConsoleIo, Control, CpuReading, Description,
    DisplayEndpoint, Facts, InputEvent, LaunchPlan, MachineId, Report, Result, RunInfo, RunProblem,
    Stop, Wake, Wiring,
};
use origami_machine::dir::MachineDir;
use origami_machine::model::Machine;
use origami_machine::stores::FirmwareSet;
use origami_machine::{describe, Build, Drive};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What an engine says about itself, without starting anything.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineInfo {
    /// `qemu`, `iris`, `fake`: the key of the engine's data in the description.
    pub id: String,
    /// The engine program's version as a person reads it, where it is known
    /// without running the program (see [`Engine::program_version`]).
    pub version: Option<String>,
    /// The full tag or commit `version` abbreviates, where it does.
    pub source: Option<String>,
    /// The engine's own executable, where it has one.
    pub program: Option<PathBuf>,
    pub capabilities: Capabilities,
}

/// How a launched machine's host audio starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMute {
    No,
    /// Muted because the person asked for it.
    User,
    /// Silenced by the host app, which lifts it itself once it can play audio.
    Host,
}

pub trait Engine: Send + Sync {
    fn info(&self) -> EngineInfo;

    /// The engine program's version, which may mean running it: call off the
    /// UI thread, and never from `info`. `None` when it will not say.
    fn program_version(&self) -> Option<String> {
        self.info().version
    }

    /// What this engine can build. The first call may start a program, so a
    /// caller keeps the result.
    fn describe(&self) -> Result<Arc<Description>>;

    /// The firmware images that create `build`'s stores: the files given,
    /// else the engine's verified downloads of the kinds it reads.
    fn firmware(
        &self,
        build: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<FirmwareSet>;

    /// Check `m` against the rules every engine shares and the engine's own.
    /// Reads the machine directory, never writes it.
    fn validate(&self, m: &Machine, dir: &MachineDir) -> Report;

    /// What this engine refuses in `m`, resolved as `build`, beyond what its
    /// description says. May start a program.
    fn problems(&self, _m: &Machine, _build: &Build) -> Vec<describe::Problem> {
        vec![]
    }

    /// Where this engine holds guest writes to `drive` outside its image, which
    /// no other engine sees: an overlay's folder, or a file beside the image.
    fn guest_writes(&self, _dir: &MachineDir, _drive: &Drive) -> Vec<PathBuf> {
        vec![]
    }

    /// Refuse a create this engine cannot finish, before it downloads
    /// anything. Reads nothing of the machine.
    fn preflight_create(&self) -> Result<()> {
        Ok(())
    }

    /// Refuse engine options in `m` that would cut the product off from the
    /// machine, without the rest of [`Engine::validate`].
    fn check_options(&self, _m: &Machine) -> Result<()> {
        Ok(())
    }

    /// Write every store of `o` into the directory `state`, which this call
    /// creates, or none of them.
    fn prepare_stores(&self, o: &Build, proms: &FirmwareSet, state: &Path) -> Result<()>;

    /// The stores of the stopped machine in `dir` that hold its station
    /// address, each with what it holds once that is `mac`.
    fn with_station_address(
        &self,
        _dir: &Path,
        _build: &Build,
        _mac: &str,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        Ok(vec![])
    }

    /// Create an empty disk of `size_mib` MiB in the engine's preferred
    /// format, at `stem` plus that format's extension, and return its path.
    /// Refuses a path that exists.
    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf>;

    /// Rebind an imported overlay after its base copy has been verified.
    fn rebind_imported_overlay(
        &self,
        _overlay: &Path,
        _old_base: &Path,
        _base: &Path,
    ) -> Result<()> {
        Err("this engine cannot migrate disk overlays".into())
    }

    /// What a launch would run. Pure: equal inputs give equal plans, and
    /// nothing on disk or in the network is touched.
    fn plan(&self, m: &Machine, dir: &MachineDir, w: &Wiring) -> Result<LaunchPlan>;

    /// Whether a machine this engine launches starts with host audio muted,
    /// and whose choice that is.
    fn starts_muted(&self) -> StartMute {
        StartMute::No
    }

    /// Start the machine `plan` describes and return once it answers.
    /// `wake` is called from an engine thread when the session has news,
    /// including its exit.
    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>>;

    /// [`launch`](Engine::launch) that fails, with the machine stopped, once
    /// `cancelled` is true. An engine that waits for its machine overrides it.
    fn launch_cancellable(
        &self,
        plan: LaunchPlan,
        wake: Wake,
        cancelled: Cancelled,
    ) -> Result<Arc<dyn Session>> {
        if cancelled() {
            return Err("the start was cancelled".into());
        }
        self.launch(plan, wake)
    }
}

pub trait Session: Send + Sync {
    /// The id the session passes to its `Wake`.
    fn id(&self) -> MachineId;

    fn display(&self) -> DisplayEndpoint;

    fn consoles(&self) -> Vec<ConsoleInfo>;

    /// The console `name`. Succeeds once per console and session: the host
    /// opens it and shares it among its clients.
    fn open_console(&self, name: &str) -> Result<Box<dyn ConsoleIo>>;

    fn control(&self, c: Control) -> Result<()>;

    /// Mute host output without changing the guest's sound hardware.
    fn set_host_audio_muted(&self, _muted: bool) -> Result<()> {
        Err("this engine does not expose host audio mute".into())
    }

    /// Whether [`Session::set_host_audio_muted`] can work for this machine.
    fn can_mute_host_audio(&self) -> bool {
        false
    }

    /// Deliver `events` to the guest's keyboard and pointer, in order. An
    /// engine whose input goes another way (a display socket) refuses.
    fn send_input(&self, _events: &[InputEvent]) -> Result<()> {
        Err("this engine takes input another way".into())
    }

    /// Send one report for paced typing and wait for its transport to accept it.
    fn send_input_batch(&self, events: &[InputEvent]) -> Result<()> {
        self.send_input(events)
    }

    /// Put `image` in the removable drive `drive`, or take the medium out.
    /// Refuses a drive that is not removable.
    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()>;

    /// Save the picture of `head` to `path`.
    fn screendump(&self, head: usize, path: &Path) -> Result<()>;

    fn stop(&self, how: Stop) -> Result<()>;

    /// Tell the machine to quit and return once that is sent or has failed,
    /// without waiting for the exit. A later clean `stop` does not ask again.
    /// An engine that cannot tell the two apart leaves this to `stop`.
    fn ask_stop(&self) -> Result<()> {
        Ok(())
    }

    /// The session's state. A UI thread polls it, so it must not wait on the
    /// engine's program: keep it current from a thread of the session.
    fn status(&self) -> Facts;

    /// The current problem, if the engine reported one. Like status, this is nonblocking.
    fn run_problem(&self) -> Option<RunProblem> {
        None
    }

    fn resets(&self) -> u32 {
        0
    }

    /// How the running engine says it was started. Reads no engine, but may
    /// read a file: not for a hot path.
    fn run_info(&self) -> RunInfo {
        RunInfo::default()
    }

    /// Cumulative host CPU time of the whole engine process, for a load display
    /// of what the machine costs the host. `None` where the engine has no process
    /// of its own to measure. Like `cpu_times`, never on a UI thread.
    fn process_times(&self) -> Result<Option<crate::CpuTimes>> {
        Ok(None)
    }

    /// Cumulative host CPU time of each emulated CPU's thread, for a load
    /// display. May query the engine on the first call: never on a UI thread.
    /// An `Err` is transient; `Unavailable` is final for this session.
    fn cpu_times(&self) -> Result<CpuReading> {
        Ok(CpuReading::Unavailable(
            "this engine does not report CPU load".into(),
        ))
    }
}
