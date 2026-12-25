use super::{name_problem, publish_stage, Core, CoreError, CoreResult, CreationStage, ErrorKind};
use crate::facade::machine::archive::{copy_machine_files, sync_published};
use crate::facade::{EventKind, Operation};
use origami_machine::{dir::MachineDir, MachineFile};
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

impl Core {
    /// Restore a self-contained snapshot from an app-owned staging directory.
    /// Existing overlays and externally stored media require a separate migration.
    pub fn import_snapshot(&self, source: &Path, name: &str) -> CoreResult<Operation> {
        if let Some(reason) = name_problem(name, false) {
            return Err(CoreError::new(ErrorKind::Invalid, reason));
        }
        let source = source.to_owned();
        let root = self.root();
        let destination = root.join(name);
        let inner = self.inner.clone();
        let slot = inner.slot.clone();
        Ok(self
            .inner
            .operation("Import machine", None, true, slot, move |control| {
                if !source.is_absolute() || !private_folder(&source)? {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "Choose an app-owned archive staging directory.",
                    ));
                }
                let source = dunce::canonicalize(&source)?;
                fs::create_dir_all(&root)?;
                let root = dunce::canonicalize(&root)?;
                if source.starts_with(&root) || root.starts_with(&source) {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "Stage the archive outside the destination library.",
                    ));
                }
                let destination = root.join(destination.file_name().expect("validated name"));
                if destination.symlink_metadata().is_ok() {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "A machine with that name already exists.",
                    ));
                }
                for name in ["machine.toml", "host.toml"] {
                    let config = match fs::symlink_metadata(source.join(name)) {
                        // An archive may leave out what is only a starting point.
                        Err(error)
                            if name == "host.toml"
                                && error.kind() == std::io::ErrorKind::NotFound =>
                        {
                            continue
                        }
                        found => found?,
                    };
                    if !config.is_file() || config.len() > 256 * 1024 {
                        return Err(CoreError::new(
                            ErrorKind::Invalid,
                            "The archive's machine file is invalid.",
                        ));
                    }
                }
                static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
                let stage = root.join(format!(
                    ".origami-create-{}-import-{}",
                    std::process::id(),
                    NEXT_STAGE.fetch_add(1, Ordering::Relaxed),
                ));
                let mut reserved = CreationStage::reserve(&stage)?;
                control.progress("Copying machine files");
                copy_machine_files(&source, &stage, control)?;
                let text = fs::read_to_string(stage.join("machine.toml"))?;
                if origami_machine::migrate::format(&text).is_some_and(|format| {
                    (1..=i64::from(origami_machine::FORMAT_WITH_QEMU_TABLE)).contains(&format)
                }) {
                    reject_overlay_state(&stage)?;
                    let table: toml::Table = toml::from_str(&text)
                        .map_err(|error| CoreError::new(ErrorKind::Invalid, error.to_string()))?;
                    if !table.get("machine").is_some_and(toml::Value::is_table) {
                        return Err(CoreError::new(
                            ErrorKind::Invalid,
                            "The archive's machine file is invalid.",
                        ));
                    }
                    if origami_machine::migrate::format(&text)
                        == Some(i64::from(origami_machine::FORMAT_WITH_QEMU_TABLE))
                    {
                        origami_machine::read_machine(&stage).map_err(CoreError::machine)?;
                    }
                    File::open(&stage)?.sync_all()?;
                    control.publish(|| publish_stage(&stage, &destination))?;
                    reserved.published(&destination);
                    inner.slot.raise(&[EventKind::Library]);
                    sync_published(&destination)?;
                    return Ok(Some(destination.to_string_lossy().into_owned()));
                }
                let mut file = origami_machine::read_machine(&stage).map_err(CoreError::machine)?;
                validate_archive(&file, &stage)?;
                let (index, mut model) = inner.model_of(&file)?;
                let engine = &inner.engines[index];
                let id = engine.info().id;
                if id != file.engine.id {
                    // Another engine may not read its NVRAM or its disk changes.
                    let from = &file.engine.id;
                    if !from.is_empty() {
                        return Err(CoreError::new(
                            ErrorKind::Unsupported,
                            format!("The archive's machine last ran on {from}, which cannot run it here."),
                        ));
                    }
                    if has_overlays(&stage)? {
                        return Err(CoreError::new(
                            ErrorKind::Unsupported,
                            "The archive holds disk changes, and does not say which engine reads \
                             them.",
                        ));
                    }
                    file.engine.switch(&id);
                    model.engine = file.engine.clone();
                    origami_machine::write_machine(&stage, &file).map_err(CoreError::machine)?;
                }
                rebind_overlays(&file, &stage, &destination, engine.as_ref(), control)?;
                let machines = inner.describe(index)?;
                let missing_external = file.drive.iter().any(|drive| {
                    let path = Path::new(&drive.image);
                    drive.image.is_empty() || path.is_absolute() && !path.is_file()
                });
                let offering = if missing_external {
                    machines.build(&file.machine).map_err(CoreError::machine)?
                } else {
                    let offering = origami_machine::validate(&machines, &stage, &file)
                        .map_err(CoreError::machine)?;
                    let check = engine.validate(&model, &MachineDir::new(&stage));
                    if let Some(problem) = check.errors().next() {
                        return Err(CoreError::new(ErrorKind::Invalid, problem.message.clone()));
                    }
                    offering
                };
                File::open(&stage)?.sync_all()?;
                let _identity_lock =
                    origami_machine::emu_id::lock(&destination).map_err(CoreError::machine)?;
                if let Some(identity) = &file.identity {
                    if let Some(id) = identity.emu_id {
                        origami_machine::emu_id::check_free(&stage, id)
                            .map_err(CoreError::machine)?;
                    }
                    origami_machine::mac::check_free(
                        &machines,
                        &stage,
                        Some(&offering),
                        &identity.mac,
                    )
                    .map_err(CoreError::machine)?;
                }
                control.publish(|| publish_stage(&stage, &destination))?;
                reserved.published(&destination);
                inner.slot.raise(&[EventKind::Library]);
                sync_published(&destination)?;
                Ok(Some(destination.to_string_lossy().into_owned()))
            }))
    }
}

