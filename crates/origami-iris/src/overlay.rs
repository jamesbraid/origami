//! Private Iris CHD diff paths and initialization receipts.

use origami_machine::protected_media::BaseIdentity;
use origami_machine::{MachineFile, Result};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

fn regular(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(format!("not a regular file: {}", path.display()).into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn identity(folder: &Path) -> Result<BaseIdentity> {
    if !std::fs::symlink_metadata(folder)?.is_dir() || !regular(&folder.join("base.json"))? {
        return Err("Iris overlay metadata is missing or invalid".into());
    }
    Ok(serde_json::from_slice(&std::fs::read(
        folder.join("base.json"),
    )?)?)
}

pub(crate) struct Pending {
    pub target: u32,
    pub diff: PathBuf,
    folder: PathBuf,
    base: PathBuf,
}

impl Pending {
    pub fn mark_attached(&self) -> Result<()> {
        let identity = identity(&self.folder)?;
        if !identity.matches(&self.base)? {
            return Err("Iris overlay base has changed or moved".into());
        }
        if !std::fs::symlink_metadata(&self.diff)?.is_file() {
            return Err("Iris diff is not a regular file".into());
        }
        let ready = self.folder.join("ready");
        if regular(&ready)? {
            if std::fs::read(&ready)? != b"1\n" {
                return Err("Iris overlay receipt is invalid".into());
            }
            return Ok(());
        }
        let pending = self.folder.join("ready.pending");
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)
        {
            Ok(mut file) => {
                file.write_all(b"1\n")?;
                file.sync_all()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !regular(&pending)? || std::fs::read(&pending)? != b"1\n" {
                    return Err("Iris overlay receipt staging is incomplete".into());
                }
            }
            Err(e) => return Err(e.into()),
        }
        std::fs::rename(pending, ready)?;
        std::fs::File::open(&self.folder)?.sync_all()?;
        Ok(())
    }
}

fn prepare_one(machine: &Path, key: &str, base: &Path) -> Result<Pending> {
    let root = machine.join("state/iris-overlays");
    match std::fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let meta = std::fs::symlink_metadata(&root)?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("Iris overlay root must be private and owned by this user".into());
    }
    let mut legacy = base.as_os_str().to_os_string();
    legacy.push(".diff.chd");
    match std::fs::symlink_metadata(Path::new(&legacy)) {
        Ok(_) => return Err("existing CHD diff must be migrated before starting".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let name = origami_machine::sha256_hex(key.as_bytes());
    let folder = root.join(&name);
    let stage = root.join(format!(".{name}.pending"));
    for entry in std::fs::read_dir(&root)? {
        let path = entry?.path();
        if path == folder || path == stage {
            continue;
        }
        if identity(&path)?.matches(base)? {
            return Err("an older Iris overlay exists for this base; migration is required".into());
        }
    }
    let folder_exists = match std::fs::symlink_metadata(&folder) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    if folder_exists && std::fs::symlink_metadata(&stage).is_ok() {
        return Err("unexpected Iris overlay staging directory".into());
    }
    if !folder_exists {
        match std::fs::DirBuilder::new().mode(0o700).create(&stage) {
            Ok(()) => {
                let identity = match BaseIdentity::read_managed(machine, base)? {
                    Some(identity) => identity,
                    None => BaseIdentity::read(base)?,
                };
                let mut file = tempfile::NamedTempFile::new_in(&stage)?;
                file.write_all(&serde_json::to_vec(&identity)?)?;
                file.as_file().sync_all()?;
                file.persist(stage.join("base.json")).map_err(|e| e.error)?;
                std::fs::File::open(&stage)?.sync_all()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        let identity = identity(&stage)?;
        if !identity.matches(base)? {
            return Err("Iris overlay base has changed or moved".into());
        }
        std::fs::rename(&stage, &folder)?;
        std::fs::File::open(&root)?.sync_all()?;
    }
    if !std::fs::symlink_metadata(&folder)?.is_dir() {
        return Err("Iris overlay folder is not a directory".into());
    }
    let identity = identity(&folder)?;
    if !identity.matches(base)? {
        return Err("Iris overlay base has changed or moved".into());
    }
    let diff = folder.join("diff.chd");
    let receipt = folder.join("ready");
    if regular(&receipt)? {
        if std::fs::read(&receipt)? != b"1\n" {
            return Err("Iris overlay receipt is invalid".into());
        }
        if !regular(&diff)? {
            return Err("initialized Iris overlay is missing".into());
        }
    }
    regular(&diff)?;
    Ok(Pending {
        target: 0,
        diff,
        folder,
        base: base.to_path_buf(),
    })
}

fn overlay_key(machine: &Path, bus: u32, target: u32, name: &str) -> Result<String> {
    let slot = format!("{bus}:{target}");
    let old = format!("{slot}:{name}");
    let root = machine.join("state/iris-overlays");
    let old_hash = origami_machine::sha256_hex(old.as_bytes());
    let slot_hash = origami_machine::sha256_hex(slot.as_bytes());
    let present = |path: &Path| -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    };
    if present(&root.join(format!(".{old_hash}.pending")))? {
        return Err("unfinished legacy overlay requires inspection".into());
    }
    if present(&root.join(old_hash))? {
        if present(&root.join(&slot_hash))? || present(&root.join(format!(".{slot_hash}.pending")))?
        {
            return Err("legacy and slot overlay receipts conflict".into());
        }
        return Ok(old);
    }
    Ok(slot)
}

pub(crate) fn prepare(machine: &Path, file: &MachineFile) -> Result<Vec<Pending>> {
    let bases: Vec<_> = file
        .drive
        .iter()
        .map(|drive| origami_machine::resolve(machine, &drive.image))
        .filter(|path| origami_machine::is_chd(path))
        .collect();
    origami_machine::protected_media::check_unique(&bases)?;
    let mut pending = Vec::new();
    for drive in &file.drive {
        let base = origami_machine::resolve(machine, &drive.image);
        if origami_machine::is_chd(&base) && !drive.read_only && !drive.overlay {
            return Err("private CHD disks require a writable overlay".into());
        }
        if drive.read_only && origami_machine::is_chd(&base) {
            return Err("read-only CHD disks are not supported by Iris".into());
        }
        if !drive.overlay || drive.read_only {
            continue;
        }
        if !origami_machine::is_chd(&base) {
            return Err("private Iris overlays currently require a CHD base".into());
        }
        let key = overlay_key(machine, drive.bus, drive.target, &drive.name)?;
        let mut entry = prepare_one(machine, &key, &base)?;
        entry.target = drive.target;
        pending.push(entry);
    }
    Ok(pending)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_chd_gets_a_stable_per_drive_diff() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        std::fs::write(dir.path().join("base.chd"), b"base").unwrap();
        let catalog = crate::catalogue::catalogue();
        let offering = &catalog.offerings[0];
        let mut file = origami_machine::model::Machine::from_offering(
            offering,
            None,
            None,
            vec![],
            Default::default(),
        )
        .to_file();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "base.chd".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        let paths = prepare(dir.path(), &file).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].target, 1);
        assert_eq!(paths[0].diff, prepare(dir.path(), &file).unwrap()[0].diff);
    }

    #[test]
    fn renamed_drive_keeps_its_overlay_and_read_only_chd_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        std::fs::write(dir.path().join("base.chd"), b"base").unwrap();
        let catalog = crate::catalogue::catalogue();
        let mut file = origami_machine::model::Machine::from_offering(
            &catalog.offerings[0],
            None,
            None,
            vec![],
            Default::default(),
        )
        .to_file();
        file.drive.push(origami_machine::Drive {
            name: "old".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "base.chd".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        let first = prepare(dir.path(), &file).unwrap().remove(0);
        std::fs::write(&first.diff, b"guest writes").unwrap();
        first.mark_attached().unwrap();
        file.drive[0].name = "new".into();
        assert_eq!(prepare(dir.path(), &file).unwrap()[0].diff, first.diff);
        file.drive[0].read_only = true;
        file.drive[0].overlay = false;
        assert!(prepare(dir.path(), &file).is_err());
    }

    #[test]
    fn exact_legacy_drive_is_reopened_and_conflicts_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let old = prepare_one(dir.path(), "0:1:disk1", &base).unwrap();
        std::fs::write(&old.diff, b"guest writes").unwrap();
        old.mark_attached().unwrap();
        let catalog = crate::catalogue::catalogue();
        let mut file = origami_machine::model::Machine::from_offering(
            &catalog.offerings[0],
            None,
            None,
            vec![],
            Default::default(),
        )
        .to_file();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "base.chd".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        assert_eq!(prepare(dir.path(), &file).unwrap()[0].diff, old.diff);
        let root = dir.path().join("state/iris-overlays");
        std::fs::create_dir(root.join(origami_machine::sha256_hex(b"0:1"))).unwrap();
        assert!(prepare(dir.path(), &file).is_err());
        assert_eq!(std::fs::read(old.diff).unwrap(), b"guest writes");
    }

    #[test]
    fn legacy_named_overlay_is_preserved_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let old = prepare_one(dir.path(), "0:1:old", &base).unwrap();
        std::fs::write(&old.diff, b"guest writes").unwrap();
        old.mark_attached().unwrap();
        assert!(prepare_one(dir.path(), "0:1", &base).is_err());
        assert_eq!(std::fs::read(old.diff).unwrap(), b"guest writes");
    }

    #[test]
    fn managed_receipt_is_used_and_stale_receipt_falls_back() {
        use origami_machine::protected_media::ImportDigest;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let drives = dir.path().join("drives");
        std::fs::create_dir(&drives).unwrap();
        std::fs::set_permissions(&drives, std::fs::Permissions::from_mode(0o700)).unwrap();
        let base = drives.join("disk.chd");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&base)
            .unwrap();
        file.write_all(b"base").unwrap();
        file.sync_all().unwrap();
        let mut digest = ImportDigest::new();
        digest.update(b"base");
        digest.finish(dir.path(), &base, &file).unwrap();
        assert!(BaseIdentity::read_managed(dir.path(), &base)
            .unwrap()
            .is_some());
        let first = prepare_one(dir.path(), "disk1", &base).unwrap();
        assert!(identity(&first.folder).unwrap().matches(&base).unwrap());
        std::fs::write(&base, b"changed").unwrap();
        assert!(BaseIdentity::read_managed(dir.path(), &base)
            .unwrap()
            .is_none());
        let second = prepare_one(dir.path(), "disk2", &base).unwrap();
        assert!(identity(&second.folder).unwrap().matches(&base).unwrap());
    }

    #[test]
    fn interrupted_identity_staging_is_preserved_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let root = dir.path().join("state/iris-overlays");
        std::fs::create_dir(&root).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stage = root.join(format!(
            ".{}.pending",
            origami_machine::sha256_hex(b"disk1")
        ));
        std::fs::create_dir(&stage).unwrap();
        std::fs::write(stage.join("base.json"), b"partial").unwrap();
        assert!(prepare_one(dir.path(), "disk1", &base).is_err());
        assert_eq!(std::fs::read(stage.join("base.json")).unwrap(), b"partial");
    }

    #[test]
    fn initialized_diff_must_not_disappear() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let pending = prepare_one(dir.path(), "disk1", &base).unwrap();
        assert!(pending.mark_attached().is_err());
        std::fs::write(&pending.diff, b"diff").unwrap();
        pending.mark_attached().unwrap();
        std::fs::remove_file(&pending.diff).unwrap();
        assert!(prepare_one(dir.path(), "disk1", &base).is_err());
    }

    #[test]
    fn existing_unreceipted_diff_is_reopened_after_interruption() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let pending = prepare_one(dir.path(), "disk1", &base).unwrap();
        std::fs::write(&pending.diff, b"diff").unwrap();
        let reopened = prepare_one(dir.path(), "disk1", &base).unwrap();
        assert_eq!(reopened.diff, pending.diff);
        reopened.mark_attached().unwrap();
        assert_eq!(std::fs::read(reopened.diff).unwrap(), b"diff");
    }
}
