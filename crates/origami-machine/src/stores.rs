//! A machine's stores: the files under `state/` that hold its flash and
//! NVRAM, and what an engine does to create them.

use crate::describe::Store;
use crate::{Build, Result};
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
    dir.join("state").join(format!("{}.raw", item.name))
}

/// Origami never rebuilds missing storage: a flash file holds the guest's
/// own PROM updates and settings, which the original images cannot restore.
pub fn check_state(dir: &Path, build: &Build) -> Result<()> {
    for item in &build.stores {
        let path = state_path(dir, item);
        if !path.is_file() {
            // A pipe's flash holds nothing a new one cannot start with.
            if item.initial == "kona-flash" {
                return Err(format!(
                    "missing machine state {}. Add it with origami upgrade {}",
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

/// The stores of `build` the machine in `dir` has no file for.
pub fn missing<'a>(dir: &Path, build: &'a Build) -> Vec<&'a Store> {
    let lacks = |item: &&Store| !state_path(dir, item).is_file();
    build.stores.iter().filter(lacks).collect()
}

/// Create the stores `missing` names, as `create` would have made them, and
/// leave every other file alone. The engine makes a whole set in `staging`,
/// a name under the machine directory, and only these move out of it.
pub fn add(
    stores: &dyn StorePreparer,
    dir: &Path,
    build: &Build,
    missing: &[&Store],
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
        for item in missing {
            let to = state_path(dir, item);
            std::fs::rename(staging.join(format!("{}.raw", item.name)), to)?;
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// The firmware images that create a machine's stores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareSet {
    pub boot_prom: PathBuf,
    pub io_prom: Option<PathBuf>,
}
