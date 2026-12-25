use super::{CoreError, CoreResult, Editing, ErrorKind, Machine, OpControl, Operation};
use crate::facade::core::{name_problem, publish_stage, CreationStage};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const TRANSIENT_STATE: &[&str] = &[
    "console-attached",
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

impl Machine {
    /// Copy a stopped machine into a new directory under an app-owned staging parent.
    pub fn export_snapshot(&self, destination: &Path) -> CoreResult<Operation> {
        self.inner.claim_edit()?;
        let inner = self.inner.clone();
        let destination = destination.to_owned();
        Ok(self.spawn("Export machine", true, move |control| {
            let result = {
                let _editing = Editing(&inner.run);
                snapshot(inner.dir.path(), &destination, control)
            };
            inner.finish_operation();
            result.map(|()| None)
        }))
    }
}

fn snapshot(source: &Path, destination: &Path, control: &OpControl) -> CoreResult<()> {
    let source = dunce::canonicalize(source)?;
    let destination = export_destination(&source, destination)?;
    let state = source.join("state");
    if !fs::symlink_metadata(&state)?.is_dir() {
        return Err(unsupported_entry(&state));
    }
    let _lock = origami_machine::control::try_lock_for_edit(&source)
        .map_err(CoreError::machine)?
        .ok_or_else(|| CoreError::new(ErrorKind::Busy, "Stop the machine before exporting it."))?;
    let mut file = origami_machine::read_machine(&source).map_err(CoreError::machine)?;
    origami_machine::peripherals::check_number_files(&source, &file).map_err(CoreError::machine)?;
    static NEXT_STAGE: AtomicU64 = AtomicU64::new(0);
    let parent = destination.parent().unwrap();
    let stage = parent.join(format!(
        ".origami-create-{}-export-{}",
        std::process::id(),
        NEXT_STAGE.fetch_add(1, Ordering::Relaxed),
    ));
    let mut reserved = CreationStage::reserve(&stage)?;
    control.progress("Copying machine files");
    copy_machine_files(&source, &stage, control)?;
    // A path on this computer says nothing where the machine goes.
    if !std::mem::take(&mut file.number_file).is_empty() {
        origami_machine::write_machine(&stage, &file).map_err(CoreError::machine)?;
    }
    File::open(&stage)?.sync_all()?;
    control.publish(|| publish_stage(&stage, &destination))?;
    reserved.published(&destination);
    sync_published(&destination)?;
    Ok(())
}

pub(in crate::facade) fn sync_published(destination: &Path) -> CoreResult<()> {
    let sync = || -> std::io::Result<()> {
        File::open(destination)?.sync_all()?;
        File::open(
            destination
                .parent()
                .ok_or(std::io::ErrorKind::InvalidInput)?,
        )?
        .sync_all()
    };
    sync().map_err(|error| {
        CoreError::new(
            ErrorKind::Io,
            "The machine was transferred, but its folder could not be synced.",
        )
        .with_detail(error.to_string())
    })
}

pub(in crate::facade) fn copy_machine_files(
    source: &Path,
    destination: &Path,
    control: &OpControl,
) -> CoreResult<()> {
    let mut budget = CopyBudget {
        entries: 0,
        remaining: crate::facade::disks::free_space(destination),
    };
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(source)?;
    let anchored = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
    let mut machine_file = false;
    for entry in fs::read_dir(anchored)? {
        check_cancelled(control)?;
        budget.entry()?;
        let entry = entry?;
        let name = entry.file_name();
        let text = name
            .to_str()
            .ok_or_else(|| unsupported_entry(&entry.path()))?;
        let from = entry.path();
        let to = destination.join(&name);
        let kind = entry.file_type()?;
        let backup = text
            .strip_prefix("machine.toml.format")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| (1..origami_machine::MACHINE_FORMAT).contains(&n));
        let mut configs = vec!["machine.toml", "host.toml"];
        // Of a change that stopped halfway, to finish or drop in the copy.
        configs.extend(["machine.toml.new", "host.toml.new"]);
        if (configs.contains(&text) || backup) && kind.is_file() {
            if text == "machine.toml" {
                machine_file = true;
            }
            copy_file(&from, &to, control, &mut budget)?;
        } else if ["state", "drives", "logs"].contains(&text) && kind.is_dir() {
            copy_dir(
                &from,
                &to,
                text,
                (text == "drives").then_some(source),
                0,
                control,
                &mut budget,
            )?;
        } else if !is_leftover(text) {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The machine contains an unrecognised top-level file.",
            )
            .with_detail(from.display().to_string()));
        }
    }
    origami_machine::files::settle(destination).map_err(CoreError::machine)?;
    if !machine_file {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The machine file is missing.",
        ));
    }
    Ok(())
}

