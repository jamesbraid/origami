//! The entry point: a [`Core`] owns the engines it was given, the event
//! dispatcher and the machines opened through it.

#[cfg(any(target_os = "linux", target_os = "android"))]
mod archive_import;

use super::android_machines::{
    self, AndroidHostMemory, AndroidMemoryAdmission, AndroidOfferingSummary,
};
use super::commands::{self, Command};
use super::disks::DiskImageCheck;
use super::error::{CoreError, CoreResult, ErrorKind};
use super::event::{Dispatcher, EventKind, Observer, Slot};
use super::machine::{ExitReason, Machine, MachineState, Shared};
use super::operation::{self, Operation};
use crate::Report;
use origami_engine::{Capabilities, Catalogue, Engine};
use origami_machine::dir::MachineDir;
use origami_machine::model;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Config {
    /// Where the machine library lives: every child directory holding a
    /// `machine.toml` is a machine.
    pub root: PathBuf,
    /// Download cache root, or the desktop default when absent.
    pub cache_dir: Option<PathBuf>,
    /// What this host offers and how it behaves.
    pub profile: super::HostProfile,
    /// How much console output a machine keeps for late readers.
    pub console_ring_bytes: usize,
    /// How long a clean stop waits for the machine to end before its
    /// operation fails. The machine is not killed; Force Quit ends it.
    pub stop_patience: Duration,
    pub stage_timing: super::surface::StageTiming,
    /// The install media server's program. Without it the install calls
    /// that run it fail.
    pub instigator: Option<PathBuf>,
    /// Moves a folder to the platform's trash; tests swap in a recorder.
    pub trash: fn(&Path) -> Result<(), String>,
}

/// Delete a library entry outright, for a host that has no trash.
pub(super) fn android_delete(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if metadata.file_type().is_symlink() {
        std::fs::remove_file(path)
    } else if metadata.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        return Err("The machine entry is not a directory.".into());
    }
    .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
#[cfg_attr(feature = "selftest", allow(dead_code))]
fn system_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}

// The trash crate is not built for Android.
#[cfg(target_os = "android")]
#[cfg_attr(feature = "selftest", allow(dead_code))]
fn system_trash(path: &Path) -> Result<(), String> {
    android_delete(path)
}

/// With the `selftest` feature, "trashing" deletes the folder and records it,
/// so an app's self-test never reaches the host's real trash.
#[cfg(feature = "selftest")]
static TRASHED: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[cfg(all(feature = "selftest", not(target_os = "android")))]
fn selftest_trash(path: &Path) -> Result<(), String> {
    TRASHED
        .lock()
        .unwrap()
        .push(path.to_string_lossy().into_owned());
    std::fs::remove_dir_all(path).map_err(|e| e.to_string())
}

/// The library entries removed so far under the `selftest` feature, in order.
#[cfg(feature = "selftest")]
pub fn selftest_trashed() -> Vec<String> {
    TRASHED.lock().unwrap().clone()
}

impl Config {
    /// A config for a host of this profile and layout.
    pub fn for_host(profile: super::HostProfile, layout: &super::HostLayout) -> Self {
        let mut config = Self::with_profile(&layout.library_root, profile);
        config.cache_dir = layout.installed.as_ref().map(|i| i.media_cache.clone());
        config
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_profile(root, super::HostProfile::host())
    }

    fn with_profile(root: impl Into<PathBuf>, profile: super::HostProfile) -> Self {
        // A self-test build waits less for a picture, so its checks stay short.
        #[cfg(feature = "selftest")]
        let settle = Duration::from_millis(400);
        #[cfg(not(feature = "selftest"))]
        let settle = super::surface::StageTiming::default().settle;
        let stage_timing = super::surface::StageTiming {
            settle,
            no_picture_after: profile.no_picture_after,
            ..Default::default()
        };
        #[cfg(feature = "selftest")]
        let host_trash: fn(&Path) -> Result<(), String> = selftest_trash;
        #[cfg(not(feature = "selftest"))]
        let host_trash: fn(&Path) -> Result<(), String> = system_trash;
        Self {
            root: root.into(),
            cache_dir: None,
            profile,
            console_ring_bytes: 1 << 20,
            stop_patience: Duration::from_secs(30),
            stage_timing,
            instigator: None,
            trash: if profile.guarded_removal {
                android_delete
            } else {
                host_trash
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EngineSummary {
    pub id: String,
    /// What a person calls the engine, such as `QEMU`.
    pub name: String,
    pub version: Option<String>,
    pub capabilities: Capabilities,
}

/// A machine an engine offers to create, with nothing engine-specific.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferingSummary {
    pub id: String,
    /// What the New Machine picker shows, such as `Fuel, 1 CPU`.
    pub label: String,
    pub engine: String,
    pub product: String,
    pub topology: String,
    /// What a person calls the topology, such as `Origin 200`.
    pub topology_name: String,
    /// Whether a machine made with the defaults has a graphics head, as
    /// against a serial console only.
    pub has_display: bool,
    /// Whether the machine runs IRIX, so Install IRIX applies.
    pub runs_irix: bool,
    pub nodes: u32,
    pub cpus: u32,
    pub memory_default_mib: u32,
    pub memory_accepted_mib: Vec<u32>,
    /// Where the firmware comes from on this host.
    pub firmware: FirmwareSource,
    /// Each accepted memory size and whether this host can run it now.
    pub memory_choices: Vec<MemoryChoice>,
}

/// Where a new machine's firmware comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareSource {
    /// The engine carries it.
    Bundled,
    /// The core fetches and verifies it when the machine is made.
    Downloaded,
    /// The person picks the files.
    UserSupplied,
}

/// One memory size an offering accepts, with the host's answer for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryChoice {
    pub mib: u32,
    pub allowed: bool,
    /// Why it is not allowed, in the core's words.
    pub problem: Option<String>,
}

fn firmware_source(profile: &super::HostProfile, engine: &str) -> FirmwareSource {
    if profile.user_firmware_engines.contains(&engine) {
        FirmwareSource::UserSupplied
    } else if engine == "iris" {
        FirmwareSource::Bundled
    } else {
        FirmwareSource::Downloaded
    }
}

/// The index, among `(id, product)` pairs, of the model New Machine selects:
/// the Octane2 by its catalogue id, else any Octane2, else the first.
pub fn default_offering<'a>(offers: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<usize> {
    let offers: Vec<_> = offers.into_iter().collect();
    let at = |f: &dyn Fn(&(&str, &str)) -> bool| offers.iter().position(f);
    at(&|o| o.0 == "octane2.1")
        .or_else(|| at(&|o| o.1 == "octane2"))
        .or(if offers.is_empty() { None } else { Some(0) })
}

#[cfg(test)]
mod default_offering_tests {
    use super::default_offering;

    // The shells pass the catalogue's offering ids and products, as the fixture spells them.
    #[test]
    fn prefers_the_octane2_by_its_catalogue_id_then_product_then_the_first() {
        let fuel = ("fuel.1", "fuel");
        let o2 = ("o2.1", "o2");
        let octane2 = ("octane2.1", "octane2");
        let other = ("octane2.2", "octane2");
        assert_eq!(default_offering([fuel, o2, octane2]), Some(2));
        assert_eq!(default_offering([fuel, other]), Some(1));
        assert_eq!(default_offering([fuel]), Some(0));
        assert_eq!(default_offering([]), None);
    }
}

