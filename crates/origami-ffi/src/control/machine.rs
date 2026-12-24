//! One machine and what runs on it: its view, settings, network, changes, input,
//! console, install assistant and operations.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiMachineState {
    NotRunning,
    Starting,
    Running,
    Paused,
    Stopping,
    Exited,
    LeftRunning,
}

impl From<f::MachineState> for OrigamiMachineState {
    fn from(s: f::MachineState) -> Self {
        match s {
            f::MachineState::NotRunning => Self::NotRunning,
            f::MachineState::Starting => Self::Starting,
            f::MachineState::Running => Self::Running,
            f::MachineState::Paused => Self::Paused,
            f::MachineState::Stopping => Self::Stopping,
            f::MachineState::Exited => Self::Exited,
            f::MachineState::LeftRunning => Self::LeftRunning,
        }
    }
}

impl From<OrigamiMachineState> for f::MachineState {
    fn from(s: OrigamiMachineState) -> Self {
        match s {
            OrigamiMachineState::NotRunning => Self::NotRunning,
            OrigamiMachineState::Starting => Self::Starting,
            OrigamiMachineState::Running => Self::Running,
            OrigamiMachineState::Paused => Self::Paused,
            OrigamiMachineState::Stopping => Self::Stopping,
            OrigamiMachineState::Exited => Self::Exited,
            OrigamiMachineState::LeftRunning => Self::LeftRunning,
        }
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiPipeSetting {
    pub slot: String,
    pub product: String,
    pub family: String,
}

/// Where a drive is; bus 0 is the machine's first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiScsiAddress {
    pub bus: u32,
    pub target: u32,
}

impl From<origami_core::ScsiAddress> for OrigamiScsiAddress {
    fn from(a: origami_core::ScsiAddress) -> Self {
        Self {
            bus: a.bus,
            target: a.target,
        }
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiDriveSetting {
    pub name: String,
    /// `disk`, `cdrom` or `tape`.
    pub kind: String,
    pub bus: u32,
    pub target: u32,
    pub image: String,
    pub read_only: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiForward {
    pub name: String,
    /// `tcp` or `udp`.
    pub protocol: String,
    pub host_port: u16,
    pub guest_port: u16,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiShare {
    pub name: String,
    pub host_dir: String,
    /// What to run as root in IRIX to mount it; empty when `mount_problem` says why not.
    pub mount_lines: Vec<String>,
    pub mount_problem: Option<String>,
    /// Whether an address for shared folders in the Network settings fixes the problem.
    pub needs_address: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiConsolePort {
    pub name: String,
    pub label: String,
    pub is_default: bool,
}

/// What a machine's file says, for a settings pane.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMachineSettings {
    pub nodes: u32,
    /// The processor module and its part, such as `R12000`. Fixed at creation.
    pub processor: String,
    pub processor_part: String,
    pub cpus_per_node: u32,
    /// The counts `OrigamiChange::SetProcessor` accepts.
    pub cpus_per_node_allowed: Vec<u32>,
    pub memory_per_node_mib: u32,
    /// The sizes `OrigamiChange::SetMemory` accepts.
    pub memory_allowed_mib: Vec<u32>,
    pub pipes: Vec<OrigamiPipeSetting>,
    pub drives: Vec<OrigamiDriveSetting>,
    /// The first free place for a disk added in Settings, on any SCSI bus.
    pub disk_target: Option<OrigamiScsiAddress>,
    /// Where a CD-ROM drive would go.
    pub cd_target: Option<OrigamiScsiAddress>,
    pub network: OrigamiNetworkSetting,
    pub forwards: Vec<OrigamiForward>,
    pub shares: Vec<OrigamiShare>,
    /// The serial line in use: the file's choice, else the default.
    pub console_port: String,
    /// The lines `OrigamiChange::SetConsole` accepts.
    pub console_ports: Vec<OrigamiConsolePort>,
    /// Whether the machine draws on the host GPU; None where no board it has
    /// can. `OrigamiChange::SetHostGpu` changes it.
    pub host_gpu: Option<bool>,
    /// Each of `memory_allowed_mib` and whether this host can run it beside what runs
    /// now; the core always says, so a record built by hand in a test may leave it out.
    #[uniffi(default = [])]
    pub memory_choices: Vec<OrigamiMemoryChoice>,
}

impl From<f::MachineSettings> for OrigamiMachineSettings {
    fn from(s: f::MachineSettings) -> Self {
        Self {
            nodes: s.nodes,
            processor: s.processor,
            processor_part: s.processor_part,
            cpus_per_node: s.cpus_per_node,
            cpus_per_node_allowed: s.cpus_per_node_allowed,
            memory_per_node_mib: s.memory_per_node_mib,
            memory_allowed_mib: s.memory_allowed_mib,
            memory_choices: s.memory_choices.into_iter().map(Into::into).collect(),
            pipes: s
                .pipes
                .into_iter()
                .map(|p| OrigamiPipeSetting {
                    slot: p.slot,
                    product: p.product,
                    family: p.family,
                })
                .collect(),
            drives: s
                .drives
                .into_iter()
                .map(|d| OrigamiDriveSetting {
                    name: d.name,
                    kind: d.kind,
                    bus: d.bus,
                    target: d.target,
                    image: d.image,
                    read_only: d.read_only,
                })
                .collect(),
            disk_target: s.disk_target.map(Into::into),
            cd_target: s.cd_target.map(Into::into),
            network: s.network.into(),
            forwards: s
                .forwards
                .into_iter()
                .map(|p| OrigamiForward {
                    name: p.name,
                    protocol: p.protocol,
                    host_port: p.host_port,
                    guest_port: p.guest_port,
                })
                .collect(),
            shares: s
                .shares
                .into_iter()
                .map(|s| OrigamiShare {
                    name: s.name,
                    host_dir: s.host_dir,
                    mount_lines: s.mount_lines,
                    mount_problem: s.mount_problem,
                    needs_address: s.needs_address,
                })
                .collect(),
            console_port: s.console_port,
            console_ports: s
                .console_ports
                .into_iter()
                .map(|p| OrigamiConsolePort {
                    name: p.name,
                    label: p.label,
                    is_default: p.is_default,
                })
                .collect(),
            host_gpu: s.host_gpu,
        }
    }
}

/// A machine's network as its file has it.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiNetworkSetting {
    pub mode: OrigamiNetworkMode,
    pub endpoint: Option<String>,
    pub interface: Option<String>,
    pub share_address: Option<String>,
    /// The /24 Shared and Private use.
    pub subnet: String,
    pub mac: Option<String>,
    /// The tap device or socket_vmnet socket, as its field shows it.
    pub device: String,
    /// Where the Ethernet address came from.
    pub mac_note: String,
    /// Findings for a bridged machine.
    pub warnings: Vec<String>,
    /// The machine's engine needs the app to answer its DNS in this mode.
    #[uniffi(default = false)]
    pub host_dns: bool,
}

impl From<f::NetworkSetting> for OrigamiNetworkSetting {
    fn from(n: f::NetworkSetting) -> Self {
        Self {
            mode: n.mode.into(),
            endpoint: n.endpoint,
            interface: n.interface,
            share_address: n.share_address,
            subnet: n.subnet,
            mac: n.mac,
            device: n.device,
            mac_note: n.mac_note,
            warnings: n.warnings,
            host_dns: n.host_dns,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiNetworkMode {
    User,
    Private,
    None,
    /// Bridged on Linux and Windows.
    Tap,
    /// Bridged on macOS, through socket_vmnet.
    Vmnet,
}

impl From<OrigamiNetworkMode> for origami_core::NetworkMode {
    fn from(m: OrigamiNetworkMode) -> Self {
        match m {
            OrigamiNetworkMode::User => Self::User,
            OrigamiNetworkMode::Private => Self::Private,
            OrigamiNetworkMode::None => Self::None,
            OrigamiNetworkMode::Tap => Self::Tap,
            OrigamiNetworkMode::Vmnet => Self::Vmnet,
        }
    }
}

impl From<origami_core::NetworkMode> for OrigamiNetworkMode {
    fn from(m: origami_core::NetworkMode) -> Self {
        use origami_core::NetworkMode as M;
        match m {
            M::User => Self::User,
            M::Private => Self::Private,
            M::None => Self::None,
            M::Tap => Self::Tap,
            M::Vmnet => Self::Vmnet,
        }
    }
}

/// One way to connect a machine that this computer offers.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiNetworkChoice {
    pub mode: OrigamiNetworkMode,
    pub label: String,
    pub detail: String,
}

/// One way to connect a machine, as the host offers it.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMachineNetworkChoice {
    pub choice: OrigamiNetworkChoice,
    pub selected: bool,
    pub enabled: bool,
}

/// How to set up the host side of Bridged on this computer.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiBridgedSetup {
    /// The label of the one field Bridged needs.
    pub field: String,
    /// What the field takes, with the technical name, under its label.
    pub field_note: String,
    /// An example for it, or the socket found on this computer.
    pub example: String,
    /// An example for the shared folders address.
    pub share_example: String,
    /// What the shared folders address takes, under its label.
    pub share_note: String,
    pub steps: String,
    /// The commands in `steps`, for a Copy button.
    pub commands: Option<String>,
}

/// Refuses a share name the guest cannot type, in the core's words.
#[uniffi::export]
pub fn origami_check_share_name(name: String) -> Res<()> {
    Ok(f::check_share_name(&name)?)
}

/// The share name to offer for a host folder: its own name, made valid.
#[uniffi::export]
pub fn origami_suggest_share_name(dir: String) -> String {
    f::suggest_share_name(&dir)
}

/// The modes this computer can run, in picker order.
#[uniffi::export]
pub fn origami_host_network_modes() -> Vec<OrigamiNetworkChoice> {
    f::host_network_modes()
        .into_iter()
        .map(|c| OrigamiNetworkChoice {
            mode: c.mode.into(),
            label: c.label,
            detail: c.detail,
        })
        .collect()
}

#[uniffi::export]
pub fn origami_bridged_setup() -> OrigamiBridgedSetup {
    let b = f::bridged_setup();
    OrigamiBridgedSetup {
        field: b.field,
        field_note: b.field_note,
        example: b.example,
        share_example: b.share_example,
        share_note: b.share_note,
        steps: b.steps,
        commands: b.commands,
    }
}

/// One edit to a stopped machine's settings.
#[derive(Clone, Debug, uniffi::Enum)]
pub enum OrigamiChange {
    SetProcessor {
        cpus_per_node: u32,
    },
    SetMemory {
        mib: u32,
    },
    AddForward {
        forward: OrigamiForward,
    },
    RemoveForward {
        name: String,
    },
    AddShare {
        name: String,
        host_dir: String,
    },
    RemoveShare {
        name: String,
    },
    DetachDrive {
        name: String,
    },
    /// A new, empty system disk.
    CreateDisk {
        size_mib: u64,
    },
    AttachDrive {
        path: String,
        kind: OrigamiDriveKind,
        target: OrigamiScsiAddress,
        overlay: bool,
    },
    SetConsole {
        port: Option<String>,
    },
    /// Draw on the host GPU; refused to turn on where
    /// `OrigamiMachineSettings::host_gpu` is None.
    SetHostGpu {
        on: bool,
    },
}

impl From<OrigamiChange> for origami_core::Change {
    fn from(c: OrigamiChange) -> Self {
        match c {
            OrigamiChange::SetProcessor { cpus_per_node } => Self::SetProcessor {
                module: None,
                cpus_per_node: Some(cpus_per_node),
            },
            OrigamiChange::SetMemory { mib } => Self::SetMemory(mib),
            OrigamiChange::AddForward { forward: p } => {
                Self::AddForward(origami_core::PortForward {
                    name: p.name,
                    protocol: p.protocol,
                    host_port: p.host_port,
                    guest_port: p.guest_port,
                })
            }
            OrigamiChange::RemoveForward { name } => Self::RemoveForward(name),
            OrigamiChange::AddShare { name, host_dir } => Self::AddShare {
                name,
                host_dir: PathBuf::from(host_dir),
            },
            OrigamiChange::RemoveShare { name } => Self::RemoveShare(name),
            OrigamiChange::DetachDrive { name } => Self::DetachDrive(name),
            OrigamiChange::CreateDisk { size_mib } => Self::CreateDisk { size_mib },
            OrigamiChange::AttachDrive {
                path,
                kind,
                target,
                overlay,
            } => Self::AttachDrive(drive_request(path, kind, target, overlay)),
            OrigamiChange::SetConsole { port } => Self::SetConsole(port),
            OrigamiChange::SetHostGpu { on } => Self::SetHostGpu(on),
        }
    }
}

pub(super) fn drive_request(
    path: String,
    kind: OrigamiDriveKind,
    target: OrigamiScsiAddress,
    overlay: bool,
) -> origami_core::DriveRequest {
    let kind = match kind {
        OrigamiDriveKind::Disk => origami_core::DriveKind::Disk,
        OrigamiDriveKind::Cdrom => origami_core::DriveKind::Cdrom,
        OrigamiDriveKind::Tape => origami_core::DriveKind::Tape,
    };
    let at = origami_core::ScsiAddress {
        bus: target.bus,
        target: target.target,
    };
    origami_core::DriveRequest {
        overlay,
        ..origami_core::DriveRequest::new(path, kind, at)
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiHeadView {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    pub seq: u64,
    pub active: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiConsoleView {
    pub connected: bool,
    pub down_reason: Option<String>,
    pub total: u64,
}

/// Why the engine's program ended. A guest power-off is a clean stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiExitReason {
    GuestPoweredOff,
    HostStopped,
    Crashed,
    RunnerError,
}

impl From<f::ExitReason> for OrigamiExitReason {
    fn from(r: f::ExitReason) -> Self {
        match r {
            f::ExitReason::GuestPoweredOff => Self::GuestPoweredOff,
            f::ExitReason::HostStopped => Self::HostStopped,
            f::ExitReason::Crashed => Self::Crashed,
            f::ExitReason::RunnerError => Self::RunnerError,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiRunProblem {
    DiskWriteNoSpace,
}

impl From<f::RunProblem> for OrigamiRunProblem {
    fn from(problem: f::RunProblem) -> Self {
        match problem {
            f::RunProblem::DiskWriteNoSpace => Self::DiskWriteNoSpace,
        }
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMachineView {
    pub key: String,
    pub name: String,
    pub product: String,
    pub engine: String,
    /// Whether the machine has a graphics head by its configuration, as
    /// against a serial-only machine whose display is not up yet.
    pub has_display: bool,
    pub state: OrigamiMachineState,
    pub shown: crate::ux::OrigamiShownState,
    pub exit_code: Option<i32>,
    /// How the engine's program ended, once the state is `Exited`.
    pub exit_reason: Option<OrigamiExitReason>,
    /// What it said or how it ended, such as `signal 9` or its last error.
    pub exit_detail: Option<String>,
    pub last_error: Option<String>,
    pub problem: Option<OrigamiRunProblem>,
    /// Why the last start failed, until the next start.
    pub start_error: Option<OrigamiErrorInfo>,
    pub reason: String,
    /// The reason, when it says more than the state pill does.
    pub note: Option<String>,
    pub heads: Vec<OrigamiHeadView>,
    pub console: OrigamiConsoleView,
    /// Whether host audio is muted for this run; false once the machine stops.
    pub host_audio_muted: bool,
    pub operation: Option<u64>,
}

impl From<f::MachineView> for OrigamiMachineView {
    fn from(v: f::MachineView) -> Self {
        let note = v.note().map(str::to_string);
        let shown = v.shown(false).into();
        Self {
            key: v.key,
            name: v.name,
            product: v.product,
            engine: v.engine,
            has_display: v.has_display,
            state: v.state.into(),
            shown,
            exit_code: v.exit_code,
            exit_reason: v.exit_reason.map(Into::into),
            exit_detail: v.exit_detail,
            last_error: v.last_error,
            problem: v.problem.map(Into::into),
            start_error: v.start_error.map(Into::into),
            note,
            reason: v.reason,
            heads: v
                .heads
                .into_iter()
                .map(|h| OrigamiHeadView {
                    index: h.index,
                    width: h.width,
                    height: h.height,
                    seq: h.seq,
                    active: h.active,
                })
                .collect(),
            console: OrigamiConsoleView {
                connected: v.console.connected,
                down_reason: v.console.down_reason,
                total: v.console.total,
            },
            host_audio_muted: v.host_audio_muted,
            operation: v.operation,
        }
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiConsoleChunk {
    pub bytes: Vec<u8>,
    pub next: u64,
    pub dropped: u64,
    pub generation: u64,
    /// Output below this offset is replayed history, not just printed.
    pub live_from: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiStopKind {
    Clean,
    Force,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiControl {
    Reset,
    PowerButton,
    Nmi,
    Pause,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiPointerButton {
    Left,
    Middle,
    Right,
}

/// A pointer event. `At` is absolute, in a head's pixels; `Move` is relative
/// guest counts for a captured pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiPointer {
    Move {
        dx: i32,
        dy: i32,
    },
    At {
        head: u32,
        x: i32,
        y: i32,
    },
    Button {
        button: OrigamiPointerButton,
        down: bool,
    },
    Wheel {
        notches: i32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiOperationState {
    Running,
    Succeeded,
    Failed {
        kind: OrigamiErrorKind,
        message: String,
    },
    Cancelled,
}

impl From<f::OperationState> for OrigamiOperationState {
    fn from(s: f::OperationState) -> Self {
        match s {
            f::OperationState::Running => Self::Running,
            f::OperationState::Succeeded => Self::Succeeded,
            f::OperationState::Failed(e) => Self::Failed {
                kind: e.kind.into(),
                message: e.message,
            },
            f::OperationState::Cancelled => Self::Cancelled,
        }
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallProfile {
    pub name: String,
    pub label: String,
    pub detail: String,
}

/// An IRIX release the install assistant offers.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallRelease {
    pub release: String,
    pub label: String,
    pub profiles: Vec<OrigamiInstallProfile>,
    /// Whether software can be added after IRIX.
    pub software: bool,
}

/// What a machine's install setup configures.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallPlan {
    /// What it sets up, for the footer.
    pub summary: String,
    pub method: crate::OrigamiInstallMethod,
    pub release: String,
    pub profile: String,
    pub local_media: bool,
    pub addons: Vec<String>,
}

/// A package to install after IRIX: a known one by `name`, or one from
/// `source` (a file or HTTPS address) with its `install` selections.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallAddon {
    pub name: String,
    pub source: Option<String>,
    pub install: Vec<String>,
}

/// What the assistant has asked for.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallSetup {
    pub method: Option<crate::OrigamiInstallMethod>,
    pub release: String,
    pub profile: String,
    pub media_root: Option<String>,
    pub addons: Vec<OrigamiInstallAddon>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallAddonChoice {
    pub name: String,
    pub label: String,
    pub note: Option<String>,
    pub checked: bool,
    pub locked: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMediaFolder {
    pub found: u32,
    pub total: u32,
    pub missing: Vec<String>,
    pub verdict: String,
    pub complete: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiGuideStep {
    pub send: Option<String>,
    pub title: String,
    /// The console text to wait for before typing.
    pub watch: Option<String>,
    pub typed: Vec<OrigamiTyped>,
    pub note: Option<OrigamiStepNote>,
    /// Console text that shows the step is done.
    pub confirm: Option<String>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiTyped {
    pub prompt: Option<String>,
    /// What to type; `Return` for the key alone.
    pub text: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiStepNote {
    pub text: String,
    pub warning: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstallGuide {
    pub server: String,
    pub prepare: Vec<OrigamiGuideStep>,
    pub installer: Vec<OrigamiGuideStep>,
    pub packages: Vec<OrigamiGuideStep>,
    pub restart: Vec<OrigamiGuideStep>,
    pub finish: Vec<OrigamiGuideStep>,
    pub package_note: String,
    /// Every step from the PROM menu to the halt, in order.
    pub steps: Vec<OrigamiGuideStep>,
}

impl From<f::GuideStep> for OrigamiGuideStep {
    fn from(s: f::GuideStep) -> Self {
        Self {
            send: s.send,
            title: s.title,
            watch: s.watch,
            typed: s
                .typed
                .into_iter()
                .map(|t| OrigamiTyped {
                    prompt: t.prompt,
                    text: t.text,
                })
                .collect(),
            note: s.note.map(|n| OrigamiStepNote {
                text: n.text,
                warning: n.warning,
            }),
            confirm: s.confirm,
        }
    }
}

/// Where the PROM prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiBootConsole {
    Serial,
    Screen,
}

/// The IRIX releases every machine that runs IRIX installs.
#[uniffi::export]
pub fn origami_install_releases() -> Vec<OrigamiInstallRelease> {
    f::default_install_releases()
        .iter()
        .map(crate::flow::release_out)
        .collect()
}

/// What a folder holds of an install's discs. Reads directory entries only.
#[uniffi::export]
pub fn origami_install_media_folder(
    path: String,
    release: String,
    profile: String,
) -> Res<OrigamiMediaFolder> {
    let m = f::install_media_folder(std::path::Path::new(&path), &release, &profile)?;
    Ok(OrigamiMediaFolder {
        found: m.found,
        total: m.total,
        missing: m.missing,
        verdict: m.verdict,
        complete: m.complete,
    })
}

#[uniffi::export]
impl OrigamiCore {
    /// The IRIX releases to offer on the machine at `key`, newest first.
    pub fn install_releases(&self, key: String) -> Res<Vec<OrigamiInstallRelease>> {
        Ok(self
            .core
            .install_releases(&key)?
            .iter()
            .map(crate::flow::release_out)
            .collect())
    }

    /// The add-ons to offer for `profile` on the machine at `key`.
    pub fn install_addon_choices(
        &self,
        key: String,
        profile: String,
    ) -> Res<Vec<OrigamiInstallAddonChoice>> {
        Ok(self
            .core
            .install_addon_choices(&key, &profile)?
            .into_iter()
            .map(|c| OrigamiInstallAddonChoice {
                name: c.name,
                label: c.label,
                note: c.note,
                checked: c.checked,
                locked: c.locked,
            })
            .collect())
    }

    /// What the machine's install setup configures; none before it is set up.
    pub fn install_plan(&self, key: String) -> Res<Option<OrigamiInstallPlan>> {
        Ok(self.core.install_plan(&key)?.map(|p| OrigamiInstallPlan {
            summary: p.summary,
            method: p.method.into(),
            release: p.release,
            profile: p.profile,
            local_media: p.local_media,
            addons: p.addons,
        }))
    }

    /// Set a stopped machine up for an install, replacing any earlier setup,
    /// and switch it to the installation network. Blocks: off the UI thread.
    pub fn install_prepare(
        &self,
        key: String,
        setup: OrigamiInstallSetup,
    ) -> Res<Vec<OrigamiReportLine>> {
        let setup = f::InstallSetup {
            method: setup.method.map(Into::into),
            release: setup.release,
            profile: setup.profile,
            media_root: setup.media_root.map(PathBuf::from),
            addons: setup
                .addons
                .into_iter()
                .map(|a| f::InstallSetupAddon {
                    name: a.name,
                    source: a.source,
                    install: a.install,
                })
                .collect(),
        };
        Ok(report_lines(self.core.install_prepare(&key, &setup)?))
    }

    /// The disk the install erases, or none when the machine has no disk.
    pub fn install_disk(&self, key: String) -> Res<Option<crate::OrigamiInstallDisk>> {
        Ok(self.core.install_disk(&key)?.map(Into::into))
    }

    /// Put the network back as it was before the setup. Blocks: off the UI thread.
    pub fn install_restore_network(&self, key: String) -> Res<Vec<OrigamiReportLine>> {
        Ok(report_lines(self.core.install_restore_network(&key)?))
    }

    /// Whether the machine still waits on the installation network, so the
    /// assistant should offer to set it back (`set_prepared` on its flow).
    pub fn install_restore_pending(&self, key: String) -> Res<bool> {
        Ok(self.core.install_restore_pending(&key)?)
    }

    /// Forget the machine's install setup. Blocks: off the UI thread.
    pub fn install_reset(&self, key: String) -> Res<()> {
        Ok(self.core.install_reset(&key)?)
    }

    /// The steps to follow at the machine, from its install setup.
    pub fn install_guide(&self, key: String) -> Res<OrigamiInstallGuide> {
        let g = self.core.install_guide(&key)?;
        let steps = |v: Vec<f::GuideStep>| v.into_iter().map(Into::into).collect();
        Ok(OrigamiInstallGuide {
            server: g.server,
            prepare: steps(g.prepare),
            installer: steps(g.installer),
            packages: steps(g.packages),
            restart: steps(g.restart),
            finish: steps(g.finish),
            package_note: g.package_note,
            steps: steps(g.steps),
        })
    }

    /// Check the install media. Cancel it to stop it.
    pub fn install_check(&self, key: String, full: bool) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(
            self.core.install_check(&key, full)?,
        )))
    }

    /// Type the install into the guest's serial console from `Inst>`, then
    /// log in as root and halt. The operation holds the console, so it is
    /// read-only until it ends; the machine is stopped when it succeeds. A
    /// failure carries `install_failure`; cancelling leaves the machine
    /// running.
    pub fn install_apply(&self, key: String) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(
            self.core.install_apply_from(&key)?,
        )))
    }

    /// Serve the install media until cancelled; `progress` says what it
    /// serves. The server ends with the core.
    pub fn install_serve(&self, key: String) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(self.core.install_serve(&key)?)))
    }

    /// Open and start, waiting until it runs. Blocks: use
    /// `OrigamiMachine::start` from a UI thread.
    pub fn start_machine(&self, key: String) -> Res<Arc<OrigamiMachine>> {
        Ok(Arc::new(OrigamiMachine(self.core.start_machine(&key)?)))
    }
}

/// One legend entry of an activity bar, and the name of its segment.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct OrigamiOsviewKey {
    pub label: String,
    /// 0xRRGGBB.
    pub rgb: u32,
}

/// One segment of an activity bar: a share of its length from 0 to 1, in
/// order from the left.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct OrigamiOsviewSegment {
    pub fraction: f32,
    pub rgb: u32,
}

/// A labelled bar: a title, a legend and one segment per legend entry.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct OrigamiOsviewBar {
    pub title: String,
    pub legend: Vec<OrigamiOsviewKey>,
    pub segments: Vec<OrigamiOsviewSegment>,
}

/// The activity view as the core describes it, for the app to paint: the
/// bars, the colours, how many ruler marks, and what the numbers are. With no
/// bars, `note` says why.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct OrigamiOsview {
    pub bars: Vec<OrigamiOsviewBar>,
    pub ticks: u32,
    pub background: u32,
    pub bar_background: u32,
    pub caption: String,
    pub note: Option<String>,
}

impl From<f::Osview> for OrigamiOsview {
    fn from(v: f::Osview) -> Self {
        Self {
            bars: v
                .bars
                .into_iter()
                .map(|b| OrigamiOsviewBar {
                    title: b.title,
                    legend: b
                        .legend
                        .into_iter()
                        .map(|k| OrigamiOsviewKey {
                            label: k.label,
                            rgb: k.rgb,
                        })
                        .collect(),
                    segments: b
                        .segments
                        .into_iter()
                        .map(|s| OrigamiOsviewSegment {
                            fraction: s.fraction,
                            rgb: s.rgb,
                        })
                        .collect(),
                })
                .collect(),
            ticks: v.ticks,
            background: v.background,
            bar_background: v.bar_background,
            caption: v.caption,
            note: v.note,
        }
    }
}

/// What one engine makes of a stopped machine.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiEngineOption {
    /// The id `OrigamiMachine::start_on` takes, and the name to show.
    pub engine: String,
    pub name: String,
    /// Whether the machine is on it now.
    pub current: bool,
    /// Why it cannot run the machine; empty when it can.
    pub problems: Vec<OrigamiEngineNote>,
    /// What it leaves out or replaces when it does.
    pub differences: Vec<OrigamiEngineNote>,
    /// The parts to pass to `start_on` once the person accepts the engine's
    /// own in their place; empty where that is not needed or not enough.
    pub stand_ins_needed: Vec<String>,
    /// The drives to pass to `fold_and_move` once the person agrees to have
    /// them copied; empty where that is not needed or not enough.
    pub drives_to_fold: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiEngineNote {
    /// The part it is about, such as `drive/system` or `graphics/io3`.
    pub part: String,
    pub message: String,
}

impl From<origami_core::EngineOption> for OrigamiEngineOption {
    fn from(o: origami_core::EngineOption) -> Self {
        let note = |part, message| OrigamiEngineNote { part, message };
        Self {
            stand_ins_needed: o.stand_ins_needed(),
            drives_to_fold: o.drives_to_fold(),
            name: f::engine_name(&o.engine),
            engine: o.engine,
            current: o.remembered,
            problems: o
                .problems
                .into_iter()
                .map(|p| note(p.part, p.message))
                .collect(),
            differences: o
                .differences
                .into_iter()
                .map(|d| note(d.part, d.message))
                .collect(),
        }
    }
}

/// Whether SGI sold a machine this way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiShippedKind {
    AsShipped,
    Beyond,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiShipped {
    pub kind: OrigamiShippedKind,
    /// The label to show.
    pub text: String,
}

#[derive(uniffi::Object)]
pub struct OrigamiMachine(pub(crate) f::Machine);

#[cfg(target_os = "android")]
#[derive(uniffi::Record)]
pub struct OrigamiInterruption {
    pub count: u64,
    pub detail: String,
}

#[cfg(target_os = "android")]
#[uniffi::export]
impl OrigamiMachine {
    /// Silence host output while audio focus is lost, apart from the person's
    /// mute. Call off the UI thread.
    pub fn set_host_audio_silenced(&self, silenced: bool) -> Res<()> {
        Ok(self.0.set_host_audio_silenced(silenced)?)
    }

    /// Check for a previous interruption from a background thread.
    pub fn interruption(&self) -> Res<Option<OrigamiInterruption>> {
        Ok(self.0.interruption()?.map(|receipt| OrigamiInterruption {
            count: receipt.count,
            detail: receipt.detail,
        }))
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[uniffi::export]
impl OrigamiMachine {
    pub fn export_snapshot(&self, destination: String) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(
            self.0.export_snapshot(std::path::Path::new(&destination))?,
        )))
    }
}

#[uniffi::export]
impl OrigamiMachine {
    /// Why the machine cannot be started now, or none. Reads the machine's
    /// file: off the UI thread.
    pub fn start_problem(&self) -> Option<crate::OrigamiStartProblem> {
        self.0.start_problem().map(Into::into)
    }

    /// The network modes this host offers for the machine, in picker order.
    pub fn network_choices(&self) -> Res<Vec<crate::OrigamiMachineNetworkChoice>> {
        Ok(self
            .0
            .network_choices()?
            .into_iter()
            .map(|c| crate::OrigamiMachineNetworkChoice {
                choice: OrigamiNetworkChoice {
                    mode: c.choice.mode.into(),
                    label: c.choice.label,
                    detail: c.choice.detail,
                },
                selected: c.selected,
                enabled: c.enabled,
            })
            .collect())
    }

    pub fn key(&self) -> String {
        self.0.key().to_string()
    }

    pub fn name(&self) -> String {
        self.0.name().to_string()
    }

    /// Never blocks: the engine's run state is a cached copy that a thread of
    /// the engine keeps current, so a timer on the UI thread may call it.
    pub fn view(&self) -> OrigamiMachineView {
        self.0.view().into()
    }

    /// The machine's Diagnostics group; see the core's `diagnostics_report` for the
    /// arguments. Reads the machine's folder, never waits on the engine.
    pub fn diagnostics_report(
        &self,
        status: String,
        updates: u64,
        shown: u64,
    ) -> OrigamiDiagnosticsGroup {
        self.0.diagnostics_report(&status, updates, shown).into()
    }

    /// The machine's Diagnostics group when frame update counts are unavailable.
    pub fn diagnostics_report_without_frame_counts(
        &self,
        status: String,
    ) -> OrigamiDiagnosticsGroup {
        self.0
            .diagnostics_report_without_frame_counts(&status)
            .into()
    }

    /// Long: returns at once.
    pub fn start(&self) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(self.0.start()?)))
    }

    /// What each engine makes of the stopped machine, with stand-ins accepted
    /// for `stand_ins`. Runs the engines' programs: off the UI thread.
    pub fn engine_options(&self, stand_ins: Vec<String>) -> Res<Vec<OrigamiEngineOption>> {
        let options = self.0.engine_options(&stand_ins)?;
        Ok(options.into_iter().map(Into::into).collect())
    }

    /// Move the stopped machine to `engine`, which must be able to run it
    /// without stand-ins. Runs the engine's program: off the UI thread.
    pub fn set_engine(&self, engine: String) -> Res<()> {
        Ok(self.0.set_engine(&engine)?)
    }

    /// Copy `drives` with what the guest wrote apart from them to new images,
    /// and move to `engine`. Takes minutes for a large disk: off the UI thread.
    pub fn fold_and_move(&self, engine: String, drives: Vec<String>) -> Res<()> {
        Ok(self.0.fold_and_move(&engine, &drives)?)
    }

    /// `start` on another engine, which the machine stays on if the start
    /// succeeds; none starts it on its own. Stand-ins are for this start only.
    pub fn start_on(
        &self,
        engine: Option<String>,
        stand_ins: Vec<String>,
    ) -> Res<Arc<OrigamiOperation>> {
        let operation = self.0.start_on(engine.as_deref(), &stand_ins)?;
        Ok(Arc::new(OrigamiOperation(operation)))
    }

    /// Whether SGI sold the machine this way. May run the engine's program:
    /// off the UI thread.
    pub fn shipped(&self) -> Res<OrigamiShipped> {
        let shipped = self.0.shipped()?;
        Ok(OrigamiShipped {
            text: f::shipped_text(&shipped),
            kind: match shipped {
                f::Shipped::AsShipped => OrigamiShippedKind::AsShipped,
                f::Shipped::Beyond(_) => OrigamiShippedKind::Beyond,
                f::Shipped::Unknown => OrigamiShippedKind::Unknown,
            },
        })
    }

    /// Long: a clean stop can take minutes.
    pub fn stop(&self, how: OrigamiStopKind) -> Res<Arc<OrigamiOperation>> {
        let how = match how {
            OrigamiStopKind::Clean => f::StopKind::Clean,
            OrigamiStopKind::Force => f::StopKind::Force,
        };
        Ok(Arc::new(OrigamiOperation(self.0.stop(how)?)))
    }

    pub fn control(&self, control: OrigamiControl) -> Res<()> {
        self.0.control(match control {
            OrigamiControl::Reset => f::Control::Reset,
            OrigamiControl::PowerButton => f::Control::PowerButton,
            OrigamiControl::Nmi => f::Control::Nmi,
            OrigamiControl::Pause => f::Control::Pause,
            OrigamiControl::Resume => f::Control::Resume,
        })?;
        Ok(())
    }

    /// Request host audio mute. Call off the UI thread.
    pub fn set_host_audio_muted(&self, muted: bool) -> Res<()> {
        Ok(self.0.set_host_audio_muted(muted)?)
    }

    /// The machine file's settings. Reads the disk: off the UI thread.
    /// Where the PROM prints. Reads the machine's files: off the UI thread.
    pub fn boot_console(&self) -> Res<OrigamiBootConsole> {
        Ok(match self.0.boot_console()? {
            f::BootConsole::Serial => OrigamiBootConsole::Serial,
            f::BootConsole::Screen => OrigamiBootConsole::Screen,
        })
    }

    pub fn settings(&self) -> Res<OrigamiMachineSettings> {
        Ok(self.0.settings()?.into())
    }

    /// Move the stopped machine to `mode`; the core builds the whole change from
    /// its file. `device` is the Bridged field's text. Off the UI thread.
    pub fn set_network(
        &self,
        mode: OrigamiNetworkMode,
        device: String,
        share_address: Option<String>,
        subnet: Option<String>,
    ) -> Res<Vec<OrigamiReportLine>> {
        let report = self.0.set_network(
            mode.into(),
            &device,
            share_address.as_deref(),
            subnet.as_deref(),
        )?;
        Ok(report_lines(report))
    }

    /// Edit the machine. `Busy` unless it is stopped. Off the UI thread;
    /// read `settings` again afterwards. The lines carry advice to show.
    pub fn apply_change(&self, change: OrigamiChange) -> Res<Vec<OrigamiReportLine>> {
        Ok(report_lines(self.0.apply_change(&change.into())?))
    }

    pub fn type_text(&self, text: String) -> Res<()> {
        Ok(self.0.type_text(&text)?)
    }

    pub fn send_key(&self, key: OrigamiKey, down: bool) -> Res<()> {
        Ok(self.0.send_key(key.into(), down)?)
    }

    pub fn send_pointer(&self, event: OrigamiPointer) -> Res<()> {
        let button = |b: OrigamiPointerButton| match b {
            OrigamiPointerButton::Left => f::PointerButton::Left,
            OrigamiPointerButton::Middle => f::PointerButton::Middle,
            OrigamiPointerButton::Right => f::PointerButton::Right,
        };
        let event = match event {
            OrigamiPointer::Move { dx, dy } => f::InputEvent::PointerMove { dx, dy },
            OrigamiPointer::At { head, x, y } => f::InputEvent::PointerAt { head, x, y },
            OrigamiPointer::Button { button: b, down } => f::InputEvent::Button {
                button: button(b),
                down,
            },
            OrigamiPointer::Wheel { notches } => f::InputEvent::Wheel { notches },
        };
        Ok(self.0.send_input(&[event])?)
    }

    /// Lift every key and button the guest thinks is down; call when the
    /// window loses focus. Returns how many were lifted.
    pub fn release_all_keys(&self) -> Res<u32> {
        Ok(self.0.release_all_keys()?)
    }

    /// Console output from byte `from`; pass `next` back to continue.
    pub fn console_read(&self, from: u64, max: u32) -> OrigamiConsoleChunk {
        let chunk = self.0.console_read(from, max as usize);
        OrigamiConsoleChunk {
            bytes: chunk.bytes,
            next: chunk.next,
            dropped: chunk.dropped,
            generation: chunk.generation,
            live_from: chunk.live_from,
        }
    }

    pub fn console_send(&self, bytes: Vec<u8>) -> Res<()> {
        Ok(self.0.console_send(&bytes)?)
    }

    /// The activity view to paint: bars for the latest per-CPU host load,
    /// gliding from the last one returned. Does not block; the core samples
    /// on its own thread while this keeps being called, so poll it at about
    /// 2 Hz and only while it is shown. With no bars, `note` says why.
    pub fn osview(&self) -> OrigamiOsview {
        self.0.osview().into()
    }
}

#[derive(uniffi::Object)]
pub struct OrigamiOperation(pub(crate) f::Operation);

#[uniffi::export]
impl OrigamiOperation {
    pub fn id(&self) -> u64 {
        self.0.id()
    }

    pub fn title(&self) -> String {
        self.0.title().to_string()
    }

    pub fn state(&self) -> OrigamiOperationState {
        self.0.state().into()
    }

    /// Block until it finishes or `timeout_ms` passes (None waits as long as
    /// it takes). Not for a UI thread; watch for the `Operation` event.
    pub fn wait(&self, timeout_ms: Option<u64>) -> OrigamiOperationState {
        self.0.wait(timeout_ms.map(Duration::from_millis)).into()
    }

    /// False when the operation cannot be cancelled or has finished.
    pub fn cancel(&self) -> bool {
        self.0.cancel()
    }

    /// The latest line the work reported, such as `1.8 GB of 3.3 GB`.
    pub fn progress(&self) -> String {
        self.0.progress()
    }

    /// How far along it is, 0 to 1, when it says.
    /// How an automated install stopped, once it has.
    pub fn install_failure(&self) -> Option<crate::OrigamiInstallFailure> {
        self.0.install_failure().map(Into::into)
    }

    pub fn fraction(&self) -> Option<f32> {
        self.0.fraction()
    }

    /// The machine a finished create or start produced.
    pub fn result_machine(&self) -> Option<String> {
        self.0.result_machine()
    }
}

#[cfg(test)]
mod machine_view_tests {
    use super::*;

    fn view(state: f::MachineState, no_picture: bool) -> f::MachineView {
        f::MachineView {
            key: "k".into(),
            name: "fuel".into(),
            product: "fuel".into(),
            engine: "qemu".into(),
            has_display: true,
            state,
            no_picture,
            exit_code: None,
            exit_reason: None,
            exit_detail: None,
            last_error: None,
            problem: None,
            start_error: None,
            reason: String::new(),
            heads: vec![],
            console: f::ConsoleView {
                connected: false,
                down_reason: None,
                total: 0,
            },
            host_audio_muted: false,
            operation: None,
        }
    }

    #[test]
    fn ffi_view_keeps_the_core_no_picture_decision() {
        assert_eq!(
            OrigamiMachineView::from(view(f::MachineState::Running, false)).shown,
            crate::OrigamiShownState::Running
        );
        assert_eq!(
            OrigamiMachineView::from(view(f::MachineState::Running, true)).shown,
            crate::OrigamiShownState::NoPicture
        );
        assert_eq!(
            OrigamiMachineView::from(view(f::MachineState::Paused, true)).shown,
            crate::OrigamiShownState::Paused
        );
    }
}
