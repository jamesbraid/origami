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

#[cfg(target_os = "android")]
#[uniffi::export]
impl OrigamiMachine {
    pub fn replace_android_cd(&self, source: String, drive: String) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(self.0.replace_android_cd(
            std::path::Path::new(&source),
            &drive,
        )?)))
    }

    pub fn android_cd_change_blocked(&self, drive: String) -> Res<bool> {
        Ok(self.0.android_cd_change_blocked(&drive)?)
    }

    pub fn eject_android_cd(&self, drive: String) -> Res<()> {
        Ok(self.0.eject_android_cd(&drive)?)
    }

    pub fn import_android_cd(&self, path: String, target: u32) -> Res<Arc<OrigamiOperation>> {
        Ok(Arc::new(OrigamiOperation(
            self.0
                .import_android_cd(std::path::Path::new(&path), target)?,
        )))
    }

    pub fn android_cd_slot_pending(&self, target: u32) -> Res<bool> {
        Ok(self.0.android_cd_slot_pending(target)?)
    }

    pub fn discard_android_cd_slot(&self, target: u32) -> Res<()> {
        Ok(self.0.discard_android_cd_slot(target)?)
    }

    pub fn detach_android_cd(&self, drive: String) -> Res<()> {
        Ok(self.0.detach_android_cd(&drive)?)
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
    /// changes at once; a stopped one's file changes.
    pub fn change_media(&self, drive: String, image: Option<String>) -> Res<()> {
        Ok(self
            .0
            .change_media(&drive, image.as_deref().map(std::path::Path::new))?)
    }

    /// Add a disk image to the stopped machine, using the file or copying it
    /// into the machine's folder. Long: a copy reports `fraction` and can be cancelled.
    pub fn import_drive(
        &self,
        path: String,
        kind: OrigamiDriveKind,
        target: u32,
        overlay: bool,
        copy: bool,
    ) -> Res<Arc<OrigamiOperation>> {
        let request = drive_request(path, kind, target, overlay);
        Ok(Arc::new(OrigamiOperation(
            self.0.import_drive(request, copy)?,
        )))
    }
}
