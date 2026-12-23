//! Private qcow2 overlays over CHD, qcow2, and raw disk bases.

use origami_machine::protected_media::BaseIdentity;
use origami_machine::Result;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

trait Tool {
    fn create(&self, base: &Path, base_format: &str, overlay: &Path) -> Result<()>;
    fn backing(&self, overlay: &Path, base_format: &str) -> Result<PathBuf>;
    fn valid(&self, overlay: &Path, base: &Path, base_format: &str) -> Result<bool> {
        Ok(self.backing(overlay, base_format)? == base)
    }
}

struct QemuImg<'a> {
    binary: &'a Path,
    adopt_backingless: bool,
    /// Asked while qemu-img runs; true kills it.
    cancelled: &'a dyn Fn() -> bool,
}

impl Tool for QemuImg<'_> {
    fn create(&self, base: &Path, base_format: &str, overlay: &Path) -> Result<()> {
        let mut command = crate::runtime::packaged_command(self.binary);
        command
            .args(["create", "-f", "qcow2", "-F", base_format, "-b"])
            .arg(base)
            .arg(overlay);
        let output = crate::ready::output_until(command, self.cancelled)?;
        if !output.status.success() {
            return Err(format!(
                "qemu-img create failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(())
    }

    fn backing(&self, overlay: &Path, base_format: &str) -> Result<PathBuf> {
        Self::overlay_parent(&self.chain(overlay)?, base_format)
    }

    fn valid(&self, overlay: &Path, base: &Path, base_format: &str) -> Result<bool> {
        let chain = self.chain(overlay)?;
        if let [image] = chain.as_slice() {
            if base_format == "chd"
                && self.adopt_backingless
                && image["format"] == "qcow2"
                && image.get("backing-filename").is_none()
            {
                let size = disk_detect::image::ChdDev::open(base)?.size;
                if size == 0 || image["virtual-size"].as_u64() != Some(size) {
                    return Ok(false);
                }
                return self.attach_parent(overlay, base);
            }
        }
        Ok(Self::overlay_parent(&chain, base_format)? == base)
    }
}

impl QemuImg<'_> {
    fn chain(&self, overlay: &Path) -> Result<Vec<serde_json::Value>> {
        let mut command = crate::runtime::packaged_command(self.binary);
        command
            .args(["info", "--backing-chain", "--output=json"])
            .arg(overlay);
        let output = crate::ready::output_until(command, self.cancelled)?;
        if !output.status.success() {
            return Err(format!(
                "qemu-img info failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    }

    fn attach_parent(&self, overlay: &Path, base: &Path) -> Result<bool> {
        let folder = overlay.parent().ok_or("overlay has no directory")?;
        let staged = tempfile::NamedTempFile::new_in(folder)?;
        std::fs::copy(overlay, staged.path())?;
        let mut command = crate::runtime::packaged_command(self.binary);
        command
            .args(["rebase", "-u", "-f", "qcow2", "-F", "chd", "-b"])
            .arg(base)
            .arg(staged.path());
        let output = crate::ready::output_until(command, self.cancelled)?;
        if !output.status.success() {
            return Err(format!(
                "qemu-img could not attach the verified CHD base: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        if self.backing(staged.path(), "chd")? != base {
            return Ok(false);
        }
        staged.as_file().sync_all()?;
        staged.persist(overlay)?;
        std::fs::File::open(folder)?.sync_all()?;
        Ok(true)
    }

    fn overlay_parent(chain: &[serde_json::Value], expected_format: &str) -> Result<PathBuf> {
        // qcow2 bases may themselves have backing files, so chain.len() can exceed 2.
        if chain.len() < 2
            || chain[0]["format"] != "qcow2"
            || chain[0]["backing-filename-format"] != expected_format
            || chain[1]["format"] != expected_format
            || !chain[0]["virtual-size"]
                .as_u64()
                .is_some_and(|n| n > 0 && Some(n) == chain[1]["virtual-size"].as_u64())
        {
            return Err(
                format!("overlay backing chain is not a qcow2 over {expected_format}").into(),
            );
        }
        let path = chain[0]["full-backing-filename"]
            .as_str()
            .ok_or("overlay has no backing filename")?;
        Ok(dunce::canonicalize(path)?)
    }
}

fn base_virtual_size(tool: &Path, base: &Path, format: &str) -> Result<u64> {
    if format == "chd" {
        return Ok(disk_detect::image::ChdDev::open(base)?.size);
    }
    let output = origami_machine::supervisor::output(
        crate::runtime::packaged_command(tool)
            .args(["info", "--output=json"])
            .arg(base),
    )?;
    if !output.status.success() {
        return Err(format!(
            "qemu-img info failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let info: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    info["virtual-size"]
        .as_u64()
        .ok_or_else(|| "base image has no virtual size".into())
}

pub(crate) fn rebind_imported(
    tool: &Path,
    overlay: &Path,
    old_base: &Path,
    base: &Path,
) -> Result<()> {
    let folder = overlay.parent().ok_or("overlay has no directory")?;
    let machine = folder
        .ancestors()
        .nth(3)
        .ok_or("invalid overlay directory")?;
    let inside = base.strip_prefix(machine)?;
    let mut components = inside.components();
    if components.next() != Some(std::path::Component::Normal("drives".as_ref()))
        || !components.all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return Err("copied base is outside the machine drives directory".into());
    }
    let relative = Path::new("../../..").join(inside);
    let old_inside = old_base.strip_prefix(machine).ok().or_else(|| {
        old_base
            .ancestors()
            .find(|ancestor| ancestor.join(inside) == old_base)
            .map(|_| inside)
    });
    let old_relative = old_inside.and_then(|path| {
        let mut parts = path.components();
        (parts.next() == Some(std::path::Component::Normal("drives".as_ref()))
            && parts.all(|part| matches!(part, std::path::Component::Normal(_))))
        .then(|| Path::new("../../..").join(path))
    });
    let output = origami_machine::supervisor::output(
        crate::runtime::packaged_command(tool)
            .args(["info", "--output=json"])
            .arg(overlay),
    )?;
    if !output.status.success() {
        return Err(format!(
            "qemu-img info failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let info: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let format = origami_machine::disk_format(base);
    let size = base_virtual_size(tool, base, format)?;
    let backing = info
        .get("backing-filename")
        .and_then(|value| value.as_str());
    if info["format"] != "qcow2"
        || info["virtual-size"].as_u64() != Some(size)
        || !backing.is_some_and(|path| {
            info["backing-filename-format"] == format
                && (Path::new(path) == old_base || old_relative.as_deref() == Some(Path::new(path)))
        })
    {
        return Err(format!("overlay does not match its recorded {format} base").into());
    }
    let output = origami_machine::supervisor::output(
        crate::runtime::packaged_command(tool)
            .args(["rebase", "-u", "-f", "qcow2", "-F", format, "-b"])
            .arg(&relative)
            .arg(overlay),
    )?;
    if !output.status.success() {
        return Err(format!(
            "qemu-img rebase failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let qemu = QemuImg {
        binary: tool,
        adopt_backingless: false,
        cancelled: &|| false,
    };
    if qemu.backing(overlay, format)? != dunce::canonicalize(base)? {
        return Err(format!("rebased overlay does not use the copied {format} base").into());
    }
    std::fs::File::open(overlay)?.sync_all()?;
    Ok(())
}

fn validate(tool: &impl Tool, folder: &Path, base: &Path, base_format: &str) -> Result<PathBuf> {
    let meta = std::fs::symlink_metadata(folder)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("overlay folder must be private and owned by this user".into());
    }
    for path in [folder.join("base.json"), folder.join("disk.qcow2")] {
        if !std::fs::symlink_metadata(path)?.is_file() {
            return Err("overlay metadata and image must be regular files".into());
        }
    }
    let mut identity: BaseIdentity =
        serde_json::from_slice(&std::fs::read(folder.join("base.json"))?)?;
    let restat = !identity.matches(base)?;
    if restat {
        // A remount or chmod changes what stat says and not the contents.
        if identity.path != dunce::canonicalize(base)? {
            return Err("overlay base has changed or moved".into());
        }
        eprintln!(
            "origami: {} may have changed; reading all of it to check, which is slow",
            base.display()
        );
        identity = identity.reread()?;
    }
    let image = folder.join("disk.qcow2");
    if !tool.valid(&image, &identity.path, base_format)? {
        return Err("overlay backing path does not match its base".into());
    }
    if restat {
        let mut receipt = tempfile::NamedTempFile::new_in(folder)?;
        receipt.write_all(&serde_json::to_vec(&identity)?)?;
        receipt.as_file().sync_all()?;
        receipt
            .persist(folder.join("base.json"))
            .map_err(|e| e.error)?;
    }
    Ok(image)
}

fn present(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Whether QEMU's own diff, which holds guest writes, is beside a CHD base.
fn has_diff(base: &Path) -> Result<bool> {
    let mut diff = base.as_os_str().to_os_string();
    diff.push(".diff.chd");
    present(Path::new(&diff))
}

fn reject_legacy_diff(base: &Path) -> Result<()> {
    if has_diff(base)? {
        return Err("existing CHD diff must be migrated before starting".into());
    }
    Ok(())
}

/// An overlay of `base` under another key holds writes this run would not see.
fn reject_other_overlays(root: &Path, folder: &Path, stage: &Path, base: &Path) -> Result<()> {
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path();
        if path == folder || path == stage {
            continue;
        }
        if !std::fs::symlink_metadata(&path)?.is_dir()
            || !std::fs::symlink_metadata(path.join("base.json"))?.is_file()
        {
            return Err("invalid older overlay metadata".into());
        }
        let identity: BaseIdentity =
            serde_json::from_slice(&std::fs::read(path.join("base.json"))?)?;
        if identity.matches(base)? {
            return Err("an older overlay exists for this base; migration is required".into());
        }
    }
    Ok(())
}

fn ensure(
    tool: &impl Tool,
    machine: &Path,
    key: &str,
    base: &Path,
    base_format: &str,
) -> Result<PathBuf> {
    let root = machine.join("state/overlays");
    match std::fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let meta = std::fs::symlink_metadata(&root)?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("overlay root must be private and owned by this user".into());
    }
    let name = origami_machine::sha256_hex(key.as_bytes());
    let folder = root.join(&name);
    if base_format == "chd" {
        reject_legacy_diff(base)?;
    }
    let stage = root.join(format!(".{name}.pending"));
    reject_other_overlays(&root, &folder, &stage, base)?;
    match std::fs::symlink_metadata(&folder) {
        Ok(_) => return validate(tool, &folder, base, base_format),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let recover = match std::fs::symlink_metadata(&stage) {
        Ok(staged)
            if staged.is_dir() && staged.uid() == meta.uid() && staged.mode() & 0o077 == 0 =>
        {
            match std::fs::remove_dir(&stage) {
                Ok(()) => false,
                Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => true,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if recover {
        validate(tool, &stage, base, base_format).map_err(|error| {
            format!("unfinished overlay staging at {}: {error}", stage.display())
        })?;
        std::fs::rename(&stage, &folder)?;
        std::fs::File::open(&root)?.sync_all()?;
        return Ok(folder.join("disk.qcow2"));
    }
    let identity = match BaseIdentity::read_managed(machine, base)? {
        Some(identity) => identity,
        None => BaseIdentity::read(base)?,
    };
    std::fs::DirBuilder::new().mode(0o700).create(&stage)?;
    // A failed or cancelled create must not leave staging that every later start refuses.
    let built = (|| {
        let image = stage.join("disk.qcow2");
        tool.create(&identity.path, base_format, &image)?;
        if !identity.matches(base)? || !tool.valid(&image, &identity.path, base_format)? {
            return Err("overlay base changed during creation".into());
        }
        std::fs::File::open(&image)?.sync_all()?;
        let mut metadata = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stage.join("base.json"))?;
        metadata.write_all(&serde_json::to_vec(&identity)?)?;
        metadata.sync_all()?;
        std::fs::File::open(&stage)?.sync_all()?;
        Ok::<(), origami_machine::Error>(())
    })();
    if let Err(error) = built {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(error);
    }
    std::fs::rename(&stage, &folder)?;
    std::fs::File::open(&root)?.sync_all()?;
    Ok(folder.join("disk.qcow2"))
}

fn overlay_key(machine: &Path, bus: u32, target: u32, name: &str) -> Result<String> {
    let slot = format!("{bus}:{target}");
    let old = format!("{slot}:{name}");
    let root = machine.join("state/overlays");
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

/// `cancelled` ends the qemu-img calls: the one running is killed.
/// Outside `private` runs, a CHD disk that already has a diff beside it keeps it.
pub(crate) fn prepare(
    tool: &Path,
    machine: &Path,
    file: &origami_machine::MachineFile,
    private: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<origami_machine::MachineFile> {
    let bases: Vec<_> = file
        .drive
        .iter()
        .map(|drive| origami_machine::resolve(machine, &drive.image))
        .filter(|path| origami_machine::is_chd(path))
        .collect();
    if private {
        origami_machine::protected_media::check_unique(&bases)?;
    }
    let mut staged = file.clone();
    for drive in &mut staged.drive {
        let base = origami_machine::resolve(machine, &drive.image);
        let format = origami_machine::disk_format(&base);
        if private && format == "chd" && !drive.read_only && !drive.overlay {
            return Err("private CHD disks require a writable overlay".into());
        }
        if !drive.overlay || drive.read_only {
            #[cfg(target_os = "android")]
            if drive.read_only && format == "chd" {
                reject_legacy_diff(&base)?;
            }
            continue;
        }
        if drive.kind != "disk" {
            return Err(format!("overlay applies to disk images, not {}", drive.kind).into());
        }
        let key = if format == "chd" {
            overlay_key(machine, drive.bus, drive.target, &drive.name)?
        } else {
            format!("{}:{}", drive.bus, drive.target)
        };
        let own = machine
            .join("state/overlays")
            .join(origami_machine::sha256_hex(key.as_bytes()));
        // Those writes are the user's: leave them to QEMU's `overlay=on`.
        if format == "chd" && !private && !present(&own)? && has_diff(&base)? {
            continue;
        }
        let direct = QemuImg {
            binary: tool,
            adopt_backingless: cfg!(target_os = "android") && format == "chd",
            cancelled,
        };
        let overlay = ensure(&direct, machine, &key, &base, format)?;
        drive.image = overlay.to_string_lossy().into_owned();
        drive.overlay = false;
    }
    Ok(staged)
}

/// Create disposable qcow2 overlays inside `ephemeral_dir` for all writable disks,
/// on top of the machine's own overlay where it has one.
pub(crate) fn prepare_ephemeral(
    tool: &Path,
    ephemeral_dir: &Path,
    base_dir: &Path,
    file: &origami_machine::MachineFile,
    cancelled: &dyn Fn() -> bool,
) -> Result<origami_machine::MachineFile> {
    let direct = QemuImg {
        binary: tool,
        adopt_backingless: false,
        cancelled,
    };
    prepare_ephemeral_with(&direct, ephemeral_dir, base_dir, file)
}

fn prepare_ephemeral_with(
    tool: &impl Tool,
    ephemeral_dir: &Path,
    base_dir: &Path,
    file: &origami_machine::MachineFile,
) -> Result<origami_machine::MachineFile> {
    let root = ephemeral_dir.join("state/overlays");
    std::fs::create_dir_all(ephemeral_dir.join("state"))?;
    match std::fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let writable = |drive: &origami_machine::Drive| drive.kind == "disk" && !drive.read_only;
    // A running machine is writing these disks, so nothing can be read from them.
    if file.drive.iter().any(writable) && origami_machine::control::is_locked(base_dir)? {
        return Err(origami_machine::error::Kinded::new(
            origami_machine::error::Kind::Busy,
            "the machine is running or being changed, and a disposable run starts \
             from its disks; stop it first",
        )
        .into());
    }
    let mut staged = file.clone();
    for drive in &mut staged.drive {
        if !writable(drive) {
            continue;
        }
        let base = dunce::canonicalize(origami_machine::resolve(base_dir, &drive.image))?;
        let format = origami_machine::disk_format(&base);
        let key = format!("{}:{}", drive.bus, drive.target);
        let folder = root.join(origami_machine::sha256_hex(key.as_bytes()));
        std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
        let image = folder.join("disk.qcow2");
        let saved = if drive.overlay {
            saved_overlay(tool, base_dir, drive, &base, format)?
        } else {
            None
        };
        match saved {
            Some(saved) => tool.create(&dunce::canonicalize(saved)?, "qcow2", &image)?,
            None => tool.create(&base, format, &image)?,
        }
        drive.image = image.to_string_lossy().into_owned();
        drive.overlay = false;
    }
    Ok(staged)
}

/// The overlay holding the machine's writes to `drive`, checked as a start checks it.
fn saved_overlay(
    tool: &impl Tool,
    machine: &Path,
    drive: &origami_machine::Drive,
    base: &Path,
    base_format: &str,
) -> Result<Option<PathBuf>> {
    let root = machine.join("state/overlays");
    if !present(&root)? {
        return Ok(None);
    }
    let key = if base_format == "chd" {
        overlay_key(machine, drive.bus, drive.target, &drive.name)?
    } else {
        format!("{}:{}", drive.bus, drive.target)
    };
    let name = origami_machine::sha256_hex(key.as_bytes());
    let folder = root.join(&name);
    let stage = root.join(format!(".{name}.pending"));
    reject_other_overlays(&root, &folder, &stage, base)?;
    if !present(&folder)? {
        return Ok(None);
    }
    if base_format == "chd" {
        reject_legacy_diff(base)?;
    }
    validate(tool, &folder, base, base_format).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeTool(std::sync::Mutex<Vec<(PathBuf, String)>>);
    impl Tool for FakeTool {
        fn create(&self, base: &Path, base_format: &str, overlay: &Path) -> Result<()> {
            self.0
                .lock()
                .unwrap()
                .push((base.to_path_buf(), base_format.to_owned()));
            std::fs::write(overlay, b"overlay")?;
            Ok(())
        }
        fn backing(&self, _overlay: &Path, _base_format: &str) -> Result<PathBuf> {
            Ok(self.0.lock().unwrap().last().unwrap().0.clone())
        }
    }

    #[test]
    #[ignore = "requires a QEMU image tool"]
    fn copied_overlay_rebinds_to_private_base_without_losing_writes() {
        let tool = std::env::var_os("ORIGAMI_TEST_QEMU_IMG").unwrap();
        let tool = Path::new(&tool);
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old.chd");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd");
        std::fs::copy(&fixture, &old).unwrap();
        let stage = root.path().join("stage");
        let base = stage.join("drives/disk.chd");
        let overlay = stage.join("state/overlays/slot/disk.qcow2");
        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        std::fs::create_dir_all(overlay.parent().unwrap()).unwrap();
        std::fs::copy(&old, &base).unwrap();
        let command = |args: &[&std::ffi::OsStr]| {
            let output = std::process::Command::new(tool)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        command(&[
            "create".as_ref(),
            "-f".as_ref(),
            "qcow2".as_ref(),
            "-F".as_ref(),
            "chd".as_ref(),
            "-b".as_ref(),
            old.as_os_str(),
            overlay.as_os_str(),
        ]);
        let raw = root.path().join("data.raw");
        let mut data = vec![0u8; 8 * 1024 * 1024];
        data[..10].copy_from_slice(b"guest-data");
        std::fs::write(&raw, data).unwrap();
        command(&[
            "convert".as_ref(),
            "-n".as_ref(),
            "-S".as_ref(),
            "0".as_ref(),
            "-f".as_ref(),
            "raw".as_ref(),
            "-O".as_ref(),
            "qcow2".as_ref(),
            raw.as_os_str(),
            overlay.as_os_str(),
        ]);
        let backingless = stage.join("state/overlays/slot/backingless.qcow2");
        command(&[
            "create".as_ref(),
            "-f".as_ref(),
            "qcow2".as_ref(),
            backingless.as_os_str(),
            "8M".as_ref(),
        ]);
        assert!(rebind_imported(tool, &backingless, &old, &base).is_err());
        rebind_imported(tool, &overlay, &old, &base).unwrap();
        let published = root.path().join("published");
        std::fs::rename(&stage, &published).unwrap();
        let moved = published.join("state/overlays/slot/disk.qcow2");
        command(&[
            "compare".as_ref(),
            "-f".as_ref(),
            "qcow2".as_ref(),
            "-F".as_ref(),
            "raw".as_ref(),
            moved.as_os_str(),
            raw.as_os_str(),
        ]);
        assert_eq!(
            std::fs::read(published.join("drives/disk.chd")).unwrap(),
            std::fs::read(fixture).unwrap()
        );
    }

    #[test]
    #[ignore = "requires a QEMU image tool"]
    fn imported_overlay_rebinds_to_nested_private_base() {
        let tool = std::env::var_os("ORIGAMI_TEST_QEMU_IMG").unwrap();
        let tool = Path::new(&tool);
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old.chd");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd");
        std::fs::copy(fixture, &old).unwrap();
        let stage = root.path().join("stage");
        let base = stage.join("drives/.origami-disk-repair-0-1/drives/disk.chd");
        let overlay = stage.join("state/overlays/slot/disk.qcow2");
        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        std::fs::create_dir_all(overlay.parent().unwrap()).unwrap();
        std::fs::copy(&old, &base).unwrap();
        QemuImg {
            binary: tool,
            adopt_backingless: false,
            cancelled: &|| false,
        }
        .create(&old, "chd", &overlay)
        .unwrap();
        rebind_imported(tool, &overlay, &old, &base).unwrap();
        let published = root.path().join("published");
        std::fs::rename(&stage, &published).unwrap();
        let qemu = QemuImg {
            binary: tool,
            adopt_backingless: false,
            cancelled: &|| false,
        };
        assert_eq!(
            qemu.backing(&published.join("state/overlays/slot/disk.qcow2"), "chd")
                .unwrap(),
            published
                .join("drives/.origami-disk-repair-0-1/drives/disk.chd")
                .canonicalize()
                .unwrap()
        );
    }

    #[test]
    #[ignore = "requires a QEMU image tool"]
    fn imported_overlay_rebinds_an_old_relative_backing() {
        let tool = std::env::var_os("ORIGAMI_TEST_QEMU_IMG").unwrap();
        let tool = Path::new(&tool);
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("stage");
        let old = stage.join("drives/old.chd");
        let base = stage.join("drives/.origami-disk-repair-0-1-a/drives/disk.chd");
        let overlay = stage.join("state/overlays/slot/disk.qcow2");
        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        std::fs::create_dir_all(overlay.parent().unwrap()).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd");
        std::fs::copy(&fixture, &old).unwrap();
        std::fs::copy(&fixture, &base).unwrap();
        let qemu = QemuImg {
            binary: tool,
            adopt_backingless: false,
            cancelled: &|| false,
        };
        qemu.create(&old, "chd", &overlay).unwrap();
        let output = std::process::Command::new(tool)
            .args([
                "rebase",
                "-u",
                "-f",
                "qcow2",
                "-F",
                "chd",
                "-b",
                "../../../drives/old.chd",
            ])
            .arg(&overlay)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(rebind_imported(tool, &overlay, &stage.join("drives/wrong.chd"), &base).is_err());
        rebind_imported(tool, &overlay, &old, &base).unwrap();
        assert_eq!(
            qemu.backing(&overlay, "chd").unwrap(),
            dunce::canonicalize(&base).unwrap()
        );
    }

    #[test]
    fn overlay_is_reused_and_changed_base_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let tool = FakeTool(Default::default());
        let path = ensure(&tool, dir.path(), "disk1", &base, "chd").unwrap();
        assert_eq!(
            ensure(&tool, dir.path(), "disk1", &base, "chd").unwrap(),
            path
        );
        assert_eq!(tool.0.lock().unwrap().len(), 1);
        std::fs::write(&base, b"changed").unwrap();
        assert!(ensure(&tool, dir.path(), "disk1", &base, "chd").is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"overlay");
    }

    #[test]
    fn a_base_whose_stat_alone_changed_is_accepted_and_recorded() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.raw");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let tool = FakeTool(Default::default());
        let image = ensure(&tool, dir.path(), "0:1", &base, "raw").unwrap();
        let receipt = image.with_file_name("base.json");
        let before = std::fs::read(&receipt).unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(
            ensure(&tool, dir.path(), "0:1", &base, "raw").unwrap(),
            image
        );
        assert_ne!(std::fs::read(receipt).unwrap(), before);
    }

    #[test]
    fn existing_overlay_does_not_hide_legacy_diff() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let tool = FakeTool(Default::default());
        let image = ensure(&tool, dir.path(), "disk1", &base, "chd").unwrap();
        let legacy = dir.path().join("base.chd.diff.chd");
        std::fs::write(&legacy, b"old writes").unwrap();
        assert!(ensure(&tool, dir.path(), "disk1", &base, "chd").is_err());
        assert_eq!(std::fs::read(image).unwrap(), b"overlay");
        assert_eq!(std::fs::read(legacy).unwrap(), b"old writes");
    }

    #[test]
    fn an_ordinary_run_keeps_a_diff_and_otherwise_overlays_the_chd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("base.chd"), b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let catalog = crate::test_machines();
        let offering = origami_machine::preset(&catalog, "origin200-1").unwrap();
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
        let run = || {
            prepare(Path::new("/no/qemu-img"), dir.path(), &file, false, &|| {
                false
            })
        };
        let diff = dir.path().join("base.chd.diff.chd");
        std::fs::write(&diff, b"old writes").unwrap();
        let kept = run().unwrap();
        assert_eq!(kept.drive[0].image, "base.chd");
        assert!(kept.drive[0].overlay);
        std::fs::remove_file(&diff).unwrap();
        // Without a diff it makes its own overlay, so it asks for qemu-img.
        assert!(run().is_err());
        assert!(dir.path().join("state/overlays").is_dir());
    }

    #[test]
    fn a_disposable_run_stacks_on_the_saved_overlay_of_a_stopped_machine() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("base.raw"), b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let base = dunce::canonicalize(dir.path().join("base.raw")).unwrap();
        let tool = FakeTool(Default::default());
        let saved = ensure(&tool, dir.path(), "0:1", &base, "raw").unwrap();
        let catalog = crate::test_machines();
        let offering = origami_machine::preset(&catalog, "origin200-1").unwrap();
        let mut file = origami_machine::model::Machine::from_offering(
            offering,
            None,
            None,
            vec![],
            Default::default(),
        )
        .to_file();
        file.drive = vec![origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "base.raw".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }];
        // The fake answers `backing` with what it last created from.
        prepare_ephemeral_with(&tool, scratch.path(), dir.path(), &file).unwrap();
        assert_eq!(
            tool.0.lock().unwrap().last().unwrap(),
            &(dunce::canonicalize(saved).unwrap(), "qcow2".to_owned())
        );
        let _running = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let again = tempfile::tempdir().unwrap();
        assert!(prepare_ephemeral_with(&tool, again.path(), dir.path(), &file).is_err());
    }

    #[test]
    fn exact_legacy_key_reopens_and_conflicts_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let tool = FakeTool(Default::default());
        let old = ensure(&tool, dir.path(), "0:1:disk1", &base, "chd").unwrap();
        let key = overlay_key(dir.path(), 0, 1, "disk1").unwrap();
        assert_eq!(ensure(&tool, dir.path(), &key, &base, "chd").unwrap(), old);
        let root = dir.path().join("state/overlays");
        std::fs::create_dir(root.join(origami_machine::sha256_hex(b"0:1"))).unwrap();
        assert!(overlay_key(dir.path(), 0, 1, "disk1").is_err());
        assert_eq!(std::fs::read(old).unwrap(), b"overlay");
    }

    #[test]
    fn legacy_named_overlay_is_preserved_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let tool = FakeTool(Default::default());
        let old = ensure(&tool, dir.path(), "0:1:old", &base, "chd").unwrap();
        assert!(ensure(&tool, dir.path(), "0:1", &base, "chd").is_err());
        assert_eq!(std::fs::read(old).unwrap(), b"overlay");
    }

    #[test]
    fn complete_staging_is_recovered_after_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let root = dir.path().join("state/overlays");
        let name = origami_machine::sha256_hex(b"disk1");
        let stage = root.join(format!(".{name}.pending"));
        std::fs::create_dir_all(&stage).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o700)).unwrap();
        let tool = FakeTool(Default::default());
        tool.create(
            &dunce::canonicalize(&base).unwrap(),
            "chd",
            &stage.join("disk.qcow2"),
        )
        .unwrap();
        std::fs::write(
            stage.join("base.json"),
            serde_json::to_vec(&BaseIdentity::read(&base).unwrap()).unwrap(),
        )
        .unwrap();
        let overlay = ensure(&tool, dir.path(), "disk1", &base, "chd").unwrap();
        assert_eq!(std::fs::read(overlay).unwrap(), b"overlay");
        assert!(!stage.exists());
        assert_eq!(tool.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn verification_failure_leaves_no_stage_and_an_owned_empty_stage_is_reusable() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        let root = dir.path().join("state/overlays");
        let name = origami_machine::sha256_hex(b"disk1");
        let stage = root.join(format!(".{name}.pending"));
        let tool = FakeTool(Default::default());
        std::fs::create_dir(dir.path().join("state")).unwrap();

        assert!(ensure(&tool, dir.path(), "disk1", &base, "chd").is_err());
        assert!(!stage.exists());
        assert!(tool.0.lock().unwrap().is_empty());

        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage)
            .unwrap();
        std::fs::write(&base, b"base").unwrap();
        assert_eq!(
            ensure(&tool, dir.path(), "disk1", &base, "chd").unwrap(),
            root.join(name).join("disk.qcow2")
        );
        assert!(!stage.exists());
    }

    #[test]
    fn incomplete_staging_is_preserved_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        let root = dir.path().join("state/overlays");
        let name = origami_machine::sha256_hex(b"disk1");
        let stage = root.join(format!(".{name}.pending"));
        std::fs::create_dir_all(&stage).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(stage.join("disk.qcow2"), b"partial").unwrap();
        let tool = FakeTool(Default::default());
        assert!(ensure(&tool, dir.path(), "disk1", &base, "chd").is_err());
        assert_eq!(std::fs::read(stage.join("disk.qcow2")).unwrap(), b"partial");
        assert!(tool.0.lock().unwrap().is_empty());
    }

    /// Fails the first create after leaving a partial image, as a cancelled qemu-img does.
    struct FailOnce(FakeTool, std::sync::atomic::AtomicBool);
    impl Tool for FailOnce {
        fn create(&self, base: &Path, base_format: &str, overlay: &Path) -> Result<()> {
            if self.1.swap(false, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(overlay, b"partial")?;
                return Err("the start was cancelled".into());
            }
            self.0.create(base, base_format, overlay)
        }
        fn backing(&self, overlay: &Path, base_format: &str) -> Result<PathBuf> {
            self.0.backing(overlay, base_format)
        }
    }

    #[test]
    fn a_cancelled_create_leaves_no_staging_and_the_next_start_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let tool = FailOnce(FakeTool(Default::default()), true.into());
        assert!(ensure(&tool, dir.path(), "disk1", &base, "chd").is_err());
        let root = dir.path().join("state/overlays");
        let name = origami_machine::sha256_hex(b"disk1");
        assert!(!root.join(format!(".{name}.pending")).exists());
        let overlay = ensure(&tool, dir.path(), "disk1", &base, "chd").unwrap();
        assert_eq!(std::fs::read(overlay).unwrap(), b"overlay");
    }

    #[test]
    fn legacy_diff_is_preserved_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let diff = dir.path().join("base.chd.diff.chd");
        std::fs::write(&diff, b"old writes").unwrap();
        let tool = FakeTool(Default::default());
        assert!(ensure(&tool, dir.path(), "disk1", &base, "chd").is_err());
        assert_eq!(std::fs::read(diff).unwrap(), b"old writes");
    }

    #[test]
    fn writable_chd_without_overlay_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = crate::test_machines();
        let offering = origami_machine::preset(&catalog, "origin200-1").unwrap();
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
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        assert!(prepare(Path::new("/unused"), dir.path(), &file, true, &|| false).is_err());
    }

    #[test]
    fn qcow2_and_raw_overlays_are_created_under_state_overlays() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let qcow2 = dir.path().join("disk.qcow2");
        let raw = dir.path().join("disk.raw");
        std::fs::write(&qcow2, b"qcow2-base").unwrap();
        std::fs::write(&raw, b"raw-base").unwrap();
        let tool = FakeTool(Default::default());
        let q_out = ensure(&tool, dir.path(), "0:1", &qcow2, "qcow2").unwrap();
        let r_out = ensure(&tool, dir.path(), "0:2", &raw, "raw").unwrap();
        assert!(q_out.starts_with(dir.path().join("state/overlays")));
        assert!(r_out.starts_with(dir.path().join("state/overlays")));
        assert_eq!(
            q_out.file_name().and_then(|n| n.to_str()),
            Some("disk.qcow2")
        );
        assert_eq!(
            r_out.file_name().and_then(|n| n.to_str()),
            Some("disk.qcow2")
        );
        let calls = tool.0.lock().unwrap();
        assert_eq!(calls[0].1, "qcow2");
        assert_eq!(calls[1].1, "raw");
    }

    #[test]
    fn ephemeral_prepare_creates_overlays_for_writable_disks_only() {
        let base_dir = tempfile::tempdir().unwrap();
        let eph_dir = tempfile::tempdir().unwrap();
        std::fs::write(base_dir.path().join("a.qcow2"), b"q").unwrap();
        std::fs::write(base_dir.path().join("b.raw"), b"r").unwrap();
        std::fs::write(base_dir.path().join("c.iso"), b"iso").unwrap();
        let catalog = crate::test_machines();
        let offering = origami_machine::preset(&catalog, "origin200-1").unwrap();
        let mut file = origami_machine::model::Machine::from_offering(
            offering,
            None,
            None,
            vec![],
            Default::default(),
        )
        .to_file();
        file.drive = vec![
            origami_machine::Drive {
                name: "disk1".into(),
                kind: "disk".into(),
                bus: 0,
                target: 1,
                image: "a.qcow2".into(),
                read_only: false,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            },
            origami_machine::Drive {
                name: "disk2".into(),
                kind: "disk".into(),
                bus: 0,
                target: 2,
                image: "b.raw".into(),
                read_only: false,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            },
            origami_machine::Drive {
                name: "cdrom4".into(),
                kind: "cdrom".into(),
                bus: 0,
                target: 4,
                image: "c.iso".into(),
                read_only: true,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            },
        ];
        let tool = FakeTool(Default::default());
        let staged = prepare_ephemeral_with(&tool, eph_dir.path(), base_dir.path(), &file).unwrap();
        assert!(
            Path::new(&staged.drive[0].image).starts_with(eph_dir.path().join("state/overlays"))
        );
        assert!(
            Path::new(&staged.drive[1].image).starts_with(eph_dir.path().join("state/overlays"))
        );
        assert_eq!(staged.drive[2].image, "c.iso");
        assert!(!base_dir.path().join("state").exists());
        let calls = tool.0.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].1, "qcow2");
        assert_eq!(calls[1].1, "raw");
    }

    #[test]
    fn base_identity_rejects_other_paths_changed_metadata_and_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.chd");
        let other = dir.path().join("other.chd");
        std::fs::write(&base, b"base").unwrap();
        std::fs::write(&other, b"base").unwrap();
        let id = BaseIdentity::read(&base).unwrap();
        assert!(id.matches(&base).unwrap());
        assert!(!id.matches(&other).unwrap());

        let mtime = std::fs::metadata(&base).unwrap().modified().unwrap();
        std::fs::write(&base, b"BASE").unwrap();
        // A same-size write may leave timestamps unchanged.
        let modified = mtime + std::time::Duration::from_secs(2);
        let times = std::fs::FileTimes::new().set_modified(modified);
        std::fs::File::open(&base)
            .unwrap()
            .set_times(times)
            .unwrap();
        assert!(!id.matches(&base).unwrap());

        let id = BaseIdentity::read(&base).unwrap();
        std::fs::rename(&base, &other).unwrap();
        std::fs::write(&base, b"BASE").unwrap();
        assert!(!id.matches(&base).unwrap());
    }
}

