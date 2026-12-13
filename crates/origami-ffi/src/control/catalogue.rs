//! What New machine and the library list: offerings, machine summaries, creating a
//! machine and its identity.

use super::*;

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiOffering {
    pub id: String,
    /// What the New Machine picker shows, such as `Fuel, 1 CPU`.
    pub label: String,
    pub engine: String,
    pub product: String,
    pub topology: String,
    /// What a person calls the topology, such as `Origin 200`.
    pub topology_name: String,
    /// Whether a machine made with the defaults has a graphics head.
    pub has_display: bool,
    /// Whether the machine runs IRIX, so Install IRIX applies.
    pub runs_irix: bool,
    pub nodes: u32,
    pub cpus: u32,
    pub memory_default_mib: u32,
    pub memory_accepted_mib: Vec<u32>,
    /// Where the firmware comes from on this host; the core always says, so a
    /// record built by hand in a test may leave it out.
    #[uniffi(default = None)]
    pub firmware: Option<OrigamiFirmwareSource>,
    /// Each accepted memory size and whether this host can run it now.
    #[uniffi(default = [])]
    pub memory_choices: Vec<OrigamiMemoryChoice>,
}

mirror!(
    OrigamiFirmwareSource,
    f::FirmwareSource,
    Bundled,
    Downloaded,
    UserSupplied
);

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMemoryChoice {
    pub mib: u32,
    pub allowed: bool,
    pub problem: Option<String>,
}

#[cfg(target_os = "android")]
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiAndroidHostMemory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub low_memory: bool,
}

#[cfg(target_os = "android")]
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiAndroidMemoryAdmission {
    pub memory_per_node_mib: u32,
    pub allowed: bool,
    pub budget_bytes: u64,
    pub required_bytes: u64,
    pub problem: Option<String>,
}

#[cfg(target_os = "android")]
impl From<f::AndroidMemoryAdmission> for OrigamiAndroidMemoryAdmission {
    fn from(value: f::AndroidMemoryAdmission) -> Self {
        Self {
            memory_per_node_mib: value.memory_per_node_mib,
            allowed: value.allowed,
            budget_bytes: value.budget_bytes,
            required_bytes: value.required_bytes,
            problem: value.problem,
        }
    }
}

#[cfg(target_os = "android")]
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiAndroidOffering {
    pub offering: OrigamiOffering,
    pub memory: Vec<OrigamiAndroidMemoryAdmission>,
}

impl From<f::OfferingSummary> for OrigamiOffering {
    fn from(o: f::OfferingSummary) -> Self {
        Self {
            id: o.id,
            label: o.label,
            engine: o.engine,
            product: o.product,
            topology: o.topology,
            topology_name: o.topology_name,
            has_display: o.has_display,
            runs_irix: o.runs_irix,
            nodes: o.nodes,
            cpus: o.cpus,
            memory_default_mib: o.memory_default_mib,
            memory_accepted_mib: o.memory_accepted_mib,
            firmware: Some(o.firmware.into()),
            memory_choices: o
                .memory_choices
                .into_iter()
                .map(|c| OrigamiMemoryChoice {
                    mib: c.mib,
                    allowed: c.allowed,
                    problem: c.problem,
                })
                .collect(),
        }
    }
}