/// One entry of the machine library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineSummary {
    /// Pass to [`Core::open_machine`].
    pub key: String,
    pub name: String,
    pub product: String,
    /// The product's SGI name, such as "Origin 200", for showing to people.
    pub product_label: String,
    pub topology: Option<String>,
    /// What a person calls the topology; the topology itself where the
    /// catalogue has no name for it.
    pub topology_name: Option<String>,
    /// The tiles under the machine's name: memory, nodes where several, model.
    pub cards: Vec<super::SummaryCard>,
    /// Whether the machine has a graphics head, from its file.
    pub has_display: bool,
    /// Whether the machine runs IRIX, so Install IRIX applies.
    pub runs_irix: bool,
    pub nodes: u32,
    pub memory_per_node_mib: u32,
    /// Known only for a machine opened through this core.
    pub state: MachineState,
    /// Why the machine file cannot be used, when it cannot.
    pub problem: Option<String>,
    /// Made by an older Origami: [`Core::upgrade_machine`] first, then it opens.
    pub needs_upgrade: bool,
    /// What the system disk holds, such as `IRIX 6.5.30`, once read. A first
    /// listing starts the read and a library event follows it.
    pub system_disk: Option<String>,
    /// Whether this host can run the machine's memory now; none where the host
    /// does not hold machines to a memory budget, or the machine is not idle.
    pub memory_admission: Option<AndroidMemoryAdmission>,
    /// The machine's network mode, none where its file cannot be read.
    pub network_mode: Option<crate::NetworkMode>,
}

/// What [`Core::remove_machine`] left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    /// The library entry that was moved: what a toast names.
    pub name: String,
    /// Disk images the machine used in place, outside its folder.
    pub disk_left: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CreateRequest {
    /// The directory name under the library root.
    pub name: String,
    /// An [`OfferingSummary::id`].
    pub offering: String,
    /// An [`EngineSummary::id`] that lists the offering; without it the
    /// first engine that does. The machine keeps this engine for life.
    pub engine: Option<String>,
    pub memory_per_node_mib: Option<u32>,
    /// A graphics product, or `none`; without it the topology's default pipe.
    pub graphics: Option<String>,
    pub boot_prom: Option<PathBuf>,
    pub io_prom: Option<PathBuf>,
    pub system_disk: Option<SystemDisk>,
    /// The machine's ID as typed, 1 to 2999; empty or none takes the lowest free one.
    pub emu_id: Option<String>,
    /// The Ethernet address; without it the one the ID makes.
    pub mac: Option<String>,
}

/// The system disk a new machine starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SystemDisk {
    /// A new empty disk of this many GB.
    Empty { gb: u32 },
    /// A disk image the user has: used where it is, or copied into the
    /// machine's folder first. `overlay` keeps a CHD's changes apart.
    Image {
        file: PathBuf,
        copy: bool,
        overlay: bool,
    },
    /// A ready-made disk, by `ReadyDisk::name`: downloaded and checked first
    /// when it is not cached, then copied into the machine's folder with its
    /// changes kept apart. The cached file is never written.
    Ready { name: String },
}

pub(crate) fn attach_request(file: &Path, target: u32, overlay: bool) -> crate::DriveRequest {
    crate::DriveRequest {
        file: file.to_path_buf(),
        kind: crate::DriveKind::Disk,
        target,
        overlay: overlay && origami_machine::is_chd(file),
    }
}

/// The preset `offering` is the only one of, or none: with several presets
/// on one offering (Octane2 IMPACT and VPro) the catalogue's defaults apply.
fn preset_of(machines: &origami_machine::Machines, offering: &origami_machine::Offering) -> String {
    let mut found = origami_machine::profiles::presets(machines)
        .into_iter()
        .filter(|(_, o)| o.id == offering.id);
    match (found.next(), found.next()) {
        (Some((name, _)), None) => name,
        _ => String::new(),
    }
}

pub(crate) struct CoreInner {
    #[cfg(test)]
    pub(super) open_test_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(test)]
    pub(super) remove_test_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    pub(super) config: Config,
    /// The live library root; `config.root` is only where it started.
    root: RwLock<PathBuf>,
    pub(super) engines: Vec<Arc<dyn Engine>>,
    /// What Instigator said its version is; a failed ask is made again.
    pub(super) instigator_version: Mutex<Option<String>>,
    catalogues: Mutex<Vec<Option<Arc<Catalogue>>>>,
    dispatcher: Dispatcher,
    pub(super) slot: Arc<Slot>,
    machines: Mutex<HashMap<PathBuf, Machine>>,
    machine_epoch: AtomicU64,
    next_operation: Arc<AtomicU64>,
    pub(super) android_memory: super::android_reservations::Reservations,
    /// Install operations, which own child processes and the console lease.
    installs: Mutex<Vec<Operation>>,
    /// Machines an automated install halted: an Instigator before 0.6.0 then
    /// exits 1 when the guest's network goes away, which is not an error.
    halted: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl Drop for CoreInner {
    fn drop(&mut self) {
        let installs = std::mem::take(&mut *self.installs.lock().unwrap());
        for install in &installs {
            install.cancel();
        }
        for install in &installs {
            install.wait(Some(std::time::Duration::from_secs(10)));
        }
    }
}

/// Clones share one core.
#[derive(Clone)]
pub struct Core {
    pub(super) inner: Arc<CoreInner>,
}

