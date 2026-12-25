//! Standalone machine cloning with reflink fast-path, overlay rebinding, and MAC regeneration.

use crate::report::Report;
use origami_engine::Engine;
#[cfg(unix)]
use origami_machine::protected_media::BaseIdentity;
use origami_machine::{control, mac, read_machine, write_machine, Result};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const TRANSIENT_STATE: &[&str] = &[
    "console-attached",
    "display.sock",
    "exit.json",
    "interrupted.json",
    "iris-launch.toml",
    "machine.lock",
    "run.json",
    "run.json.tmp",
    "runner.pid",
    "start-cancelled",
    "stop-request",
];

struct StageGuard {
    path: PathBuf,
    published: bool,
}

impl Drop for StageGuard {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Clone a stopped machine from `src` into a new standalone directory `dst`.
pub fn clone_machine(
    engine: &dyn Engine,
    src: &Path,
    dst: &Path,
    keep_mac: bool,
) -> Result<Report> {
    let src = dunce::canonicalize(src)?;
    if !src.join("machine.toml").is_file() {
        return Err(format!("missing machine.toml in {}", src.display()).into());
    }
    if control::is_locked(&src)? {
        return Err(origami_machine::error::Kinded::new(
            origami_machine::error::Kind::Busy,
            "stop the machine before cloning it",
        )
        .into());
    }
    match fs::symlink_metadata(dst) {
        Ok(_) => return Err(format!("destination already exists: {}", dst.display()).into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    origami_machine::peripherals::check_number_files(&src, &read_machine(&src)?)?;
    let name = dst
        .file_name()
        .ok_or_else(|| format!("invalid destination path: {}", dst.display()))?;
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let parent = dunce::canonicalize(parent)?;
    let final_dst = parent.join(name);
    if final_dst.starts_with(&src) {
        return Err("destination cannot be inside the source machine directory".into());
    }

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let stage = parent.join(format!(
        ".origami-clone-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    create_private_dir(&stage)?;
    let mut guard = StageGuard {
        path: stage.clone(),
        published: false,
    };

    let mut reflinked = 0usize;
    let mut copied = 0usize;
    copy_tree(&src, &stage, false, &mut reflinked, &mut copied)?;

    let mut file = read_machine(&stage)?;
    let mut dirty = false;
    let mut drive_paths = Vec::new();
    for drive in &mut file.drive {
        let p = Path::new(&drive.image);
        if p.is_absolute() {
            // `src` is resolved, but the file may name the disk through a symlink.
            let real = dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let rel = p.strip_prefix(&src).or_else(|_| real.strip_prefix(&src));
            if let Ok(rel) = rel {
                drive.image = rel_slash(rel);
                dirty = true;
            }
        }
        drive_paths.push(drive.image.clone());
    }

    rebind_overlays_and_receipts(engine, &src, &stage, &final_dst, &drive_paths)?;

    let machines = engine.describe()?;
    let offer = &machines.build(&file.machine)?;
    if !keep_mac {
        let _emu_lock = origami_machine::emu_id::lock(&final_dst)?;
        file.identity = Some(mac::fresh_identity(
            &machines,
            &final_dst,
            offer,
            file.identity.as_ref(),
        )?);
        dirty = true;
    }
    if dirty {
        write_machine(&stage, &file)?;
    }

    origami_machine::validate(&machines, &stage, &file)?;
    sync_dir(&stage);
    fs::rename(&stage, &final_dst)?;
    guard.published = true;
    sync_dir(&parent);

    let mode = if reflinked > 0 && copied == 0 {
        "reflink"
    } else if reflinked > 0 {
        "reflink+copy"
    } else {
        "copy"
    };
    Ok(Report::one(format!(
        "cloned {} to {} ({mode})",
        src.display(),
        final_dst.display()
    )))
}

fn rel_slash(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(unix)]
fn rebind_overlays_and_receipts(
    engine: &dyn Engine,
    src: &Path,
    stage: &Path,
    final_dst: &Path,
    drive_images: &[String],
) -> Result<()> {
    let mut receipt_targets: HashSet<PathBuf> = HashSet::new();
    for image in drive_images {
        let p = Path::new(image);
        if p.is_absolute() {
            continue;
        }
        let mut comps = p.components();
        if comps.next() == Some(Component::Normal("drives".as_ref()))
            && comps.all(|c| matches!(c, Component::Normal(_)))
        {
            receipt_targets.insert(stage.join(p));
        }
    }

    let mut rebound_bases: HashSet<PathBuf> = HashSet::new();
    for (root_rel, is_qemu_overlay) in [
        ("state/overlays", true),
        ("state/iris-overlays", false),
        ("state/disks", false),
    ] {
        let root = stage.join(root_rel);
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries {
            let folder = entry?.path();
            let meta_path = folder.join("base.json");
            if !meta_path.is_file() {
                continue;
            }
            let old: BaseIdentity = serde_json::from_slice(&fs::read(&meta_path)?)?;
            let Ok(rel) = old.path.strip_prefix(src) else {
                continue;
            };
            let new_base = stage.join(rel);
            if !new_base.is_file() {
                return Err(format!("missing cloned overlay base: {}", rel.display()).into());
            }
            let rebound = old.rebind_copy(&new_base, &final_dst.join(rel))?;
            if is_qemu_overlay {
                let overlay = folder.join("disk.qcow2");
                if overlay.is_file() {
                    engine.rebind_imported_overlay(&overlay, &old.path, &new_base)?;
                }
            }
            write_private_file(&meta_path, &serde_json::to_vec(&rebound)?)?;
            let _ = rebound.reissue_managed_receipt(stage, &new_base)?;
            rebound_bases.insert(new_base);
        }
    }

    let receipt = stage.join("drives/.origami-base-receipt.json");
    if receipt.is_file() {
        let mut reissued = !rebound_bases.is_empty();
        for base in receipt_targets {
            if !rebound_bases.contains(&base) && base.is_file() {
                let identity = BaseIdentity::read(&base)?;
                reissued |= identity.reissue_managed_receipt(stage, &base)?;
            }
        }
        if !reissued {
            let _ = fs::remove_file(&receipt);
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn rebind_overlays_and_receipts(
    _engine: &dyn Engine,
    _src: &Path,
    _stage: &Path,
    _final_dst: &Path,
    _drive_images: &[String],
) -> Result<()> {
    Ok(())
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    is_state: bool,
    reflinked: &mut usize,
    copied: &mut usize,
) -> Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if is_state && name.to_str().is_some_and(|n| TRANSIENT_STATE.contains(&n)) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let ft = fs::symlink_metadata(&from)?.file_type();
        if ft.is_dir() {
            create_private_dir(&to)?;
            // A link iris was given its disk through is made again at each start.
            let child_is_state = name == "state" || is_state;
            copy_tree(&from, &to, child_is_state, reflinked, copied)?;
            sync_dir(&to);
        } else if ft.is_file() {
            if clone_file(&from, &to)? {
                *reflinked += 1;
            } else {
                *copied += 1;
            }
            if is_state {
                // Both engines may keep a copy of a clock's RAM, and the later one counts.
                let time = fs::metadata(&from)?.modified()?;
                let copy = OpenOptions::new().write(true).open(&to)?;
                copy.set_modified(time)?;
            }
        } else if ft.is_symlink() && !is_state {
            // A disk kept elsewhere is shared, as one named by its full path is.
            #[cfg(unix)]
            if let Ok(target) = fs::canonicalize(&from) {
                std::os::unix::fs::symlink(target, &to)?;
            }
        }
    }
    Ok(())
}

/// Copy `src` to `dst`, preferring an OS reflink. Returns true if reflinked.
pub fn clone_file(src: &Path, dst: &Path) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        if let (Ok(s), Ok(d)) = (
            CString::new(src.as_os_str().as_bytes()),
            CString::new(dst.as_os_str().as_bytes()),
        ) {
            // SAFETY: both pointers are NUL-terminated strings valid for the call.
            if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } == 0 {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(dst, fs::Permissions::from_mode(0o600));
                }
                return Ok(true);
            }
        }
    }

    let mut input = File::open(src)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut output = opts.open(dst)?;

    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        const FICLONE: libc::c_ulong = 0x4004_9409;
        // SAFETY: both descriptors are open regular files valid for the call.
        if unsafe { libc::ioctl(output.as_raw_fd(), FICLONE as _, input.as_raw_fd()) } == 0 {
            output.sync_all()?;
            return Ok(true);
        }
    }

    io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(false)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use io::Write;
    let tmp = path.with_extension("tmp");
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(tmp, path)
}

fn sync_dir(path: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use origami_engine::fake::FakeEngine;
    use origami_machine::protected_media::ImportDigest;

    struct RebindEngine {
        inner: FakeEngine,
        rebound: std::sync::Mutex<Vec<(PathBuf, PathBuf, PathBuf)>>,
    }

    impl Engine for RebindEngine {
        fn info(&self) -> origami_engine::EngineInfo {
            self.inner.info()
        }
        fn describe(&self) -> Result<std::sync::Arc<origami_engine::Description>> {
            self.inner.describe()
        }
        fn firmware(
            &self,
            build: &origami_machine::Build,
            boot_prom: Option<&Path>,
            io_prom: Option<&Path>,
        ) -> Result<origami_machine::stores::FirmwareSet> {
            self.inner.firmware(build, boot_prom, io_prom)
        }
        fn validate(
            &self,
            m: &origami_machine::model::Machine,
            dir: &origami_machine::dir::MachineDir,
        ) -> origami_engine::Report {
            self.inner.validate(m, dir)
        }
        fn prepare_stores(
            &self,
            build: &origami_machine::Build,
            proms: &origami_machine::stores::FirmwareSet,
            state: &Path,
        ) -> Result<()> {
            self.inner.prepare_stores(build, proms, state)
        }
        fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
            self.inner.create_disk(stem, size_mib)
        }
        fn plan(
            &self,
            m: &origami_machine::model::Machine,
            dir: &origami_machine::dir::MachineDir,
            w: &origami_engine::Wiring,
        ) -> Result<origami_engine::LaunchPlan> {
            self.inner.plan(m, dir, w)
        }
        fn launch(
            &self,
            plan: origami_engine::LaunchPlan,
            wake: origami_engine::Wake,
        ) -> Result<std::sync::Arc<dyn origami_engine::Session>> {
            self.inner.launch(plan, wake)
        }
        fn rebind_imported_overlay(
            &self,
            overlay: &Path,
            old_base: &Path,
            base: &Path,
        ) -> Result<()> {
            self.rebound.lock().unwrap().push((
                overlay.to_path_buf(),
                old_base.to_path_buf(),
                base.to_path_buf(),
            ));
            Ok(())
        }
    }