/// What Origami makes beside the machine's files for one step of a change, and
/// leaves only when interrupted.
fn is_leftover(name: &str) -> bool {
    let copy = name.strip_prefix("machine.toml.format");
    copy.is_some_and(|rest| rest.ends_with(".new"))
        || [
            "state.engine",
            "state.format3",
            "state.modules",
            "state.pipe-flash",
        ]
        .contains(&name)
}

fn export_destination(source: &Path, destination: &Path) -> CoreResult<PathBuf> {
    let invalid = || {
        CoreError::new(
            ErrorKind::Invalid,
            "Choose a private export staging directory.",
        )
    };
    if !destination.is_absolute() {
        return Err(invalid());
    }
    let name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?;
    if let Some(reason) = name_problem(name, false) {
        return Err(CoreError::new(ErrorKind::Invalid, reason));
    }
    let parent = destination.parent().ok_or_else(invalid)?;
    let parent = dunce::canonicalize(parent)
        .map_err(|error| CoreError::from(error).with_detail(parent.display().to_string()))?;
    let metadata = fs::metadata(&parent)?;
    // SAFETY: geteuid takes no arguments.
    let owner = unsafe { libc::geteuid() };
    if source
        .parent()
        .is_some_and(|library| parent.starts_with(library))
        || !metadata.is_dir()
        || metadata.uid() != owner
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(invalid());
    }
    let destination = parent.join(name);
    match fs::symlink_metadata(&destination) {
        Ok(_) => Err(CoreError::new(
            ErrorKind::Invalid,
            "The export destination already exists.",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(destination),
        Err(error) => Err(error.into()),
    }
}

fn copy_dir(
    source: &Path,
    destination: &Path,
    folder: &str,
    machine_root: Option<&Path>,
    depth: u8,
    control: &OpControl,
    budget: &mut CopyBudget,
) -> CoreResult<()> {
    if depth == 32 {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "A machine folder is nested too deeply.",
        ));
    }
    check_cancelled(control)?;
    DirBuilder::new().mode(0o700).create(destination)?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(source)?;
    let anchored = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
    let mut directory_entries = 0usize;
    for entry in fs::read_dir(anchored)? {
        check_cancelled(control)?;
        budget.entry()?;
        directory_entries += 1;
        if directory_entries > 10_000 {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "A machine folder has too many entries.",
            ));
        }
        let entry = entry?;
        let name = entry.file_name();
        if folder == "state" && name == ".origami-disk-repair" {
            return Err(CoreError::new(
                ErrorKind::Busy,
                "Finish the disk repair before transferring this machine.",
            ));
        }
        if folder == "state"
            && name
                .to_str()
                .is_some_and(|name| TRANSIENT_STATE.contains(&name))
        {
            continue;
        }
        let from = entry.path();
        if let Some(root) = machine_root {
            if let Some(suffix) = name
                .to_str()
                .and_then(|name| name.strip_prefix(".android-live-cd-"))
            {
                if suffix.parse::<crate::ScsiAddress>().is_err() {
                    return Err(unsupported_entry(&from));
                }
                super::media::validate_live_folder(&from, root)?;
                continue;
            }
        }
        let file_type = entry.file_type()?;
        let folder = Path::new(folder).join(&name);
        let folder = folder.to_str().unwrap_or_default();
        let to = destination.join(name);
        if file_type.is_dir() {
            copy_dir(&from, &to, folder, None, depth + 1, control, budget)?;
        } else if file_type.is_file() {
            copy_file(&from, &to, control, budget)?;
        } else if !(file_type.is_symlink() && folder.starts_with("state/disks/disk-")) {
            // iris is given a disk through such a link, made again at each start.
            return Err(unsupported_entry(&from));
        }
    }
    File::open(destination)?.sync_all()?;
    Ok(())
}

struct CopyBudget {
    entries: usize,
    remaining: u64,
}

impl CopyBudget {
    fn entry(&mut self) -> CoreResult<()> {
        self.entries += 1;
        if self.entries > 100_000 {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The machine contains too many files.",
            ));
        }
        Ok(())
    }

    fn reserve(&mut self, size: u64) -> CoreResult<()> {
        self.remaining = self.remaining.checked_sub(size).ok_or_else(|| {
            CoreError::new(
                ErrorKind::Io,
                "There is not enough free space to copy the machine.",
            )
        })?;
        Ok(())
    }
}