impl Core {
    /// A core over `engines`, in order of preference. `observer` hears events
    /// on a thread the core owns.
    pub fn new(
        config: Config,
        engines: Vec<Arc<dyn Engine>>,
        observer: Option<Arc<dyn Observer>>,
    ) -> CoreResult<Core> {
        if engines.is_empty() {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "a core needs at least one engine",
            ));
        }
        recover_creation_stages(&config.root);
        let dispatcher = Dispatcher::new(observer);
        let slot = dispatcher.slot(None);
        Ok(Core {
            inner: Arc::new(CoreInner {
                root: RwLock::new(config.root.clone()),
                android_memory: super::android_reservations::Reservations::new(
                    config.profile.memory_admission,
                ),
                config,
                catalogues: Mutex::new(vec![None; engines.len()]),
                engines,
                instigator_version: Mutex::new(None),
                dispatcher,
                slot,
                #[cfg(test)]
                open_test_hook: Mutex::new(None),
                #[cfg(test)]
                remove_test_hook: Mutex::new(None),
                machines: Mutex::default(),
                machine_epoch: AtomicU64::new(0),
                next_operation: Arc::new(AtomicU64::new(1)),
                installs: Mutex::default(),
                halted: Arc::default(),
            }),
        })
    }

    /// Stop delivering events and wait for a callback in flight to return, so
    /// do not call it while holding a lock the observer takes. Machines keep
    /// running; calls still work.
    pub fn shutdown(&self) {
        self.inner.dispatcher.shutdown();
    }

    pub fn root(&self) -> PathBuf {
        self.inner.root()
    }

    /// Point the library at another folder and tell the observer it changed.
    /// Open and running machines are untouched: they keep their own paths.
    pub fn set_root(&self, root: impl Into<PathBuf>) {
        *self.inner.root.write().unwrap() = root.into();
        self.inner.slot.raise(&[EventKind::Library]);
    }

    /// An advisory check for the New Machine name field. Create checks the
    /// name again before reserving and publishing the machine directory.
    pub fn machine_name_problem(&self, name: &str) -> Option<String> {
        machine_name_problem_at(&self.inner.root(), name, cfg!(windows))
    }

    /// Update the latest memory facts supplied by Android's ActivityManager.
    pub fn set_android_memory_info(&self, memory: AndroidHostMemory) {
        self.inner.android_memory.set_memory(memory);
    }

    /// Unlimited memory for a core of the fake engine, which has no phone to ask.
    #[cfg(any(test, feature = "fake"))]
    fn fake_memory(&self) -> Option<AndroidHostMemory> {
        self.inner
            .engines
            .iter()
            .any(|engine| engine.info().id == "fake")
            .then_some(AndroidHostMemory {
                total_bytes: u64::MAX,
                available_bytes: u64::MAX,
                low_memory: false,
            })
    }

    /// The allowed Android offerings with a device-memory result for each
    /// accepted memory size.
    pub fn android_catalogue(&self) -> CoreResult<Vec<AndroidOfferingSummary>> {
        let memory = self.inner.android_memory.memory();
        #[cfg(any(test, feature = "fake"))]
        if let Some(unlimited) = self.fake_memory() {
            return Ok(android_machines::android_test_offerings(
                &self.catalogue()?,
                unlimited,
            ));
        }
        let mut entries = android_machines::android_offerings(&self.catalogue()?, memory);
        for entry in &mut entries {
            for option in &mut entry.memory {
                let result = self.inner.android_memory.admission(
                    None,
                    entry.offering.nodes,
                    option.memory_per_node_mib,
                );
                option.budget_bytes = result.budget;
                option.allowed = result.allowed;
                if !option.allowed && option.problem.is_none() {
                    option.problem = android_machines::memory_admission(
                        Some(AndroidHostMemory::default()),
                        entry.offering.nodes,
                        option.memory_per_node_mib,
                    )
                    .problem;
                }
            }
        }
        Ok(entries)
    }

    /// Whether each accepted per-node memory size fits the current Android budget.
    pub fn android_memory_options(
        &self,
        nodes: u32,
        accepted_mib: &[u32],
    ) -> Vec<AndroidMemoryAdmission> {
        #[cfg(any(test, feature = "fake"))]
        let fake = self.fake_memory();
        #[cfg(not(any(test, feature = "fake")))]
        let fake: Option<AndroidHostMemory> = None;
        let memory = fake.or_else(|| self.inner.android_memory.memory());
        accepted_mib
            .iter()
            .map(|&mib| {
                let mut option = android_machines::memory_admission(memory, nodes, mib);
                if memory.is_some() && fake.is_none() {
                    let result = self.inner.android_memory.admission(None, nodes, mib);
                    option.budget_bytes = result.budget;
                    option.allowed = result.allowed;
                    if !option.allowed && option.problem.is_none() {
                        option.problem = android_machines::memory_admission(
                            Some(AndroidHostMemory::default()),
                            nodes,
                            mib,
                        )
                        .problem;
                    }
                }
                option
            })
            .collect()
    }

    pub fn engines(&self) -> Vec<EngineSummary> {
        self.inner
            .engines
            .iter()
            .map(|engine| {
                let info = engine.info();
                EngineSummary {
                    name: super::engine_name(&info.id),
                    id: info.id,
                    version: info.version,
                    capabilities: info.capabilities,
                }
            })
            .collect()
    }

    /// The machine ID and Ethernet address a new machine of `offering` would
    /// get with the choices so far (`emu_id` as typed), and why they cannot be
    /// used. Reads the library folder; off the UI thread.
    pub fn preview_new_identity(
        &self,
        offering: &str,
        engine: Option<&str>,
        emu_id: &str,
        mac: Option<&str>,
    ) -> CoreResult<super::IdentityPreview> {
        let (index, offer) = self.inner.find_offering(offering, engine)?;
        let machines = self.inner.catalogue(index)?;
        // Machines are compared by the folder they sit in, so any new name will do.
        let dir = self.inner.root().join(".new-machine");
        Ok(super::network::preview(
            &machines, &dir, &offer, emu_id, mac,
        ))
    }

    /// What can be created: the engines' offerings, neutral fields only.
    /// The first call may start an engine's program.
    pub fn catalogue(&self) -> CoreResult<Vec<OfferingSummary>> {
        let mut out = Vec::new();
        for index in 0..self.inner.engines.len() {
            let id = self.inner.engines[index].info().id;
            let catalogue = self.inner.catalogue(index)?;
            for o in &catalogue.offerings {
                // An engine with no graphics records says so in its own data.
                let declared = o.engine.get(&id).and_then(|data| data["display"].as_bool());
                // One offering the catalogue cannot describe must not hide the rest.
                let has_display = match declared.map_or_else(
                    || {
                        origami_machine::profiles::has_default_display(
                            &catalogue,
                            &preset_of(&catalogue, o),
                            o,
                        )
                    },
                    Ok,
                ) {
                    Ok(shown) => shown,
                    Err(error) => {
                        eprintln!("origami: skipping offering {}: {error}", o.id);
                        continue;
                    }
                };
                out.push(OfferingSummary {
                    id: o.id.clone(),
                    label: origami_machine::listing::offering_label(o),
                    engine: id.clone(),
                    product: o.product.clone(),
                    topology: o.topology.clone(),
                    topology_name: origami_machine::listing::machine_name(&o.topology).into(),
                    has_display,
                    runs_irix: origami_machine::install::runs_irix(&o.product, &o.topology),
                    nodes: o.nodes,
                    cpus: o.cpus,
                    memory_default_mib: origami_machine::profiles::default_memory(o),
                    memory_accepted_mib: o.memory.accepted.clone(),
                    firmware: firmware_source(&self.inner.config.profile, &id),
                    memory_choices: o
                        .memory
                        .accepted
                        .iter()
                        .map(|&mib| self.memory_choice(&id, o.nodes, mib))
                        .collect(),
                });
            }
        }
        if let Some(allowed) = self.inner.config.profile.offerings {
            if !self.inner.engines.iter().any(|e| e.info().id == "fake") {
                out = android_machines::filter_supported(&out, allowed);
            }
        }
        Ok(out)
    }

    fn memory_choice(&self, engine: &str, nodes: u32, mib: u32) -> MemoryChoice {
        if !self.inner.android_memory.enforces(engine) {
            return MemoryChoice {
                mib,
                allowed: true,
                problem: None,
            };
        }
        let admission =
            android_machines::memory_admission(self.inner.android_memory.memory(), nodes, mib);
        MemoryChoice {
            mib,
            allowed: admission.allowed,
            problem: admission.problem,
        }
    }

    /// The machines under the library root, by name. A machine whose file
    /// cannot be read is listed with a `problem`.
    pub fn list_machines(&self) -> CoreResult<Vec<MachineSummary>> {
        let entries = match std::fs::read_dir(self.inner.root()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error.into()),
        };
        let mut out = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if is_creation_stage(&path) {
                continue;
            }
            if !path.join("machine.toml").is_file() {
                continue;
            }
            let name = entry_name(&path);
            let key = path.canonicalize().unwrap_or_else(|_| path.clone());
            let state = self.inner.machines.lock().unwrap().get(&key).map_or(
                MachineState::NotRunning,
                |m| {
                    let view = m.view();
                    // A guest that powered off or was stopped by us is simply stopped.
                    match (view.state, view.exit_reason) {
                        (
                            MachineState::Exited,
                            Some(ExitReason::GuestPoweredOff | ExitReason::HostStopped),
                        ) => MachineState::NotRunning,
                        (state, _) => state,
                    }
                },
            );
            let state = if state == MachineState::NotRunning && left_running(&path) {
                MachineState::LeftRunning
            } else {
                state
            };
            let key = key.to_string_lossy().into_owned();
            let legacy = is_legacy(&path);
            out.push(match origami_machine::read_machine(&path) {
                Ok(file) => {
                    let topology_name = file
                        .machine
                        .topology
                        .as_deref()
                        .map(|t| origami_machine::listing::machine_name(t).to_string());
                    let product_label = origami_machine::product_label(
                        &file.machine.model,
                        file.machine.topology.as_deref(),
                    );
                    let memory_per_node_mib = file
                        .machine
                        .memory_per_node
                        .trim_end_matches("MiB")
                        .parse()
                        .unwrap_or(0);
                    let system_disk = self.system_disk_label(&path, &file, state);
                    let memory_admission = self.listed_admission(&key, state);
                    MachineSummary {
                        runs_irix: origami_machine::install::runs_irix(
                            &file.machine.model,
                            file.machine.topology.as_deref().unwrap_or_default(),
                        ),
                        key,
                        name,
                        cards: super::summary_cards(
                            topology_name.as_deref().unwrap_or(&product_label),
                            file.machine.nodes,
                            memory_per_node_mib,
                            system_disk.as_deref(),
                        ),
                        system_disk,
                        product_label,
                        product: file.machine.model,
                        topology_name,
                        has_display: !file.pipe.is_empty(),
                        topology: file.machine.topology,
                        nodes: file.machine.nodes,
                        memory_per_node_mib,
                        state,
                        problem: None,
                        needs_upgrade: legacy,
                        network_mode: crate::NetworkMode::parse(&file.network.mode),
                        memory_admission,
                    }
                }
                Err(error) => {
                    let error = CoreError::machine(error);
                    MachineSummary {
                        key,
                        name,
                        product: String::new(),
                        product_label: String::new(),
                        topology: None,
                        topology_name: None,
                        cards: Vec::new(),
                        has_display: false,
                        runs_irix: false,
                        nodes: 0,
                        memory_per_node_mib: 0,
                        state,
                        needs_upgrade: error.kind == ErrorKind::NeedsUpgrade,
                        system_disk: None,
                        problem: Some(error.message),
                        memory_admission: None,
                        network_mode: None,
                    }
                }
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// The host's memory answer for an idle machine, where the host holds machines to one.
    fn listed_admission(&self, key: &str, state: MachineState) -> Option<AndroidMemoryAdmission> {
        let idle = matches!(state, MachineState::NotRunning | MachineState::Exited);
        if !idle || !self.inner.config.profile.memory_admission {
            return None;
        }
        let machine = self.open_machine(key).ok()?;
        self.inner
            .android_memory
            .enforces(&machine.engine().info().id)
            .then(|| machine.android_memory_admission())
    }

    /// The label of the system disk if it is known. Otherwise a read of it
    /// starts, unless the machine runs, and a library event follows it.
    fn system_disk_label(
        &self,
        dir: &Path,
        file: &origami_machine::MachineFile,
        state: MachineState,
    ) -> Option<String> {
        let drive = system_drive(file)?;
        let image = origami_machine::resolve(dir, &drive.image);
        if let Some(label) = super::disks::cached_label(&image) {
            return super::disks::recognised(label);
        }
        let idle = matches!(state, MachineState::NotRunning | MachineState::Exited);
        // A running guest changes its disk, so keep the last label while it runs.
        if !idle {
            return super::disks::last_label(&image).and_then(super::disks::recognised);
        }
        if let Some(reading) = super::disks::begin_read(&image) {
            let slot = self.inner.slot.clone();
            std::thread::spawn(move || {
                // Only a stored label is news; a failed read would make the apps relist forever.
                if super::disks::label(&image).is_ok() {
                    slot.raise(&[EventKind::Library]);
                }
                drop(reading);
            });
        }
        None
    }

    /// The OS and release on a disk image, such as `IRIX 6.5.30`, or none when
    /// the disk is not recognised.
    pub fn disk_os(&self, path: &Path) -> CoreResult<Option<String>> {
        super::disks::label(path).map(super::disks::recognised)
    }

    /// The size the guest sees for the disk image at `path`: the virtual size
    /// of a qcow2 or CHD, else the file's.
    pub fn disk_size(&self, path: &Path) -> CoreResult<u64> {
        let bytes = super::disks::regular_size(path)?;
        Ok(super::disks::guest_size(path, bytes))
    }

    /// Whether `path` can be attached, and what a copy of it would need.
    /// `machine` is the one it is for; without it the library folder stands in.
    pub fn check_disk_image(
        &self,
        path: &Path,
        machine: Option<&str>,
    ) -> CoreResult<DiskImageCheck> {
        let bytes = super::disks::regular_size(path)?;
        let is_chd = origami_machine::is_chd(path);
        let mine = machine.map(|key| self.resolve(key)).transpose()?;
        let mut room = mine.clone().unwrap_or_else(|| self.inner.root());
        while !room.exists() && room.pop() {}
        let target = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let used_by = std::fs::read_dir(self.inner.root())
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|dir| mine.as_deref() != dir.canonicalize().ok().as_deref())
            .find(|dir| {
                origami_machine::read_machine(dir).is_ok_and(|file| {
                    file.drive.iter().any(|d| {
                        dunce::canonicalize(origami_machine::resolve(dir, &d.image))
                            .is_ok_and(|image| image == target)
                    })
                })
            })
            .map(|dir| entry_name(&dir));
        let free_bytes = super::disks::free_space(&room);
        Ok(DiskImageCheck {
            bytes,
            is_chd,
            free_bytes,
            used_by,
            problem: is_chd
                .then(|| {
                    origami_machine::check_chd(path)
                        .err()
                        .map(|e| e.to_string())
                })
                .flatten(),
        })
    }

    /// Make a machine in the library. Returns at once; the finished
    /// operation's `result_machine` is the new machine's key. The host
    /// profile decides whether images are copied in and whether the machine
    /// appears only once its media are in place.
    pub fn create_machine(&self, request: CreateRequest) -> CoreResult<Operation> {
        if self.inner.config.profile.media_copied_in
            && matches!(
                request.system_disk,
                Some(SystemDisk::Image { copy: false, .. } | SystemDisk::Empty { .. })
            )
        {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "Choose a catalogue disk, an image to copy, or no system disk.",
            ));
        }
        self.create_machine_inner(request)
    }

    /// Validate imported media before creating a private Android machine.
    pub fn check_android_media(
        &self,
        disk: &Path,
        prom: &Path,
        offering: &str,
        engine: &str,
    ) -> CoreResult<()> {
        let (index, _) = self.inner.find_offering(offering, Some(engine))?;
        check_android_inputs(self.inner.engines[index].as_ref(), disk, Some(prom))
    }

    fn create_machine_inner(&self, request: CreateRequest) -> CoreResult<Operation> {
        let atomic = self.inner.config.profile.publish_after_copy;
        let inner = self.inner.clone();
        let name = request.name.clone();
        {
            let host_memory = inner.android_memory.memory();
            if inner.android_memory.active() {
                let (index, offering) =
                    inner.find_offering(&request.offering, request.engine.as_deref())?;
                let engine_id = inner.engines[index].info().id;
                if inner.android_memory.enforces(&engine_id) {
                    if !android_machines::is_supported(&engine_id, &offering.id) {
                        return Err(CoreError::new(
                            ErrorKind::Unsupported,
                            android_machines::unsupported_problem(),
                        ));
                    }
                    let memory_mib = request
                        .memory_per_node_mib
                        .unwrap_or_else(|| origami_machine::profiles::default_memory(&offering));
                    android_machines::validate_create(
                        &engine_id,
                        &offering.id,
                        host_memory,
                        &name,
                        offering.nodes,
                        memory_mib,
                    )?;
                }
            }
        }
        let root = inner.root();
        let taken = root.join(&name);
        if let Some(problem) = name_problem(&name, cfg!(windows)) {
            return Err(CoreError::new(ErrorKind::Invalid, problem)
                .with_detail("a machine name is one plain directory name"));
        }
        if taken.exists() {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                format!("A machine named {name} already exists. Choose another name."),
            )
            .with_detail(taken.display().to_string()));
        }
        let emu_id = match request
            .emu_id
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            Some(text) => Some(
                text.parse::<u32>()
                    .ok()
                    .filter(|id| origami_machine::emu_id::check_range(*id).is_ok())
                    .ok_or_else(|| {
                        CoreError::new(ErrorKind::Invalid, super::network::not_an_id())
                    })?,
            ),
            None => None,
        };
        let slot = self.inner.slot.clone();
        // Read now: a switch made while this waits must not move the machine.
        let final_dir = root.join(&request.name);
        static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
        let dir = if atomic {
            root.join(format!(
                ".origami-create-{}-{}",
                std::process::id(),
                NEXT_STAGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))
        } else {
            final_dir.clone()
        };
        Ok(self
            .inner
            .operation("Create machine", None, true, slot, move |control| {
                let (index, offering) =
                    inner.find_offering(&request.offering, request.engine.as_deref())?;
                let engine = inner.engines[index].clone();
                if control.is_cancelled() {
                    return Err(CoreError::new(
                        ErrorKind::Cancelled,
                        "creation was cancelled",
                    ));
                }
                // Before the machine exists, so a cancelled or failed download leaves nothing.
                let ready_disk = match &request.system_disk {
                    Some(SystemDisk::Ready { name }) => Some(super::ready::acquire(
                        name,
                        &offering.product,
                        &offering.topology,
                        &dir,
                        inner.config.cache_dir.as_deref(),
                        control,
                    )?),
                    _ => None,
                };
                let system_disk = match &ready_disk {
                    Some((file, _, _)) => Some(SystemDisk::Image {
                        file: file.clone(),
                        copy: true,
                        overlay: true,
                    }),
                    None => request.system_disk.clone(),
                };
                let check_media = |file: &Path| {
                    check_android_inputs(engine.as_ref(), file, request.boot_prom.as_deref())
                };
                if let (true, Some(SystemDisk::Image { file, .. })) = (atomic, &system_disk) {
                    let checked = check_media(file);
                    if control.is_cancelled() {
                        return Err(CoreError::new(
                            ErrorKind::Cancelled,
                            "creation was cancelled",
                        ));
                    }
                    checked?;
                }
                // The same create the CLI runs, so graphics, the serial
                // console of a headless machine, identity and settings agree.
                let machines = inner.catalogue(index)?;
                let mut spec = crate::MachineSpec::new(&dir, preset_of(&machines, &offering));
                if inner.config.profile.offline_by_default {
                    spec.network = Some(crate::NetworkChange {
                        mode: crate::NetworkMode::None,
                        endpoint: None,
                        interface: None,
                        share_address: None,
                        subnet: None,
                        mac: None,
                    });
                }
                spec.memory_per_node_mib = request.memory_per_node_mib;
                spec.graphics.product = request.graphics.clone();
                spec.identity.emu_id = emu_id;
                spec.identity.mac = request.mac.clone();
                spec.firmware = crate::FirmwareRequest {
                    boot_prom: request.boot_prom.clone(),
                    io_prom: request.io_prom.clone(),
                };
                if let Some(SystemDisk::Image {
                    file,
                    copy: false,
                    overlay,
                }) = &system_disk
                {
                    spec.drives.push(attach_request(file, 1, *overlay));
                }
                let mut stage = if atomic {
                    let stage = CreationStage::reserve(&dir)?;
                    crate::create::create_from_reserved(
                        engine.as_ref(),
                        &machines,
                        &spec,
                        &offering,
                    )
                    .map_err(CoreError::machine)?;
                    Some(stage)
                } else {
                    crate::create::create_from(engine.as_ref(), &machines, &spec, &offering)
                        .map_err(CoreError::machine)?;
                    None
                };
                if !atomic {
                    inner.slot.raise(&[EventKind::Library]);
                }
                // A machine whose disk could not be made is removed, so Create works again;
                // a cancelled copy keeps it.
                let disk = (|| -> CoreResult<()> {
                    match &system_disk {
                        Some(SystemDisk::Empty { gb }) => {
                            crate::apply_change(
                                engine.as_ref(),
                                &dir,
                                &crate::Change::CreateDisk {
                                    size_mib: u64::from(*gb) * 1024,
                                },
                            )
                            .map_err(CoreError::machine)?;
                            Ok(())
                        }
                        // A cancelled copy leaves the machine without a disk.
                        Some(SystemDisk::Image {
                            file,
                            copy: true,
                            overlay,
                        }) => {
                            #[cfg(unix)]
                            let copied = if atomic {
                                let checksum = ready_disk.as_ref().map(|(_, _, sha)| sha.as_str());
                                super::disks::copy_private_disk(file, &dir, control, checksum)?
                            } else {
                                super::disks::copy_into(file, &dir, control)?
                            };
                            #[cfg(not(unix))]
                            let copied = super::disks::copy_into(file, &dir, control)?;
                            if atomic {
                                check_media(&copied)?;
                                if control.is_cancelled() {
                                    return Err(CoreError::new(
                                        ErrorKind::Cancelled,
                                        "creation was cancelled",
                                    ));
                                }
                            }
                            crate::apply_change(
                                engine.as_ref(),
                                &dir,
                                &crate::Change::AttachDrive(attach_request(&copied, 1, *overlay)),
                            )
                            .map_err(CoreError::machine)?;
                            Ok(())
                        }
                        _ => Ok(()),
                    }
                })();
                if let Err(error) = disk {
                    if error.kind == ErrorKind::Cancelled && !atomic {
                        control.kept(
                            dir.canonicalize()
                                .unwrap_or_else(|_| dir.clone())
                                .to_string_lossy()
                                .into_owned(),
                        );
                    } else if !atomic {
                        let _ = std::fs::remove_dir_all(&dir);
                    }
                    inner.slot.raise(&[EventKind::Library]);
                    return Err(error);
                }
                let dir = if atomic {
                    let _identities =
                        origami_machine::emu_id::lock(&final_dir).map_err(CoreError::machine)?;
                    control.publish(|| publish_stage(&dir, &final_dir))?;
                    if let Some(stage) = stage.as_mut() {
                        stage.published(&final_dir);
                    }
                    final_dir
                } else {
                    dir
                };
                inner.slot.raise(&[EventKind::Library]);
                let key = dir.canonicalize().unwrap_or(dir);
                Ok(Some(key.to_string_lossy().into_owned()))
            }))
    }

    /// The directory a key from [`Core::list_machines`], a path or a name under the root names.
    fn resolve(&self, key: &str) -> CoreResult<PathBuf> {
        let given = Path::new(key);
        let path = if given.is_absolute() || given.exists() {
            given.to_path_buf()
        } else {
            self.inner.root().join(given)
        };
        path.canonicalize()
            .map_err(|_| CoreError::new(ErrorKind::NotFound, format!("there is no machine {key}")))
    }

    /// Upgrade the stopped machine at `key` as `origami upgrade` does, on the
    /// engine its file names or else the first. May download: off the UI thread.
    pub fn upgrade_machine(&self, key: &str) -> CoreResult<Report> {
        self.upgrade_machine_with(key, None, None)
    }

    /// As [`Core::upgrade_machine`], with firmware files the person chose
    /// instead of a download: the boot PROM and the IO PROM.
    pub fn upgrade_machine_with(
        &self,
        key: &str,
        prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> CoreResult<Report> {
        let path = self.resolve(key)?;
        // The CLI's choice: the engine the file names, else the first.
        let named = origami_machine::read_machine(&path)
            .ok()
            .map(|file| file.engine.id);
        let engine = self
            .inner
            .engines
            .iter()
            .find(|e| Some(e.info().id) == named)
            .unwrap_or(&self.inner.engines[0]);
        let done = crate::upgrade(engine.as_ref(), &path, prom, io_prom);
        // A failure after the file was rewritten still changes the listing.
        self.inner.slot.raise(&[EventKind::Library]);
        done.map_err(|incomplete| {
            let error = super::error::plain_upgrade(
                &entry_name(&path),
                CoreError::machine(incomplete.error),
            );
            // The notes so far, for a failure after the rewrite.
            let notes: Vec<_> = incomplete
                .report
                .lines
                .iter()
                .map(|l| l.to_string())
                .collect();
            if notes.is_empty() {
                error
            } else {
                error.with_detail(notes.join("; "))
            }
        })
    }

    /// The library entry for the machine at `key`, its real folder, and what a
    /// removal would leave behind. Only a machine the library lists, never a
    /// folder a path happens to name.
    fn removal(&self, key: &str) -> CoreResult<(PathBuf, PathBuf, Removed)> {
        let target = self.resolve(key)?;
        let entry = std::fs::read_dir(self.inner.root())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.join("machine.toml").is_file()
                    && p.canonicalize().is_ok_and(|real| real == target)
            })
            .ok_or_else(|| {
                CoreError::new(ErrorKind::NotFound, format!("there is no machine {key}"))
            })?;
        let mut disk_left = Vec::new();
        for drive in origami_machine::read_machine(&target).map_or(vec![], |f| f.drive) {
            let image = origami_machine::resolve(&target, &drive.image);
            let image = dunce::canonicalize(&image).unwrap_or(image);
            let image = image.to_string_lossy().into_owned();
            if !Path::new(&image).starts_with(&target) && !disk_left.contains(&image) {
                disk_left.push(image);
            }
        }
        let name = entry_name(&entry);
        Ok((entry, target, Removed { name, disk_left }))
    }

    /// What [`Core::remove_machine`] would move and leave, for the alert that
    /// asks first. Changes nothing.
    pub fn remove_plan(&self, key: &str) -> CoreResult<Removed> {
        self.removal(key).map(|(_, _, plan)| plan)
    }

    /// Move the stopped machine at `key` to the platform's trash: its library
    /// entry (the link, for a symlinked folder) and everything in it. Disk
    /// images used in place outside the folder stay, and are reported.
    pub fn remove_machine(&self, key: &str) -> CoreResult<Removed> {
        if self.inner.config.profile.guarded_removal {
            return self.remove_android_machine(key);
        }
        {
            let (entry, target, removed) = self.removal(key)?;
            let name = &removed.name;
            let held = self
                .inner
                .machines
                .lock()
                .unwrap()
                .get(&target)
                .map(|m| m.view().state);
            let running = !matches!(
                held,
                None | Some(MachineState::NotRunning | MachineState::Exited)
            ) || left_running(&target);
            if running {
                return Err(CoreError::new(
                    ErrorKind::Busy,
                    format!("{name} is running. Power off to remove it."),
                ));
            }
            (self.inner.config.trash)(&entry).map_err(|error| {
                CoreError::new(
                    ErrorKind::Io,
                    format!("{name} could not be moved to the trash."),
                )
                .with_detail(error)
            })?;
            self.inner.machines.lock().unwrap().remove(&target);
            self.inner.slot.raise(&[EventKind::Library]);
            Ok(removed)
        }
    }

    pub(super) fn remove_android_machine(&self, key: &str) -> CoreResult<Removed> {
        let epoch = self
            .inner
            .machine_epoch
            .load(std::sync::atomic::Ordering::Relaxed);
        let (entry, target, removed) = self.removal(key)?;
        #[cfg(test)]
        {
            let hook = self.inner.remove_test_hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        let canonical_key = target.to_string_lossy().into_owned();
        self.while_no_install(&canonical_key, || {
            let mut machines = self.inner.machines.lock().unwrap();
            if self
                .inner
                .machine_epoch
                .load(std::sync::atomic::Ordering::Relaxed)
                != epoch
            {
                return Err(CoreError::new(
                    ErrorKind::NotFound,
                    "The machine library changed while deleting it.",
                ));
            }
            let machine = machines.get(&target).cloned();
            let remove = || {
                let _lock = origami_machine::control::try_lock_for_edit(&target)
                    .map_err(CoreError::machine)?
                    .ok_or_else(|| {
                        CoreError::new(ErrorKind::Busy, "Stop the machine before deleting it.")
                    })?;
                (self.inner.config.trash)(&entry).map_err(|error| {
                    CoreError::new(
                        ErrorKind::Io,
                        format!("{} could not be deleted.", removed.name),
                    )
                    .with_detail(error)
                })?;
                Ok(())
            };
            if let Some(machine) = machine {
                machine.while_stopped(remove)?;
            } else {
                remove()?;
            }
            machines.remove(&target);
            self.inner
                .machine_epoch
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.inner.slot.raise(&[EventKind::Library]);
            Ok(removed)
        })
    }

    /// The machine at `key`: a key from [`Core::list_machines`], a directory
    /// path, or a name under the library root. The same machine opened twice
    /// is the same machine.
    pub fn open_machine(&self, key: &str) -> CoreResult<Machine> {
        let path = self.resolve(key)?;
        let epoch = {
            let machines = self.inner.machines.lock().unwrap();
            if let Some(machine) = machines.get(&path) {
                return Ok(machine.clone());
            }
            self.inner
                .machine_epoch
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        if is_legacy(&path) {
            return Err(CoreError::new(
                ErrorKind::NeedsUpgrade,
                format!(
                    "{} is from an older Origami; upgrade it once with origami upgrade {}",
                    path.display(),
                    path.display()
                ),
            ));
        }
        let file = origami_machine::read_machine(&path).map_err(CoreError::machine)?;
        let (index, mut machine_model) = self.inner.model_of(&file)?;
        let engine = self.inner.engines[index].clone();
        machine_model.engine.id = engine.info().id;
        let key = path.to_string_lossy().into_owned();
        let machine = Machine::new(
            key.clone(),
            MachineDir::new(&path),
            machine_model,
            engine,
            Shared {
                slot: self.inner.dispatcher.slot(Some(key)),
                next_operation: self.inner.next_operation.clone(),
                ring_bytes: self.inner.config.console_ring_bytes,
                stop_patience: self.inner.config.stop_patience,
                timing: self.inner.config.stage_timing,
                android_memory: self.inner.android_memory.clone(),
                startable_modes: self.inner.config.profile.startable_modes,
                profile: self.inner.config.profile,
                #[cfg(test)]
                fail_watch_spawn: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                fail_watch_handoff: std::sync::atomic::AtomicBool::new(false),
            },
        );
        // Two threads may open at once; the first one in wins.
        #[cfg(test)]
        {
            let hook = self.inner.open_test_hook.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        let mut machines = self.inner.machines.lock().unwrap();
        if self
            .inner
            .machine_epoch
            .load(std::sync::atomic::Ordering::Relaxed)
            != epoch
        {
            return Err(CoreError::new(
                ErrorKind::NotFound,
                "The machine library changed while opening it.",
            ));
        }
        Ok(machines.entry(path).or_insert(machine).clone())
    }

    /// Open `key` and start it, waiting until it runs. Blocks: not for a UI
    /// thread; [`Machine::start`] is the non-blocking form.
    pub fn start_machine(&self, key: &str) -> CoreResult<Machine> {
        let machine = self.open_machine(key)?;
        match machine.start()?.wait(None) {
            super::operation::OperationState::Failed(error) => Err(error),
            super::operation::OperationState::Cancelled => Err(CoreError::new(
                ErrorKind::Cancelled,
                "the start was cancelled",
            )),
            _ => Ok(machine),
        }
    }

    pub(crate) fn instigator(&self) -> CoreResult<PathBuf> {
        self.inner.config.instigator.clone().ok_or_else(|| {
            CoreError::new(
                ErrorKind::Unsupported,
                "This copy of Origami has no install server.",
            )
        })
    }

    pub(crate) fn halted(&self) -> Arc<Mutex<std::collections::HashSet<String>>> {
        self.inner.halted.clone()
    }

    /// Run `work` with no install operation live on `key`, and none able to
    /// start meanwhile.
    pub(crate) fn while_no_install<T>(
        &self,
        key: &str,
        work: impl FnOnce() -> CoreResult<T>,
    ) -> CoreResult<T> {
        let mut installs = self.inner.installs.lock().unwrap();
        installs.retain(|install| !install.state().is_finished());
        if installs.iter().any(|op| op.machine() == Some(key)) {
            return Err(CoreError::new(
                ErrorKind::Busy,
                "stop the install server before changing the install setup",
            ));
        }
        work()
    }

    /// Start an install operation on `machine` and remember it so dropping
    /// the core cancels it; refused while another of the kind runs there.
    /// The check and the registration share one lock.
    pub(crate) fn install_operation<F>(
        &self,
        machine: &Machine,
        title: &str,
        work: F,
    ) -> CoreResult<Operation>
    where
        F: FnOnce(&operation::Control) -> CoreResult<Option<String>> + Send + 'static,
    {
        let mut installs = self.inner.installs.lock().unwrap();
        machine.check_not_removed()?;
        installs.retain(|install| !install.state().is_finished());
        // A second ask for what already runs is the same work, not a failure.
        if let Some(running) = installs
            .iter()
            .find(|op| op.title() == title && op.machine() == Some(machine.key()))
        {
            return Ok(running.clone());
        }
        let operation = self.inner.operation(
            title,
            Some(machine.key().to_owned()),
            true,
            machine.slot(),
            work,
        );
        installs.push(operation.clone());
        Ok(operation)
    }

    /// The menu and toolbar commands.
    pub fn commands(&self) -> Vec<Command> {
        commands::table()
    }
}

/// Another process's runner holds the lock and has a run record; an edit
/// holds the lock with no record.
fn left_running(dir: &Path) -> bool {
    origami_machine::control::is_locked(dir).unwrap_or(false)
        && origami_machine::control::read(dir).is_ok()
}

/// A format 4 file reads, but its machine should be upgraded first.
fn is_legacy(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("machine.toml"))
        .ok()
        .and_then(|text| origami_machine::migrate::format(&text))
        == Some(i64::from(origami_machine::FORMAT_WITH_QEMU_TABLE))
}

/// The disk a machine boots from: the one on target 1, else the first disk.
pub(crate) fn system_drive(file: &origami_machine::MachineFile) -> Option<&origami_machine::Drive> {
    let disks = || file.drive.iter().filter(|d| d.kind == "disk");
    disks()
        .find(|d| d.bus == 0 && d.target == 1)
        .or_else(|| disks().next())
}

fn entry_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

impl CoreInner {
    fn root(&self) -> PathBuf {
        self.root.read().unwrap().clone()
    }

    fn catalogue(&self, index: usize) -> CoreResult<Arc<Catalogue>> {
        let mut cache = self.catalogues.lock().unwrap();
        if let Some(found) = &cache[index] {
            return Ok(found.clone());
        }
        // The first call may start a program, so do not hold the lock for it.
        drop(cache);
        let loaded = self.engines[index].catalogue().map_err(CoreError::engine)?;
        cache = self.catalogues.lock().unwrap();
        Ok(cache[index].get_or_insert(loaded).clone())
    }

    pub(super) fn find_offering(
        &self,
        id: &str,
        engine: Option<&str>,
    ) -> CoreResult<(usize, origami_machine::Offering)> {
        let indexes: Vec<usize> = match engine {
            None => (0..self.engines.len()).collect(),
            Some(wanted) => match self.engines.iter().position(|e| e.info().id == wanted) {
                Some(index) => vec![index],
                None => {
                    return Err(CoreError::new(
                        ErrorKind::NotFound,
                        format!("there is no engine {wanted}"),
                    )
                    .with_detail("engine"))
                }
            },
        };
        for index in indexes {
            if let Some(o) = self.catalogue(index)?.offerings.iter().find(|o| o.id == id) {
                return Ok((index, o.clone()));
            }
        }
        let message = match engine {
            Some(engine) => format!("{engine} does not offer {id}"),
            None => format!("no engine offers {id}"),
        };
        Err(CoreError::new(ErrorKind::NotFound, message).with_detail("offering"))
    }

    /// The model of `file` and the index of the first engine that offers it.
    fn model_of(&self, file: &origami_machine::MachineFile) -> CoreResult<(usize, model::Machine)> {
        let mut last = None;
        // The engine the file names goes first: two engines may list the
        // same product and topology.
        let mut order: Vec<usize> = (0..self.engines.len()).collect();
        order.sort_by_key(|&index| self.engines[index].info().id != file.engine.id);
        for index in order {
            let catalogue = self.catalogue(index)?;
            match model::Machine::from_file(&catalogue, file) {
                Ok(machine) => return Ok((index, machine)),
                Err(error) => last = Some(CoreError::machine(error)),
            }
        }
        Err(last.expect("a core has an engine"))
    }

    pub(super) fn operation<F>(
        &self,
        title: &str,
        machine: Option<String>,
        cancellable: bool,
        slot: Arc<Slot>,
        work: F,
    ) -> Operation
    where
        F: FnOnce(&operation::Control) -> CoreResult<Option<String>> + Send + 'static,
    {
        let id = self
            .next_operation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        operation::spawn(id, title, machine, cancellable, slot, work)
    }
}

fn check_android_inputs(engine: &dyn Engine, disk: &Path, prom: Option<&Path>) -> CoreResult<()> {
    let prom_bytes = prom.map(super::disks::regular_size).transpose()?;
    if prom_bytes == Some(0) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The firmware file is empty.",
        ));
    }
    let info = engine.info();
    let formats = info
        .capabilities
        .disk_formats
        .iter()
        .find(|f| f.kind == origami_engine::DriveKind::Disk)
        .map_or(&[][..], |f| f.formats.as_slice());
    check_private_disk(disk, formats)
}

