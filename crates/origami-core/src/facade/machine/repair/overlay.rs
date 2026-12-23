use super::*;
use origami_machine::{files::Texts, MachineFile};
use serde::{Deserialize, Serialize};
use std::os::unix::ffi::OsStrExt;

const OWNER: &[u8] = b"origami-disk-overlay-repair-v1\n";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    root: String,
    key: String,
}

fn sync_dir(path: &Path) -> CoreResult<()> {
    std::fs::File::open(path)?.sync_all()?;
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    let mut file = private_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn publish_marker(journal: &Path, name: &str, bytes: &[u8]) -> CoreResult<()> {
    let temporary = journal.join(format!("{name}.tmp"));
    write_new(&temporary, bytes)?;
    std::fs::rename(temporary, journal.join(name))?;
    sync_dir(journal)
}

fn finish_owner(folder: &Path, name: &str) -> CoreResult<bool> {
    let entries: Vec<_> = std::fs::read_dir(folder)?.collect::<std::io::Result<_>>()?;
    if entries.is_empty() {
        std::fs::remove_dir(folder)?;
        return Ok(false);
    }
    if entries.len() != 1 || entries[0].file_name() != name {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair folder is not recognised.",
        ));
    }
    let path = folder.join(name);
    let meta = std::fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.len() > OWNER.len() as u64 {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair owner is invalid.",
        ));
    }
    let bytes = std::fs::read(&path)?;
    if !OWNER.starts_with(&bytes) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair owner is invalid.",
        ));
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    file.write_all(OWNER)?;
    file.sync_all()?;
    sync_dir(folder)?;
    sync_dir(folder.parent().unwrap())?;
    Ok(true)
}

fn present(path: &Path) -> CoreResult<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn bounded(path: &Path, limit: u64) -> CoreResult<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair journal is invalid.",
        ));
    }
    Ok(std::fs::read(path)?)
}

fn exchange(a: &Path, b: &Path) -> CoreResult<()> {
    let a = std::ffi::CString::new(a.as_os_str().as_bytes())
        .map_err(|_| CoreError::new(ErrorKind::Invalid, "Invalid disk repair path."))?;
    let b = std::ffi::CString::new(b.as_os_str().as_bytes())
        .map_err(|_| CoreError::new(ErrorKind::Invalid, "Invalid disk repair path."))?;
    // SAFETY: both C strings are valid for the duration of the syscall.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn overlay_entries(folder: &Path, root: &str) -> CoreResult<Vec<PathBuf>> {
    if !std::fs::symlink_metadata(folder)?.is_dir() {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The saved disk changes are invalid.",
        ));
    }
    let allowed: &[&str] = if root == "overlays" {
        &["base.json", "disk.qcow2"]
    } else {
        &[
            "base.json",
            "diff.chd",
            "diff.chd.lock",
            "ready",
            "ready.pending",
        ]
    };
    let entries: Vec<_> = std::fs::read_dir(folder)?.collect::<std::io::Result<_>>()?;
    if entries.iter().any(|e| {
        !allowed.iter().any(|name| e.file_name() == *name)
            || !e.file_type().is_ok_and(|t| t.is_file())
    }) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The saved disk changes contain unexpected files.",
        ));
    }
    if !std::fs::symlink_metadata(folder.join("base.json"))
        .is_ok_and(|m| m.is_file() && m.len() <= 4096)
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The saved disk identity is invalid.",
        ));
    }
    if root == "overlays" && !entries.iter().any(|e| e.file_name() == "disk.qcow2") {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The saved disk changes are missing.",
        ));
    }
    if root == "iris-overlays" {
        for name in ["ready", "ready.pending"] {
            let receipt = folder.join(name);
            if present(&receipt)? && bounded(&receipt, 8)? != b"1\n" {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The saved disk receipt is invalid.",
                ));
            }
        }
        if present(&folder.join("ready"))? && !entries.iter().any(|e| e.file_name() == "diff.chd") {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The saved disk changes are missing.",
            ));
        }
    }
    Ok(entries.into_iter().map(|e| e.path()).collect())
}