fn copy_file(
    source: &Path,
    destination: &Path,
    control: &OpControl,
    budget: &mut CopyBudget,
) -> CoreResult<()> {
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)?;
    let before = input.metadata()?;
    if !before.is_file() {
        return Err(unsupported_entry(source));
    }
    budget.reserve(before.len())?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination)?;
    let mut buffer = [0u8; 64 * 1024];
    let mut left = before.len();
    while left > 0 {
        check_cancelled(control)?;
        let amount = left.min(buffer.len() as u64) as usize;
        let count = input.read(&mut buffer[..amount])?;
        if count == 0 {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "A machine file changed while copying.",
            ));
        }
        output.write_all(&buffer[..count])?;
        left -= count as u64;
    }
    let after = input.metadata()?;
    let path_after = fs::symlink_metadata(source)?;
    if (
        before.dev(),
        before.ino(),
        before.len(),
        before.mtime(),
        before.mtime_nsec(),
        before.ctime(),
        before.ctime_nsec(),
    ) != (
        after.dev(),
        after.ino(),
        after.len(),
        after.mtime(),
        after.mtime_nsec(),
        after.ctime(),
        after.ctime_nsec(),
    ) || (before.dev(), before.ino()) != (path_after.dev(), path_after.ino())
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "A machine file changed while copying.",
        ));
    }
    // Both engines may keep a copy of a clock's RAM, and the later one counts.
    output.set_modified(before.modified()?)?;
    output.sync_all()?;
    Ok(())
}

fn unsupported_entry(path: &Path) -> CoreError {
    CoreError::new(
        ErrorKind::Invalid,
        "A machine file is not a regular file or directory.",
    )
    .with_detail(path.display().to_string())
}

