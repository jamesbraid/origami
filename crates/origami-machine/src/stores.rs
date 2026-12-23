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

/// The firmware images that create a machine's stores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareSet {
    pub boot_prom: PathBuf,
    pub io_prom: Option<PathBuf>,
}
