use super::*;
use std::io::{Read, Write};
use std::path::PathBuf;

const OWNER: &[u8] = b"origami-android-live-cd-v1\n";
const CD_OWNER: &[u8] = b"origami-android-cd-v1\n";

pub(super) fn valid_source(source: &Path) -> CoreResult<()> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "iso" | "img" | "raw")
        || !source.is_file()
        || std::fs::metadata(source)?.len() == 0
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            AndroidError::ChooseARawCdImage.text(),
        ));
    }
    let mut header = [0; 8];
    let count = std::fs::File::open(source)?.read(&mut header)?;
    if (count >= 4 && &header[..4] == b"QFI\xfb") || (count >= 8 && &header == b"MComprHD") {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            AndroidError::ChooseARawCdImage.text(),
        ));
    }
    Ok(())
}

fn drive_target(dir: &Path, drive: &str) -> CoreResult<u32> {
    let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
    file.drive
        .iter()
        .find(|d| d.name == drive && d.kind == "cdrom")
        .map(|d| d.target)
        .ok_or_else(|| CoreError::new(ErrorKind::NotFound, "There is no CD drive to change."))
}

fn owned(folder: &Path, marker: &[u8]) -> bool {
    std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(folder.join("owner"))
            .is_ok_and(|m| m.is_file() && m.len() == marker.len() as u64)
        && std::fs::read(folder.join("owner")).ok().as_deref() == Some(marker)
}

fn recover_owner(folder: &Path, marker: &[u8]) -> CoreResult<bool> {
    if !std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return Ok(false);
    }
    let entries: Vec<_> = std::fs::read_dir(folder)?.collect::<std::io::Result<_>>()?;
    if entries.len() != 1 || entries[0].file_name() != "owner" {
        return Ok(false);
    }
    let path = folder.join("owner");
    if !std::fs::symlink_metadata(&path)
        .is_ok_and(|m| m.is_file() && m.len() <= marker.len() as u64)
    {
        return Ok(false);
    }
    let bytes = std::fs::read(&path)?;
    if !marker.starts_with(&bytes) {
        return Ok(false);
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    file.write_all(marker)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        std::fs::File::open(folder)?.sync_all()?;
        if let Some(parent) = folder.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
    }
    Ok(true)
}

fn journal_value(path: &Path) -> CoreResult<Option<String>> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() && m.len() <= 6 => {
            let value = std::fs::read_to_string(path)?;
            if matches!(value.as_str(), "a\n" | "b\n" | "eject\n") {
                Ok(Some(value.trim().into()))
            } else {
                Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The CD recovery record is invalid.",
                ))
            }
        }
        Ok(_) => Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD recovery record is invalid.",
        )),
        Err(e) => Err(e.into()),
    }
}

fn write_owner(folder: &Path, marker: &[u8]) -> CoreResult<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(folder.join("owner"))?;
    file.write_all(marker)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        std::fs::File::open(folder)?.sync_all()?;
        if let Some(parent) = folder.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
    }
    Ok(())
}

fn write_pending(folder: &Path, value: &str) -> CoreResult<()> {
    let path = folder.join("pending");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(error) = file
        .write_all(format!("{value}\n").as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = std::fs::remove_file(path);
        return Err(error.into());
    }
    #[cfg(unix)]
    if let Err(error) = std::fs::File::open(folder).and_then(|dir| dir.sync_all()) {
        let _ = std::fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

fn inspect_candidate(folder: &Path, machine_dir: &Path) -> CoreResult<Option<PathBuf>> {
    match std::fs::symlink_metadata(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    if !owned(folder, CD_OWNER) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD copy is not recognised.",
        ));
    }
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        if name != "owner" && name != "drives" {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The CD copy contains unexpected files.",
            ));
        }
    }
    let drives = folder.join("drives");
    let image = match std::fs::symlink_metadata(&drives) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Ok(m) if m.is_dir() => {
            let entries: Vec<_> = std::fs::read_dir(&drives)?.collect::<std::io::Result<_>>()?;
            if entries.len() > 1
                || entries
                    .iter()
                    .any(|e| !e.file_type().is_ok_and(|t| t.is_file()))
            {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The CD copy contains unexpected files.",
                ));
            }
            entries.first().map(|e| e.path())
        }
        _ => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The CD copy is invalid.",
            ))
        }
    };
    if let Some(image) = &image {
        let path = dunce::canonicalize(image)?;
        let file = origami_machine::read_machine(machine_dir).map_err(CoreError::machine)?;
        if file.drive.iter().any(|d| {
            dunce::canonicalize(origami_machine::resolve(machine_dir, &d.image))
                .ok()
                .as_ref()
                == Some(&path)
        }) {
            return Err(CoreError::new(
                ErrorKind::Busy,
                "A drive still uses this CD copy.",
            ));
        }
    }
    Ok(image)
}