    #[test]
    fn a_linked_disk_is_still_there_in_the_copy() {
        let root = tempfile::tempdir().unwrap();
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        fs::create_dir_all(src.join("drives")).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(root.path().join("big.raw"), b"irix").unwrap();
        std::os::unix::fs::symlink("../../big.raw", src.join("drives/disk.raw")).unwrap();
        copy_tree(&src, &dst, false, &mut 0, &mut 0).unwrap();
        assert_eq!(fs::read(dst.join("drives/disk.raw")).unwrap(), b"irix");

        // The one an iris was given its disk through would name the source's.
        let disks = src.join("state/disks");
        fs::create_dir_all(&disks).unwrap();
        std::os::unix::fs::symlink(src.join("drives/disk.raw"), disks.join("disk-1.raw")).unwrap();
        fs::write(disks.join("disk-1.raw.overlay"), b"writes").unwrap();
        fs::remove_dir_all(&dst).unwrap();
        fs::create_dir(&dst).unwrap();
        copy_tree(&src, &dst, false, &mut 0, &mut 0).unwrap();
        assert_eq!(fs::read_dir(dst.join("state/disks")).unwrap().count(), 1);
    }

    #[test]
    fn a_disk_named_through_a_symlink_becomes_the_clones_own() {
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("link");
        fs::create_dir(root.path().join("real")).unwrap();
        std::os::unix::fs::symlink(root.path().join("real"), &link).unwrap();
        let (src, dst) = (link.join("src"), link.join("dst"));
        let prom = root.path().join("prom.bin");
        fs::write(&prom, [0u8; 16]).unwrap();

        let engine = FakeEngine::new();
        let cat = engine.describe().unwrap();
        let (preset, _) = origami_machine::profiles::presets(&cat)
            .into_iter()
            .next()
            .unwrap();
        let mut spec = crate::MachineSpec::new(&src, &preset);
        spec.firmware.boot_prom = Some(prom);
        crate::create(&engine, &spec).unwrap();
        fs::create_dir_all(src.join("drives")).unwrap();
        let disk = src.join("drives/disk.raw");
        fs::write(&disk, [0u8; 4096]).unwrap();
        let mut file = read_machine(&src).unwrap();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: disk.to_string_lossy().into_owned(),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        write_machine(&src, &file).unwrap();

        clone_machine(&engine, &src, &dst, false).unwrap();
        assert_eq!(
            read_machine(&dst).unwrap().drive[0].image,
            "drives/disk.raw"
        );
    }

