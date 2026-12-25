//! The core itself: errors, events and the observer, engines, versions, host facts,
//! the command table and the constructors.

use super::*;

macro_rules! errors {
    ($($variant:ident => $kind:ident),* $(,)?) => {
        /// What went wrong. The variant is the kind a program branches on;
        /// `message` is a plain sentence to show, `detail` the technical part
        /// for Show details, and `fix` what the person can do about it.
        #[derive(Debug, thiserror::Error, uniffi::Error)]
        pub enum CoreError {
            $(#[error("{message}")] $variant { message: String, detail: Option<String>, fix: OrigamiErrorFix }),*
        }

        impl From<f::CoreError> for CoreError {
            fn from(e: f::CoreError) -> Self {
                match e.kind {
                    $(f::ErrorKind::$kind => CoreError::$variant { message: e.message, detail: e.detail, fix: e.fix.into() }),*
                }
            }
        }

        /// The kind of an error, for a failed operation.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
        pub enum OrigamiErrorKind { $($variant),* }

        impl From<f::ErrorKind> for OrigamiErrorKind {
            fn from(k: f::ErrorKind) -> Self {
                match k { $(f::ErrorKind::$kind => OrigamiErrorKind::$variant),* }
            }
        }

        impl From<CoreError> for OrigamiErrorInfo {
            fn from(e: CoreError) -> Self {
                match e {
                    $(CoreError::$variant { message, detail, fix } => OrigamiErrorInfo {
                        kind: OrigamiErrorKind::$variant,
                        message,
                        detail,
                        fix,
                    }),*
                }
            }
        }

        impl From<OrigamiErrorKind> for f::ErrorKind {
            fn from(k: OrigamiErrorKind) -> Self {
                match k { $(OrigamiErrorKind::$variant => f::ErrorKind::$kind),* }
            }
        }

        /// The Kotlin class does not compile with a field named `message`.
        #[test]
        fn kotlin_has_another_name_for_the_message_of_every_error() {
            let config = include_str!("../../uniffi.toml");
            $(assert!(config.contains(concat!("CoreError.", stringify!($variant), ".message\" = ")));)*
        }
    };
}

mirror!(
    OrigamiErrorFix,
    f::ErrorFix,
    None,
    OpenSettings,
    ChooseFirmware,
    ChooseDisk
);

/// An error as one value: what a failed operation or a card needs.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiErrorInfo {
    pub kind: OrigamiErrorKind,
    pub message: String,
    pub detail: Option<String>,
    pub fix: OrigamiErrorFix,
}

impl From<f::CoreError> for OrigamiErrorInfo {
    fn from(e: f::CoreError) -> Self {
        Self {
            kind: e.kind.into(),
            message: e.message,
            detail: e.detail,
            fix: e.fix.into(),
        }
    }
}

/// Any error as `kind`, `message`, `detail` and `fix` fields, so an app does
/// not switch over every error variant.
#[uniffi::export]
pub fn origami_error_info(error: CoreError) -> OrigamiErrorInfo {
    error.into()
}

errors! {
    NotFound => NotFound,
    Invalid => Invalid,
    Busy => Busy,
    NotRunning => NotRunning,
    Unsupported => Unsupported,
    NeedsUpgrade => NeedsUpgrade,
    Io => Io,
    Protocol => Protocol,
    Engine => Engine,
    NotMoved => NotMoved,
    Cancelled => Cancelled,
    Internal => Internal,
}

pub(super) type Res<T> = Result<T, CoreError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiEventKind {
    State,
    Display,
    Console,
    Operation,
    Library,
}

impl From<f::EventKind> for OrigamiEventKind {
    fn from(k: f::EventKind) -> Self {
        match k {
            f::EventKind::State => Self::State,
            f::EventKind::Display => Self::Display,
            f::EventKind::Console => Self::Console,
            f::EventKind::Operation => Self::Operation,
            f::EventKind::Library => Self::Library,
        }
    }
}

/// What changed on one machine (or, with no machine, on the core). Level
/// triggered: pull the state you care about.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiEvent {
    pub machine: Option<String>,
    pub kinds: Vec<OrigamiEventKind>,
}

/// Implemented by the app. Called on a thread the core owns, never on a UI
/// thread, with no core lock held: hop to the UI thread inside it, and feel
/// free to call back into the core. Do not block.
#[uniffi::export(with_foreign)]
pub trait OrigamiObserver: Send + Sync {
    fn on_event(&self, event: OrigamiEvent);
}

struct ObserverBridge(Arc<dyn OrigamiObserver>);

