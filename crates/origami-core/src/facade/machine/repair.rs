#[cfg(any(target_os = "linux", target_os = "android"))]
mod overlay;

use super::*;
use std::io::{Read, Write};
use std::path::PathBuf;

const OWNER: &[u8] = b"origami-disk-repair-v1\n";

fn private_dir(path: &Path) -> CoreResult<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

fn private_file(path: &Path) -> CoreResult<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

fn missing(path: &Path) -> CoreResult<bool> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(false),
        Ok(_) => Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk path is not a regular file.",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}

fn format_of(path: &Path) -> CoreResult<&'static str> {
    let mut bytes = [0u8; 8];
    let count = std::fs::File::open(path)?.read(&mut bytes)?;
    Ok(if count >= 4 && &bytes[..4] == b"QFI\xfb" {
        "qcow2"
    } else if count >= 8 && &bytes == b"MComprHD" {
        "chd"
    } else {
        "raw"
    })
}

fn copy_disk(
    source: &Path,
    folder: &Path,
    format: &str,
    control: &OpControl,
) -> CoreResult<PathBuf> {
    let total = super::super::disks::regular_size(source)?;
    let drives = folder.join("drives");
    private_dir(&drives)?;
    if total > super::super::disks::free_space(&drives) {
        return Err(CoreError::new(
            ErrorKind::Io,
            "There is not enough space for the disk copy.",
        ));
    }
    let path = drives.join(format!("disk.{format}"));
    let mut input = std::fs::File::open(source)?;
    let mut output = private_file(&path)?;
    let mut bytes = vec![0u8; 4 << 20];
    let mut done = 0u64;
    loop {
        if control.is_cancelled() {
            return Err(CoreError::new(
                ErrorKind::Cancelled,
                "The disk copy was cancelled.",
            ));
        }
        let count = input.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        if count as u64 > total.saturating_sub(done) {
            return Err(CoreError::new(
                ErrorKind::Io,
                "The source disk changed during copying.",
            ));
        }
        output.write_all(&bytes[..count])?;
        done = done
            .checked_add(count as u64)
            .ok_or_else(|| CoreError::new(ErrorKind::Invalid, "The disk is too large."))?;
        control.progress(format!(
            "{} of {}",
            super::super::disks::size_label(done),
            super::super::disks::size_label(total)
        ));
        control.fraction(done as f32 / total.max(1) as f32);
    }
    output.sync_all()?;
    if control.is_cancelled() {
        return Err(CoreError::new(
            ErrorKind::Cancelled,
            "The disk copy was cancelled.",
        ));
    }
    if done != total {
        return Err(CoreError::new(
            ErrorKind::Io,
            "The source disk changed during copying.",
        ));
    }
    Ok(path)
}

