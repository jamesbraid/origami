//! Disks and media: image checks, ready-made and downloaded disks, changing a drive's
//! image and repairing a missing disk.

use super::*;

/// A ready-made disk the server offers for a machine.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiReadyDisk {
    pub name: String,
    /// The IRIX release.
    pub version: String,
    pub bytes: u64,
    /// Already downloaded, so Create needs no download.
    pub cached: bool,
    /// What to show in the list, such as `IRIX 6.5.22, 835 MB`.
    pub label: String,
}

/// A downloaded disk, listed in Preferences.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiCachedDisk {
    pub key: String,
    pub label: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiDriveKind {
    Disk,
    Cdrom,
    Tape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiCdProblemKind {
    Busy,
    PowerOff,
    NoDrive,
}

/// Why the CD drive cannot be changed now, in the core's words.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiCdProblem {
    pub kind: OrigamiCdProblemKind,
    pub message: String,
}

/// What may be done with a machine's CD drive.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiCdChange {
    /// The CD drive's name, when the machine has one.
    pub drive: Option<String>,
    /// Where a CD drive could be added, when it has none.
    pub target: Option<OrigamiScsiAddress>,
    pub can_insert: bool,
    pub can_eject: bool,
    pub problem: Option<OrigamiCdProblem>,
}

/// What `check_disk_image` says about a file.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiDiskImageCheck {
    pub bytes: u64,
    pub is_chd: bool,
    /// Bytes free where a copy would go.
    pub free_bytes: u64,
    /// The name of another machine that already uses the file.
    pub used_by: Option<String>,
    /// Why the file cannot be attached, in the core's words.
    pub problem: Option<String>,
}

/// What to say under the choices for an image, and whether it can be added.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiImageVerdict {
    pub note: Option<String>,
    /// The note is a warning rather than reassurance.
    pub warning: bool,
    pub ready: bool,
}

/// The New Machine disk choices and how an image is kept. Index 0 of `place` copies
/// the image and index 0 of `keep` keeps a CHD's changes apart.
#[derive(Clone, Debug, uniffi::Record)]
pub struct OrigamiDiskLabels {
    pub choices: Vec<String>,
    pub place: Vec<String>,
    pub keep: Vec<String>,
    pub same_kind: String,
    /// The choice a ready-made disk adds after the others, and the title of
    /// the list of releases under it.
    pub ready: String,
    pub release: String,
    /// The empty disk's size to start with, in GB.
    pub default_gb: u32,
}

/// The note and readiness for a checked image, given whether it is copied in.
#[uniffi::export]
pub fn origami_image_verdict(check: OrigamiDiskImageCheck, copy: bool) -> OrigamiImageVerdict {
    let v = f::image_verdict(
        &f::DiskImageCheck {
            bytes: check.bytes,
            is_chd: check.is_chd,
            free_bytes: check.free_bytes,
            used_by: check.used_by,
            problem: check.problem,
        },
        copy,
    );
    OrigamiImageVerdict {
        note: v.note,
        warning: v.warning,
        ready: v.ready,
    }
}

#[uniffi::export]
pub fn origami_disk_labels() -> OrigamiDiskLabels {
    let l = f::disk_labels();
    OrigamiDiskLabels {
        choices: l.choices,
        place: l.place,
        keep: l.keep,
        same_kind: l.same_kind,
        ready: l.ready,
        release: l.release,
        default_gb: l.default_gb,
    }
}

#[uniffi::export]
impl OrigamiCore {
    /// Whether a file can be attached and what a copy needs. `machine` is the
    /// one it is for; without it the library folder stands in. Off the UI thread.
    pub fn check_disk_image(
        &self,
        path: String,
        machine: Option<String>,
    ) -> Res<OrigamiDiskImageCheck> {
        let c = self
            .core
            .check_disk_image(std::path::Path::new(&path), machine.as_deref())?;
        Ok(OrigamiDiskImageCheck {
            bytes: c.bytes,
            is_chd: c.is_chd,
            free_bytes: c.free_bytes,
            used_by: c.used_by,
            problem: c.problem,
        })
    }

    /// The ready-made disks that fit an `OrigamiOffering::id`. Asks the
    /// disk server, or uses the last list: off the UI thread.
    pub fn ready_disks(&self, offering: String) -> Res<Vec<OrigamiReadyDisk>> {
        Ok(self
            .core
            .ready_disks(&offering)?
            .into_iter()
            .map(|d| OrigamiReadyDisk {
                name: d.name,
                version: d.version,
                bytes: d.bytes,
                cached: d.cached,
                label: d.label,
            })
            .collect())
    }

    pub fn cached_disks(&self) -> Res<Vec<OrigamiCachedDisk>> {
        Ok(self
            .core
            .cached_disks()?
            .into_iter()
            .map(|d| OrigamiCachedDisk {
                key: d.key,
                label: d.label,
                bytes: d.bytes,
            })
            .collect())
    }

    pub fn check_cached_disks(&self, thorough: bool) -> Arc<OrigamiOperation> {
        Arc::new(OrigamiOperation(self.core.check_cached_disks(thorough)))
    }

    pub fn remove_cached_disk(&self, key: String) -> Res<()> {
        Ok(self.core.remove_cached_disk(&key)?)
    }
}

#[uniffi::export]
impl OrigamiMachine {
    pub fn missing_disk_for_repair(&self) -> Res<Option<String>> {
        Ok(self.0.missing_disk_for_repair()?)
    }

    pub fn repair_missing_disk(&self, source: String, drive: String) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(self.0.repair_missing_disk(
            std::path::Path::new(&source),
            &drive,
        )?)))
    }

    /// Put `image` in a removable drive, or eject with None. A running machine
    /// changes at once; a stopped one's file changes. A host that copies media in
    /// returns the copy, which reports `fraction` and can be cancelled.
    pub fn change_media(
        &self,
        drive: String,
        image: Option<String>,
    ) -> Res<Option<Arc<OrigamiOperation>>> {
        Ok(self
            .0
            .change_media(&drive, image.as_deref().map(std::path::Path::new))?
            .map(|operation| Arc::new(OrigamiOperation(operation))))
    }

    /// What may be done with the CD drive now, or why not. A host that copies media
    /// in also tidies what an interrupted change left: off the UI thread.
    pub fn cd_change(&self) -> Res<OrigamiCdChange> {
        let change = self.0.cd_change()?;
        Ok(OrigamiCdChange {
            drive: change.drive,
            target: change.target.map(Into::into),
            can_insert: change.can_insert,
            can_eject: change.can_eject,
            problem: change.problem.map(|p| OrigamiCdProblem {
                kind: match p.kind {
                    f::CdProblemKind::Busy => OrigamiCdProblemKind::Busy,
                    f::CdProblemKind::PowerOff => OrigamiCdProblemKind::PowerOff,
                    f::CdProblemKind::NoDrive => OrigamiCdProblemKind::NoDrive,
                },
                message: p.message,
            }),
        })
    }

    /// Add a disk image to the stopped machine, using the file or copying it
    /// into the machine's folder. Long: a copy reports `fraction` and can be cancelled.
    pub fn import_drive(
        &self,
        path: String,
        kind: OrigamiDriveKind,
        target: OrigamiScsiAddress,
        overlay: bool,
        copy: bool,
    ) -> Res<Arc<OrigamiOperation>> {
        let request = drive_request(path, kind, target, overlay);
        Ok(Arc::new(OrigamiOperation(
            self.0.import_drive(request, copy)?,
        )))
    }
}