impl f::Observer for ObserverBridge {
    fn on_event(&self, event: f::Event) {
        self.0.on_event(OrigamiEvent {
            machine: event.machine,
            kinds: event.kinds.into_iter().map(Into::into).collect(),
        });
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiEngineInfo {
    pub id: String,
    /// What a person calls the engine, such as `QEMU`.
    pub name: String,
    pub version: Option<String>,
    pub max_heads: u32,
    pub gpu_regions: bool,
}

/// One part of the product and the version it reports.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiComponent {
    /// `app`, `qemu`, `iris` or `instigator`.
    pub id: String,
    /// `Origami`, `QEMU`, `Iris` or `Instigator`.
    pub name: String,
    /// As the part reports it; absent when it would not run or answer.
    pub version: Option<String>,
    /// The full tag or commit when `version` is shortened.
    pub source: Option<String>,
    /// The part's executable, where it has one.
    pub path: Option<String>,
}

/// What this computer is, for Diagnostics. Absent fields were not told.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiHost {
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    /// `arm64` or `x86_64`.
    pub arch: String,
    pub cpu_model: Option<String>,
    pub cpus: u32,
    pub memory_bytes: Option<u64>,
    /// The graphics adapter's name and the API the renderer draws through.
    pub gpu: Option<String>,
    pub gpu_backend: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiLineKind {
    Result,
    Detail,
    Advice,
    Warning,
    Note,
    /// A change the guest sees at its next boot.
    GuestNote,
}

/// One line of what an operation had to say.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiReportLine {
    pub kind: OrigamiLineKind,
    pub text: String,
    /// What to tell the person, or none for the lines kept for the log.
    pub shown: Option<String>,
    /// A command the line tells the person to run, for a Copy button.
    pub copy: Option<String>,
}

pub(crate) fn report_lines(report: origami_core::Report) -> Vec<OrigamiReportLine> {
    report
        .lines
        .into_iter()
        .map(|l| OrigamiReportLine {
            kind: match l.kind {
                origami_core::Kind::Result => OrigamiLineKind::Result,
                origami_core::Kind::Detail => OrigamiLineKind::Detail,
                origami_core::Kind::Advice => OrigamiLineKind::Advice,
                origami_core::Kind::Warning => OrigamiLineKind::Warning,
                origami_core::Kind::Note => OrigamiLineKind::Note,
                origami_core::Kind::GuestNote => OrigamiLineKind::GuestNote,
            },
            shown: l.shown(),
            copy: l.copy_text().map(Into::into),
            text: l.text,
        })
        .collect()
}

/// One titled block of Diagnostics: the versions, this computer, a machine.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiDiagnosticsGroup {
    pub title: String,
    pub text: String,
    /// A long value shown collapsed under the rows: the machine's command line.
    pub folded: Option<OrigamiDiagnosticsFold>,
}

/// A value kept out of the way until asked for, with its own title.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiDiagnosticsFold {
    pub title: String,
    pub text: String,
}

impl From<f::DiagnosticsGroup> for OrigamiDiagnosticsGroup {
    fn from(g: f::DiagnosticsGroup) -> Self {
        Self {
            title: g.title,
            text: g.text,
            folded: g.folded.map(|f| OrigamiDiagnosticsFold {
                title: f.title,
                text: f.text,
            }),
        }
    }
}

impl From<OrigamiDiagnosticsGroup> for f::DiagnosticsGroup {
    fn from(g: OrigamiDiagnosticsGroup) -> Self {
        Self {
            title: g.title,
            text: g.text,
            folded: g.folded.map(|f| f::DiagnosticsFold {
                title: f.title,
                text: f.text,
            }),
        }
    }
}

/// Diagnostics' groups from [`OrigamiCore::version_text`] and
/// [`OrigamiCore::host_text`]; `machine` is a selected machine's
/// [`OrigamiMachine::diagnostics_report`], possibly with lines of the app's own
/// added to its text.
#[uniffi::export]
pub fn origami_diagnostics_groups(
    version_text: String,
    host_text: String,
    machine: Option<OrigamiDiagnosticsGroup>,
) -> Vec<OrigamiDiagnosticsGroup> {
    f::diagnostics_groups(&version_text, &host_text, machine.map(Into::into))
        .into_iter()
        .map(Into::into)
        .collect()
}

/// The groups as the text Copy report puts on the clipboard.
#[uniffi::export]
pub fn origami_diagnostics_text(groups: Vec<OrigamiDiagnosticsGroup>) -> String {
    let groups: Vec<f::DiagnosticsGroup> = groups.into_iter().map(Into::into).collect();
    f::diagnostics_text(&groups)
}