    #[test]
    fn a_clone_uses_the_same_dongle_number_file() {
        let root = tempfile::tempdir().unwrap();
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        let prom = root.path().join("prom.bin");
        fs::write(&prom, [0u8; 16]).unwrap();
        let engine = FakeEngine::new();
        let machines = engine.describe().unwrap();
        let (preset, _) = origami_machine::profiles::presets(&machines).remove(0);
        let mut spec = crate::MachineSpec::new(&src, &preset);
        spec.firmware.boot_prom = Some(prom);
        crate::create(&engine, &spec).unwrap();
        let mut file = read_machine(&src).unwrap();
        let mut number_in = |dir: &Path| {
            let number = dir.join("dongle-number");
            fs::write(&number, b"6502").unwrap();
            file.peripheral = vec![origami_machine::peripherals::Peripheral {
                line: "ttyS1".into(),
                devices: vec!["discreet-dongle".into()],
                options: Default::default(),
            }];
            file.number_file = vec![origami_machine::peripherals::NumberFile {
                line: "ttyS1".into(),
                number_file: number.display().to_string(),
            }];
            write_machine(&src, &file).unwrap();
            file.number_file.clone()
        };
        number_in(&src);
        let refused = clone_machine(&engine, &src, &dst, false).unwrap_err();
        assert!(refused.to_string().contains("outside the machine's folder"));
        fs::remove_file(src.join("dongle-number")).unwrap();
        let outside = number_in(root.path());
        clone_machine(&engine, &src, &dst, false).unwrap();
        assert_eq!(read_machine(&dst).unwrap().number_file, outside);
        assert!(!dst.join("dongle-number").exists());
    }