#[cfg(test)]
mod native_overlay_tests {
    use super::*;
    #[test]
    #[ignore = "requires CHD-capable qemu-img"]
    fn native_overlay_rejects_wrong_backing_and_nonprivate_folder() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt;
        let qemu = std::env::var("ORIGAMI_TEST_QEMU_IMG").unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        let base = dunce::canonicalize(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd"),
        )
        .unwrap();
        let other = root.path().join("other.chd");
        std::fs::copy(&base, &other).unwrap();
        let tool = QemuImg {
            binary: Path::new(&qemu),
            adopt_backingless: false,
            cancelled: &|| false,
        };
        let image = ensure(&tool, root.path(), "disk", &base, "chd").unwrap();
        let rebase = |format: &str, target: &Path| {
            let result = std::process::Command::new(&qemu)
                .args(["rebase", "-u", "-f", "qcow2", "-F", format, "-b"])
                .arg(target)
                .arg(&image)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        rebase("chd", &other);
        let before = Sha256::digest(std::fs::read(&image).unwrap());
        assert!(ensure(&tool, root.path(), "disk", &base, "chd").is_err());
        assert_eq!(before, Sha256::digest(std::fs::read(&image).unwrap()));
        rebase("raw", &base);
        assert!(ensure(&tool, root.path(), "disk", &base, "chd").is_err());
        rebase("chd", &base);
        std::fs::set_permissions(
            image.parent().unwrap(),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(ensure(&tool, root.path(), "disk", &base, "chd").is_err());
    }

    #[test]
    #[ignore = "requires CHD-capable qemu-img"]
    fn existing_native_overlay_is_reused_without_changes() {
        use sha2::{Digest, Sha256};
        let qemu = std::env::var("ORIGAMI_TEST_QEMU_IMG").unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd");
        let tool = QemuImg {
            binary: Path::new(&qemu),
            adopt_backingless: false,
            cancelled: &|| false,
        };
        let old = ensure(&tool, root.path(), "disk", &base, "chd").unwrap();
        let before = Sha256::digest(std::fs::read(&old).unwrap());
        assert_eq!(
            old,
            ensure(&tool, root.path(), "disk", &base, "chd").unwrap()
        );
        assert_eq!(before, Sha256::digest(std::fs::read(&old).unwrap()));
    }

    #[test]
    #[ignore = "requires CHD-capable qemu-img"]
    fn desktop_overlay_adopts_an_existing_android_disk() {
        let qemu = PathBuf::from(std::env::var_os("ORIGAMI_TEST_QEMU_IMG").unwrap());
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        let base = dunce::canonicalize(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd"),
        )
        .unwrap();
        let original = std::fs::read(&base).unwrap();
        let run = |args: &[&str], paths: &[&Path]| {
            let output = origami_machine::supervisor::output(
                crate::runtime::packaged_command(&qemu)
                    .args(args)
                    .args(paths),
            )
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let folder = root
            .path()
            .join("state/overlays")
            .join(origami_machine::sha256_hex(b"disk"));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .unwrap();
        let identity = BaseIdentity::read(&base).unwrap();
        std::fs::write(
            folder.join("base.json"),
            serde_json::to_vec(&identity).unwrap(),
        )
        .unwrap();
        let image = folder.join("disk.qcow2");
        let size = disk_detect::image::ChdDev::open(&base).unwrap().size;
        run(
            &["create", "-f", "qcow2"],
            &[&image, Path::new(&size.to_string())],
        );
        let payload = root.path().join("writes.raw");
        let mut writes = std::fs::File::create(&payload).unwrap();
        writes.set_len(size).unwrap();
        writes.write_all(&[0xa5; 512]).unwrap();
        drop(writes);
        run(
            &["convert", "-n", "-f", "raw", "-O", "qcow2"],
            &[&payload, &image],
        );

        let tool = QemuImg {
            binary: &qemu,
            adopt_backingless: true,
            cancelled: &|| false,
        };
        assert_eq!(
            ensure(&tool, root.path(), "disk", &base, "chd").unwrap(),
            image
        );
        assert_eq!(tool.backing(&image, "chd").unwrap(), base);
        let observed = root.path().join("observed.raw");
        let result = origami_machine::supervisor::output(
            crate::runtime::packaged_command(&qemu)
                .args(["dd", "-f", "qcow2", "-O", "raw", "bs=512", "count=1"])
                .arg(format!("if={}", image.display()))
                .arg(format!("of={}", observed.display())),
        )
        .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(std::fs::read(observed).unwrap(), [0xa5; 512]);
        assert_eq!(std::fs::read(&base).unwrap(), original);
        let migrated = std::fs::read(&image).unwrap();
        assert_eq!(
            ensure(&tool, root.path(), "disk", &base, "chd").unwrap(),
            image
        );
        assert_eq!(std::fs::read(image).unwrap(), migrated);
    }
}

#[cfg(test)]
mod managed_overlay_tests {
    use super::*;
    use origami_machine::protected_media::ImportDigest;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    #[test]
    #[ignore = "requires CHD-capable qemu-img"]
    fn managed_receipt_and_external_base_both_keep_their_real_digest() {
        let root = tempfile::tempdir().unwrap();
        let machine = root.path().join("managed");
        let drives = machine.join("drives");
        std::fs::create_dir(&machine).unwrap();
        std::fs::set_permissions(&machine, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(&drives).unwrap();
        std::fs::set_permissions(&drives, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(machine.join("state")).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/synthetic.chd");
        let bytes = std::fs::read(fixture).unwrap();
        let base = drives.join("disk.chd");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&base)
            .unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        let mut digest = ImportDigest::new();
        digest.update(&bytes);
        digest.finish(&machine, &base, &file).unwrap();
        assert!(BaseIdentity::read_managed(&machine, &base)
            .unwrap()
            .is_some());
        let tool_path = std::env::var("ORIGAMI_TEST_QEMU_IMG").unwrap();
        let tool = QemuImg {
            binary: Path::new(&tool_path),
            adopt_backingless: false,
            cancelled: &|| false,
        };
        let image = ensure(&tool, &machine, "managed", &base, "chd").unwrap();
        let receipt: serde_json::Value = serde_json::from_slice(
            &std::fs::read(image.parent().unwrap().join("base.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            receipt["sha256"],
            "ae82b9e618d09dedf21b41c509d7629522c123bfe00b55006b4a34982f8b825a"
        );
        let external = root.path().join("external.chd");
        std::fs::write(&external, &bytes).unwrap();
        let other = root.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::create_dir(other.join("state")).unwrap();
        assert!(BaseIdentity::read_managed(&other, &external)
            .unwrap()
            .is_none());
        let image = ensure(&tool, &other, "external", &external, "chd").unwrap();
        let receipt: serde_json::Value = serde_json::from_slice(
            &std::fs::read(image.parent().unwrap().join("base.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            receipt["sha256"],
            "ae82b9e618d09dedf21b41c509d7629522c123bfe00b55006b4a34982f8b825a"
        );
        let stale = root.path().join("stale");
        let stale_drives = stale.join("drives");
        std::fs::create_dir(&stale).unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(&stale_drives).unwrap();
        std::fs::set_permissions(&stale_drives, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(stale.join("state")).unwrap();
        let stale_base = stale_drives.join("disk.chd");
        let mut stale_file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&stale_base)
            .unwrap();
        stale_file.write_all(&bytes).unwrap();
        stale_file.sync_all().unwrap();
        let mut old_digest = ImportDigest::new();
        old_digest.update(&bytes);
        old_digest.finish(&stale, &stale_base, &stale_file).unwrap();
        stale_file.write_all(b"!").unwrap();
        stale_file.sync_all().unwrap();
        assert!(BaseIdentity::read_managed(&stale, &stale_base)
            .unwrap()
            .is_none());
        let expected = BaseIdentity::read(&stale_base).unwrap();
        let image = ensure(&tool, &stale, "stale", &stale_base, "chd").unwrap();
        let actual: BaseIdentity = serde_json::from_slice(
            &std::fs::read(image.parent().unwrap().join("base.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
}