fn publish_config(
    dir: &Path,
    file: &origami_machine::MachineFile,
    temporary: &Path,
    published: &mut bool,
) -> CoreResult<()> {
    let bytes = toml::to_string_pretty(file)
        .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
    let mut output = private_file(temporary)?;
    output.write_all(bytes.as_bytes())?;
    output.sync_all()?;
    std::fs::rename(temporary, dir.join("machine.toml"))?;
    *published = true;
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

fn candidate_dir(dir: &Path, bus: u32, target: u32, slot: char) -> PathBuf {
    dir.join("drives")
        .join(format!(".origami-disk-repair-{bus}-{target}-{slot}"))
}

fn discard_unreferenced(folder: &Path, dir: &Path) -> CoreResult<()> {
    match std::fs::symlink_metadata(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair folder is invalid.",
            ))
        }
        Err(e) => return Err(e.into()),
    }
    let marker = folder.join("owner");
    if !std::fs::symlink_metadata(&marker)
        .is_ok_and(|m| m.is_file() && m.len() == OWNER.len() as u64)
    {
        let entries: Vec<_> = std::fs::read_dir(folder)?.collect::<std::io::Result<_>>()?;
        if entries.is_empty() {
            std::fs::remove_dir(folder)?;
            return Ok(());
        }
        if entries.len() == 1
            && entries[0].file_name() == "owner"
            && std::fs::symlink_metadata(&marker)
                .is_ok_and(|m| m.is_file() && m.len() <= OWNER.len() as u64)
        {
            let bytes = std::fs::read(&marker)?;
            if OWNER.starts_with(&bytes) {
                let mut options = std::fs::OpenOptions::new();
                options.write(true).truncate(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.custom_flags(libc::O_NOFOLLOW);
                }
                let mut file = options.open(&marker)?;
                file.write_all(OWNER)?;
                file.sync_all()?;
            }
        }
    }
    if !std::fs::symlink_metadata(&marker)
        .is_ok_and(|m| m.is_file() && m.len() == OWNER.len() as u64)
        || std::fs::read(&marker).ok().as_deref() != Some(OWNER)
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair folder is not recognised.",
        ));
    }
    let canonical = dunce::canonicalize(folder)?;
    let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
    if file.drive.iter().any(|d| {
        let path = origami_machine::resolve(dir, &d.image);
        path.starts_with(folder)
            || dunce::canonicalize(&path).is_ok_and(|p| p.starts_with(&canonical))
    }) {
        return Err(CoreError::new(
            ErrorKind::Busy,
            "A drive still uses the disk repair.",
        ));
    }
    let entries: Vec<_> = std::fs::read_dir(folder)?.collect::<std::io::Result<_>>()?;
    if entries.iter().any(|e| {
        e.file_name() != "owner" && e.file_name() != "drives" && e.file_name() != "new-config"
    }) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair folder contains unexpected files.",
        ));
    }
    let drives = folder.join("drives");
    match std::fs::symlink_metadata(&drives) {
        Ok(m) if m.is_dir() => {
            let entries: Vec<_> = std::fs::read_dir(&drives)?.collect::<std::io::Result<_>>()?;
            if entries.len() > 1
                || entries.iter().any(|e| {
                    !e.file_type().is_ok_and(|t| t.is_file())
                        || !["disk.raw", "disk.chd", "disk.qcow2"]
                            .iter()
                            .any(|name| e.file_name() == *name)
                })
            {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The disk repair folder contains unexpected files.",
                ));
            }
            if let Some(image) = entries.first() {
                std::fs::remove_file(image.path())?;
            }
            std::fs::remove_dir(&drives)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair folder is invalid.",
            ))
        }
        Err(e) => return Err(e.into()),
    }
    let config = folder.join("new-config");
    match std::fs::symlink_metadata(&config) {
        Ok(meta) if meta.is_file() && meta.len() <= 262144 => std::fs::remove_file(config)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair folder contains an invalid file.",
            ))
        }
        Err(error) => return Err(error.into()),
    }
    std::fs::remove_file(marker)?;
    std::fs::remove_dir(folder)?;
    Ok(())
}

impl Machine {
    pub fn missing_disk_for_repair(&self) -> CoreResult<Option<String>> {
        let dir = self.inner.dir.path();
        let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
        for drive in file.drive.iter().filter(|d| d.kind == "disk") {
            if missing(&origami_machine::resolve(dir, &drive.image))? {
                return Ok(Some(drive.name.clone()));
            }
        }
        Ok(None)
    }