/// The parts of `version_text` without the system line: what About lists.
#[uniffi::export]
pub fn origami_component_lines(version_text: String) -> String {
    f::component_lines(&version_text)
}

/// A start failure's details with the parts' versions after them.
#[uniffi::export]
pub fn origami_details_with_versions(details: String, version_text: String) -> String {
    f::details_with_versions(&details, &version_text)
}

/// This build's version, such as `0.7.0-17-g73da88b`; every app shows this one.
#[uniffi::export]
pub fn origami_app_version() -> String {
    f::app_version().to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiPlatform {
    Macos,
    Windows,
    Linux,
    Android,
}

/// When a command is available, given the selected machine's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiEnabledWhen {
    Always,
    MachineSelected,
    MachineStopped,
    /// Starting, which Cancel start ends.
    MachineStarting,
    MachineLive,
    MachineRunning,
    MachinePaused,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiShortcut {
    pub platform: OrigamiPlatform,
    pub accelerator: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiCommand {
    pub id: String,
    pub title: String,
    /// What it does, in a few words; `origami_command_tooltip` adds the shortcut.
    pub help: String,
    pub enabled_when: OrigamiEnabledWhen,
    pub shortcuts: Vec<OrigamiShortcut>,
}

impl From<f::EnabledWhen> for OrigamiEnabledWhen {
    fn from(w: f::EnabledWhen) -> Self {
        match w {
            f::EnabledWhen::Always => Self::Always,
            f::EnabledWhen::MachineSelected => Self::MachineSelected,
            f::EnabledWhen::MachineStopped => Self::MachineStopped,
            f::EnabledWhen::MachineStarting => Self::MachineStarting,
            f::EnabledWhen::MachineLive => Self::MachineLive,
            f::EnabledWhen::MachineRunning => Self::MachineRunning,
            f::EnabledWhen::MachinePaused => Self::MachinePaused,
        }
    }
}

impl From<OrigamiEnabledWhen> for f::EnabledWhen {
    fn from(w: OrigamiEnabledWhen) -> Self {
        match w {
            OrigamiEnabledWhen::Always => Self::Always,
            OrigamiEnabledWhen::MachineSelected => Self::MachineSelected,
            OrigamiEnabledWhen::MachineStopped => Self::MachineStopped,
            OrigamiEnabledWhen::MachineStarting => Self::MachineStarting,
            OrigamiEnabledWhen::MachineLive => Self::MachineLive,
            OrigamiEnabledWhen::MachineRunning => Self::MachineRunning,
            OrigamiEnabledWhen::MachinePaused => Self::MachinePaused,
        }
    }
}

/// Whether a command is available when the selected machine is in `state`
/// (None for no selection).
#[uniffi::export]
pub fn origami_command_enabled(
    when: OrigamiEnabledWhen,
    state: Option<OrigamiMachineState>,
) -> bool {
    f::EnabledWhen::from(when).holds(state.map(Into::into))
}

/// The About credits as one JSON document (see `origami-credits`).
#[uniffi::export]
pub fn origami_credits_json() -> String {
    origami_credits::credits_json()
}

pub(crate) fn command_record(c: f::Command) -> OrigamiCommand {
    OrigamiCommand {
        id: c.id,
        title: c.title,
        help: c.help,
        enabled_when: c.enabled_when.into(),
        shortcuts: c
            .shortcuts
            .into_iter()
            .map(|s| OrigamiShortcut {
                platform: match s.platform {
                    f::Platform::Macos => OrigamiPlatform::Macos,
                    f::Platform::Windows => OrigamiPlatform::Windows,
                    f::Platform::Linux => OrigamiPlatform::Linux,
                    f::Platform::Android => OrigamiPlatform::Android,
                },
                accelerator: s.accelerator,
            })
            .collect(),
    }
}

/// The command table as `platform` words it, for a host whose core did not open.
#[uniffi::export]
pub fn origami_command_table(platform: OrigamiPlatform) -> Vec<OrigamiCommand> {
    f::commands_for(platform.into())
        .into_iter()
        .map(command_record)
        .collect()
}

/// The core. Make one per process.
#[derive(uniffi::Object)]
pub struct OrigamiCore {
    pub(crate) core: f::Core,
    #[cfg(feature = "fake")]
    fake: Arc<origami_engine::fake::FakeEngine>,
}

impl OrigamiCore {
    fn from_engines(
        mut config: f::Config,
        engines: engines::Engines,
        observer: Option<Arc<dyn OrigamiObserver>>,
    ) -> Res<Arc<Self>> {
        let observer = observer.map(|o| Arc::new(ObserverBridge(o)) as Arc<dyn f::Observer>);
        config.instigator = engines.instigator;
        let core = f::Core::new(config, engines.list, observer)?;
        Ok(Arc::new(Self {
            core,
            #[cfg(feature = "fake")]
            fake: engines.fake,
        }))
    }
}

/// Engine files an app package installs.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiInstalledEngines {
    pub native_dir: String,
    pub qemu_data_dir: String,
    pub qemu_release_digest: String,
    /// The app's cache folder; the runners' sockets and the media cache live in it.
    pub cache_dir: String,
    pub media_cache_dir: Option<String>,
}

/// What a shell tells the core about its host: the platform it behaves as,
/// where the library is and, for an app package, where its engines are.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiHostSetup {
    pub platform: OrigamiPlatform,
    pub library_root: String,
    pub installed: Option<OrigamiInstalledEngines>,
}

