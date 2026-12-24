//! [`IrisEngine`]: iris machines, run by a runner process this engine starts.

use crate::describe::{self, Iris};
use crate::session::{self, IrisSession};
use crate::ENGINE;
use origami_engine::{
    Capabilities, ConsoleTransport, Control, Description, DiskFormat, DisplayKind, DisplayRequest,
    DriveFormats, DriveKind, Engine, EngineInfo, IdentityKind, LaunchPlan, MachineId, Report,
    Result, RunnerOptions, Session, Wake, Wiring,
};
use origami_machine::describe::Problem;
use origami_machine::dir::MachineDir;
use origami_machine::files::Texts;
use origami_machine::model::Machine;
use origami_machine::stores::FirmwareSet;
use origami_machine::{Build, Drive};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub struct IrisEngine {
    /// The `origami` executable that hosts the machine: it is run as
    /// `_serve DIR`, and has iris linked in.
    runner: PathBuf,
    options: RunnerOptions,
    description: OnceLock<Arc<Description>>,
    next_id: AtomicU32,
    /// Holds the stand-in for the PROM image a create is handed: iris runs
    /// its own. Made when a create asks.
    embedded: Mutex<Option<tempfile::TempDir>>,
    /// Whether this process draws the display itself, and with what GPU
    /// import; otherwise the session hands out the runner's socket.
    attach: Mutex<Option<Option<Arc<dyn origami_display::Importer>>>>,
}

impl IrisEngine {
    pub fn new(runner: impl Into<PathBuf>) -> Self {
        Self {
            runner: runner.into(),
            options: RunnerOptions::default(),
            description: OnceLock::new(),
            next_id: AtomicU32::new(1),
            embedded: Mutex::new(None),
            attach: Mutex::new(None),
        }
    }

    /// An engine whose runners start with `options`.
    pub fn with_options(runner: impl Into<PathBuf>, options: RunnerOptions) -> Self {
        let mut engine = Self::new(runner);
        engine.options = options;
        engine
    }

    /// Draw machines' displays in this process: sessions started after this
    /// hand out frames, taken into the GPU with `importer` where it can.
    pub fn attach_display(&self, importer: Option<Arc<dyn origami_display::Importer>>) {
        *self.attach.lock().unwrap() = Some(importer);
    }
}

/// What a launch needs, as the plan's payload.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct IrisPlan {
    pub runner: PathBuf,
    #[serde(default)]
    pub options: RunnerOptions,
    /// The machine as planned, in machine file form: the runner reads it,
    /// so a launch does not depend on what `machine.toml` says.
    pub machine: Texts,
    pub name: String,
    pub hold: bool,
    /// Drives that take media, by guest name.
    pub removable: Vec<String>,
    /// Publish the picture on a display protocol 4 socket.
    #[serde(default)]
    pub display: bool,
}

/// The iris commit this build links, from the `rev` of the dependency in this
/// crate's manifest. Cargo refuses a build whose lock disagrees with it.
fn pin() -> Option<String> {
    let manifest = include_str!("../Cargo.toml");
    let line = manifest.lines().find(|l| l.starts_with("iris = "))?;
    let rev = line.split("rev = \"").nth(1)?.split('"').next()?;
    (rev.len() >= 7 && rev.bytes().all(|b| b.is_ascii_hexdigit())).then(|| rev.to_owned())
}

impl IrisEngine {
    /// The rules only iris has.
    fn check_rules(&self, m: &Machine, build: &Build) -> Result<()> {
        let file = m.to_file();
        if self.options.sockets.private_dir().is_some() {
            crate::config::check_private(build, &file)?;
        } else {
            crate::config::check(build, &file)?;
        }
        describe::banks_for(build, m.memory.per_node_mib).map(|_| ())
    }
}

impl Engine for IrisEngine {
    fn starts_muted(&self) -> origami_engine::StartMute {
        self.options.start_mute()
    }