fn check_cancelled(control: &OpControl) -> CoreResult<()> {
    if control.is_cancelled() {
        return Err(CoreError::new(
            ErrorKind::Cancelled,
            "Transfer was cancelled.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::{Config, Core, CreateRequest, OperationState};
    use super::{ErrorKind, Machine};
    use origami_engine::fake::FakeEngine;
    use std::fs;
    use std::os::unix::fs::{symlink, DirBuilderExt};
    use std::sync::Arc;

    fn fixture() -> (tempfile::TempDir, Core, Machine) {
        fixture_on(FakeEngine::new())
    }

    fn fixture_on(engine: FakeEngine) -> (tempfile::TempDir, Core, Machine) {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("library");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.path().join("staged"))
            .unwrap();
        let prom = root.path().join("prom.bin");
        fs::write(&prom, [0; 16]).unwrap();
        let core = Core::new(Config::new(library), vec![Arc::new(engine)], None).unwrap();
        let request = CreateRequest {
            name: "Indy".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        };
        let create = core.create_machine(request).unwrap();
        assert_eq!(create.wait(None), OperationState::Succeeded);
        let machine = core
            .open_machine(&create.result_machine().unwrap())
            .unwrap();
        (root, core, machine)
    }

    #[test]
    fn stopped_machine_export_preserves_media_and_skips_run_state() {
        let (root, _core, machine) = fixture();
        let staged = root.path().join("staged");
        let source = std::path::Path::new(machine.key());
        fs::create_dir_all(source.join("drives")).unwrap();
        fs::write(source.join("drives/disk"), b"guest data").unwrap();
        fs::write(source.join("state/run.json"), b"stale run record").unwrap();
        fs::write(source.join("state/runner.pid"), b"1").unwrap();
        fs::write(source.join("state/start-cancelled"), b"").unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.drive.push(origami_machine::Drive {
            name: "data".into(),
            kind: "disk".into(),
            bus: 0,
            target: 2,
            image: "drives/disk".into(),
            read_only: false,
            overlay: false,
            vendor: Some("SGI".into()),
            product: Some("ST39103LC".into()),
            serial: Some("LS123".into()),
            vendor_specific: Some("SGI-1".into()),
        });
        origami_machine::write_machine(source, &file).unwrap();

        let snapshot = staged.join("Indy");
        let export = machine.export_snapshot(&snapshot).unwrap();
        assert_eq!(export.wait(None), OperationState::Succeeded);
        assert_eq!(
            fs::read(snapshot.join("drives/disk")).unwrap(),
            b"guest data"
        );
        let copy = origami_machine::read_machine(&snapshot).unwrap();
        assert_eq!(copy.drive, file.drive);
        assert!(!snapshot.join("state/run.json").exists());
        assert!(!snapshot.join("state/runner.pid").exists());
        assert!(!snapshot.join("state/start-cancelled").exists());
        assert!(!snapshot.join("state/machine.lock").exists());
        assert_eq!(
            fs::read(source.join("state/run.json")).unwrap(),
            b"stale run record"
        );
    }

    #[test]
    fn an_export_leaves_out_the_dongles_number() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        let number = root.path().join("dongle-number");
        fs::write(&number, b"6502").unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.peripheral = vec![origami_machine::peripherals::Peripheral {
            line: "ttyS1".into(),
            devices: vec!["discreet-dongle".into()],
            options: Default::default(),
        }];
        file.number_file = vec![origami_machine::peripherals::NumberFile {
            line: "ttyS1".into(),
            number_file: number.display().to_string(),
        }];
        origami_machine::write_machine(source, &file).unwrap();
        let export = |name: &str| {
            let to = root.path().join("staged").join(name);
            (machine.export_snapshot(&to).unwrap().wait(None), to)
        };
        let (state, exported) = export("Indy");
        assert_eq!(state, OperationState::Succeeded);
        let host = fs::read_to_string(exported.join("host.toml")).unwrap();
        assert!(!host.contains("dongle-number"), "{host}");
        let copy = origami_machine::read_machine(&exported).unwrap();
        assert_eq!(copy.peripheral[0].devices, file.peripheral[0].devices);

        let inside = source.join("state/dongle-number");
        fs::write(&inside, b"6502").unwrap();
        file.peripheral.clear();
        file.number_file[0].number_file = inside.display().to_string();
        origami_machine::write_machine(source, &file).unwrap();
        assert!(matches!(export("Inside").0, OperationState::Failed(_)));
    }

    #[test]
    fn copy_budget_rejects_an_image_larger_than_free_space() {
        let mut budget = super::CopyBudget {
            entries: 0,
            remaining: 1024,
        };
        assert!(budget.reserve(1025).is_err());
        assert_eq!(budget.remaining, 1024);
        budget.reserve(512).unwrap();
        assert_eq!(budget.remaining, 512);
    }

    #[test]
    fn an_export_names_the_folder_it_cannot_find() {
        let (root, _core, machine) = fixture();
        let missing = root.path().join("missing");
        let export = machine.export_snapshot(&missing.join("Indy")).unwrap();
        let OperationState::Failed(error) = export.wait(None) else {
            panic!("exported to a folder that is not there");
        };
        assert_eq!(error.detail, Some(missing.display().to_string()));
    }

    #[test]
    fn export_rejects_unrecognised_top_level_files() {
        let (root, _core, machine) = fixture();
        fs::write(
            std::path::Path::new(machine.key()).join("notes.txt"),
            b"keep",
        )
        .unwrap();
        let output = root.path().join("staged/Indy");
        assert!(matches!(
            machine.export_snapshot(&output).unwrap().wait(None),
            OperationState::Failed(_)
        ));
        assert!(!output.exists());
        assert_eq!(
            fs::read(std::path::Path::new(machine.key()).join("notes.txt")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn stopped_machine_export_preserves_existing_destination_and_cleans_partial_stage() {
        let (root, _core, machine) = fixture();
        let staged = root.path().join("staged");
        let destination = staged.join("Indy");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("sentinel"), b"keep").unwrap();
        let export = machine.export_snapshot(&destination).unwrap();
        assert!(
            matches!(export.wait(None), OperationState::Failed(error) if error.kind == ErrorKind::Invalid)
        );
        assert_eq!(fs::read(destination.join("sentinel")).unwrap(), b"keep");

        let machine_root = std::path::Path::new(machine.key());
        let lock = origami_machine::control::lock_for_edit(machine_root, "testing").unwrap();
        let refused = machine.export_snapshot(&staged.join("Busy")).unwrap();
        assert!(
            matches!(refused.wait(None), OperationState::Failed(error) if error.kind == ErrorKind::Busy)
        );
        drop(lock);

        let linked = machine_root.join("state/foreign");
        symlink(root.path().join("prom.bin"), &linked).unwrap();
        let failed = staged.join("Blocked");
        let export = machine.export_snapshot(&failed).unwrap();
        assert!(
            matches!(export.wait(None), OperationState::Failed(error) if error.kind == ErrorKind::Invalid)
        );
        assert!(fs::symlink_metadata(&linked).unwrap().is_symlink());
        assert!(!failed.exists());
        assert_eq!(fs::read_dir(staged).unwrap().count(), 1);

        // Except the link an iris of the user's own was given its disk through.
        fs::remove_file(linked).unwrap();
        fs::create_dir(machine_root.join("state/disks")).unwrap();
        let link = "state/disks/disk-1.raw";
        symlink(root.path().join("prom.bin"), machine_root.join(link)).unwrap();
        let export = machine.export_snapshot(&failed).unwrap();
        assert_eq!(export.wait(None), OperationState::Succeeded);
        assert!(failed.join("state/disks").exists());
        assert!(failed.join(link).symlink_metadata().is_err());
    }

    #[test]
    fn export_omits_owned_live_cd_staging_and_rejects_unknown_entries() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        let live = source.join("drives/.android-live-cd-1-4");
        fs::create_dir_all(live.join("a/drives")).unwrap();
        fs::write(live.join("owner"), b"origami-android-live-cd-v1\n").unwrap();
        fs::write(live.join("current"), b"a\n").unwrap();
        fs::write(live.join("a/owner"), b"origami-android-cd-v1\n").unwrap();
        fs::write(live.join("a/drives/cd.iso"), b"temporary").unwrap();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        assert!(!exported.join("drives/.android-live-cd-1-4").exists());
        assert!(live.join("a/drives/cd.iso").exists());
        fs::write(live.join("unexpected"), b"keep").unwrap();
        let failed = root.path().join("staged/Unsafe");
        assert!(matches!(
            machine.export_snapshot(&failed).unwrap().wait(None),
            OperationState::Failed(_)
        ));
        assert!(!failed.exists());
        assert!(live.join("unexpected").exists());
    }

    #[test]
    fn stopped_machine_export_import_round_trips_into_an_empty_library() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        fs::create_dir_all(source.join("drives")).unwrap();
        fs::write(source.join("drives/disk.raw"), [7; 512]).unwrap();
        let cd = source.join("drives/.android-cd-2/drives");
        fs::create_dir_all(&cd).unwrap();
        fs::write(cd.join("disc.iso"), b"disc").unwrap();
        fs::write(
            cd.parent().unwrap().join("owner"),
            b"origami-android-cd-v1\n",
        )
        .unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.network.mode = "private".into();
        file.engine
            .private
            .insert("example".into(), toml::Value::String("preserve".into()));
        file.share.push(origami_machine::Share {
            name: "src".into(),
            path: "/missing/share".into(),
        });
        file.drive.push(origami_machine::Drive {
            name: "Disk".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "drives/disk.raw".into(),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        file.drive.push(origami_machine::Drive {
            name: "CD".into(),
            kind: "cdrom".into(),
            bus: 0,
            target: 2,
            image: "drives/.android-cd-2/drives/disc.iso".into(),
            read_only: true,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        origami_machine::write_machine(source, &file).unwrap();
        // iris and QEMU take the later of their two copies of an O2's clock RAM.
        let chip = "state/node0-flash.raw.rtc";
        fs::write(source.join(chip), b"iris").unwrap();
        let saved = std::time::UNIX_EPOCH + std::time::Duration::from_secs(9);
        let file_of = |dir: &std::path::Path| fs::File::options().write(true).open(dir.join(chip));
        file_of(source).unwrap().set_modified(saved).unwrap();
        let exported = root.path().join("staged/Indy");
        let export = machine.export_snapshot(&exported).unwrap();
        assert_eq!(export.wait(None), OperationState::Succeeded);

        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let import = second.import_snapshot(&exported, "Restored").unwrap();
        assert_eq!(import.wait(None), OperationState::Succeeded);
        let restored = second
            .open_machine(&import.result_machine().unwrap())
            .unwrap();
        assert_eq!(
            restored.settings().unwrap().network.mode,
            crate::NetworkMode::Private
        );
        let restored = std::path::Path::new(restored.key());
        let copied = file_of(restored).unwrap().metadata().unwrap();
        assert_eq!(copied.modified().unwrap(), saved);
        assert_eq!(
            fs::read(restored.join("drives/disk.raw")).unwrap(),
            [7; 512]
        );
        let restored_file = origami_machine::read_machine(restored).unwrap();
        assert_eq!(restored_file.drive[0].image, "drives/disk.raw");
        assert_eq!(
            restored_file.drive[1].image,
            "drives/.android-cd-2/drives/disc.iso"
        );
        assert_eq!(
            fs::read(restored.join("drives/.android-cd-2/drives/disc.iso")).unwrap(),
            b"disc"
        );
        assert_eq!(
            restored_file.engine.private.get("example"),
            Some(&toml::Value::String("preserve".into()))
        );
        assert_eq!(
            restored_file.share[0].path,
            std::path::Path::new("/missing/share")
        );
        assert_eq!(
            fs::read(exported.join("drives/disk.raw")).unwrap(),
            [7; 512]
        );
        let duplicate = second.import_snapshot(&exported, "Duplicate").unwrap();
        assert!(
            matches!(duplicate.wait(None), OperationState::Failed(error) if error.kind == ErrorKind::Invalid)
        );
        assert_eq!(second.list_machines().unwrap().len(), 1);
    }

    #[test]
    fn imports_external_missing_chd_with_overlay_intact_for_repair() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        let base = root.path().join("external.chd");
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../origami-qemu/tests/fixtures/synthetic.chd");
        fs::copy(fixture, &base).unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.drive.push(origami_machine::Drive {
            name: "Disk".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: base.to_string_lossy().into_owned(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        origami_machine::write_machine(source, &file).unwrap();
        let folder = source
            .join("state/iris-overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        fs::create_dir_all(&folder).unwrap();
        let identity = origami_machine::protected_media::BaseIdentity::read(&base).unwrap();
        fs::write(
            folder.join("base.json"),
            serde_json::to_vec(&identity).unwrap(),
        )
        .unwrap();
        fs::write(folder.join("diff.chd"), b"guest writes").unwrap();
        fs::write(folder.join("ready"), b"1\n").unwrap();
        fs::write(folder.join("diff.chd.lock"), b"").unwrap();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        fs::remove_file(&base).unwrap();
        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let op = second.import_snapshot(&exported, "Restored").unwrap();
        assert_eq!(op.wait(None), OperationState::Succeeded);
        let restored = root.path().join("imported/Restored");
        assert_eq!(
            origami_machine::read_machine(&restored).unwrap().drive[0].image,
            base.to_string_lossy()
        );
        assert_eq!(
            fs::read(
                restored
                    .join("state/iris-overlays")
                    .join(origami_machine::sha256_hex(b"0:1"))
                    .join("diff.chd")
            )
            .unwrap(),
            b"guest writes"
        );
    }

    #[test]
    fn imports_protected_chd_and_iris_diff_with_rebound_identity() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        let drives = source.join("drives");
        fs::create_dir_all(&drives).unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../origami-qemu/tests/fixtures/synthetic.chd");
        let bytes = fs::read(fixture).unwrap();
        let base = drives.join("disk.chd");
        fs::write(&base, &bytes).unwrap();
        let mut digest = origami_machine::protected_media::ImportDigest::new();
        digest.update(&bytes);
        digest
            .finish(source, &base, &fs::File::open(&base).unwrap())
            .unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.drive.push(origami_machine::Drive {
            name: "Disk".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "drives/disk.chd".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        origami_machine::write_machine(source, &file).unwrap();
        let folder = source
            .join("state/iris-overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        fs::create_dir_all(&folder).unwrap();
        let identity = origami_machine::protected_media::BaseIdentity::read(&base).unwrap();
        fs::write(
            folder.join("base.json"),
            serde_json::to_vec(&identity).unwrap(),
        )
        .unwrap();
        fs::write(folder.join("diff.chd"), b"guest writes").unwrap();
        fs::write(folder.join("ready"), b"1\n").unwrap();
        fs::write(folder.join("diff.chd.lock"), b"").unwrap();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let op = second.import_snapshot(&exported, "Restored").unwrap();
        assert_eq!(op.wait(None), OperationState::Succeeded);
        let restored = root.path().join("imported/Restored");
        let restored_base = restored.join("drives/disk.chd");
        assert_eq!(fs::read(&restored_base).unwrap(), bytes);
        let folder = restored
            .join("state/iris-overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        let rebound: origami_machine::protected_media::BaseIdentity =
            serde_json::from_slice(&fs::read(folder.join("base.json")).unwrap()).unwrap();
        assert!(rebound.matches(&restored_base).unwrap());
        assert_eq!(fs::read(folder.join("diff.chd")).unwrap(), b"guest writes");
        assert!(
            origami_machine::protected_media::BaseIdentity::read_managed(&restored, &restored_base)
                .unwrap()
                .is_some()
        );
        fs::write(exported.join("drives/disk.chd"), b"changed").unwrap();
        let broken = second.import_snapshot(&exported, "Broken").unwrap();
        assert!(matches!(broken.wait(None), OperationState::Failed(_)));
        assert!(!root.path().join("imported/Broken").exists());
        assert_eq!(fs::read(&restored_base).unwrap(), bytes);
        fs::write(exported.join("drives/disk.chd"), &bytes).unwrap();
        let source_overlay = exported
            .join("state/iris-overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        fs::write(source_overlay.join("ready"), b"invalid").unwrap();
        let clean = Core::new(
            Config::new(root.path().join("clean")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let incomplete = clean.import_snapshot(&exported, "Incomplete").unwrap();
        assert!(matches!(incomplete.wait(None), OperationState::Failed(_)));
        assert!(!root.path().join("clean/Incomplete").exists());
    }

    #[test]
    fn imported_raw_disk_keeps_the_writes_iris_saved_for_it() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        fs::create_dir_all(source.join("drives")).unwrap();
        let base = source.join("drives/disk.raw");
        fs::write(&base, vec![7; 512]).unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.drive.push(origami_machine::Drive {
            name: "Disk".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "drives/disk.raw".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        origami_machine::write_machine(source, &file).unwrap();
        let record = "state/disks/disk-1.raw.base";
        fs::create_dir_all(source.join(record)).unwrap();
        let identity = origami_machine::protected_media::BaseIdentity::read(&base).unwrap();
        fs::write(
            source.join(record).join("base.json"),
            serde_json::to_vec(&identity).unwrap(),
        )
        .unwrap();
        let writes = "state/disks/disk-1.raw.overlay";
        fs::write(source.join(writes), b"guest writes").unwrap();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let op = second.import_snapshot(&exported, "Restored").unwrap();
        assert_eq!(op.wait(None), OperationState::Succeeded);
        let restored = root.path().join("imported/Restored");
        let rebound: origami_machine::protected_media::BaseIdentity =
            serde_json::from_slice(&fs::read(restored.join(record).join("base.json")).unwrap())
                .unwrap();
        assert!(rebound.matches(&restored.join("drives/disk.raw")).unwrap());
        assert_eq!(fs::read(restored.join(writes)).unwrap(), b"guest writes");
    }

    #[test]
    fn imports_machine_with_private_qcow2_disk() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        fs::create_dir_all(source.join("drives")).unwrap();
        let mut disk = vec![0u8; 3 * 4096];
        disk[0..4].copy_from_slice(b"QFI\xfb");
        disk[4..8].copy_from_slice(&2u32.to_be_bytes());
        disk[20..24].copy_from_slice(&12u32.to_be_bytes());
        disk[24..32].copy_from_slice(&512u64.to_be_bytes());
        disk[36..40].copy_from_slice(&1u32.to_be_bytes());
        disk[40..48].copy_from_slice(&4096u64.to_be_bytes());
        disk[48..56].copy_from_slice(&8192u64.to_be_bytes());
        disk[56..60].copy_from_slice(&1u32.to_be_bytes());
        fs::write(source.join("drives/disk.qcow2"), &disk).unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        file.drive.push(origami_machine::Drive {
            name: "Disk".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "drives/disk.qcow2".into(),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        origami_machine::write_machine(source, &file).unwrap();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let run = second.import_snapshot(&exported, "Restored").unwrap();
        assert_eq!(run.wait(None), OperationState::Succeeded);
        assert_eq!(
            fs::read(root.path().join("imported/Restored/drives/disk.qcow2")).unwrap(),
            disk
        );
    }

    /// The PROM of an Indigo or a Magnum is a file of the machine.
    #[test]
    fn a_prom_the_machine_reads_at_each_start_goes_with_it() {
        let engine = || {
            FakeEngine::second("fake", |machines| {
                let stores = &mut machines.builds[0].stores;
                let mut prom = stores[0].clone();
                prom.name = "boot-prom".into();
                prom.read_only = true;
                prom.initial = "boot-prom".into();
                stores.push(prom);
            })
        };
        let (root, _core, machine) = fixture_on(engine());
        let prom = |machine: &std::path::Path| fs::read(machine.join("state/boot-prom.raw"));
        let source = std::path::Path::new(machine.key());
        let kept = vec![0xa5; prom(source).unwrap().len()];
        fs::write(source.join("state/boot-prom.raw"), &kept).unwrap();
        let exported = root.path().join("staged/Indy");
        let export = machine.export_snapshot(&exported).unwrap();
        assert_eq!(export.wait(None), OperationState::Succeeded);
        let imported = root.path().join("imported");
        let config = Config::new(imported.clone());
        let second = Core::new(config, vec![Arc::new(engine())], None).unwrap();
        let run = second.import_snapshot(&exported, "Restored").unwrap();
        assert_eq!(run.wait(None), OperationState::Succeeded);
        assert_eq!(prom(&imported.join("Restored")).unwrap(), kept);

        // One without it is refused.
        fs::remove_file(exported.join("state/boot-prom.raw")).unwrap();
        let run = second.import_snapshot(&exported, "Broken").unwrap();
        assert!(matches!(run.wait(None), OperationState::Failed(_)));
    }

    #[test]
    fn a_transfer_drops_what_an_interrupted_change_left() {
        let (root, core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        for name in [
            "machine.toml.new",
            "host.toml.new",
            "machine.toml.format5.new",
        ] {
            fs::write(source.join(name), b"half").unwrap();
        }
        fs::create_dir(source.join("state.engine")).unwrap();
        fs::create_dir(source.join("state.modules")).unwrap();
        let exported = root.path().join("staged/Indy");
        let export = machine.export_snapshot(&exported).unwrap();
        assert_eq!(export.wait(None), OperationState::Succeeded);
        for entry in fs::read_dir(&exported).unwrap() {
            let name = entry.unwrap().file_name();
            let known = ["host.toml", "machine.toml", "state", "drives", "logs"];
            assert!(known.iter().any(|known| name == *known), "{name:?}");
        }

        fs::create_dir(exported.join("state.engine")).unwrap();
        fs::write(exported.join("host.toml.new"), b"half").unwrap();
        fs::remove_dir_all(source).unwrap();
        let import = core.import_snapshot(&exported, "Back").unwrap();
        assert_eq!(import.wait(None), OperationState::Succeeded);
    }

    #[test]
    fn an_import_leaves_out_nothing_another_engine_holds() {
        let (root, _core, machine) = fixture();
        let source = std::path::Path::new(machine.key());
        fs::create_dir_all(source.join("drives")).unwrap();
        fs::write(source.join("drives/disk.raw"), [7; 512]).unwrap();
        let mut file = origami_machine::read_machine(source).unwrap();
        let drive = serde_json::json!({
            "name": "system", "type": "disk", "image": "drives/disk.raw", "bus": 0, "target": 1,
        });
        file.drive.push(serde_json::from_value(drive).unwrap());
        origami_machine::write_machine(source, &file).unwrap();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let import = |name: &str| second.import_snapshot(&exported, name).unwrap().wait(None);
        let refused = |name: &str| match import(name) {
            OperationState::Failed(error) => assert_eq!(error.kind, ErrorKind::Unsupported),
            state => panic!("{name}: {state:?}"),
        };
        // Its NVRAM may be in a form only that engine reads.
        fs::write(
            exported.join("host.toml"),
            "format = 1\nengine = \"gone\"\n",
        )
        .unwrap();
        refused("Gone");

        let host = "format = 1\n[[drive]]\nname = \"system\"\nimage = \"drives/disk.raw\"\n";
        fs::write(exported.join("host.toml"), host).unwrap();
        fs::create_dir_all(exported.join("state/disks")).unwrap();
        for writes in [
            "drives/disk.raw.diff.chd",
            "state/disks/disk-1.raw.overlay",
            "state/disks/disk-1.img.overlay",
            "state/disks/disk-1.chd.diff.chd",
        ] {
            let writes = exported.join(writes);
            fs::write(&writes, b"writes").unwrap();
            refused("Writes");
            fs::remove_file(writes).unwrap();
        }
        assert_eq!(import("Bare"), OperationState::Succeeded);
    }

    #[test]
    fn imports_older_machine_for_upgrade_without_rewriting_it() {
        let (root, _core, machine) = fixture();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        let old = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/machines/format4-origin200.toml");
        let original = fs::read(old).unwrap();
        fs::write(exported.join("machine.toml"), &original).unwrap();
        let second = Core::new(
            Config::new(root.path().join("imported")),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();
        let run = second.import_snapshot(&exported, "Older").unwrap();
        assert_eq!(run.wait(None), OperationState::Succeeded);
        let listed = second.list_machines().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].needs_upgrade);
        assert_eq!(
            fs::read(root.path().join("imported/Older/machine.toml")).unwrap(),
            original
        );
    }

    #[test]
    fn stopped_machine_import_preserves_missing_external_drive_and_rejects_unknown_overlay() {
        let (root, _core, machine) = fixture();
        let exported = root.path().join("staged/Indy");
        assert_eq!(
            machine.export_snapshot(&exported).unwrap().wait(None),
            OperationState::Succeeded
        );
        let library = root.path().join("imported");
        let second = Core::new(
            Config::new(&library),
            vec![Arc::new(FakeEngine::new())],
            None,
        )
        .unwrap();

        let overlay = exported.join("state/overlays");
        fs::create_dir_all(overlay.join("unknown")).unwrap();
        let run = second.import_snapshot(&exported, "Blocked").unwrap();
        assert!(
            matches!(run.wait(None), OperationState::Failed(error) if error.kind == ErrorKind::Invalid)
        );
        assert!(!library.join("Blocked").exists());
        fs::remove_dir_all(overlay).unwrap();

        let mut machine_file = origami_machine::read_machine(&exported).unwrap();
        machine_file.drive.push(origami_machine::Drive {
            name: "Disk".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: root.path().join("missing-disk.raw").display().to_string(),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        origami_machine::write_machine(&exported, &machine_file).unwrap();
        let run = second.import_snapshot(&exported, "External").unwrap();
        assert_eq!(run.wait(None), OperationState::Succeeded);
        let restored = library.join("External");
        assert_eq!(
            origami_machine::read_machine(&restored).unwrap().drive[0].image,
            root.path().join("missing-disk.raw").display().to_string()
        );
    }
}