impl OrigamiHostSetup {
    fn layout(&self) -> f::HostLayout {
        f::HostLayout {
            library_root: PathBuf::from(&self.library_root),
            installed: self.installed.as_ref().map(|i| {
                let cache = PathBuf::from(&i.cache_dir);
                f::InstalledLayout {
                    native_dir: PathBuf::from(&i.native_dir),
                    qemu_data: PathBuf::from(&i.qemu_data_dir),
                    release_digest: i.qemu_release_digest.clone(),
                    media_cache: i
                        .media_cache_dir
                        .as_ref()
                        .map_or_else(|| cache.join("media"), PathBuf::from),
                    socket_root: cache.join("s"),
                }
            }),
        }
    }
}

#[uniffi::export]
impl OrigamiCore {
    /// Open the core for a host: its profile, and the engines its layout names.
    #[uniffi::constructor]
    pub fn open(
        setup: OrigamiHostSetup,
        observer: Option<Arc<dyn OrigamiObserver>>,
    ) -> Res<Arc<Self>> {
        Self::open_for(setup.platform.into(), setup.layout(), observer)
    }
}

impl OrigamiCore {
    fn open_for(
        platform: f::Platform,
        layout: f::HostLayout,
        observer: Option<Arc<dyn OrigamiObserver>>,
    ) -> Res<Arc<Self>> {
        #[cfg(target_os = "android")]
        crate::stderr_log::install();
        let profile = f::HostProfile::for_platform(platform);
        let engines = engines::build(&layout, &profile)?;
        Self::from_engines(f::Config::for_host(profile, &layout), engines, observer)
    }
}

#[uniffi::export]
impl OrigamiCore {
    /// `library_root` is the folder whose children are machine directories.
    #[uniffi::constructor]
    pub fn new(
        library_root: String,
        observer: Option<Arc<dyn OrigamiObserver>>,
    ) -> Res<Arc<OrigamiCore>> {
        // The desktop layout finds no engine files on a phone and fails much later.
        if f::Platform::host() == f::Platform::Android && !cfg!(feature = "fake") {
            return Err(f::CoreError::new(
                f::ErrorKind::Unsupported,
                "Open the core with OrigamiCore.open and an OrigamiHostSetup on Android.",
            )
            .into());
        }
        Self::open_for(
            f::Platform::host(),
            f::HostLayout::desktop(library_root),
            observer,
        )
    }

    pub fn library_root(&self) -> String {
        self.core.root().to_string_lossy().into_owned()
    }

    /// Switch the library to another folder. Raises a library event; running
    /// machines keep their own paths.
    pub fn set_library_root(&self, library_root: String) {
        self.core.set_root(library_root);
    }

    pub fn engines(&self) -> Vec<OrigamiEngineInfo> {
        self.core
            .engines()
            .into_iter()
            .map(|e| OrigamiEngineInfo {
                name: e.name,
                id: e.id,
                version: e.version,
                max_heads: e.capabilities.max_heads,
                gpu_regions: e.capabilities.gpu_regions,
            })
            .collect()
    }

    /// The app, each engine and the install server with their versions. Runs
    /// the programs not yet asked: call off the UI thread.
    pub fn versions(&self) -> Vec<OrigamiComponent> {
        self.core
            .versions()
            .into_iter()
            .map(|c| OrigamiComponent {
                id: c.id,
                name: c.name,
                version: c.version,
                source: c.source,
                path: c.path.map(|p| p.to_string_lossy().into_owned()),
            })
            .collect()
    }

    /// The versions and the system as lines for a bug report. Call off the UI thread.
    pub fn version_text(&self) -> String {
        self.core.version_text()
    }

