//! A machine's directory and the places in it.

use crate::Drive;
use std::path::{Path, PathBuf};

/// The directory a machine lives in: `machine.toml`, `state/`, `drives/`
/// and `logs/`. Holding one says nothing about whether it exists yet.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MachineDir(PathBuf);

impl MachineDir {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Where the machine's stores go.
    pub fn state(&self) -> PathBuf {
        self.0.join("state")
    }

    pub fn drives(&self) -> PathBuf {
        self.0.join("drives")
    }

    pub fn logs(&self) -> PathBuf {
        self.0.join("logs")
    }

    /// `value` as the machine file means it: relative to this directory
    /// unless absolute.
    pub fn resolve(&self, value: &str) -> PathBuf {
        crate::resolve(&self.0, value)
    }

    /// Whether guest writes to `drive` are held outside its image: in an
    /// overlay under `folder`, or in a file beside the image with one of the
    /// `suffixes`. What cannot be looked at counts as there.
    pub fn holds_writes(&self, folder: &str, suffixes: &[&str], drive: &Drive) -> bool {
        let there = |path: PathBuf| match path.symlink_metadata() {
            Ok(_) => true,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        };
        let slot = format!("{}:{}", drive.bus, drive.target);
        let overlays = [format!("{slot}:{}", drive.name), slot].map(|key| {
            let name = crate::sha256_hex(key.as_bytes());
            [format!(".{name}.pending"), name]
        });
        let root = self.state().join(folder);
        let image = self.resolve(&drive.image).into_os_string();
        let beside = |suffix: &&str| {
            let mut path = image.clone();
            path.push(suffix);
            there(path.into())
        };
        overlays
            .into_iter()
            .flatten()
            .any(|name| there(root.join(name)))
            || (!drive.image.is_empty() && suffixes.iter().any(beside))
    }
}

impl AsRef<Path> for MachineDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
