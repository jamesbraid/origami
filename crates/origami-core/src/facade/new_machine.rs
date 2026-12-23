//! The New machine form's rules, so every shell asks the core whether Create
//! may be pressed and what is wrong with each field.

use super::core::{FirmwareSource, OfferingSummary};
use super::disks::{disk_options, DiskChoice, DiskOption};
use super::{Core, CoreResult};

/// What the person has chosen so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMachineForm {
    /// The chosen configuration and its engine.
    pub offering: Option<(String, String)>,
    pub name: String,
    /// The memory per node, or the configuration's default.
    pub memory_mib: Option<u32>,
    pub disk: DiskChoice,
    /// Whether a ready-made disk is chosen and loaded.
    pub ready_chosen: bool,
    /// Whether a disk image file is chosen.
    pub image_chosen: bool,
    /// Whether a boot PROM file is chosen.
    pub firmware_chosen: bool,
    /// Whether the catalogue offers a ready-made disk for this machine.
    pub ready_available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormField {
    Offering,
    Name,
    Memory,
    Disk,
    Firmware,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormProblemKind {
    Missing,
    Invalid,
    NameTaken,
    NotOffered,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormProblem {
    pub field: FormField,
    pub kind: FormProblemKind,
    pub message: String,
}

/// A disk choice with whether this host offers it, and why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskChoiceState {
    pub option: DiskOption,
    pub offered: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMachineCheck {
    pub problems: Vec<FormProblem>,
    pub disks: Vec<DiskChoiceState>,
    /// Whether Create may be pressed: no field has a problem.
    pub can_create: bool,
}

impl Core {
    /// Check the form against the host's rules. Reads the library folder and
    /// the catalogue: off the UI thread.
    pub fn check_new_machine(&self, form: &NewMachineForm) -> CoreResult<NewMachineCheck> {
        let profile = self.inner.config.profile;
        let mut problems = Vec::new();
        let mut problem = |field, kind, message: &str| {
            problems.push(FormProblem {
                field,
                kind,
                message: message.into(),
            })
        };
        let catalogue = self.catalogue()?;
        let offering: Option<&OfferingSummary> = form.offering.as_ref().and_then(|(id, engine)| {
            catalogue
                .iter()
                .find(|o| o.id == *id && o.engine == *engine)
        });
        if offering.is_none() {
            problem(
                FormField::Offering,
                FormProblemKind::Missing,
                "Choose a machine.",
            );
        }
        match self.machine_name_problem(&form.name) {
            None => {}
            Some(message) if super::core::name_problem(&form.name, cfg!(windows)).is_some() => {
                problem(FormField::Name, FormProblemKind::Invalid, &message)
            }
            Some(message) => problem(FormField::Name, FormProblemKind::NameTaken, &message),
        }
        if let Some(offering) = offering {
            let mib = form.memory_mib.unwrap_or(offering.memory_default_mib);
            match offering.memory_choices.iter().find(|c| c.mib == mib) {
                Some(choice) if choice.allowed => {}
                Some(choice) => problem(
                    FormField::Memory,
                    FormProblemKind::NotOffered,
                    choice
                        .problem
                        .as_deref()
                        .unwrap_or("This memory size is not available."),
                ),
                None => problem(
                    FormField::Memory,
                    FormProblemKind::Invalid,
                    "This machine does not take that memory size.",
                ),
            }
        }
        let disks: Vec<DiskChoiceState> = disk_options(form.ready_available)
            .into_iter()
            .map(|option| {
                let offered = !(option.choice == DiskChoice::Install && profile.media_copied_in);
                DiskChoiceState {
                    offered,
                    reason: (!offered).then(|| {
                        "Installing IRIX from discs is not available on this device.".into()
                    }),
                    option,
                }
            })
            .collect();
        let chosen = disks.iter().find(|d| d.option.choice == form.disk);
        let ready = match form.disk {
            DiskChoice::Ready => form.ready_chosen,
            DiskChoice::Image => form.image_chosen,
            DiskChoice::NoDisk | DiskChoice::Install => true,
        };
        match chosen {
            Some(d) if !d.offered => problem(
                FormField::Disk,
                FormProblemKind::NotOffered,
                d.reason.as_deref().unwrap_or_default(),
            ),
            None => problem(FormField::Disk, FormProblemKind::Invalid, "Choose a disk."),
            Some(_) if !ready => {
                problem(FormField::Disk, FormProblemKind::Missing, "Choose a disk.")
            }
            Some(_) => {}
        }
        if let Some(offering) = offering {
            if offering.firmware == FirmwareSource::UserSupplied
                && form.disk != DiskChoice::Install
                && !form.firmware_chosen
            {
                problem(
                    FormField::Firmware,
                    FormProblemKind::Missing,
                    "Choose the firmware file.",
                );
            }
        }
        Ok(NewMachineCheck {
            can_create: problems.is_empty(),
            problems,
            disks,
        })
    }
}