    /// This computer, for Diagnostics. Reads the disk and may open the GPU:
    /// call off the UI thread.
    pub fn host(&self) -> OrigamiHost {
        let h = self.host_facts();
        OrigamiHost {
            os_name: h.os_name,
            os_version: h.os_version,
            arch: h.arch,
            cpu_model: h.model,
            cpus: h.cpus as u32,
            memory_bytes: h.memory_bytes,
            gpu: h.gpu,
            gpu_backend: h.gpu_backend,
        }
    }

    /// [`Self::host`] as `Label:   value` lines in Diagnostics' words.
    pub fn host_text(&self) -> String {
        origami_core::hinv::host_text(&self.host_facts())
    }

    /// The About egg's `hinv`-style host inventory. Reads the disk and may
    /// open the GPU: call off the UI thread. Nothing leaves the machine.
    pub fn hinv(&self) -> String {
        let machines = self
            .core
            .list_machines()
            .ok()
            .map(|l| l.into_iter().map(|m| (m.name, m.product)).collect());
        let gpu = crate::engines::gpu_name();
        origami_core::hinv::format(&origami_core::hinv::gather(
            &self.core.root(),
            machines,
            gpu,
        ))
    }

    pub fn open_machine(&self, key: String) -> Res<Arc<OrigamiMachine>> {
        Ok(Arc::new(OrigamiMachine(self.core.open_machine(&key)?)))
    }

    pub fn commands(&self) -> Vec<OrigamiCommand> {
        self.core
            .commands()
            .into_iter()
            .map(command_record)
            .collect()
    }

    /// The machines whose disks are being copied for a move, for `QuitCopying`.
    pub fn copying(&self) -> Vec<String> {
        self.core.copying()
    }

    /// Cancel those copies and wait until each has cleaned up. Off the UI thread.
    pub fn stop_copying(&self) {
        self.core.stop_copying();
    }

    /// Stop delivering events. Running guests keep running.
    pub fn shutdown(&self) {
        self.core.shutdown();
    }
}

impl OrigamiCore {
    fn host_facts(&self) -> origami_core::hinv::Host {
        let mut host = origami_core::hinv::gather(&self.core.root(), None, engines::gpu_name());
        host.gpu_backend = engines::gpu_backend();
        host
    }
}

#[cfg(feature = "fake")]
impl OrigamiCore {
    fn fake_session(&self, key: &str) -> Res<Arc<origami_engine::fake::FakeSession>> {
        let machine = self.core.open_machine(key)?;
        Ok(self
            .fake
            .session_in(std::path::Path::new(machine.key()))
            .ok_or_else(|| {
                f::CoreError::new(f::ErrorKind::NotRunning, "the machine was never started")
            })?)
    }
}

/// Only in builds with the fake engine: drive a started machine.
#[cfg(feature = "fake")]
#[uniffi::export]
impl OrigamiCore {
    /// The folders `remove_machine` has moved to the "trash" so far, in order.
    pub fn fake_trashed(&self) -> Vec<String> {
        f::selftest_trashed()
    }

    /// Give the started machine `key` a new picture.
    pub fn fake_advance_frame(&self, key: String) -> Res<()> {
        let session = self.fake_session(&key)?;
        session.advance_frame();
        Ok(())
    }

    /// The input events that reached the engine for the started machine
    /// `key`, in order, as `{:?}` text such as `Key { key: A, down: true }`.
    pub fn fake_input(&self, key: String) -> Res<Vec<String>> {
        let session = self.fake_session(&key)?;
        Ok(session.input().iter().map(|e| format!("{e:?}")).collect())
    }

    /// The CD changes that reached the engine for the started machine `key`,
    /// in order, as `drive image` with `eject` for no image.
    pub fn fake_media(&self, key: String) -> Res<Vec<String>> {
        let session = self.fake_session(&key)?;
        Ok(session
            .media_changes()
            .into_iter()
            .map(|(drive, image)| match image {
                Some(image) => format!("{drive} {}", image.display()),
                None => format!("{drive} eject"),
            })
            .collect())
    }

    pub fn fake_lit(&self, key: String, lit: bool) -> Res<()> {
        self.fake_session(&key)?.set_lit(lit);
        Ok(())
    }

    pub fn fake_reset(&self, key: String) -> Res<()> {
        self.fake_session(&key)?.reset_guest();
        Ok(())
    }

    /// Make the guest print `text` on its console.
    pub fn fake_say(&self, key: String, text: String) -> Res<()> {
        self.fake_session(&key)?.say(&text);
        Ok(())
    }
}