fn remove_overlay(folder: &Path, root: &str) -> CoreResult<()> {
    match std::fs::symlink_metadata(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair staging folder is invalid.",
            ))
        }
    }
    let allowed: &[&str] = if root == "overlays" {
        &["base.json", "disk.qcow2", "repair-owner"]
    } else {
        &[
            "base.json",
            "diff.chd",
            "diff.chd.lock",
            "ready",
            "ready.pending",
            "repair-owner",
        ]
    };
    let entries: Vec<_> = std::fs::read_dir(folder)?.collect::<std::io::Result<_>>()?;
    if entries.iter().any(|e| {
        !allowed.iter().any(|name| e.file_name() == *name)
            || !e.file_type().is_ok_and(|t| t.is_file())
    }) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair staging folder contains unexpected files.",
        ));
    }
    if entries.iter().any(|e| e.file_name() == "repair-owner")
        && bounded(&folder.join("repair-owner"), OWNER.len() as u64)? != OWNER
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair staging folder is not recognised.",
        ));
    }
    for entry in entries.iter().filter(|e| e.file_name() != "base.json") {
        std::fs::remove_file(entry.path())?;
    }
    match std::fs::remove_file(folder.join("base.json")) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    std::fs::remove_dir(folder)?;
    sync_dir(folder.parent().unwrap())?;
    Ok(())
}

fn journal_dir(dir: &Path) -> PathBuf {
    dir.join("state/.origami-disk-repair")
}

fn overlay_paths(dir: &Path, intent: &Intent) -> CoreResult<(PathBuf, PathBuf)> {
    if !matches!(intent.root.as_str(), "overlays" | "iris-overlays")
        || intent.key.len() != 64
        || !intent
            .key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair journal is invalid.",
        ));
    }
    let parent = dir.join("state").join(&intent.root);
    if !std::fs::symlink_metadata(&parent)?.is_dir() {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk overlay directory is invalid.",
        ));
    }
    Ok((
        parent.join(&intent.key),
        parent.join(format!(".{}.repair", intent.key)),
    ))
}

