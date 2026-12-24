//! A machine's stores: the files under `state/` that hold its flash and
//! NVRAM, and what an engine does to create them.

use crate::describe::Store;
use crate::files;
use crate::{Build, MachineFile, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// What creating or rebuilding a machine's stores needs from its engine.
pub trait StorePreparer {
    /// The id of the engine the machines made with these stores run on.
    fn engine_id(&self) -> String {
        crate::model::QEMU_ENGINE.into()
    }

    /// The boot and IO PROM images that create `build`'s stores: the
    /// files given, else verified downloads of the kinds the configuration reads.
    fn firmware(
        &self,
        build: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<(PathBuf, Option<PathBuf>)>;

    /// A copy of `boot_prom` in the form the engine's creation step reads,
    /// for a configuration whose published image is not that form; None when the
    /// image is used as it is.
    fn stage_boot_prom(
        &self,
        build: &Build,
        boot_prom: &Path,
    ) -> Result<Option<tempfile::TempPath>>;

    /// Write every store of `build` into `state`, or none.
    fn create_stores(
        &self,
        build: &Build,
        boot_prom: &Path,
        io_prom: Option<&Path>,
        state: &Path,
    ) -> Result<()>;
}

pub fn state_path(dir: &Path, item: &Store) -> PathBuf {
    dir.join("state").join(item.file())
}

/// Origami never rebuilds missing storage: a flash file holds the guest's
/// own PROM updates and settings, which the original images cannot restore.
pub fn check_state(dir: &Path, build: &Build) -> Result<()> {
    for item in &build.stores {
        let path = state_path(dir, item);
        if !path.is_file() {
            under_other_name(dir, item)?;
            if item.replaceable() {
                let prom = if item.is_prom() { " --prom FILE" } else { "" };
                return Err(format!(
                    "missing machine state {}. Add it with origami config upgrade -m {}{prom}",
                    path.display(),
                    dir.display()
                )
                .into());
            }
            return Err(format!(
                "missing machine state {}. Restore it from a backup, or create a new machine \
                 with origami create and attach this machine's disks",
                path.display()
            )
            .into());
        }
    }
    Ok(())
}

/// Refuse a new file for a part that has one under the name it takes where
/// machine.toml lists the modules, or where it does not.
pub fn under_other_name(dir: &Path, item: &Store) -> Result<()> {
    let state = dir.join("state");
    let (file, other) = (item.file(), item.other_file());
    if other == file || !state.join(&other).is_file() {
        return Ok(());
    }
    Err(format!(
        "{} has {other} and not {file}, which is what machine.toml calls that part; rename it",
        state.display()
    )
    .into())
}

/// The stores of `build` the machine in `dir` has no file for.
pub fn missing<'a>(dir: &Path, build: &'a Build) -> Vec<&'a Store> {
    let lacks = |item: &&Store| !state_path(dir, item).is_file();
    build.stores.iter().filter(lacks).collect()
}

/// Create only the stores `missing` names. The engine makes a whole set in
/// `staging`, a name under the machine directory, and these move out of it.
pub fn add(
    stores: &dyn StorePreparer,
    dir: &Path,
    build: &Build,
    missing: &[&Store],
    staging: &str,
    proms: (Option<&Path>, Option<&Path>),
) -> Result<()> {
    let missing: Vec<_> = missing.iter().map(|item| (*item, item.file())).collect();
    add_as(stores, dir, build, &missing, staging, proms)
}