    pub fn repair_missing_disk(&self, source: &Path, drive: &str) -> CoreResult<Operation> {
        self.inner.claim_edit()?;
        let machine = self.inner.clone();
        let source = source.to_path_buf();
        let drive = drive.to_owned();
        Ok(self.spawn("Repair disk", true, move |control| {
            let _editing = Editing(&machine.run);
            let result = (|| -> CoreResult<()> {
                let dir = machine.dir.path();
                let _lock = origami_machine::control::lock_for_edit(dir, "repairing a disk")
                    .map_err(CoreError::machine)?;
                #[cfg(any(target_os = "linux", target_os = "android"))]
                overlay::reconcile(dir)?;
                let mut file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
                let original = file.clone();
                let matches: Vec<_> = file
                    .drive
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| d.name == drive && d.kind == "disk")
                    .map(|(i, _)| i)
                    .collect();
                if matches.len() != 1 {
                    return Err(CoreError::new(ErrorKind::Invalid, "Choose a missing disk."));
                }
                let index = matches[0];
                let found = &file.drive[index];
                if !missing(&origami_machine::resolve(dir, &found.image))? {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The disk is already available.",
                    ));
                }
                if found.overlay {
                    let writes = origami_machine::iris_disk_writes(dir, found.target)
                        .map_err(CoreError::machine)?;
                    if let Some(writes) = writes
                        .iter()
                        .find(|path| path.extension().is_some_and(|ext| ext == "overlay"))
                    {
                        return Err(CoreError::new(
                            ErrorKind::Invalid,
                            format!(
                                "{} holds changes that only fit the missing disk. Put the \
                                 original image back at {} to keep them.",
                                writes.display(),
                                origami_machine::resolve(dir, &found.image).display()
                            ),
                        ));
                    }
                }
                let format = format_of(&source)?;
                let root = dir.join("drives");
                if !std::fs::symlink_metadata(&root)?.is_dir() {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The drives directory is invalid.",
                    ));
                }
                let a = candidate_dir(dir, found.bus, found.target, 'a');
                let b = candidate_dir(dir, found.bus, found.target, 'b');
                let folder = if origami_machine::resolve(dir, &found.image).starts_with(&a) {
                    b
                } else {
                    a
                };
                discard_unreferenced(&folder, dir)?;
                private_dir(&folder)?;
                let mut marker = private_file(&folder.join("owner"))?;
                marker.write_all(OWNER)?;
                marker.sync_all()?;
                let mut published = false;
                let result = (|| -> CoreResult<()> {
                    let named = copy_disk(&source, &folder, format, control)?;
                    let info = machine.engine.info();
                    let formats = info
                        .capabilities
                        .disk_formats
                        .iter()
                        .find(|f| f.kind == origami_engine::DriveKind::Disk)
                        .map_or(&[][..], |f| f.formats.as_slice());
                    super::super::core::check_private_disk(&named, formats)?;
                    #[cfg(unix)]
                    {
                        std::fs::File::open(folder.join("drives"))?.sync_all()?;
                        std::fs::File::open(&folder)?.sync_all()?;
                        std::fs::File::open(&root)?.sync_all()?;
                    }
                    let relative = named.strip_prefix(dir).map_err(|_| {
                        CoreError::new(ErrorKind::Invalid, "The disk copy is outside the machine.")
                    })?;
                    file.drive[index].image = relative
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    let mut check_file = file.clone();
                    let mut present = Vec::with_capacity(check_file.drive.len());
                    for disk in &check_file.drive {
                        present.push(!missing(&origami_machine::resolve(dir, &disk.image))?);
                    }
                    let remaining_missing = present.iter().any(|is_present| !is_present);
                    let mut position = 0;
                    check_file.drive.retain(|_| {
                        let keep = present[position];
                        position += 1;
                        keep
                    });
                    crate::inspect::check(machine.engine.as_ref(), dir, &check_file)
                        .map_err(CoreError::machine)?;
                    let mut overlay_done = false;
                    if original.drive[index].overlay {
                        #[cfg(any(target_os = "linux", target_os = "android"))]
                        {
                            published = true;
                            let outcome = overlay::repair_overlay(
                                &machine, &original, &file, index, &named, control,
                            );
                            if outcome.is_err()
                                && std::fs::symlink_metadata(dir.join("state/.origami-disk-repair"))
                                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                            {
                                published = false;
                            }
                            overlay_done = outcome?;
                            if !overlay_done {
                                published = false;
                            }
                        }
                        #[cfg(not(any(target_os = "linux", target_os = "android")))]
                        return Err(CoreError::new(
                            ErrorKind::Unsupported,
                            "Repairing saved disk changes is unavailable on this platform.",
                        ));
                    }
                    if !overlay_done {
                        control.publish(|| {
                            publish_config(dir, &file, &folder.join("new-config"), &mut published)
                        })?;
                    }
                    if remaining_missing {
                        machine.shared.slot.raise(&[EventKind::Library]);
                    } else {
                        machine.reload()?;
                    }
                    Ok(())
                })();
                if result.is_err() && !published {
                    let _ = discard_unreferenced(&folder, dir);
                }
                result
            })();
            machine.finish_operation();
            result.map(|()| None)
        }))
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn reconcile(dir: &Path) -> CoreResult<()> {
    overlay::reconcile(dir)
}