fn remove_journal(journal: &Path) -> CoreResult<()> {
    for name in ["probe-a", "probe-b"] {
        let probe = journal.join(name);
        match std::fs::symlink_metadata(&probe) {
            Ok(meta) if meta.is_dir() => {
                std::fs::remove_dir(probe)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(CoreError::new(
                    ErrorKind::Invalid,
                    "The disk repair probe is invalid.",
                ))
            }
            Err(error) => return Err(error.into()),
        }
    }
    for entry in std::fs::read_dir(journal)? {
        let entry = entry?;
        if ![
            "owner",
            "intent",
            "intent.tmp",
            "old-config",
            "new-config",
            "old-base",
            "new-base",
            "cleanup",
            "cleanup.tmp",
            "ready",
            "ready.tmp",
            "publish-config",
        ]
        .iter()
        .any(|n| entry.file_name() == *n)
            || !entry.file_type()?.is_file()
        {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair journal contains unexpected files.",
            ));
        }
    }
    for name in [
        "old-config",
        "new-config",
        "old-base",
        "new-base",
        "ready.tmp",
        "ready",
        "intent.tmp",
        "intent",
        "cleanup.tmp",
        "cleanup",
        "publish-config",
        "owner",
    ] {
        match std::fs::remove_file(journal.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    std::fs::remove_dir(journal)?;
    sync_dir(journal.parent().unwrap())
}

pub(super) fn reconcile(dir: &Path) -> CoreResult<()> {
    let journal = journal_dir(dir);
    match std::fs::symlink_metadata(&journal) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair journal is invalid.",
            ))
        }
        Err(e) => return Err(e.into()),
    }
    let owner_path = journal.join("owner");
    if bounded(&owner_path, OWNER.len() as u64).ok().as_deref() != Some(OWNER)
        && !finish_owner(&journal, "owner")?
    {
        return Ok(());
    }
    let entries: Vec<_> = std::fs::read_dir(&journal)?.collect::<std::io::Result<_>>()?;
    if entries.len() == 1 && entries[0].file_name() == "owner" {
        return remove_journal(&journal);
    }
    if present(&journal.join("cleanup"))? {
        if bounded(&journal.join("cleanup"), 8)? != b"done\n" {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair cleanup record is invalid.",
            ));
        }
        if present(&journal.join("intent"))? {
            let intent: Intent = serde_json::from_slice(&bounded(&journal.join("intent"), 4096)?)
                .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
            let (_, staged) = overlay_paths(dir, &intent)?;
            remove_overlay(&staged, &intent.root)?;
        }
        return remove_journal(&journal);
    }
    if !present(&journal.join("ready"))? {
        let mut staged_to_remove = None;
        if present(&journal.join("intent"))? {
            let intent: Intent = serde_json::from_slice(&bounded(&journal.join("intent"), 4096)?)
                .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
            let (_, staged) = overlay_paths(dir, &intent)?;
            if present(&staged)? {
                let owner = staged.join("repair-owner");
                if present(&owner)? {
                    if bounded(&owner, OWNER.len() as u64).ok().as_deref() != Some(OWNER)
                        && !finish_owner(&staged, "repair-owner")?
                    {
                        return remove_journal(&journal);
                    }
                    let allowed: &[&str] = if intent.root == "overlays" {
                        &["base.json", "disk.qcow2", "repair-owner"]
                    } else {
                        &[
                            "base.json",
                            "diff.chd",
                            "diff.chd.lock",
                            "ready",
                            "ready.pending",
                            "repair-owner",
                        ]
                    };
                    for entry in std::fs::read_dir(&staged)? {
                        let entry = entry?;
                        if !allowed.iter().any(|name| entry.file_name() == *name)
                            || !entry.file_type()?.is_file()
                        {
                            return Err(CoreError::new(
                                ErrorKind::Invalid,
                                "The disk repair staging folder contains unexpected files.",
                            ));
                        }
                    }
                    staged_to_remove = Some((staged, intent.root));
                } else {
                    std::fs::remove_dir(&staged)?;
                }
            }
        }
        if present(&journal.join("cleanup.tmp"))? {
            std::fs::remove_file(journal.join("cleanup.tmp"))?;
        }
        publish_marker(&journal, "cleanup", b"done\n")?;
        if let Some((staged, root)) = staged_to_remove {
            remove_overlay(&staged, &root)?;
        }
        return remove_journal(&journal);
    }
    if bounded(&journal.join("ready"), 8)? != b"ready\n" {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk repair journal is invalid.",
        ));
    }
    let intent: Intent = serde_json::from_slice(&bounded(&journal.join("intent"), 4096)?)
        .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
    let (live, staged) = overlay_paths(dir, &intent)?;
    let stage_owner = staged.join("repair-owner");
    if std::fs::symlink_metadata(&stage_owner).is_ok() {
        if bounded(&stage_owner, OWNER.len() as u64)? != OWNER {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair staging folder is not recognised.",
            ));
        }
        std::fs::remove_file(stage_owner)?;
        sync_dir(&staged)?;
    }
    let old_config = read_config(&journal.join("old-config"))?;
    let new_config = read_config(&journal.join("new-config"))?;
    let old_base = bounded(&journal.join("old-base"), 4096)?;
    let new_base = bounded(&journal.join("new-base"), 4096)?;
    // As each would be written: an earlier format's file reads differently.
    let current_config = origami_machine::read_machine(dir)
        .and_then(|file| Texts::of(&file))
        .map_err(CoreError::machine)?;
    let want = if current_config == old_config {
        &old_base
    } else if current_config == new_config {
        &new_base
    } else {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The machine settings changed during disk repair.",
        ));
    };
    overlay_entries(&live, &intent.root)?;
    let current_base = bounded(&live.join("base.json"), 4096)?;
    if &current_base != want {
        overlay_entries(&staged, &intent.root)?;
        let expected_other = if want == &old_base {
            &new_base
        } else {
            &old_base
        };
        if &current_base != expected_other || bounded(&staged.join("base.json"), 4096)? != *want {
            return Err(CoreError::new(
                ErrorKind::Invalid,
                "The disk repair overlay does not match its journal.",
            ));
        }
        exchange(&live, &staged)?;
        sync_dir(live.parent().unwrap())?;
    }
    sync_dir(dir)?;
    sync_dir(live.parent().unwrap())?;
    if present(&journal.join("cleanup.tmp"))? {
        std::fs::remove_file(journal.join("cleanup.tmp"))?;
    }
    publish_marker(&journal, "cleanup", b"done\n")?;
    remove_overlay(&staged, &intent.root)?;
    remove_journal(&journal)
}