fn private_folder(source: &Path) -> CoreResult<bool> {
    let meta = fs::symlink_metadata(source)?;
    // SAFETY: geteuid takes no arguments.
    let owner = unsafe { libc::geteuid() };
    Ok(meta.is_dir() && meta.uid() == owner && meta.permissions().mode() & 0o077 == 0)
}

fn reject_overlay_state(root: &Path) -> CoreResult<()> {
    for name in [
        "state/overlays",
        "state/iris-overlays",
        "drives/.origami-base-receipt.json",
    ] {
        match fs::symlink_metadata(root.join(name)) {
            Ok(_) => {
                return Err(CoreError::new(
                    ErrorKind::Unsupported,
                    "Archives with protected disk bases or overlays need migration before import.",
                ))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Whether any engine holds guest writes outside the images: in its own
/// folder, or in a file beside one or beside the link an external iris gets.
fn has_overlays(root: &Path) -> std::io::Result<bool> {
    let folders = ["state/overlays", "state/iris-overlays"];
    if folders.iter().any(|name| root.join(name).exists()) {
        return Ok(true);
    }
    // By suffix: such an archive may not say which image a drive has.
    for folder in ["drives", "state/disks"] {
        let files = match fs::read_dir(root.join(folder)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            files => files?,
        };
        for entry in files {
            let name = entry?.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".diff.chd") || name.ends_with(".overlay") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Iris refuses a raw disk's saved writes unless their record names the image's new place.
fn rebind_raw_writes(
    stage: &Path,
    drive: &origami_machine::Drive,
    base: &Path,
    destination: &Path,
    check: impl Fn() -> origami_machine::Result<()>,
) -> origami_machine::Result<()> {
    use origami_machine::protected_media::BaseIdentity;
    for writes in origami_machine::iris_disk_writes(stage, drive)? {
        let record = writes.with_extension("base").join("base.json");
        if writes.extension().is_none_or(|ext| ext != "overlay") || !record.is_file() {
            continue;
        }
        if fs::metadata(&record)?.len() > 4096 {
            return Err("The archive overlay metadata is invalid.".into());
        }
        let old: BaseIdentity = serde_json::from_slice(&fs::read(&record)?)?;
        let rebound = old.rebind_copy_checked(base, destination, &check)?;
        fs::write(&record, serde_json::to_vec(&rebound)?)?;
        File::open(record)?.sync_all()?;
    }
    Ok(())
}

fn rebind_overlays(
    file: &MachineFile,
    stage: &Path,
    destination: &Path,
    engine: &dyn origami_engine::Engine,
    control: &crate::facade::operation::Control,
) -> CoreResult<()> {
    use origami_machine::protected_media::BaseIdentity;
    let roots = [
        stage.join("state/iris-overlays"),
        stage.join("state/overlays"),
    ];
    let mut expected = [
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    ];
    let mut receipt_reissued = false;
    let has_receipt = stage.join("drives/.origami-base-receipt.json").exists();
    let check = || -> origami_machine::Result<()> {
        if control.is_cancelled() {
            Err("cancelled".into())
        } else {
            Ok(())
        }
    };
    let map_error = |error| {
        if control.is_cancelled() {
            CoreError::new(ErrorKind::Cancelled, "Import was cancelled.")
        } else {
            CoreError::machine(error)
        }
    };
    for drive in &file.drive {
        let image = Path::new(&drive.image);
        let external = image.is_absolute();
        let base = stage.join(image);
        if image.extension().and_then(|s| s.to_str()) != Some("chd") {
            if !drive.overlay {
                continue;
            }
            if !external {
                rebind_raw_writes(stage, drive, &base, &destination.join(image), check)
                    .map_err(map_error)?;
            }
        }
        let slot = format!("{}:{}", drive.bus, drive.target);
        let legacy = format!("{slot}:{}", drive.name);
        let candidates = [
            origami_machine::sha256_hex(slot.as_bytes()),
            origami_machine::sha256_hex(legacy.as_bytes()),
        ];
        let folders: Vec<_> = roots
            .iter()
            .enumerate()
            .flat_map(|(kind, root)| candidates.iter().map(move |key| (kind, root.join(key))))
            .filter(|(_, path)| path.exists())
            .collect();
        if folders.len() > 1 || (!drive.overlay && !folders.is_empty()) {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The archive has conflicting disk overlays.",
            ));
        }
        let identity = if let Some((kind, folder)) = folders.first() {
            expected[*kind].insert(folder.file_name().unwrap().to_os_string());
            if !fs::symlink_metadata(folder)?.is_dir() {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The archive overlay is invalid.",
                ));
            }
            let allowed: &[&str] = if *kind == 0 {
                &[
                    "base.json",
                    "diff.chd",
                    "diff.chd.lock",
                    "ready",
                    "ready.pending",
                ]
            } else {
                &["base.json", "disk.qcow2"]
            };
            for entry in fs::read_dir(folder)? {
                let entry = entry?;
                if !allowed.iter().any(|n| entry.file_name() == *n) || !entry.file_type()?.is_file()
                {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The archive overlay contains unexpected files.",
                    ));
                }
            }
            if *kind == 0 {
                for marker in ["ready", "ready.pending"] {
                    let path = folder.join(marker);
                    if path.exists()
                        && (fs::metadata(&path)?.len() != 2 || fs::read(&path)? != b"1\n")
                    {
                        return Err(CoreError::new(
                            ErrorKind::Invalid,
                            "The archive overlay receipt is invalid.",
                        ));
                    }
                }
                if folder.join("ready").exists() && !folder.join("diff.chd").is_file() {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The archive overlay is incomplete.",
                    ));
                }
            }
            let metadata = folder.join("base.json");
            if fs::metadata(&metadata)?.len() > 4096 {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The archive overlay metadata is invalid.",
                ));
            }
            let old: BaseIdentity = serde_json::from_slice(&fs::read(&metadata)?)
                .map_err(|error| CoreError::new(ErrorKind::Invalid, error.to_string()))?;
            if external {
                if old.path != image {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The external disk overlay has a different base.",
                    ));
                }
                continue;
            }
            let rebound = old
                .rebind_copy_checked(&base, &destination.join(image), check)
                .map_err(map_error)?;
            if *kind == 1 {
                engine
                    .rebind_imported_overlay(&folder.join("disk.qcow2"), &old.path, &base)
                    .map_err(CoreError::engine)?;
            }
            fs::write(
                &metadata,
                serde_json::to_vec(&rebound)
                    .map_err(|error| CoreError::new(ErrorKind::Invalid, error.to_string()))?,
            )?;
            File::open(metadata)?.sync_all()?;
            rebound
        } else {
            if external || !has_receipt {
                continue;
            }
            BaseIdentity::read_checked(&base, check).map_err(map_error)?
        };
        receipt_reissued |= identity
            .reissue_managed_receipt(stage, &base)
            .map_err(CoreError::machine)?;
    }
    for (kind, root) in roots.iter().enumerate() {
        if root.exists() {
            for entry in fs::read_dir(root)? {
                if !expected[kind].contains(&entry?.file_name()) {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The archive contains an unrecognised disk overlay.",
                    ));
                }
            }
        }
    }
    if stage.join("drives/.origami-base-receipt.json").exists() && !receipt_reissued {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The archive's disk receipt has no matching disk.",
        ));
    }
    Ok(())
}

