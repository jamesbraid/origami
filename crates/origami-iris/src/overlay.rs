//! Where guest writes go when a disk image must not be written: Iris CHD diff
//! paths with their initialization receipts, and links for disposable runs and raw disks.

// A build without the built-in engine uses only what a separate iris program needs.
#![cfg_attr(not(feature = "runner"), allow(dead_code))]

use crate::config::drive_id;
use origami_machine::dir::MachineDir;
use origami_machine::protected_media::BaseIdentity;
use origami_machine::{Drive, MachineFile, Result};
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

fn present(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// `path` with `suffix` added to its name, as Iris names the files beside an image.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

/// The recorded identity of `base`, read again when only what stat says has changed.
/// `writes` is the file that holds the changes to it.
fn current_identity(folder: &Path, base: &Path, writes: &Path) -> Result<(BaseIdentity, bool)> {
    let recorded = identity(folder)?;
    if recorded.matches(base)? {
        return Ok((recorded, false));
    }
    let base = base.canonicalize()?;
    if recorded.path != base {
        return Err(format!(
            "{} holds changes to {}, not to {}; attach that image again, \
             or move the changes away to start without them",
            writes.display(),
            recorded.path.display(),
            base.display()
        )
        .into());
    }
    eprintln!(
        "origami: {} may have changed; reading all of it to check, which is slow",
        base.display()
    );
    let current = recorded.reread().map_err(|e| {
        format!(
            "{} no longer fits {}: {e}",
            writes.display(),
            base.display()
        )
    })?;
    Ok((current, true))
}

fn read_identity(machine: &Path, base: &Path) -> Result<BaseIdentity> {
    match BaseIdentity::read_managed(machine, base)? {
        Some(identity) => Ok(identity),
        None => BaseIdentity::read(base),
    }
}

fn write_identity(folder: &Path, identity: &BaseIdentity) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&serde_json::to_vec(identity)?)?;
    file.as_file().sync_all()?;
    file.persist(folder.join("base.json"))
        .map_err(|e| e.error)?;
    std::fs::File::open(folder)?.sync_all()?;
    Ok(())
}

fn reject_other_overlays(root: &Path, folder: &Path, stage: &Path, base: &Path) -> Result<()> {
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path();
        if path == folder || path == stage {
            continue;
        }
        if identity(&path)?.matches(base)? {
            return Err("an older Iris overlay exists for this base; migration is required".into());
        }
    }
    Ok(())
}