fn config_bytes(file: &MachineFile) -> origami_machine::Result<Vec<u8>> {
    Ok(toml::to_string(&Texts::of(file)?)?.into_bytes())
}

/// The machine a journal recorded. An earlier release's journal holds the
/// machine.toml of its time.
fn read_config(path: &Path) -> CoreResult<Texts> {
    let text = String::from_utf8(bounded(path, 262144)?)
        .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
    match toml::from_str::<Texts>(&text) {
        Ok(texts) => texts.parse(),
        Err(_) => MachineFile::parse(&text),
    }
    .and_then(|file| Texts::of(&file))
    .map_err(CoreError::machine)
}

fn copy_overlay_file(source: &Path, destination: &Path, control: &OpControl) -> CoreResult<()> {
    let meta = std::fs::symlink_metadata(source)?;
    if !meta.is_file() {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The saved disk changes are invalid.",
        ));
    }
    let mut input = std::fs::File::open(source)?;
    let mut output = private_file(destination)?;
    let mut bytes = vec![0u8; 4 << 20];
    let mut count = 0u64;
    loop {
        if control.is_cancelled() {
            return Err(CoreError::new(
                ErrorKind::Cancelled,
                "Disk repair was cancelled.",
            ));
        }
        let n = input.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        if n as u64 > meta.len().saturating_sub(count) {
            return Err(CoreError::new(
                ErrorKind::Io,
                "The saved disk changes changed while copying.",
            ));
        }
        output.write_all(&bytes[..n])?;
        count = count.checked_add(n as u64).ok_or_else(|| {
            CoreError::new(ErrorKind::Invalid, "The saved disk changes are too large.")
        })?;
    }
    if count != meta.len() || input.metadata()?.len() != meta.len() {
        return Err(CoreError::new(
            ErrorKind::Io,
            "The saved disk changes changed while copying.",
        ));
    }
    output.sync_all()?;
    Ok(())
}