/// Why `name` cannot be a machine's folder, as a sentence for the person.
/// `windows` adds the characters and endings that platform refuses.
pub(super) fn check_private_disk(
    disk: &Path,
    formats: &[origami_engine::DiskFormat],
) -> CoreResult<()> {
    let bytes = super::disks::regular_size(disk)?;
    if bytes == 0 {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk image is empty.",
        ));
    }
    let ext = disk
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "qcow2"
        && disk
            .extension()
            .is_some_and(|extension| extension != "qcow2")
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "Use the lowercase .qcow2 filename extension.",
        ));
    }
    let format = match ext.as_str() {
        "raw" | "img" => origami_engine::DiskFormat::Raw,
        "chd" => origami_engine::DiskFormat::Chd,
        "qcow2" => origami_engine::DiskFormat::Qcow2,
        _ => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "Choose a raw, CHD or qcow2 disk image.",
            ))
        }
    };
    let supported = formats.contains(&format);
    if !supported {
        return Err(CoreError::new(
            ErrorKind::Unsupported,
            "This engine does not support that disk format.",
        ));
    }
    if format == origami_engine::DiskFormat::Chd {
        origami_machine::check_chd(disk).map_err(CoreError::machine)?;
    }
    let mut header = [0u8; 124];
    use std::io::Read;
    let n = bytes.min(header.len() as u64) as usize;
    std::fs::File::open(disk)
        .and_then(|mut f| f.read_exact(&mut header[..n]))
        .map_err(|e| CoreError::new(ErrorKind::Io, e.to_string()))?;
    let qcow = n >= 4 && &header[..4] == b"QFI\xfb";
    let be32 = |offset: usize| u32::from_be_bytes(header[offset..offset + 4].try_into().unwrap());
    let be64 = |offset: usize| u64::from_be_bytes(header[offset..offset + 8].try_into().unwrap());
    let invalid = || {
        CoreError::new(
            ErrorKind::Invalid,
            "The disk image header or layout is invalid.",
        )
    };
    if format == origami_engine::DiskFormat::Chd {
        if n < 124 || be32(8) != 124 || header[104..124].iter().any(|b| *b != 0) {
            return Err(invalid());
        }
        let logical = be64(32);
        let hunk = u64::from(be32(56));
        if logical == 0 || logical % 512 != 0 || !(512..=1 << 20).contains(&hunk) || hunk % 512 != 0
        {
            return Err(invalid());
        }
        let hunks = logical.div_ceil(hunk);
        let map = be64(40);
        if hunks > (1 << 23) || map < 124 || map >= bytes {
            return Err(invalid());
        }
        disk_detect::image::ChdDev::open(disk).map_err(|e| {
            CoreError::new(
                ErrorKind::Invalid,
                format!("The CHD image cannot be opened: {e}"),
            )
        })?;
    }
    if format == origami_engine::DiskFormat::Qcow2 {
        if !qcow || n < 72 {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The qcow2 header is invalid.",
            ));
        }
        let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
        if !(2..=3).contains(&version) || (version == 3 && n < 104) {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The qcow2 version or header is invalid.",
            ));
        }
        let bits = be32(20);
        if !(9..=21).contains(&bits) {
            return Err(invalid());
        }
        let cluster = 1u64 << bits;
        let size = be64(24);
        let l1_entries = u64::from(be32(36));
        let l1_offset = be64(40);
        let refs_offset = be64(48);
        let refs_size = u64::from(be32(56)) * cluster;
        let table_in_file = |offset: u64, length: u64| {
            offset >= cluster
                && offset.is_multiple_of(cluster)
                && offset.checked_add(length).is_some_and(|end| end <= bytes)
        };
        let features = if version == 3 { be64(72) } else { 0 };
        let l2_entry_size = if features & 0x10 != 0 { 16 } else { 8 };
        let l1_needed = size.div_ceil(cluster * (cluster / l2_entry_size));
        if size == 0
            || size % 512 != 0
            || be32(32) != 0
            || l1_entries < l1_needed
            || l1_entries > (32 << 20) / 8
            || !table_in_file(l1_offset, l1_entries * 8)
            || refs_size == 0
            || refs_size > (8 << 20)
            || !table_in_file(refs_offset, refs_size)
            || (l1_offset < refs_offset + refs_size && refs_offset < l1_offset + l1_entries * 8)
            || (features & 0x10 != 0 && bits < 14)
            || (version == 3 && (be32(96) > 6 || be32(100) < 104 || u64::from(be32(100)) > cluster))
        {
            return Err(invalid());
        }
        let backing = u64::from_be_bytes(header[8..16].try_into().unwrap());
        let backing_len = u32::from_be_bytes(header[16..20].try_into().unwrap());
        if features & 2 != 0 || features & !0x1f != 0 {
            return Err(invalid());
        }
        if backing != 0 || backing_len != 0 || features & 4 != 0 {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The qcow2 image must not use a backing or external data file.",
            ));
        }
    } else if format == origami_engine::DiskFormat::Raw
        && (qcow || (n >= 8 && &header[..8] == b"MComprHD"))
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk format does not match its filename.",
        ));
    }
    Ok(())
}