pub(crate) struct Pending {
    /// As [`crate::config::drive_id`].
    pub id: u32,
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
    if present(&beside(base, ".diff.chd"))? {
        return Err("existing CHD diff must be migrated before starting".into());
    }
    let name = origami_machine::sha256_hex(key.as_bytes());
    let folder = root.join(&name);
    let stage = root.join(format!(".{name}.pending"));
    reject_other_overlays(&root, &folder, &stage, base)?;
    // A start killed before it recorded the base leaves staging with nothing in it.
    let _ = std::fs::remove_dir(&stage);
    let folder_exists = present(&folder)?;
    if folder_exists && std::fs::symlink_metadata(&stage).is_ok() {
        return Err("unexpected Iris overlay staging directory".into());
    }
    if !folder_exists {
        if !present(&stage)? {
            let identity = read_identity(machine, base)?;
            std::fs::DirBuilder::new().mode(0o700).create(&stage)?;
            write_identity(&stage, &identity)?;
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
    let diff = folder.join("diff.chd");
    let (identity, restat) = current_identity(&folder, base, &diff)?;
    if restat {
        write_identity(&folder, &identity)?;
    }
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
        id: 0,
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

/// Outside `private` runs, a CHD disk that already has a diff beside it keeps it.
fn prepare(machine: &Path, file: &MachineFile, private: bool) -> Result<Vec<Pending>> {
    let bases: Vec<_> = file
        .drive
        .iter()
        .map(|drive| origami_machine::resolve(machine, &drive.image))
        .filter(|path| origami_machine::is_chd(path))
        .collect();
    if private {
        origami_machine::protected_media::check_unique(&bases)?;
    }
    let mut pending = Vec::new();
    for drive in &file.drive {
        let base = origami_machine::resolve(machine, &drive.image);
        if !private && !(drive.overlay && origami_machine::is_chd(&base)) {
            continue;
        }
        if origami_machine::is_chd(&base) && !drive.read_only && !drive.overlay {
            return Err("private CHD disks require a writable overlay".into());
        }
        if private && drive.read_only && origami_machine::is_chd(&base) {
            return Err("read-only CHD disks are not supported by Iris".into());
        }
        if !drive.overlay || (private && drive.read_only) {
            continue;
        }
        if !origami_machine::is_chd(&base) {
            return Err("private Iris overlays currently require a CHD base".into());
        }
        let key = overlay_key(machine, drive.bus, drive.target, &drive.name)?;
        let own = machine
            .join("state/iris-overlays")
            .join(origami_machine::sha256_hex(key.as_bytes()));
        // Those writes are the user's: leave them where Iris finds them.
        if !private && !present(&own)? && present(&beside(&base, ".diff.chd"))? {
            continue;
        }
        let mut entry = prepare_one(machine, &key, &base)?;
        entry.id = drive_id(drive);
        pending.push(entry);
    }
    Ok(pending)
}

/// The disks of one run, with nowhere left to write beside an image it must not write.
pub(crate) struct Disks {
    /// The machine, with the image paths to give Iris.
    pub file: MachineFile,
    /// The diff of each CHD that has one named, by [`drive_id`].
    pub diffs: Vec<(u32, PathBuf)>,
    pending: Vec<Pending>,
    links: Vec<PathBuf>,
}

impl Disks {
    /// Finish once Iris has opened every image.
    pub fn attached(&self) -> Result<()> {
        for entry in &self.pending {
            entry.mark_attached()?;
        }
        // Without its link Iris cannot commit a raw overlay to the image, and an
        // export refuses a machine with links in it.
        for link in &self.links {
            std::fs::remove_file(link)?;
        }
        Ok(())
    }
}

/// The name of a drive's image in `state`, where an external iris also keeps its writes.
fn link_path(state_dir: &Path, drive: &Drive) -> PathBuf {
    MachineDir::new(state_dir).iris_disk_link(drive)
}

/// Link `base` at `link`: Iris writes beside the path it is given, link or not.
fn link_image(link: &Path, base: &Path) -> Result<()> {
    std::fs::create_dir_all(link.parent().ok_or("the image link has no folder")?)?;
    match std::fs::remove_file(link) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(std::os::unix::fs::symlink(base.canonicalize()?, link)?),
    }
}

/// The path prefix of a raw drive's saved writes: its link in the machine, or an
/// image that earlier versions wrote an overlay beside.
fn raw_writes(machine: &Path, drive: &Drive, base: &Path) -> Result<PathBuf> {
    let link = link_path(machine, drive);
    if !present(&beside(base, ".overlay"))? {
        return Ok(link);
    }
    if present(&beside(&link, ".overlay"))? {
        return Err("existing disk overlay must be migrated before starting".into());
    }
    Ok(base.to_path_buf())
}

/// A separate iris program's diff of a CHD drive. The built-in engine keeps its own elsewhere.
fn external_diff(machine: &Path, drive: &Drive) -> PathBuf {
    beside(&link_path(machine, drive), ".diff.chd")
}

/// Refuse changes in `state/disks` for this target that a start would leave out.
fn refuse_unused_writes(machine: &Path, drive: &Drive, base: &Path, external: bool) -> Result<()> {
    let own = if !origami_machine::is_chd(base) {
        Some(beside(&link_path(machine, drive), ".overlay"))
    } else {
        external.then(|| external_diff(machine, drive))
    };
    for writes in origami_machine::iris_disk_writes(machine, drive)? {
        if Some(&writes) != own.as_ref() {
            return Err(format!(
                "{} holds changes to the disk at target {} that do not go with {}; attach \
                 the image they belong to, or move them away to start without them",
                writes.display(),
                drive.target,
                base.display()
            )
            .into());
        }
    }
    Ok(())
}

/// Where the image that a raw drive's saved writes belong to is recorded.
fn raw_record(link: &Path) -> PathBuf {
    beside(link, ".base")
}

/// The identity of `base`, checked against the record of the writes saved at `link`.
/// None when there are no writes: Iris itself lays an overlay over any image.
fn raw_identity(link: &Path, base: &Path) -> Result<Option<(BaseIdentity, bool)>> {
    let overlay = beside(link, ".overlay");
    if !present(&overlay)? && !present(&beside(link, ".overlay.dirty"))? {
        return Ok(None);
    }
    let record = raw_record(link);
    if !present(&record.join("base.json"))? {
        // An iris that ran before Origami kept a record left only the link.
        let fold = match link.is_symlink() && link.canonicalize().ok() == base.canonicalize().ok() {
            true => "put both in a new image with `origami drive fold`, or ",
            false => "",
        };
        return Err(format!(
            "{} has no record of the image it belongs to, so it may not fit {}; {fold}move it \
             away to start without it",
            overlay.display(),
            base.display()
        )
        .into());
    }
    current_identity(&record, base, &overlay).map(Some)
}

/// Check the writes saved at `link`, or record the image before Iris makes the first.
fn claim_raw_writes(machine: &Path, link: &Path, base: &Path) -> Result<()> {
    let record = raw_record(link);
    let identity = match raw_identity(link, base)? {
        Some((_, false)) => return Ok(()),
        Some((identity, _)) => identity,
        None => read_identity(machine, base)?,
    };
    std::fs::create_dir_all(&record)?;
    write_identity(&record, &identity)
}

/// Send the writes of the machine's `--overlay` drives to its state directory.
pub(crate) fn machine_disks(machine: &Path, file: &MachineFile, private: bool) -> Result<Disks> {
    for drive in file.drive.iter().filter(|drive| drive.overlay) {
        let base = origami_machine::resolve(machine, &drive.image);
        refuse_unused_writes(machine, drive, &base, false)?;
    }
    let pending = prepare(machine, file, private)?;
    let mut disks = Disks {
        file: file.clone(),
        diffs: pending.iter().map(|p| (p.id, p.diff.clone())).collect(),
        pending,
        links: Vec::new(),
    };
    for drive in &mut disks.file.drive {
        let base = origami_machine::resolve(machine, &drive.image);
        if !drive.overlay || origami_machine::is_chd(&base) {
            continue;
        }
        let path = raw_writes(machine, drive, &base)?;
        if path != base {
            claim_raw_writes(machine, &path, &base)?;
            link_image(&path, &base)?;
            disks.links.push(path.clone());
            drive.image = path.to_string_lossy().into_owned();
        }
    }
    Ok(disks)
}

/// The disks of a run by a separate iris program, which keeps all writes in `state/disks`.
pub(crate) fn external_disks(machine: &Path, file: &MachineFile) -> Result<MachineFile> {
    let mut file = file.clone();
    for drive in &mut file.drive {
        if drive.kind != "disk" || !drive.overlay {
            continue;
        }
        let base = origami_machine::resolve(machine, &drive.image);
        refuse_unused_writes(machine, drive, &base, true)?;
        let path = if origami_machine::is_chd(&base) {
            if let Some(diff) = saved_diff(machine, drive, &base)? {
                return Err(format!(
                    "{} holds changes to {} made by the built-in engine, which an external \
                     iris does not read; run it without --iris, or move the changes away",
                    diff.display(),
                    base.display()
                )
                .into());
            }
            link_path(machine, drive)
        } else {
            let path = raw_writes(machine, drive, &base)?;
            if path != base {
                claim_raw_writes(machine, &path, &base)?;
            }
            path
        };
        if path != base {
            link_image(&path, &base)?;
            drive.image = path.to_string_lossy().into_owned();
        }
    }
    Ok(file)
}

/// Send every disk's writes to `scratch`, starting from the machine's saved ones.
pub(crate) fn disposable_disks(
    scratch: &Path,
    machine: &Path,
    file: &MachineFile,
) -> Result<Disks> {
    disposable(scratch, machine, file, false)
}

/// `disposable_disks` for either engine; `external` is a separate iris program.
pub(crate) fn disposable(
    scratch: &Path,
    machine: &Path,
    file: &MachineFile,
    external: bool,
) -> Result<Disks> {
    // A running machine is writing these disks, so nothing can be read from them.
    if file.drive.iter().any(|drive| drive.kind == "disk")
        && origami_machine::control::is_locked(machine)?
    {
        return Err(origami_machine::error::Kinded::new(
            origami_machine::error::Kind::Busy,
            "the machine is running or being changed, and a disposable run starts \
             from its disks; stop it first",
        )
        .into());
    }
    let mut disks = Disks {
        file: file.clone(),
        diffs: Vec::new(),
        pending: Vec::new(),
        links: Vec::new(),
    };
    for drive in &mut disks.file.drive {
        let base = origami_machine::resolve(machine, &drive.image);
        if drive.kind != "disk" {
            drive.image = base.to_string_lossy().into_owned();
            continue;
        }
        if drive.overlay {
            refuse_unused_writes(machine, drive, &base, external)?;
        }
        let link = link_path(scratch, drive);
        link_image(&link, &base)?;
        if origami_machine::is_chd(&base) {
            let diff = beside(&link, ".diff.chd");
            let mut saved = saved_diff(machine, drive, &base)?;
            let own = external_diff(machine, drive);
            if external && drive.overlay && present(&own)? {
                if let Some(other) = saved.replace(own.clone()) {
                    return Err(format!(
                        "{} and {} both hold changes to {}; move one away",
                        own.display(),
                        other.display(),
                        base.display()
                    )
                    .into());
                }
            }
            if let Some(saved) = saved {
                std::fs::copy(saved, &diff)?;
            }
            disks.diffs.push((drive_id(drive), diff));
        } else {
            if drive.overlay {
                let saved = raw_writes(machine, drive, &base)?;
                if saved != base {
                    raw_identity(&saved, &base)?;
                }
                for suffix in [".overlay", ".overlay.dirty"] {
                    if present(&beside(&saved, suffix))? {
                        std::fs::copy(beside(&saved, suffix), beside(&link, suffix))?;
                    }
                }
            }
            disks.links.push(link.clone());
        }
        drive.image = link.to_string_lossy().into_owned();
        drive.overlay = true;
    }
    Ok(disks)
}

/// The diff holding the machine's writes to a CHD drive, checked as a start checks it.
fn saved_diff(machine: &Path, drive: &Drive, base: &Path) -> Result<Option<PathBuf>> {
    let old = beside(base, ".diff.chd");
    let old = present(&old)?.then_some(old);
    let root = machine.join("state/iris-overlays");
    if !drive.overlay || !present(&root)? {
        return Ok(old);
    }
    let name = origami_machine::sha256_hex(
        overlay_key(machine, drive.bus, drive.target, &drive.name)?.as_bytes(),
    );
    let folder = root.join(&name);
    reject_other_overlays(&root, &folder, &root.join(format!(".{name}.pending")), base)?;
    if !present(&folder)? {
        return Ok(old);
    }
    if old.is_some() {
        return Err("existing CHD diff must be migrated before starting".into());
    }
    let diff = folder.join("diff.chd");
    current_identity(&folder, base, &diff)?;
    if regular(&diff)? {
        return Ok(Some(diff));
    }
    if regular(&folder.join("ready"))? {
        return Err("initialized Iris overlay is missing".into());
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_chd_gets_a_stable_per_drive_diff() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        std::fs::write(dir.path().join("base.chd"), b"base").unwrap();
        let machines = crate::describe::description(crate::describe::Iris::Linked);
        let build = &machines.builds[0];
        let mut file = origami_machine::model::Machine::from_build(
            build,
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
        let paths = prepare(dir.path(), &file, true).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].id, 1);
        assert_eq!(
            paths[0].diff,
            prepare(dir.path(), &file, true).unwrap()[0].diff
        );
    }

    #[test]
    fn renamed_drive_keeps_its_overlay_and_read_only_chd_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        std::fs::write(dir.path().join("base.chd"), b"base").unwrap();
        let machines = crate::describe::description(crate::describe::Iris::Linked);
        let mut file = origami_machine::model::Machine::from_build(
            &machines.builds[0],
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
        let first = prepare(dir.path(), &file, true).unwrap().remove(0);
        std::fs::write(&first.diff, b"guest writes").unwrap();
        first.mark_attached().unwrap();
        file.drive[0].name = "new".into();
        assert_eq!(
            prepare(dir.path(), &file, true).unwrap()[0].diff,
            first.diff
        );
        file.drive[0].read_only = true;
        file.drive[0].overlay = false;
        assert!(prepare(dir.path(), &file, true).is_err());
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
        let machines = crate::describe::description(crate::describe::Iris::Linked);
        let mut file = origami_machine::model::Machine::from_build(
            &machines.builds[0],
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
        assert_eq!(prepare(dir.path(), &file, true).unwrap()[0].diff, old.diff);
        let root = dir.path().join("state/iris-overlays");
        std::fs::create_dir(root.join(origami_machine::sha256_hex(b"0:1"))).unwrap();
        assert!(prepare(dir.path(), &file, true).is_err());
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

    /// A machine directory with an `--overlay` drive for each image, from target 1.
    fn overlaid(dir: &Path, images: &[&str]) -> MachineFile {
        std::fs::create_dir(dir.join("state")).unwrap();
        let machines = crate::describe::description(crate::describe::Iris::Linked);
        let mut file = origami_machine::model::Machine::from_build(
            &machines.builds[0],
            None,
            None,
            vec![],
            Default::default(),
        )
        .to_file();
        for (target, image) in (1..).zip(images) {
            std::fs::write(dir.join(image), b"base").unwrap();
            file.drive.push(Drive {
                name: format!("disk{target}"),
                kind: "disk".into(),
                bus: 0,
                target,
                image: (*image).into(),
                read_only: false,
                overlay: true,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            });
        }
        file
    }

    #[test]
    fn writes_an_older_version_left_beside_an_image_stay_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let file = overlaid(dir.path(), &["base.chd", "base.raw"]);
        // Iris wrote beside the path it was given, not beside what that links to.
        for image in ["base.chd", "base.raw"].map(|name| dir.path().join(name)) {
            let target = dir.path().join("state").join(image.file_name().unwrap());
            std::fs::rename(&image, &target).unwrap();
            std::os::unix::fs::symlink(target, image).unwrap();
        }
        let old = ["base.chd.diff.chd", "base.raw.overlay"].map(|name| dir.path().join(name));
        for path in &old {
            std::fs::write(path, b"old writes").unwrap();
        }
        let disks = machine_disks(dir.path(), &file, false).unwrap();
        assert!(disks.diffs.is_empty());
        assert_eq!(disks.file.drive[1].image, "base.raw");
        let scratch = tempfile::tempdir().unwrap();
        let disks = disposable_disks(scratch.path(), dir.path(), &file).unwrap();
        assert_eq!(std::fs::read(&disks.diffs[0].1).unwrap(), b"old writes");
        let raw = format!("{}.overlay", disks.file.drive[1].image);
        assert_eq!(std::fs::read(raw).unwrap(), b"old writes");
        for path in &old {
            assert_eq!(std::fs::read(path).unwrap(), b"old writes");
        }
    }

    #[test]
    fn a_disk_with_the_same_id_on_the_second_bus_has_writes_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = overlaid(dir.path(), &["base.raw", "other.raw"]);
        (file.drive[1].bus, file.drive[1].target) = (1, file.drive[0].target);
        let disks = machine_disks(dir.path(), &file, false).unwrap();
        let writes = [0, 1].map(|n| format!("{}.overlay", disks.file.drive[n].image));
        assert_ne!(writes[0], writes[1]);
        for path in &writes {
            std::fs::write(path, b"raw writes").unwrap();
        }
        disks.attached().unwrap();
        for (drive, own) in file.drive.iter().zip(&writes) {
            let found = origami_machine::iris_disk_writes(dir.path(), drive).unwrap();
            assert_eq!(found, [PathBuf::from(own)]);
        }
        assert!(machine_disks(dir.path(), &file, false).is_ok());
    }

    #[test]
    fn raw_writes_are_refused_for_another_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = overlaid(dir.path(), &["base.raw"]);
        let own = machine_disks(dir.path(), &file, false).unwrap();
        let overlay = format!("{}.overlay", own.file.drive[0].image);
        std::fs::write(&overlay, b"raw writes").unwrap();
        own.attached().unwrap();
        let refused = |file: &MachineFile| {
            let scratch = tempfile::tempdir().unwrap();
            let own = machine_disks(dir.path(), file, false).err();
            let disposable = disposable_disks(scratch.path(), dir.path(), file).err();
            assert_eq!(std::fs::read(&overlay).unwrap(), b"raw writes");
            [own, disposable].map(|e| e.expect("the start was not refused").to_string())
        };

        std::fs::write(dir.path().join("other.raw"), b"base").unwrap();
        file.drive[0].image = "other.raw".into();
        for message in refused(&file) {
            for name in ["base.raw", "other.raw", "disk-1.raw.overlay"] {
                assert!(message.contains(name), "{message}");
            }
        }

        file.drive[0].image = "base.raw".into();
        assert!(machine_disks(dir.path(), &file, false).is_ok());
        std::fs::write(dir.path().join("base.raw"), b"new contents").unwrap();
        refused(&file);
    }