    fn info(&self) -> EngineInfo {
        let formats = |kind| DriveFormats {
            kind,
            formats: vec![DiskFormat::Raw, DiskFormat::Chd],
            preferred: DiskFormat::Raw,
        };
        EngineInfo {
            id: ENGINE.into(),
            version: pin().map(|commit| commit[..7].to_owned()),
            source: pin(),
            program: None,
            capabilities: Capabilities {
                display: DisplayKind::Socket,
                max_heads: 1,
                gpu_regions: false,
                host_dns: true,
                // iris models neither a power button nor an NMI.
                controls: vec![Control::Reset, Control::Pause, Control::Resume],
                disk_formats: vec![formats(DriveKind::Disk), formats(DriveKind::Cdrom)],
                console: ConsoleTransport::RawTcp,
                identity: IdentityKind::Iris,
                attach: false,
                audio: vec![],
            },
        }
    }

    fn describe(&self) -> Result<Arc<Description>> {
        let described = || Arc::new(describe::description(Iris::Linked));
        Ok(self.description.get_or_init(described).clone())
    }

    fn firmware(
        &self,
        _build: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<FirmwareSet> {
        if boot_prom.is_some() || io_prom.is_some() {
            return Err(
                "iris machines run iris's built-in PROM; a PROM file is not supported".into(),
            );
        }
        let mut held = self.embedded.lock().unwrap();
        let dir = match &*held {
            Some(dir) => dir.path().to_path_buf(),
            None => held.insert(tempfile::tempdir()?).path().to_path_buf(),
        };
        let marker = dir.join("embedded-prom");
        fs::write(&marker, b"")?;
        Ok(FirmwareSet {
            boot_prom: marker,
            io_prom: None,
        })
    }

    fn with_station_address(
        &self,
        dir: &Path,
        build: &Build,
        mac: &str,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        let mac = crate::nvram::parse_mac(mac).ok_or("the MAC is malformed")?;
        let mut stores = vec![];
        for store in &build.stores {
            if let Some(kind) = crate::nvram::Kind::of(&store.initial) {
                let path = origami_machine::stores::state_path(dir, store);
                let image = crate::nvram::with_address(fs::read(&path)?, kind, mac);
                stores.extend(image.map(|image| (path, image)));
            }
        }
        Ok(stores)
    }

    fn validate(&self, m: &Machine, dir: &MachineDir) -> Report {
        let machines = match self.describe() {
            Ok(machines) => machines,
            Err(error) => return Report::error(error.to_string()),
        };
        if m.engine.id != ENGINE {
            return Report::error(format!("the machine is for {}, not iris", m.engine.id));
        }
        match origami_machine::validate(&machines, dir.path(), &m.to_file())
            .and_then(|build| self.check_rules(m, &build))
        {
            Ok(()) => Report::default(),
            Err(error) => Report::error_of(&*error),
        }
    }

    fn problems(&self, m: &Machine, build: &Build) -> Vec<Problem> {
        let refused = self.check_rules(m, build).err();
        refused
            .map(|error| Problem::new("engine", "system", error))
            .into_iter()
            .collect()
    }

    fn guest_writes(&self, dir: &MachineDir, drive: &Drive) -> Vec<PathBuf> {
        dir.guest_writes("iris-overlays", &[".diff.chd", ".overlay"], drive)
    }

    fn prepare_stores(&self, o: &Build, proms: &FirmwareSet, state: &Path) -> Result<()> {
        for prom in std::iter::once(&proms.boot_prom).chain(&proms.io_prom) {
            if !prom.is_file() {
                return Err(format!("cannot read {}", prom.display()).into());
            }
        }
        fs::create_dir(state)?;
        let result = o.stores.iter().try_for_each(|item| -> Result<()> {
            let bytes = match (item.initial.as_str(), crate::nvram::Kind::of(&item.initial)) {
                // The runner fills the last two before the first start: only
                // iris has their contents.
                ("zero" | "boot-prom" | "controller-nvram", _) => vec![0u8; item.size as usize],
                ("erased", _) => vec![0xffu8; item.size as usize],
                (_, Some(kind)) => kind.blank(),
                (other, None) => return Err(format!("iris cannot create a {other} store").into()),
            };
            fs::write(state.join(item.file()), bytes)?;
            Ok(())
        });
        if let Err(error) = result {
            let _ = fs::remove_dir_all(state);
            return Err(error);
        }
        Ok(())
    }

    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        let mut name = stem.as_os_str().to_owned();
        name.push(".");
        name.push(DiskFormat::Raw.extension());
        let path = PathBuf::from(name);
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| format!("disk {}: {error}", path.display()))?;
        file.set_len(size_mib << 20)?;
        Ok(path)
    }

    fn plan(&self, m: &Machine, dir: &MachineDir, w: &Wiring) -> Result<LaunchPlan> {
        let mut file = m.to_file();
        // `console=d` for this launch: a new machine's PROM talks on the serial line.
        if w.once.iter().any(|o| o == "console=d") {
            file.firstboot
                .get_or_insert_with(Default::default)
                .nvram
                .insert("console".into(), "d".into());
        }
        let plan = IrisPlan {
            runner: self.runner.clone(),
            options: self.options.clone(),
            machine: Texts::of(&file)?,
            name: w.name.clone(),
            hold: w.paused,
            removable: m
                .drives
                .iter()
                .filter(|drive| drive.kind == "cdrom")
                .map(|drive| drive.name.clone())
                .collect(),
            display: matches!(w.display, DisplayRequest::Shared { .. }),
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
        cancelled: origami_engine::Cancelled,
    ) -> Result<Arc<dyn Session>> {
        if plan.engine() != ENGINE {
            return Err(format!("a {} plan is not an iris plan", plan.engine()).into());
        }
        let spec: IrisPlan = serde_json::from_value(plan.payload().clone())?;
        let id = MachineId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let attach = self.attach.lock().unwrap().clone();
        let session: Arc<IrisSession> =
            session::launch(id, plan.dir(), &spec, wake, attach, &*cancelled)?;
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_indy_needs_no_prom_file_on_any_host() {
        let engine = IrisEngine::new("origami");
        let build = &engine.describe().unwrap().builds[0];
        let set = engine.firmware(build, None, None).unwrap();
        assert!(set.boot_prom.is_file() && set.io_prom.is_none());
        assert!(engine.firmware(build, Some(Path::new("p")), None).is_err());
    }

    #[test]
    fn iris_asks_the_host_to_answer_its_dns() {
        assert!(IrisEngine::new("origami").info().capabilities.host_dns);
    }

    #[test]
    fn the_version_is_the_commit_the_lock_pins() {
        let lock = include_str!("../../../Cargo.lock");
        let commit = pin().expect("the manifest pins iris at a commit");
        assert!(lock.contains(&format!("jamesbraid/iris?rev={commit}#{commit}")));
        let info = IrisEngine::new("origami").info();
        assert_eq!(info.version.as_deref(), Some(&commit[..7]));
        assert_eq!(info.source, Some(commit));
    }

    #[test]
    fn a_store_write_failure_removes_the_partial_state() {
        let root = tempfile::tempdir().unwrap();
        let boot_prom = root.path().join("prom");
        fs::write(&boot_prom, [0u8]).unwrap();
        let proms = FirmwareSet {
            boot_prom,
            io_prom: None,
        };
        let mut build = describe::description(Iris::Linked)
            .builds
            .into_iter()
            .find(|build| build.id == "indy.1")
            .unwrap();
        let mut broken = build.stores[0].clone();
        broken.name = "missing/store".into();
        build.stores.push(broken);
        let state = root.path().join("state");

        let error = IrisEngine::new("unused")
            .prepare_stores(&build, &proms, &state)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(!state.exists());
    }
}