/// [`add`], with the name under `state/` that each store gets.
pub fn add_as(
    stores: &dyn StorePreparer,
    dir: &Path,
    build: &Build,
    missing: &[(&Store, String)],
    staging: &str,
    (boot_prom, io_prom): (Option<&Path>, Option<&Path>),
) -> Result<()> {
    let staging = dir.join(staging);
    // Left by an interrupted run.
    let _ = std::fs::remove_dir_all(&staging);
    if missing.is_empty() {
        return Ok(());
    }
    // The engine reads the PROMs before it writes anything, whether or not
    // these files depend on them.
    let (boot_prom, io_prom) = stores.firmware(build, boot_prom, io_prom)?;
    let result = (|| -> Result<()> {
        stores.create_stores(build, &boot_prom, io_prom.as_deref(), &staging)?;
        std::fs::create_dir_all(dir.join("state"))?;
        for (item, name) in missing {
            let to = dir.join("state").join(name);
            std::fs::rename(staging.join(item.file()), to)?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Files that take other names when the machine beside them changes.
#[derive(Deserialize, Serialize)]
struct Moves {
    /// The digest of the machine.toml that has the old names.
    old: Option<String>,
    /// Each file under `state/` by its old and its new name.
    files: Vec<(String, String)>,
}

/// What a change that renames files says of itself until it is done.
pub(crate) fn moves_path(dir: &Path) -> PathBuf {
    dir.join("state").join("moving.json")
}

/// The names the stores of `old` take where its modules are listed, those of a
/// module taken out too. `moved` has each module's old and new location.
pub fn renames(old: &Build, moved: &[(String, String)]) -> Vec<(String, String)> {
    let named = |store: &Store| {
        let file = store.listed_file();
        let to = moved
            .iter()
            .find(|(from, _)| store.at.as_ref() == Some(from));
        let to = to.map(|(from, to)| format!("{to}{}", &file[from.len()..]));
        (store.file(), to.unwrap_or(file))
    };
    let names = old.stores.iter().map(named);
    names.filter(|(from, to)| from != to).collect()
}

/// Where the tests stop the process.
#[cfg(not(test))]
pub(crate) fn step() {}
#[cfg(test)]
pub(crate) use crate::test_support::step;

/// What a file waits under for its new name, which another may still have.
fn waiting(to: &str) -> String {
    format!("{to}.moved")
}

/// Write `file` as the machine in `dir`, whose stores then have the names the
/// second of each `files` gives. [`settle`] finishes or undoes one cut short.
pub fn move_and_write(dir: &Path, file: &MachineFile, files: Vec<(String, String)>) -> Result<()> {
    let staged = files::Staged::new(dir, file)?;
    let state = dir.join("state");
    for (index, (from, to)) in files.iter().enumerate() {
        if !state.join(from).is_file() {
            return Err(format!("missing machine state {}", state.join(from).display()).into());
        }
        let taken = files[..index].iter().any(|(_, other)| other == to);
        let leaves = files.iter().any(|(other, _)| other == to);
        if taken || (state.join(to).exists() && !leaves) {
            return Err(format!(
                "{} is in the way: it is what a module that was taken out held. Move it aside",
                state.join(to).display()
            )
            .into());
        }
    }
    if files.is_empty() {
        return staged.publish();
    }
    let old = machine_digest(dir);
    let moves = Moves { old, files };
    let journal = tempfile::NamedTempFile::new_in(&state)?;
    serde_json::to_writer(journal.as_file(), &moves)?;
    journal.as_file().sync_all()?;
    journal.persist(moves_path(dir)).map_err(|e| e.error)?;
    sync_dir(&state)?;
    step();
    let result = (|| {
        for (from, to) in &moves.files {
            let (from, to) = (state.join(from), state.join(waiting(to)));
            // Not every filesystem has links.
            if fs::hard_link(&from, &to).is_err() {
                fs::copy(&from, &to)?;
                fs::File::open(&to)?.sync_all()?;
            }
            step();
        }
        sync_dir(&state)?;
        staged.publish()
    })();
    settle(dir)?;
    result
}

fn machine_digest(dir: &Path) -> Option<String> {
    let text = fs::read(dir.join(files::MACHINE)).ok()?;
    Some(crate::sha256_hex(&text))
}

fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Finish a [`move_and_write`] that got as far as the machine, or undo one
/// that did not. Until then the machine's files have the wrong names.
pub(crate) fn settle(dir: &Path) -> Result<()> {
    let journal = moves_path(dir);
    let Ok(text) = fs::read(&journal) else {
        return Ok(());
    };
    let moves: Moves = serde_json::from_slice(&text)?;
    let state = dir.join("state");
    let remove = |name: &str| match fs::remove_file(state.join(name)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => {
            step();
            Ok(())
        }
    };
    // Someone may have edited machine.toml since, so its digest alone does not do.
    if machine_digest(dir) == moves.old || files::staged(dir, files::MACHINE).exists() {
        for (_, to) in &moves.files {
            remove(&waiting(to))?;
        }
        return Ok(fs::remove_file(journal)?);
    }
    for (_, to) in &moves.files {
        match fs::rename(state.join(waiting(to)), state.join(to)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => step(),
        }
    }
    sync_dir(&state)?;
    let stays = |name: &String| moves.files.iter().any(|(_, to)| to == name);
    for (from, _) in moves.files.iter().filter(|(from, _)| !stays(from)) {
        remove(from)?;
    }
    Ok(fs::remove_file(journal)?)
}

/// The firmware images that create a machine's stores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareSet {
    pub boot_prom: PathBuf,
    pub io_prom: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Origin 200 of two modules, listing them or not, and what it is built as.
    fn origin200(listed: bool) -> (MachineFile, Build) {
        let machines = crate::test_machines();
        let build = machines
            .configuration(&"origin200.2-2".parse().unwrap())
            .unwrap();
        let machine =
            crate::model::Machine::from_build(&build, None, None, vec![], Default::default());
        let mut file = machine.to_file();
        if listed {
            file.machine.nodes.clear();
            file.machine.modules = build.modules;
        }
        let build = machines.build(&file.machine).unwrap();
        (file, build)
    }

    #[test]
    fn a_part_with_a_file_under_its_other_name_is_not_given_a_new_one() {
        let root = tempfile::tempdir().unwrap();
        let (_, short) = origin200(false);
        let (_, listed) = origin200(true);
        fs::create_dir(root.path().join("state")).unwrap();
        for item in &short.stores {
            fs::write(state_path(root.path(), item), "").unwrap();
        }
        check_state(root.path(), &short).unwrap();
        let error = check_state(root.path(), &listed).unwrap_err().to_string();
        let names = "has node0-flash.raw and not 1-node0-flash.raw";
        assert!(error.contains(names), "{error}");
    }

    /// The change `name` is: the machine before and after, and the files that
    /// take other names.
    fn change(name: &str) -> (MachineFile, MachineFile, Vec<(String, String)>) {
        let (short, build) = origin200(false);
        let (mut new, _) = origin200(true);
        let mut files = renames(&build, &[]);
        // Files that take each other's names.
        if name == "swap" {
            new = short.clone();
            new.machine.memory_per_node = "1024MiB".into();
            let [a, b] = ["node0-flash.raw", "node1-flash.raw"].map(String::from);
            files = vec![(a.clone(), b.clone()), (b, a)];
        }
        (short, new, files)
    }

    #[test]
    fn a_change_of_names_stopped_at_any_step_keeps_every_store() {
        const DIR: &str = "ORIGAMI_TEST_MOVE";
        const CHANGE: &str = "ORIGAMI_TEST_CHANGE";
        if let Some(dir) = std::env::var_os(DIR) {
            let (_, new, files) = change(&std::env::var(CHANGE).unwrap());
            return move_and_write(Path::new(&dir), &new, files).unwrap();
        }
        for name in ["list", "swap"] {
            let (old, new, files) = change(name);
            let stores = origin200(false).1.stores;
            let mut stops = 0;
            loop {
                let root = tempfile::tempdir().unwrap();
                let dir = root.path();
                files::write_machine(dir, &old).unwrap();
                fs::create_dir(dir.join("state")).unwrap();
                for item in &stores {
                    fs::write(state_path(dir, item), item.file()).unwrap();
                }
                let done = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "stores::tests::a_change_of_names_stopped_at_any_step_keeps_every_store",
                    ])
                    .env(DIR, dir)
                    .env(CHANGE, name)
                    .env(crate::test_support::STOP_AFTER, stops.to_string())
                    .output()
                    .unwrap()
                    .status
                    .success();
                // The next reader or editor finds the old machine or the new one.
                if stops % 2 == 0 {
                    drop(crate::control::lock_for_edit(dir, "changing it").unwrap());
                    assert!(!moves_path(dir).exists());
                }
                let now = crate::read_machine(dir).unwrap().machine;
                assert!(now == new.machine || (!done && now == old.machine));
                for item in &stores {
                    let had = item.file();
                    let named = files.iter().find(|(from, _)| *from == had);
                    let named = named.filter(|_| now == new.machine).map(|(_, to)| to);
                    let path = dir.join("state").join(named.unwrap_or(&had));
                    assert_eq!(fs::read_to_string(path).unwrap(), had, "{name} {stops}");
                }
                let left = fs::read_dir(dir.join("state")).unwrap();
                let left = left.map(|entry| entry.unwrap().file_name());
                let left = left.filter(|name| name != "machine.lock").count();
                assert_eq!(left, stores.len(), "{name} {stops}");
                if done {
                    break;
                }
                stops += 1;
            }
            assert!(stops >= 7, "{stops}");
        }
    }
}