pub(super) fn repair_overlay(
    machine: &MachineInner,
    original: &origami_machine::MachineFile,
    updated: &origami_machine::MachineFile,
    index: usize,
    base: &Path,
    control: &OpControl,
) -> CoreResult<bool> {
    use origami_machine::protected_media::BaseIdentity;
    let dir = machine.dir.path();
    let drive = &original.drive[index];
    let old_path = origami_machine::resolve(dir, &drive.image);
    let slot = format!("{}:{}", drive.bus, drive.target);
    let legacy = format!("{slot}:{}", drive.name);
    let keys = [
        origami_machine::sha256_hex(slot.as_bytes()),
        origami_machine::sha256_hex(legacy.as_bytes()),
    ];
    let mut found = Vec::new();
    for root in ["overlays", "iris-overlays"] {
        for key in &keys {
            let path = dir.join("state").join(root).join(key);
            match std::fs::symlink_metadata(&path) {
                Ok(_) => found.push((root, key.clone(), path)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    if found.len() > 1 {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The disk has conflicting saved changes.",
        ));
    }
    let Some((root, key, live)) = found.pop() else {
        return Ok(false);
    };
    if base.extension().and_then(|e| e.to_str()) != Some("chd") {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "Choose the original CHD disk for its saved changes.",
        ));
    }
    let entries = overlay_entries(&live, root)?;
    let old_base = bounded(&live.join("base.json"), 4096)?;
    let old: BaseIdentity = serde_json::from_slice(&old_base)
        .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
    if old.path != old_path {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The saved changes refer to a different disk.",
        ));
    }
    let rebound = old
        .rebind_copy_checked(base, base, || {
            if control.is_cancelled() {
                Err("cancelled".into())
            } else {
                Ok(())
            }
        })
        .map_err(|e| {
            if control.is_cancelled() {
                CoreError::new(ErrorKind::Cancelled, "Disk repair was cancelled.")
            } else {
                CoreError::machine(e)
            }
        })?;
    let new_base = serde_json::to_vec(&rebound)
        .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?;
    let old_config = origami_machine::read_machine(dir)
        .and_then(|file| config_bytes(&file))
        .map_err(CoreError::machine)?;
    let new_config = config_bytes(updated).map_err(CoreError::machine)?;
    if old_config.len().max(new_config.len()) > 262144 {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "The machine settings are too large.",
        ));
    }
    let journal = journal_dir(dir);
    let intent = Intent {
        root: root.into(),
        key,
    };
    let (_, staged) = overlay_paths(dir, &intent)?;
    if std::fs::symlink_metadata(&staged).is_ok() {
        return Err(CoreError::new(
            ErrorKind::Busy,
            "A disk repair is already pending.",
        ));
    }
    private_dir(&journal)?;
    write_new(&journal.join("owner"), OWNER)?;
    sync_dir(&journal)?;
    sync_dir(journal.parent().unwrap())?;
    let result = (|| -> CoreResult<()> {
        let a = journal.join("probe-a");
        let b = journal.join("probe-b");
        private_dir(&a)?;
        private_dir(&b)?;
        exchange(&a, &b)?;
        std::fs::remove_dir(a)?;
        std::fs::remove_dir(b)?;
        publish_marker(
            &journal,
            "intent",
            &serde_json::to_vec(&intent)
                .map_err(|e| CoreError::new(ErrorKind::Invalid, e.to_string()))?,
        )?;
        private_dir(&staged)?;
        write_new(&staged.join("repair-owner"), OWNER)?;
        sync_dir(&staged)?;
        sync_dir(staged.parent().unwrap())?;
        for path in entries {
            let name = path.file_name().unwrap();
            copy_overlay_file(&path, &staged.join(name), control)?;
        }
        std::fs::remove_file(staged.join("base.json"))?;
        write_new(&staged.join("base.json"), &new_base)?;
        if root == "overlays" {
            machine
                .engine()
                .rebind_imported_overlay(&staged.join("disk.qcow2"), &old.path, base)
                .map_err(CoreError::engine)?;
            std::fs::File::open(staged.join("disk.qcow2"))?.sync_all()?;
        }
        sync_dir(&staged)?;
        write_new(&journal.join("old-config"), &old_config)?;
        write_new(&journal.join("new-config"), &new_config)?;
        write_new(&journal.join("old-base"), &old_base)?;
        write_new(&journal.join("new-base"), &new_base)?;
        publish_marker(&journal, "ready", b"ready\n")?;
        control.publish(|| Ok(()))?;
        std::fs::remove_file(staged.join("repair-owner"))?;
        sync_dir(&staged)?;
        exchange(&live, &staged)?;
        sync_dir(live.parent().unwrap())?;
        origami_machine::write_machine(dir, updated).map_err(CoreError::machine)?;
        reconcile(dir)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = reconcile(dir);
    }
    result.map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrecognised_staging_contents_are_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let key = "b".repeat(64);
        let parent = dir.join("state/overlays");
        let journal = journal_dir(dir);
        let staged = parent.join(format!(".{key}.repair"));
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(journal.join("owner"), OWNER).unwrap();
        std::fs::write(
            journal.join("intent"),
            serde_json::to_vec(&Intent {
                root: "overlays".into(),
                key,
            })
            .unwrap(),
        )
        .unwrap();
        std::fs::write(staged.join("repair-owner"), OWNER).unwrap();
        std::fs::write(staged.join("unrecognised"), b"keep").unwrap();
        assert!(reconcile(dir).is_err());
        assert_eq!(std::fs::read(staged.join("unrecognised")).unwrap(), b"keep");
        assert!(journal.exists());
    }

    #[test]
    fn interrupted_cleanup_finishes_without_touching_live_guest_writes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let key = "c".repeat(64);
        let parent = dir.join("state/overlays");
        let journal = journal_dir(dir);
        let live = parent.join(&key);
        let staged = parent.join(format!(".{key}.repair"));
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::create_dir_all(&live).unwrap();
        std::fs::create_dir(&staged).unwrap();
        std::fs::write(journal.join("owner"), OWNER).unwrap();
        std::fs::write(
            journal.join("intent"),
            serde_json::to_vec(&Intent {
                root: "overlays".into(),
                key,
            })
            .unwrap(),
        )
        .unwrap();
        std::fs::write(journal.join("cleanup"), b"done\n").unwrap();
        std::fs::write(staged.join("base.json"), b"old").unwrap();
        std::fs::write(live.join("disk.qcow2"), b"guest writes").unwrap();
        reconcile(dir).unwrap();
        assert_eq!(
            std::fs::read(live.join("disk.qcow2")).unwrap(),
            b"guest writes"
        );
        assert!(!staged.exists());
        assert!(!journal.exists());
    }

    #[test]
    fn interrupted_exchange_rolls_back_when_config_is_old_and_finishes_when_new() {
        // An earlier release's journal holds each machine.toml as it was.
        let format5 = |image: &str| {
            format!(
                "format = 5\n[machine]\nmodel = \"o\"\ntopology = \"o\"\nnodes = 1\n\
                 cpus_per_node = 1\nmemory_per_node = \"1MiB\"\n[[drive]]\nname = \"system\"\n\
                 type = \"disk\"\nbus = 0\ntarget = 1\nimage = \"{image}\"\n[engine]\nid = \"qemu\"\n"
            )
        };
        let settings = [format5("old.chd"), format5("new.chd")];
        for (committed, earlier) in [(false, false), (true, false), (false, true), (true, true)] {
            let [old, new] = settings.each_ref().map(|text| {
                let file = MachineFile::parse(text).unwrap();
                let bytes = config_bytes(&file).unwrap();
                if earlier {
                    text.clone().into_bytes()
                } else {
                    bytes
                }
            });
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            let key = "a".repeat(64);
            let parent = dir.join("state/overlays");
            let journal = journal_dir(dir);
            let live = parent.join(&key);
            let staged = parent.join(format!(".{key}.repair"));
            std::fs::create_dir_all(&journal).unwrap();
            std::fs::create_dir_all(&live).unwrap();
            std::fs::create_dir(&staged).unwrap();
            let (live_base, staged_base) = if committed {
                (b"old".as_slice(), b"new".as_slice())
            } else {
                (b"new".as_slice(), b"old".as_slice())
            };
            std::fs::write(live.join("base.json"), live_base).unwrap();
            std::fs::write(live.join("disk.qcow2"), b"guest writes").unwrap();
            std::fs::write(staged.join("base.json"), staged_base).unwrap();
            std::fs::write(staged.join("disk.qcow2"), b"guest writes").unwrap();
            // The machine is in the earlier format until the repair writes it.
            std::fs::write(dir.join("machine.toml"), &settings[0]).unwrap();
            if committed {
                let current = MachineFile::parse(&settings[1]).unwrap();
                origami_machine::write_machine(dir, &current).unwrap();
            }
            for (name, data) in [
                ("owner", OWNER),
                ("old-config", old.as_slice()),
                ("new-config", new.as_slice()),
                ("old-base", b"old"),
                ("new-base", b"new"),
            ] {
                std::fs::write(journal.join(name), data).unwrap();
            }
            std::fs::write(
                journal.join("intent"),
                serde_json::to_vec(&Intent {
                    root: "overlays".into(),
                    key,
                })
                .unwrap(),
            )
            .unwrap();
            std::fs::write(journal.join("ready"), b"ready\n").unwrap();
            reconcile(dir).unwrap();
            assert_eq!(
                std::fs::read(live.join("base.json")).unwrap(),
                if committed { b"new" } else { b"old" }
            );
            assert_eq!(
                std::fs::read(live.join("disk.qcow2")).unwrap(),
                b"guest writes"
            );
            assert!(!journal.exists());
            assert!(!staged.exists());
        }
    }
}