    #[test]
    fn saved_writes_under_another_extension_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = overlaid(dir.path(), &["base.raw", "base.chd"]);
        let folder = dir.path().join("state/disks");
        std::fs::create_dir(&folder).unwrap();
        // Another target's writes are no reason to refuse.
        std::fs::write(folder.join("disk-10.img.overlay"), b"other disk").unwrap();
        machine_disks(dir.path(), &file, false).unwrap();
        for (name, image) in [
            ("disk-1.img.overlay", "base.raw"),
            ("disk-2.img.overlay", "base.chd"),
            ("disk-2.chd.diff.chd", "base.chd"),
        ] {
            let writes = folder.join(name);
            std::fs::write(&writes, b"old writes").unwrap();
            let scratch = tempfile::tempdir().unwrap();
            let own = machine_disks(dir.path(), &file, false).err();
            let disposable = disposable_disks(scratch.path(), dir.path(), &file).err();
            for error in [own, disposable] {
                let message = error.expect("the start was not refused").to_string();
                assert!(
                    message.contains(name) && message.contains(image),
                    "{message}"
                );
            }
            assert_eq!(std::fs::read(&writes).unwrap(), b"old writes");
            std::fs::remove_file(writes).unwrap();
        }
    }

    #[test]
    fn raw_writes_with_no_record_of_their_image_are_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = overlaid(dir.path(), &["base.raw"]);
        let overlay = dir.path().join("state/disks/disk-1.raw.overlay");
        std::fs::create_dir(overlay.parent().unwrap()).unwrap();
        std::fs::write(&overlay, b"raw writes").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let refused = || {
            let error = machine_disks(dir.path(), &file, false).err().unwrap();
            error.to_string()
        };
        assert!(!refused().contains("origami drive fold"));
        assert!(disposable_disks(scratch.path(), dir.path(), &file).is_err());
        link_image(&overlay.with_extension(""), &dir.path().join("base.raw")).unwrap();
        assert!(refused().contains("origami drive fold"));
        assert_eq!(std::fs::read(&overlay).unwrap(), b"raw writes");
    }

    #[test]
    fn raw_writes_stay_in_use_while_the_image_is_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let file = overlaid(dir.path(), &["base.raw"]);
        let first = machine_disks(dir.path(), &file, false).unwrap();
        let image = first.file.drive[0].image.clone();
        std::fs::write(format!("{image}.overlay"), b"raw writes").unwrap();
        first.attached().unwrap();
        // Written again with the same contents, so only what stat says differs.
        std::fs::write(dir.path().join("base.raw"), b"base").unwrap();
        let again = machine_disks(dir.path(), &file, false).unwrap();
        assert_eq!(again.file.drive[0].image, image);
        let overlay = std::fs::read(format!("{image}.overlay")).unwrap();
        assert_eq!(overlay, b"raw writes");
    }

    #[test]
    fn a_disposable_run_starts_from_the_saved_writes_of_a_stopped_machine() {
        let dir = tempfile::tempdir().unwrap();
        let file = overlaid(dir.path(), &["base.chd", "base.raw"]);
        let own = machine_disks(dir.path(), &file, false).unwrap();
        std::fs::write(&own.diffs[0].1, b"chd writes").unwrap();
        std::fs::write(
            format!("{}.overlay", own.file.drive[1].image),
            b"raw writes",
        )
        .unwrap();
        own.attached().unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let disks = disposable_disks(scratch.path(), dir.path(), &file).unwrap();
        assert!(disks.diffs[0].1.starts_with(scratch.path()));
        assert_eq!(std::fs::read(&disks.diffs[0].1).unwrap(), b"chd writes");
        let raw = &disks.file.drive[1].image;
        assert!(Path::new(raw).starts_with(scratch.path()));
        let overlay = std::fs::read(format!("{raw}.overlay")).unwrap();
        assert_eq!(overlay, b"raw writes");

        let _running = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let again = tempfile::tempdir().unwrap();
        assert!(disposable_disks(again.path(), dir.path(), &file).is_err());
    }
}