    #[test]
    fn clone_machine_rebinds_overlay_reissues_receipt_and_updates_mac() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        let kept = root.path().join("kept");
        let prom = root.path().join("prom.bin");
        fs::write(&prom, [0u8; 16]).unwrap();

        let engine = RebindEngine {
            inner: FakeEngine::new(),
            rebound: Default::default(),
        };
        let cat = engine.describe().unwrap();
        let preset_name = origami_machine::profiles::presets(&cat)
            .into_iter()
            .next()
            .unwrap()
            .0;
        let mut spec = crate::MachineSpec::new(&src, &preset_name);
        spec.firmware.boot_prom = Some(prom);
        crate::create(&engine, &spec).unwrap();

        fs::create_dir_all(src.join("drives")).unwrap();
        let base = src.join("drives/disk.raw");
        let base_bytes = vec![0x42u8; 4096];
        fs::write(&base, &base_bytes).unwrap();
        let mut digest = ImportDigest::new();
        digest.update(&base_bytes);
        digest
            .finish(&src, &base, &fs::File::open(&base).unwrap())
            .unwrap();
        let mut file = read_machine(&src).unwrap();
        let old_mac = file.identity.as_ref().unwrap().mac.clone();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: base.to_string_lossy().into_owned(),
            read_only: false,
            overlay: true,
            vendor: Some("SGI".into()),
            product: Some("ST39103LC".into()),
            serial: Some("LS123".into()),
            vendor_specific: Some("SGI-1".into()),
        });
        write_machine(&src, &file).unwrap();

        let slot = src
            .join("state/overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        fs::create_dir_all(slot.parent().unwrap()).unwrap();
        create_private_dir(&slot).unwrap();
        let id = BaseIdentity::read(&base).unwrap();
        write_private_file(&slot.join("base.json"), &serde_json::to_vec(&id).unwrap()).unwrap();
        write_private_file(&slot.join("disk.qcow2"), b"overlay").unwrap();
        // The built-in iris records the image of a raw disk's saved writes here.
        let raw = src.join("state/disks/disk-1.raw.base");
        fs::create_dir_all(&raw).unwrap();
        fs::copy(slot.join("base.json"), raw.join("base.json")).unwrap();
        fs::write(src.join("state/disks/disk-1.raw.overlay"), b"raw writes").unwrap();

        // iris and QEMU take the later of their two copies of an O2's clock RAM.
        let chip = "state/node0-flash.raw.rtc";
        fs::write(src.join(chip), b"iris").unwrap();
        let saved = std::time::UNIX_EPOCH + std::time::Duration::from_secs(9);
        let file_of = |dir: &Path| fs::File::options().write(true).open(dir.join(chip));
        file_of(&src).unwrap().set_modified(saved).unwrap();

        // Clone with fresh MAC, then verify it survives removing src.
        clone_machine(&engine, &src, &dst, false).unwrap();
        let copied = file_of(&dst).unwrap().metadata().unwrap();
        assert_eq!(copied.modified().unwrap(), saved);
        assert_eq!(engine.rebound.lock().unwrap().len(), 1);
        let cloned_file = read_machine(&dst).unwrap();
        assert_ne!(cloned_file.identity.as_ref().unwrap().mac, old_mac);
        file.drive[0].image = "drives/disk.raw".into();
        assert_eq!(cloned_file.drive, file.drive);

        // Clone with --keep-mac preserves MAC and emu-id.
        clone_machine(&engine, &src, &kept, true).unwrap();
        assert_eq!(read_machine(&kept).unwrap().identity, file.identity);

        // Remove source and validate standalone clone.
        fs::remove_dir_all(&src).unwrap();
        let cat = engine.describe().unwrap();
        let dst_file = read_machine(&dst).unwrap();
        origami_machine::validate(&cat, &dst, &dst_file).unwrap();
        let dst_base = dst.join("drives/disk.raw");
        let dst_slot = dst
            .join("state/overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        for folder in [dst_slot, dst.join("state/disks/disk-1.raw.base")] {
            let rebound: BaseIdentity =
                serde_json::from_slice(&fs::read(folder.join("base.json")).unwrap()).unwrap();
            assert!(rebound.matches(&dst_base).unwrap());
        }
        assert_eq!(
            fs::read(dst.join("state/disks/disk-1.raw.overlay")).unwrap(),
            b"raw writes"
        );
        assert!(BaseIdentity::read_managed(&dst, &dst_base)
            .unwrap()
            .is_some());
    }
}