fn validate_archive(file: &MachineFile, root: &Path) -> CoreResult<()> {
    for drive in &file.drive {
        let path = Path::new(&drive.image);
        if path.is_absolute() || drive.image.is_empty() {
            continue;
        }
        let mut components = path.components();
        let in_drives = components.next() == Some(Component::Normal("drives".as_ref()))
            && matches!(components.next(), Some(Component::Normal(_)))
            && components.all(|component| matches!(component, Component::Normal(_)));
        if !in_drives
            || drive
                .image
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(CoreError::new(
                ErrorKind::Unsupported,
                "All archive drives must be stored inside its drives folder.",
            ));
        }
        let ext = path.extension().and_then(|s| s.to_str());
        if !matches!(
            (drive.kind.as_str(), ext),
            ("disk", Some("raw" | "img" | "qcow2" | "chd"))
                | ("cdrom", Some("iso" | "raw" | "img"))
        ) {
            return Err(CoreError::new(
                ErrorKind::Unsupported,
                "Archive import supports raw, qcow2 or CHD disks and ISO CDs.",
            ));
        }
        if ext == Some("qcow2") {
            super::check_private_disk(&root.join(path), &[origami_engine::DiskFormat::Qcow2])?;
        }
        if !fs::symlink_metadata(root.join(path))?.is_file() {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "An archive drive image is invalid.",
            ));
        }
    }
    Ok(())
}