fn blocked(folder: &Path) -> CoreResult<bool> {
    if journal_value(&folder.join("pending"))?.is_some() {
        return Ok(true);
    }
    let current = journal_value(&folder.join("current"))?;
    for name in ["a", "b"] {
        if current.as_deref() != Some(name) && std::fs::symlink_metadata(folder.join(name)).is_ok()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn confirm_pending(folder: &Path, value: &str) -> CoreResult<()> {
    std::fs::rename(folder.join("pending"), folder.join("current"))?;
    #[cfg(unix)]
    if let Err(error) = std::fs::File::open(folder).and_then(|dir| dir.sync_all()) {
        let _ = write_pending(folder, value);
        return Err(error.into());
    }
    Ok(())
}

fn remove_candidate(folder: &Path, machine_dir: &Path) -> CoreResult<()> {
    let image = inspect_candidate(folder, machine_dir)?;
    if !folder.exists() {
        return Ok(());
    }
    remove_android_cd_folder(folder, image.as_deref());
    if folder.exists() {
        return Err(CoreError::new(
            ErrorKind::Io,
            "Could not remove the CD copy.",
        ));
    }
    Ok(())
}

fn live_folder(root: &Path, target: u32) -> PathBuf {
    root.join(format!(".android-live-cd-{target}"))
}

fn prepare_live(root: &Path, target: u32) -> CoreResult<PathBuf> {
    let folder = live_folder(root, target);
    if std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
        && !owned(&folder, OWNER)
        && !recover_owner(&folder, OWNER)?
    {
        let _ = std::fs::remove_dir(&folder);
    }
    match std::fs::create_dir(&folder) {
        Ok(()) => write_owner(&folder, OWNER)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    if !owned(&folder, OWNER) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD recovery folder is not recognised.",
        ));
    }
    for entry in std::fs::read_dir(&folder)? {
        let name = entry?.file_name();
        if !["owner", "current", "pending", "a", "b"]
            .iter()
            .any(|v| name == *v)
        {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The CD recovery folder contains unexpected files.",
            ));
        }
    }
    Ok(folder)
}

pub(super) fn validate_live_folder(folder: &Path, dir: &Path) -> CoreResult<()> {
    if !owned(folder, OWNER) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD recovery folder is not recognised.",
        ));
    }
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        if !["owner", "current", "pending", "a", "b"]
            .iter()
            .any(|v| name == *v)
        {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The CD recovery folder contains unexpected files.",
            ));
        }
    }
    for name in ["current", "pending"] {
        journal_value(&folder.join(name))?;
    }
    for name in ["a", "b"] {
        inspect_candidate(&folder.join(name), dir)?;
    }
    Ok(())
}