const STAGE_MARKER: &str = ".origami-creation";
const STAGE_MAGIC: &[u8] = b"origami-private-create-v1\n";

fn is_creation_stage(path: &Path) -> bool {
    let marker = path.join(STAGE_MARKER);
    entry_name(path).starts_with(".origami-create-")
        && std::fs::symlink_metadata(&marker).is_ok_and(|m| m.file_type().is_file())
        && std::fs::read(marker).is_ok_and(|bytes| bytes == STAGE_MAGIC)
}

pub(super) struct CreationStage {
    path: Option<PathBuf>,
    _lock: std::fs::File,
}

impl CreationStage {
    pub(super) fn reserve(path: &Path) -> CoreResult<Self> {
        use std::io::Write;
        std::fs::create_dir_all(path.parent().unwrap())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(path)?;
        let marker = path.join(STAGE_MARKER);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker);
        let result = (|| -> CoreResult<std::fs::File> {
            let mut file = file?;
            file.lock()?;
            file.write_all(STAGE_MAGIC)?;
            Ok(file)
        })();
        match result {
            Ok(file) => Ok(Self {
                path: Some(path.into()),
                _lock: file,
            }),
            Err(error) => {
                let _ = std::fs::remove_dir_all(path);
                Err(error)
            }
        }
    }

    pub(super) fn published(&mut self, dest: &Path) {
        self.path = None;
        let _ = std::fs::remove_file(dest.join(STAGE_MARKER));
    }
}

