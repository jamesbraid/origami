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

    /// Where guest writes to `drive` are held under `folder`, or beside its
    /// image with one of `suffixes`.
    pub fn guest_writes(&self, folder: &str, suffixes: &[&str], drive: &Drive) -> Vec<PathBuf> {
        let slot = format!("{}:{}", drive.bus, drive.target);
        let overlays = [format!("{slot}:{}", drive.name), slot].map(|key| {
            let name = crate::sha256_hex(key.as_bytes());
            [format!(".{name}.pending"), name]
        });
        let root = self.state().join(folder);
        let overlays = overlays.into_iter().flatten().map(|name| root.join(name));
        let suffixes = suffixes.iter().filter(|_| !drive.image.is_empty());
        let beside = suffixes.map(|suffix| with_suffix(&self.resolve(&drive.image), suffix));
        overlays.chain(beside).filter(|path| there(path)).collect()
    }

    /// Where the iris built into Origami looks for guest writes to `drive`: beside
    /// its image, or in the machine's state.
    pub fn linked_iris_writes(&self, drive: &Drive) -> Vec<PathBuf> {
        let mut writes = self.guest_writes("iris-overlays", &[".diff.chd", ".overlay"], drive);
        writes.extend(self.shared_iris_writes(drive));
        writes
    }

    /// The writes to a raw image, which every iris keeps in one file once it has a
    /// record of the image they belong to.
    fn shared_iris_writes(&self, drive: &Drive) -> Option<PathBuf> {
        let link = self.iris_disk_link(drive);
        let writes = with_suffix(&link, ".overlay");
        let known = there(&iris_disk_record(&link)) && there(&writes);
        (drive.overlay && known && !crate::is_chd(&link)).then_some(writes)
    }

    /// The link through which an iris of the user's own gets an overlay disk, so
    /// that it writes beside the link and not beside the image.
    pub fn iris_disk_link(&self, drive: &Drive) -> PathBuf {
        let extension = Path::new(&drive.image).extension();
        let extension = extension.and_then(|e| e.to_str()).unwrap_or("raw");
        let number = drive.bus * 16 + drive.target;
        let disks = self.state().join("disks");
        disks.join(format!("disk-{number}.{extension}"))
    }

    /// Where such an iris holds guest writes to `drive`, whatever image the drive had
    /// then. Leaves out what an iris that is `built_in` reads and reports itself.
    pub fn external_iris_writes(&self, drive: &Drive, built_in: bool) -> Vec<PathBuf> {
        let disks = || vec![self.state().join("disks")];
        let mut writes = crate::iris_disk_writes(self.path(), drive).unwrap_or_else(|_| disks());
        let shared = built_in.then(|| self.shared_iris_writes(drive)).flatten();
        writes.retain(|path| Some(path) != shared.as_ref());
        writes
    }
}

/// Where the image that iris's writes beside `link` belong to is recorded.
pub fn iris_disk_record(link: &Path) -> PathBuf {
    with_suffix(link, ".base").join("base.json")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// What cannot be looked at counts as there.
fn there(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

impl AsRef<Path> for MachineDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