/// What the person has chosen in New machine so far.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiNewMachineForm {
    pub offering_id: Option<String>,
    pub engine: Option<String>,
    pub name: String,
    pub memory_mib: Option<u32>,
    pub disk: crate::OrigamiDiskChoice,
    pub ready_chosen: bool,
    pub image_chosen: bool,
    pub firmware_chosen: bool,
    pub ready_available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiFormField {
    Offering,
    Name,
    Memory,
    Disk,
    Firmware,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiFormProblemKind {
    Missing,
    Invalid,
    NameTaken,
    NotOffered,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiFormProblem {
    pub field: OrigamiFormField,
    pub kind: OrigamiFormProblemKind,
    pub message: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiDiskChoiceState {
    pub choice: crate::OrigamiDiskChoice,
    pub title: String,
    pub caption: String,
    pub recommended: bool,
    pub offered: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiNewMachineCheck {
    pub problems: Vec<OrigamiFormProblem>,
    pub disks: Vec<OrigamiDiskChoiceState>,
    pub can_create: bool,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiSummaryCard {
    pub title: String,
    pub value: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMachineSummary {
    pub key: String,
    pub name: String,
    pub product: String,
    pub product_label: String,
    pub topology: Option<String>,
    pub topology_name: Option<String>,
    /// The tiles under the machine's name: memory, nodes where several, model.
    pub cards: Vec<OrigamiSummaryCard>,
    /// Whether the machine has a graphics head, from its file.
    pub has_display: bool,
    /// Whether the machine runs IRIX, so Install IRIX applies.
    pub runs_irix: bool,
    pub nodes: u32,
    pub memory_per_node_mib: u32,
    pub state: OrigamiMachineState,
    pub problem: Option<String>,
    /// Made by an older Origami: `upgrade_machine` first, then it opens.
    pub needs_upgrade: bool,
    /// What the system disk holds, such as `IRIX 6.5.30`, once read; a first
    /// listing starts the read and a library event follows.
    pub system_disk: Option<String>,
    /// Whether this host can run the machine's memory now; none where the host
    /// holds machines to no budget, or the machine is not idle.
    #[uniffi(default = None)]
    pub memory_admission: Option<OrigamiMemoryAdmission>,
    /// The machine's network mode, none where its file cannot be read.
    #[uniffi(default = None)]
    pub network_mode: Option<OrigamiNetworkMode>,
}

/// The host's answer for one memory size.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiMemoryAdmission {
    pub memory_per_node_mib: u32,
    pub allowed: bool,
    pub budget_bytes: u64,
    pub required_bytes: u64,
    pub problem: Option<String>,
}

impl From<f::AndroidMemoryAdmission> for OrigamiMemoryAdmission {
    fn from(a: f::AndroidMemoryAdmission) -> Self {
        Self {
            memory_per_node_mib: a.memory_per_node_mib,
            allowed: a.allowed,
            budget_bytes: a.budget_bytes,
            required_bytes: a.required_bytes,
            problem: a.problem,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiStartProblemKind {
    Running,
    OperationInFlight,
    Memory,
    NetworkMode,
}

/// Why a machine cannot be started now.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiStartProblem {
    pub kind: OrigamiStartProblemKind,
    pub message: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiCreateRequest {
    pub name: String,
    pub offering: String,
    pub memory_per_node_mib: Option<u32>,
    /// A graphics product, or "none"; without it the topology's default pipe.
    pub graphics: Option<String>,
    pub boot_prom: Option<String>,
    pub io_prom: Option<String>,
    /// An `OrigamiEngineInfo::id` that lists the offering; without it the
    /// first engine that does. The machine keeps it for life.
    pub engine: Option<String>,
    pub system_disk: Option<OrigamiSystemDisk>,
    /// The ID and Ethernet address to give the machine instead of the next free ones.
    pub identity: Option<OrigamiIdentityRequest>,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiIdentityRequest {
    /// The ID as typed, 1 to 2999.
    pub emu_id: Option<String>,
    pub mac: Option<String>,
}

/// What New Machine shows for the machine ID and Ethernet address.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiIdentityPreview {
    pub emu_id: u32,
    /// Empty when the address cannot be made from an ID.
    pub mac: String,
    /// Whether the address is made from the ID, so a typed one is optional.
    pub from_id: bool,
    pub problem: Option<String>,
    /// Which field the problem belongs to.
    pub problem_field: Option<OrigamiIdentityField>,
}

mirror!(OrigamiIdentityField, f::IdentityField, Id, Address);

/// The system disk a new machine starts with.
#[derive(Clone, Debug, uniffi::Enum)]
pub enum OrigamiSystemDisk {
    Empty {
        gb: u32,
    },
    /// `copy` puts the file in the machine's folder; `overlay` keeps a CHD's
    /// changes apart from the image.
    Image {
        path: String,
        copy: bool,
        overlay: bool,
    },
    /// An `OrigamiReadyDisk::name`: downloaded and checked first when it is
    /// not cached, then copied in with its changes kept apart.
    Ready {
        name: String,
    },
}

/// What picking the default model needs of an offering.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiOfferingKey {
    pub id: String,
    pub product: String,
}

/// The index of the model New Machine selects among `offerings`, or none when empty.
#[uniffi::export]
pub fn origami_default_offering(offerings: Vec<OrigamiOfferingKey>) -> Option<u32> {
    f::default_offering(
        offerings
            .iter()
            .map(|o| (o.id.as_str(), o.product.as_str())),
    )
    .map(|i| i as u32)
}

#[cfg(target_os = "android")]
/// Whether a machine of `engine` needs a PROM image the person supplies.
#[uniffi::export]
pub fn origami_requires_local_prom(engine: String) -> bool {
    f::requires_local_prom(&engine)
}

impl OrigamiCore {
    fn create_machine_request(&self, request: OrigamiCreateRequest) -> Res<Arc<OrigamiOperation>> {
        let request = f::CreateRequest {
            name: request.name,
            offering: request.offering,
            memory_per_node_mib: request.memory_per_node_mib,
            graphics: request.graphics,
            boot_prom: request.boot_prom.map(PathBuf::from),
            io_prom: request.io_prom.map(PathBuf::from),
            engine: request.engine,
            emu_id: request.identity.as_ref().and_then(|i| i.emu_id.clone()),
            mac: request.identity.and_then(|i| i.mac),
            system_disk: request.system_disk.map(|d| match d {
                OrigamiSystemDisk::Empty { gb } => f::SystemDisk::Empty { gb },
                OrigamiSystemDisk::Image {
                    path,
                    copy,
                    overlay,
                } => f::SystemDisk::Image {
                    file: PathBuf::from(path),
                    copy,
                    overlay,
                },
                OrigamiSystemDisk::Ready { name } => f::SystemDisk::Ready { name },
            }),
        };
        let operation = self.core.create_machine(request)?;
        Ok(Arc::new(OrigamiOperation(operation)))
    }
}

#[cfg(target_os = "android")]
#[uniffi::export]
impl OrigamiCore {
    pub fn set_android_memory_info(&self, memory: OrigamiAndroidHostMemory) {
        self.core.set_android_memory_info(f::AndroidHostMemory {
            total_bytes: memory.total_bytes,
            available_bytes: memory.available_bytes,
            low_memory: memory.low_memory,
        });
    }

    pub fn android_catalogue(&self) -> Res<Vec<OrigamiAndroidOffering>> {
        Ok(self
            .core
            .android_catalogue()?
            .into_iter()
            .map(|entry| OrigamiAndroidOffering {
                offering: entry.offering.into(),
                memory: entry.memory.into_iter().map(Into::into).collect(),
            })
            .collect())
    }

    pub fn android_memory_options(
        &self,
        nodes: u32,
        accepted_mib: Vec<u32>,
    ) -> Vec<OrigamiAndroidMemoryAdmission> {
        self.core
            .android_memory_options(nodes, &accepted_mib)
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn check_android_media(
        &self,
        disk_path: String,
        prom_path: String,
        offering: String,
        engine: String,
    ) -> Res<()> {
        Ok(self.core.check_android_media(
            std::path::Path::new(&disk_path),
            std::path::Path::new(&prom_path),
            &offering,
            &engine,
        )?)
    }

    pub fn create_android_machine(
        &self,
        request: OrigamiCreateRequest,
    ) -> Res<Arc<OrigamiOperation>> {
        self.create_machine_request(request)
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[uniffi::export]
impl OrigamiCore {
    pub fn import_snapshot(&self, source: String, name: String) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(
            self.core
                .import_snapshot(std::path::Path::new(&source), &name)?,
        )))
    }
}

#[uniffi::export]
impl OrigamiCore {
    /// What can be created. The first call may start the engine's program:
    /// call it off the UI thread.
    pub fn catalogue(&self) -> Res<Vec<OrigamiOffering>> {
        Ok(self.core.catalogue()?.into_iter().map(Into::into).collect())
    }

    pub fn machine_name_problem(&self, name: String) -> Option<String> {
        self.core.machine_name_problem(&name)
    }

    /// Check the New machine form against the host's rules: which fields have
    /// problems and whether Create may be pressed. Off the UI thread.
    pub fn check_new_machine(&self, form: OrigamiNewMachineForm) -> Res<OrigamiNewMachineCheck> {
        let check = self.core.check_new_machine(&f::NewMachineForm {
            offering: form.offering_id.zip(form.engine),
            name: form.name,
            memory_mib: form.memory_mib,
            disk: form.disk.into(),
            ready_chosen: form.ready_chosen,
            image_chosen: form.image_chosen,
            firmware_chosen: form.firmware_chosen,
            ready_available: form.ready_available,
        })?;
        Ok(OrigamiNewMachineCheck {
            problems: check
                .problems
                .into_iter()
                .map(|p| OrigamiFormProblem {
                    field: match p.field {
                        f::FormField::Offering => OrigamiFormField::Offering,
                        f::FormField::Name => OrigamiFormField::Name,
                        f::FormField::Memory => OrigamiFormField::Memory,
                        f::FormField::Disk => OrigamiFormField::Disk,
                        f::FormField::Firmware => OrigamiFormField::Firmware,
                    },
                    kind: match p.kind {
                        f::FormProblemKind::Missing => OrigamiFormProblemKind::Missing,
                        f::FormProblemKind::Invalid => OrigamiFormProblemKind::Invalid,
                        f::FormProblemKind::NameTaken => OrigamiFormProblemKind::NameTaken,
                        f::FormProblemKind::NotOffered => OrigamiFormProblemKind::NotOffered,
                    },
                    message: p.message,
                })
                .collect(),
            disks: check
                .disks
                .into_iter()
                .map(|d| OrigamiDiskChoiceState {
                    choice: d.option.choice.into(),
                    title: d.option.title,
                    caption: d.option.caption,
                    recommended: d.option.recommended,
                    offered: d.offered,
                    reason: d.reason,
                })
                .collect(),
            can_create: check.can_create,
        })
    }

    /// The machines in the library. Reads the disk: off the UI thread.
    pub fn list_machines(&self) -> Res<Vec<OrigamiMachineSummary>> {
        Ok(self
            .core
            .list_machines()?
            .into_iter()
            .map(|m| OrigamiMachineSummary {
                key: m.key,
                name: m.name,
                product: m.product,
                product_label: m.product_label,
                topology: m.topology,
                topology_name: m.topology_name,
                cards: m
                    .cards
                    .into_iter()
                    .map(|c| OrigamiSummaryCard {
                        title: c.title,
                        value: c.value,
                    })
                    .collect(),
                has_display: m.has_display,
                runs_irix: m.runs_irix,
                nodes: m.nodes,
                memory_per_node_mib: m.memory_per_node_mib,
                state: m.state.into(),
                problem: m.problem,
                needs_upgrade: m.needs_upgrade,
                system_disk: m.system_disk,
                memory_admission: m.memory_admission.map(Into::into),
                network_mode: m.network_mode.map(Into::into),
            })
            .collect())
    }

    /// Upgrade a stopped machine made by an older Origami and say what changed.
    /// May download firmware: off the UI thread.
    pub fn upgrade_machine(&self, key: String) -> Res<Vec<OrigamiReportLine>> {
        Ok(report_lines(self.core.upgrade_machine(&key)?))
    }

    /// Long. The finished operation's `result_machine` is the new key.
    pub fn create_machine(&self, request: OrigamiCreateRequest) -> Res<Arc<OrigamiOperation>> {
        self.create_machine_request(request)
    }

    /// The ID and Ethernet address a new machine of `offering` would get
    /// with the choices so far. Reads the library folder: off the UI thread.
    pub fn preview_new_identity(
        &self,
        offering: String,
        engine: Option<String>,
        emu_id: String,
        mac: Option<String>,
    ) -> Res<OrigamiIdentityPreview> {
        let p = self.core.preview_new_identity(
            &offering,
            engine.as_deref(),
            &emu_id,
            mac.as_deref(),
        )?;
        Ok(OrigamiIdentityPreview {
            emu_id: p.emu_id,
            mac: p.mac,
            from_id: p.from_id,
            problem: p.problem,
            problem_field: p.problem_field.map(Into::into),
        })
    }
}