impl Drop for CreationStage {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

pub(super) fn recover_creation_stages(root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) || !is_creation_stage(&path) {
            continue;
        }
        let marker = path.join(STAGE_MARKER);
        if !std::fs::symlink_metadata(&marker).is_ok_and(|m| m.file_type().is_file()) {
            continue;
        }
        let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(marker)
        else {
            continue;
        };
        if file.try_lock().is_ok() && is_creation_stage(&path) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn publish_stage(stage: &Path, dest: &Path) -> CoreResult<()> {
    use std::os::unix::ffi::OsStrExt;
    let stage = std::ffi::CString::new(stage.as_os_str().as_bytes())
        .map_err(|_| CoreError::new(ErrorKind::Invalid, "Invalid staging path."))?;
    let dest = std::ffi::CString::new(dest.as_os_str().as_bytes())
        .map_err(|_| CoreError::new(ErrorKind::Invalid, "Invalid destination path."))?;
    // SAFETY: both paths are NUL-terminated and valid for the duration of the call.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            stage.as_ptr(),
            libc::AT_FDCWD,
            dest.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn publish_stage(_: &Path, _: &Path) -> CoreResult<()> {
    Err(CoreError::new(
        ErrorKind::Unsupported,
        "Private creation is not supported on this platform.",
    ))
}

pub(super) fn name_problem(name: &str, windows: bool) -> Option<&'static str> {
    if name.starts_with(".origami-create-") {
        Some("Choose a name that does not start with .origami-create-.")
    } else if name.trim().is_empty() {
        Some("Give the machine a name.")
    } else if name.contains(['/', '\\']) {
        Some("Use a name without slashes.")
    } else if name == "." || name == ".." {
        Some("Choose a name other than one or two dots.")
    } else if windows
        && (name.contains(['<', '>', ':', '"', '|', '?', '*']) || name.ends_with([' ', '.']))
    {
        Some("Use a name without < > : \" | ? * that does not end in a space or a dot.")
    } else {
        None
    }
}

fn machine_name_problem_at(root: &Path, name: &str, windows: bool) -> Option<String> {
    if let Some(problem) = name_problem(name, windows) {
        return Some(problem.to_owned());
    }
    root.join(name)
        .exists()
        .then(|| format!("A machine named {name} already exists. Choose another name."))
}