fn remove_live(folder: &Path, dir: &Path) -> CoreResult<()> {
    if !owned(folder, OWNER) && !recover_owner(folder, OWNER)? {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The CD recovery folder is not recognised.",
        ));
    }
    let pending = folder.join("pending");
    if std::fs::symlink_metadata(&pending).is_ok_and(|m| m.is_file() && m.len() <= 6) {
        let bytes = std::fs::read(&pending)?;
        if bytes != b"a\n"
            && bytes != b"b\n"
            && bytes != b"eject\n"
            && [b"a\n".as_slice(), b"b\n".as_slice(), b"eject\n".as_slice()]
                .iter()
                .any(|value| value.starts_with(&bytes))
        {
            std::fs::remove_file(&pending)?;
        }
    }
    for name in ["a", "b"] {
        let candidate = folder.join(name);
        if std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_dir())
            && !owned(&candidate, CD_OWNER)
            && !recover_owner(&candidate, CD_OWNER)?
        {
            let _ = std::fs::remove_dir(candidate);
        }
    }
    validate_live_folder(folder, dir)?;
    for name in ["a", "b"] {
        remove_candidate(&folder.join(name), dir)?;
    }
    for name in ["current", "pending", "owner"] {
        match std::fs::remove_file(folder.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    std::fs::remove_dir(folder)?;
    Ok(())
}

pub(super) fn reconcile(dir: &Path) -> CoreResult<()> {
    let root = dir.join("drives");
    let entries = match std::fs::read_dir(&root) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(target) = name
            .to_str()
            .and_then(|n| n.strip_prefix(".android-live-cd-"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let _lock = lock_android_cd(&root, target)?;
        if !owned(&entry.path(), OWNER) && !recover_owner(&entry.path(), OWNER)? {
            continue;
        }
        remove_live(&entry.path(), dir)?;
    }
    Ok(())
}

pub(super) fn legacy_live(
    machine: &MachineInner,
    drive: &str,
    image: Option<&Path>,
) -> CoreResult<()> {
    let dir = machine.dir.path();
    let file = origami_machine::read_machine(dir).map_err(CoreError::machine)?;
    let target = match file
        .drive
        .iter()
        .find(|d| d.name == drive && d.kind == "cdrom")
    {
        Some(drive) => drive.target,
        None => {
            return machine
                .session()?
                .media(drive, image)
                .map_err(CoreError::engine)
        }
    };
    let root = dir.join("drives");
    let folder = live_folder(&root, target);
    if std::fs::symlink_metadata(&root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return machine
            .session()?
            .media(drive, image)
            .map_err(CoreError::engine);
    }
    let _slot_lock = lock_android_cd(&root, target)?;
    if owned(&folder, OWNER) && blocked(&folder)? {
        return Err(CoreError::new(
            ErrorKind::Busy,
            "Stop the machine to recover the CD change.",
        ));
    }
    machine
        .session()?
        .media(drive, image)
        .map_err(CoreError::engine)
}

impl Machine {
    /// Put `image` in the CD drive `drive`, or eject with None. A host that copies
    /// media in returns the copy as an operation; any other change is done on return.
    pub fn change_media(&self, drive: &str, image: Option<&Path>) -> CoreResult<Option<Operation>> {
        if !self.inner.shared.profile.media_copied_in {
            return self.change_media_in_place(drive, image).map(|()| None);
        }
        match image {
            Some(source) => self.replace_copied_cd(source, drive).map(Some),
            None => self.eject_copied_cd(drive).map(|()| None),
        }
    }

    fn change_media_in_place(&self, drive: &str, image: Option<&Path>) -> CoreResult<()> {
        let live = {
            let run = self.inner.run.lock().unwrap();
            self.inner.live(&run)
        };
        if live {
            if self.inner.run.lock().unwrap().phase == Phase::Editing {
                return Err(CoreError::new(ErrorKind::Busy, "The machine is busy."));
            }
            return legacy_live(&self.inner, drive, image);
        }
        let file =
            origami_machine::read_machine(self.inner.dir.path()).map_err(CoreError::machine)?;
        let found = file
            .drive
            .iter()
            .find(|d| d.name == drive && d.kind == "cdrom");
        let found = found.ok_or_else(|| {
            CoreError::new(
                ErrorKind::NotFound,
                format!("there is no CD-ROM drive {drive}"),
            )
        })?;
        let mut changes = vec![Change::DetachDrive(drive.into())];
        if let Some(image) = image {
            changes.push(Change::AttachDrive(crate::DriveRequest {
                file: image.to_path_buf(),
                kind: crate::DriveKind::Cdrom,
                bus: 0,
                target: found.target,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            }));
        }
        self.edit(&changes).map(|_| ())
    }

    /// What may be done with the CD drive now, or why not. It may tidy what an
    /// interrupted change left, so read it off the UI thread.
    pub fn cd_change(&self) -> CoreResult<CdChange> {
        let settings = self.settings()?;
        let drive = settings
            .drives
            .iter()
            .find(|d| d.kind == "cdrom")
            .map(|d| d.name.clone());
        let mut change = CdChange {
            drive,
            target: settings.cd_target,
            can_insert: false,
            can_eject: false,
            problem: None,
        };
        let problem = |kind, message: &str| {
            Some(CdProblem {
                kind,
                message: message.into(),
            })
        };
        let (editing, busy, live) = {
            let run = self.inner.run.lock().unwrap();
            let editing = run.phase == Phase::Editing;
            (
                editing,
                editing || run.operation.is_some(),
                self.inner.live(&run),
            )
        };
        // Some other long call is running: the CD change itself is not what to wait for.
        let elsewhere = || problem(CdProblemKind::Busy, super::WAIT_FOR_THE_MACHINE);
        let wait = || {
            problem(
                CdProblemKind::Busy,
                AndroidError::WaitForTheCurrentCdChange.text(),
            )
        };
        if busy {
            change.problem = if editing { wait() } else { elsewhere() };
            return Ok(change);
        }
        let power_off = || {
            problem(
                CdProblemKind::PowerOff,
                AndroidError::PowerOffTheMachineToChange.text(),
            )
        };
        let Some(drive) = change.drive.as_deref() else {
            if live {
                change.problem = power_off();
            } else if change.target.is_some() {
                change.can_insert = true;
            } else {
                change.problem = problem(
                    CdProblemKind::NoDrive,
                    super::UiString::ThisMachineHasNoCdDrive.text(),
                );
            }
            return Ok(change);
        };
        let blocked = if self.inner.shared.profile.media_copied_in {
            match self.copied_cd_change_blocked(drive) {
                Ok(blocked) => blocked,
                Err(error) if error.kind == ErrorKind::Busy => {
                    change.problem = wait();
                    return Ok(change);
                }
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        if blocked {
            change.problem = power_off();
        } else {
            change.can_insert = true;
            change.can_eject = true;
        }
        Ok(change)
    }

    fn replace_copied_cd(&self, source: &Path, drive: &str) -> CoreResult<Operation> {
        valid_source(source)?;
        let live = {
            let mut run = self.inner.run.lock().unwrap();
            if run.phase != Phase::Idle {
                return Err(CoreError::new(ErrorKind::Busy, "The machine is busy."));
            }
            let live = self.inner.live(&run);
            run.phase = Phase::Editing;
            live
        };
        let machine = self.inner.clone();
        let source = source.to_path_buf();
        let drive = drive.to_owned();
        Ok(self.spawn("Change CD", true, move |control| {
            let _editing = Editing(&machine.run);
            let result = (|| -> CoreResult<()> {
                let dir = machine.dir.path();
                let target = drive_target(dir, &drive)?;
                let root = dir.join("drives");
                if !std::fs::symlink_metadata(&root)?.is_dir() {
                    return Err(CoreError::new(
                        ErrorKind::Invalid,
                        "The machine's drives directory is invalid.",
                    ));
                }
                let _lock = lock_android_cd(&root, target)?;
                if live {
                    let session = machine.session()?;
                    let folder = prepare_live(&root, target)?;
                    if journal_value(&folder.join("pending"))?.is_some() {
                        return Err(CoreError::new(
                            ErrorKind::Busy,
                            "Stop the machine to recover the CD change.",
                        ));
                    }
                    let current = journal_value(&folder.join("current"))?;
                    let next = if current.as_deref() == Some("a") {
                        "b"
                    } else {
                        "a"
                    };
                    let candidate = folder.join(next);
                    if std::fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_dir()) {
                        if recover_owner(&candidate, CD_OWNER)? {
                            remove_candidate(&candidate, dir)?;
                        } else {
                            let _ = std::fs::remove_dir(&candidate);
                        }
                    }
                    if std::fs::symlink_metadata(&candidate).is_ok() {
                        return Err(CoreError::new(
                            ErrorKind::Busy,
                            "Stop the machine to recover the CD change.",
                        ));
                    }
                    std::fs::create_dir(&candidate)?;
                    write_owner(&candidate, CD_OWNER)?;
                    let copied = match super::super::disks::copy_into(&source, &candidate, control)
                    {
                        Ok(path) => path,
                        Err(error) => {
                            let _ = remove_candidate(&candidate, dir);
                            return Err(error);
                        }
                    };
                    #[cfg(unix)]
                    {
                        std::fs::File::open(candidate.join("drives"))?.sync_all()?;
                        std::fs::File::open(&candidate)?.sync_all()?;
                        std::fs::File::open(&folder)?.sync_all()?;
                        std::fs::File::open(&root)?.sync_all()?;
                    }
                    if let Err(error) = write_pending(&folder, next) {
                        let _ = remove_candidate(&candidate, dir);
                        return Err(error);
                    }
                    if let Err(error) = control.publish(|| Ok(())) {
                        if std::fs::remove_file(folder.join("pending")).is_ok() {
                            let _ = remove_candidate(&candidate, dir);
                        }
                        return Err(error);
                    }
                    session
                        .media(&drive, Some(&copied))
                        .map_err(CoreError::engine)?;
                    confirm_pending(&folder, next)?;
                    if let Some(old) = current.filter(|n| n == "a" || n == "b") {
                        remove_candidate(&folder.join(old), dir)?;
                    }
                    Ok(())
                } else {
                    let _edit_lock = origami_machine::control::lock_for_edit(dir, "changing a CD")
                        .map_err(CoreError::machine)?;
                    let current_file =
                        origami_machine::read_machine(dir).map_err(CoreError::machine)?;
                    let current_path = current_file
                        .drive
                        .iter()
                        .find(|d| d.name == drive)
                        .map(|d| origami_machine::resolve(dir, &d.image));
                    let a = root.join(format!(".android-cd-{target}-replacement-a"));
                    let b = root.join(format!(".android-cd-{target}-replacement-b"));
                    let folder = if current_path
                        .as_ref()
                        .and_then(|p| p.parent())
                        .and_then(Path::parent)
                        == Some(a.as_path())
                    {
                        b
                    } else {
                        a
                    };
                    if std::fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir())
                        && !owned(&folder, CD_OWNER)
                        && !recover_owner(&folder, CD_OWNER)?
                    {
                        let _ = std::fs::remove_dir(&folder);
                    }
                    remove_candidate(&folder, dir)?;
                    std::fs::create_dir(&folder)?;
                    write_owner(&folder, CD_OWNER)?;
                    let copied = match super::super::disks::copy_into(&source, &folder, control) {
                        Ok(path) => path,
                        Err(error) => {
                            let _ = remove_candidate(&folder, dir);
                            return Err(error);
                        }
                    };
                    #[cfg(unix)]
                    {
                        std::fs::File::open(folder.join("drives"))?.sync_all()?;
                        std::fs::File::open(&folder)?.sync_all()?;
                        std::fs::File::open(&root)?.sync_all()?;
                    }
                    let result = control.publish(|| {
                        let mut file =
                            origami_machine::read_machine(dir).map_err(CoreError::machine)?;
                        let found = file
                            .drive
                            .iter_mut()
                            .find(|d| d.name == drive && d.kind == "cdrom")
                            .ok_or_else(|| {
                                CoreError::new(
                                    ErrorKind::NotFound,
                                    "There is no CD drive to change.",
                                )
                            })?;
                        let old = origami_machine::resolve(dir, &found.image);
                        let path = dunce::canonicalize(&copied)?;
                        let base = dunce::canonicalize(dir)?;
                        let relative = path.strip_prefix(base).map_err(|_| {
                            CoreError::new(
                                ErrorKind::Invalid,
                                "The CD copy is outside the machine folder.",
                            )
                        })?;
                        found.image = relative
                            .components()
                            .map(|c| c.as_os_str().to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("/");
                        crate::inspect::check(machine.engine.as_ref(), dir, &file)
                            .map_err(CoreError::machine)?;
                        let text = toml::to_string_pretty(&file).map_err(|error| {
                            CoreError::new(ErrorKind::Invalid, error.to_string())
                        })?;
                        let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
                        temporary.write_all(text.as_bytes())?;
                        temporary.as_file().sync_all()?;
                        temporary
                            .persist(dir.join("machine.toml"))
                            .map_err(|error| error.error)?;
                        #[cfg(unix)]
                        std::fs::File::open(dir)?.sync_all()?;
                        if let Some(parent) = old.parent().and_then(Path::parent) {
                            if parent.parent() == Some(root.as_path())
                                && parent.file_name().is_some_and(|n| {
                                    n.to_string_lossy().starts_with(".android-cd-")
                                })
                            {
                                let _ = remove_candidate(parent, dir);
                            }
                        }
                        Ok(())
                    });
                    if let Err(error) = result {
                        let _ = remove_candidate(&folder, dir);
                        return Err(error);
                    }
                    machine.reload()?;
                    Ok(())
                }
            })();
            machine.finish_operation();
            result.map(|()| None)
        }))
    }

    fn copied_cd_change_blocked(&self, drive: &str) -> CoreResult<bool> {
        let dir = self.inner.dir.path();
        let target = drive_target(dir, drive)?;
        let root = dir.join("drives");
        let live = {
            let run = self.inner.run.lock().unwrap();
            self.inner.live(&run)
        };
        if !live {
            self.inner.claim_edit()?;
            let _editing = Editing(&self.inner.run);
            let _edit_lock = origami_machine::control::lock_for_edit(dir, "recovering a CD change")
                .map_err(CoreError::machine)?;
            let _slot_lock = lock_android_cd(&root, target)?;
            let folder = live_folder(&root, target);
            if folder.exists() {
                remove_live(&folder, dir)?;
            }
            return Ok(false);
        }
        let _slot_lock = lock_android_cd(&root, target)?;
        let folder = live_folder(&root, target);
        if !folder.exists() {
            return Ok(false);
        }
        if !owned(&folder, OWNER) && !recover_owner(&folder, OWNER)? {
            if std::fs::remove_dir(&folder).is_ok() {
                return Ok(false);
            }
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The CD recovery folder is not recognised.",
            ));
        }
        if journal_value(&folder.join("pending"))?.is_none() {
            let current = journal_value(&folder.join("current"))?;
            for name in ["a", "b"] {
                let candidate = folder.join(name);
                if current.as_deref() != Some(name) {
                    if recover_owner(&candidate, CD_OWNER)? {
                        remove_candidate(&candidate, dir)?;
                    } else {
                        let _ = std::fs::remove_dir(candidate);
                    }
                }
            }
        }
        blocked(&folder)
    }

    fn eject_copied_cd(&self, drive: &str) -> CoreResult<()> {
        let live = {
            let mut run = self.inner.run.lock().unwrap();
            if run.phase != Phase::Idle {
                return Err(CoreError::new(ErrorKind::Busy, "The machine is busy."));
            }
            let live = self.inner.live(&run);
            if live {
                run.phase = Phase::Editing;
            }
            live
        };
        if !live {
            return self.detach_copied_cd(drive);
        }
        let _editing = Editing(&self.inner.run);
        let dir = self.inner.dir.path();
        let target = drive_target(dir, drive)?;
        let root = dir.join("drives");
        let _slot_lock = lock_android_cd(&root, target)?;
        let folder = prepare_live(&root, target)?;
        if blocked(&folder)? {
            return Err(CoreError::new(
                ErrorKind::Busy,
                "Stop the machine to recover the CD change.",
            ));
        }
        let current = journal_value(&folder.join("current"))?;
        let session = self.inner.session()?;
        write_pending(&folder, "eject")?;
        session.media(drive, None).map_err(CoreError::engine)?;
        confirm_pending(&folder, "eject")?;
        if let Some(old) = current.filter(|n| n == "a" || n == "b") {
            remove_candidate(&folder.join(old), dir)?;
        }
        Ok(())
    }
}
