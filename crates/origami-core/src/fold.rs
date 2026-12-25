//! Write a disk's image, together with what the guest wrote outside it, to a
//! new raw image, which every engine reads. The files it reads stay as they are.

use disk_detect::image;
use origami_machine::dir::{iris_disk_record, MachineDir};
#[cfg(unix)]
use origami_machine::protected_media::BaseIdentity;
use origami_machine::{disk_format, Drive, Result};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The image an overlay's writes went to. Written before the image gets its
/// name, so a fold that was cut short can be told from a new one.
const RECEIPT: &str = "folded";
const BLOCK: usize = 64 << 10;

/// Whether this system can fold the writes at `at`. Which image an overlay's
/// folder is for is known by Unix file numbers alone.
pub(crate) fn can_fold(at: &Path) -> bool {
    cfg!(unix) || !at.is_dir()
}

/// The writes an engine holds for one drive.
pub(crate) struct Held {
    pub dir: MachineDir,
    pub drive: Drive,
    /// An overlay's folder in the machine, or a file beside the image.
    pub at: PathBuf,
    /// Held until the machine uses the new image, so nothing is written to the old one.
    _lock: Option<File>,
}

impl Held {
    /// Refused while an iris that Origami did not start has the writes open.
    pub fn take(dir: MachineDir, drive: Drive, at: PathBuf) -> Result<Self> {
        // Of the overlay folders, iris's hold a CHD and QEMU's do not.
        let file = match at.is_dir() {
            true => Some(at.join("diff.chd")).filter(|diff| diff.exists()),
            false => Some(at.clone()),
        };
        let lock = file.map(|file| lock_iris_out(&file)).transpose()?;
        Ok(Self {
            dir,
            drive,
            at,
            _lock: lock.flatten(),
        })
    }

    /// Whether the writes are in the machine's state, so nothing else uses them.
    pub fn owned(&self) -> bool {
        self.at.starts_with(self.dir.state())
    }

    /// The image an earlier fold wrote and the machine now uses. One the
    /// machine never got to use is removed.
    pub fn finished(&self) -> Result<bool> {
        let receipt = self.receipt();
        let named = match fs::read_to_string(&receipt) {
            // The disk was full when it was made.
            Ok(named) if named.is_empty() => return Ok(false),
            Ok(named) => named,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        if named != self.drive.image {
            remove_if_there(&self.dir.resolve(&named))?;
        } else if self.owned() && !self.are_over(&self.dir.resolve(&named))? {
            return Ok(true);
        }
        fs::remove_file(receipt)?;
        Ok(false)
    }

    /// Whether iris last had `image` below the writes it keeps in the machine. They
    /// are then newer than a fold into that image. Refused where the one it had is
    /// gone: it may be `image`, in a folder that was renamed.
    fn are_over(&self, image: &Path) -> Result<bool> {
        if self.at.is_dir() {
            return Ok(false);
        }
        let link = self.link();
        let had = link.is_symlink().then(|| fs::read_link(link)).transpose()?;
        #[cfg(unix)]
        let had = self.recorded()?.map(|recorded| recorded.path).or(had);
        let Some(had) = had else { return Ok(false) };
        let Ok(had) = had.canonicalize() else {
            return Err(format!(
                "{} holds writes to {}, which is not there now, so they may be newer than {}; \
                 put that image back, or move the writes away to do without them",
                self.at.display(),
                had.display(),
                image.display()
            )
            .into());
        };
        Ok(Some(had) == image.canonicalize().ok())
    }

    /// The path iris was given for the image, beside which it writes.
    fn link(&self) -> PathBuf {
        let name = self.at.to_string_lossy();
        let link = name.strip_suffix(".overlay");
        let link = link.or_else(|| name.strip_suffix(".diff.chd"));
        PathBuf::from(link.unwrap_or(&name))
    }

    /// Which image the writes iris keeps in the machine belong to.
    #[cfg(unix)]
    fn recorded(&self) -> Result<Option<BaseIdentity>> {
        match fs::read(iris_disk_record(&self.link())) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            read => Ok(Some(serde_json::from_slice(&read?)?)),
        }
    }

    /// Write the new image and return its path in the machine's folder.
    /// `copied` hears the bytes copied and the size, and can stop it.
    pub fn fold(&self, copied: &dyn Fn(u64, u64) -> Result<()>) -> Result<String> {
        let base = self.dir.resolve(&self.drive.image);
        let source = self.source(&base)?;
        let before = [stamp(&base)?, stamp(source.writes())?];

        let drives = self.dir.path().join("drives");
        let partial = drives.join(format!(
            ".fold-{}-{}.partial",
            self.drive.bus, self.drive.target
        ));
        remove_if_there(&partial)?;
        let written = source.write_to(&base, &partial, copied).and_then(|()| {
            if before != [stamp(&base)?, stamp(source.writes())?] {
                let message = "changed while it was read; stop whatever else uses it";
                return Err(format!("{} {message}", base.display()).into());
            }
            Ok(())
        });
        if let Err(error) = written {
            let _ = fs::remove_file(&partial);
            return Err(error);
        }

        let name = (1..)
            .map(|n| match n {
                1 => format!("drives/{}-folded.raw", self.drive.name),
                n => format!("drives/{}-folded-{n}.raw", self.drive.name),
            })
            .find(|name| self.dir.path().join(name).symlink_metadata().is_err())
            .expect("an unused name");
        let receipt = self.receipt();
        let new = receipt.with_extension("new");
        let mut file = File::create(&new)?;
        file.write_all(name.as_bytes())?;
        file.sync_all()?;
        fs::rename(new, &receipt)?;
        sync_dir(receipt.parent().expect("a file in a folder"))?;
        fs::rename(&partial, self.dir.path().join(&name))?;
        sync_dir(&drives)?;
        Ok(name)
    }

    /// Drop the writes in the machine's state once it uses the folded image. A file
    /// beside an image stays: the image may not be this machine's alone.
    pub fn retire(&self) -> Result<()> {
        if !self.at.is_dir() {
            if self.owned() {
                // An iris started later would put them over the next image.
                let mut listed = self.at.clone().into_os_string();
                listed.push(".dirty");
                remove_if_there(Path::new(&listed))?;
                let record = iris_disk_record(&self.link());
                match fs::remove_dir_all(record.parent().expect("a file in a folder")) {
                    Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
                    _ => remove_if_there(&self.at)?,
                }
                remove_if_there(&self.link())?;
            }
            return self.forget();
        }
        // Moved first: an engine refuses a folder with half its files.
        let retired = self.dir.path().join(format!(
            "drives/.fold-{}-{}.retired",
            self.drive.bus, self.drive.target
        ));
        match fs::remove_dir_all(&retired) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => fs::rename(&self.at, &retired)?,
        }
        fs::remove_dir_all(retired)?;
        Ok(())
    }

    /// Remove the note of a fold beside an image, which nothing uses now.
    pub fn forget(&self) -> Result<()> {
        match self.at.is_dir() {
            true => Ok(()),
            false => remove_if_there(&self.receipt()),
        }
    }

    /// In an overlay's folder. The folder of an image may not be the machine's.
    fn receipt(&self) -> PathBuf {
        if self.at.is_dir() {
            return self.at.join(RECEIPT);
        }
        let name = format!(".fold-{}-{}.{RECEIPT}", self.drive.bus, self.drive.target);
        self.dir.path().join("drives").join(name)
    }

    fn source(&self, base: &Path) -> Result<Source> {
        let at = &self.at;
        if at.is_dir() {
            return self.overlay(base);
        }
        let is_chd = at.extension().is_some_and(|e| e == "chd");
        if self.owned() {
            self.check_owned(base, is_chd)?;
        }
        let mut unfinished = [".folding", ".new"].iter().map(|suffix| {
            let mut path = at.clone().into_os_string();
            path.push(suffix);
            PathBuf::from(path)
        });
        if let Some(path) = unfinished.find(|path| path.symlink_metadata().is_ok()) {
            return Err(format!(
                "{} is unfinished; start and stop the machine once",
                path.display()
            )
            .into());
        }
        if is_chd {
            return Ok(Source::Chd(at.clone()));
        }
        if disk_format(base) != "raw" {
            return Err(format!("{} is not over a raw image", at.display()).into());
        }
        Ok(Source::Sectors(at.clone()))
    }

    /// Refuse writes in the machine that belong to another image than `base`.
    fn check_owned(&self, base: &Path, is_chd: bool) -> Result<()> {
        #[cfg(unix)]
        if let Some(recorded) = self.recorded()? {
            return self.check_identity(&recorded, base);
        }
        let (link, at) = (self.link(), self.at.display());
        if link.is_symlink() {
            // Of an iris that ran before Origami kept a record.
            let image = fs::read_link(link)?;
            if image.canonicalize().ok() == Some(base.canonicalize()?) {
                return Ok(());
            }
            let (image, base) = (image.display(), base.display());
            return Err(format!("{at} holds writes to {image}, not to {base}").into());
        }
        // A CHD names its parent, and where there are no links iris was given a copy.
        if is_chd || cfg!(not(unix)) {
            return Ok(());
        }
        let base = base.display();
        Err(format!("{at} does not say which image it belongs to, so it may not fit {base}").into())
    }

    #[cfg(unix)]
    fn check_identity(&self, identity: &BaseIdentity, base: &Path) -> Result<()> {
        if identity.matches(base)? {
            return Ok(());
        }
        Err(format!(
            "{} holds writes to {} as it was when they were made, not to {}",
            self.at.display(),
            identity.path.display(),
            base.display()
        )
        .into())
    }

    #[cfg(unix)]
    fn overlay(&self, base: &Path) -> Result<Source> {
        let at = &self.at;
        if at
            .file_name()
            .is_some_and(|n| n.as_encoded_bytes()[0] == b'.')
        {
            return Err(format!(
                "{} is unfinished; start and stop the machine once",
                at.display()
            )
            .into());
        }
        let identity: BaseIdentity = serde_json::from_slice(&fs::read(at.join("base.json"))?)?;
        self.check_identity(&identity, base)?;
        let (qcow2, diff) = (at.join("disk.qcow2"), at.join("diff.chd"));
        match (qcow2.exists(), diff.exists()) {
            (true, false) => {
                let (_, info) = image::open_with_info(&qcow2)?;
                if info.backing_chain.first() != Some(&base.canonicalize()?) {
                    return Err(
                        format!("{} is not over {}", qcow2.display(), base.display()).into(),
                    );
                }
                Ok(Source::Image(qcow2))
            }
            (false, true) => Ok(Source::Chd(diff)),
            _ => Err(format!("{} holds no writes that can be read", at.display()).into()),
        }
    }

    #[cfg(not(unix))]
    fn overlay(&self, _: &Path) -> Result<Source> {
        Err(format!("cannot read {} on this system", self.at.display()).into())
    }
}

/// The file with the writes, by how it holds them.
enum Source {
    /// An image that names its base.
    Image(PathBuf),
    /// A CHD made from the base.
    Chd(PathBuf),
    /// iris's file of whole sectors, with the ones it holds listed in `.dirty`.
    Sectors(PathBuf),
}

impl Source {
    fn writes(&self) -> &Path {
        let (Self::Image(path) | Self::Chd(path) | Self::Sectors(path)) = self;
        path
    }

    fn write_to(
        &self,
        base: &Path,
        new: &Path,
        copied: &dyn Fn(u64, u64) -> Result<()>,
    ) -> Result<()> {
        let (from, size) = match self {
            Self::Image(path) => image::open(path)?,
            Self::Chd(diff) => image::open_with_diff(base, diff)?,
            Self::Sectors(_) => image::open(base)?,
        };
        let mut to = File::create_new(new)?;
        to.set_len(size)?;
        let (mut block, mut at) = (vec![0; BLOCK], 0);
        while at < size {
            let block = &mut block[..BLOCK.min((size - at) as usize)];
            from.read_exact_at(at, block)?;
            // A block nobody wrote stays a hole.
            if block.iter().any(|byte| *byte != 0) {
                to.seek(SeekFrom::Start(at))?;
                to.write_all(block)?;
            }
            at += block.len() as u64;
            copied(at, size)?;
        }
        if let Self::Sectors(overlay) = self {
            copy_sectors(overlay, &mut to, size, copied)?;
        }
        to.sync_all()?;
        // Nothing was asked while the disk caught up.
        copied(size, size)
    }
}

/// Copy the sectors iris's overlay holds: `.dirty` is a count, then sector
/// numbers to the end of the file, all little-endian and eight bytes each.
fn copy_sectors(
    overlay: &Path,
    to: &mut File,
    size: u64,
    copied: &dyn Fn(u64, u64) -> Result<()>,
) -> Result<()> {
    let mut list = overlay.as_os_str().to_owned();
    list.push(".dirty");
    let list = PathBuf::from(list);
    let bytes = match fs::read(&list) {
        // iris makes the overlay when it opens the disk and the list at a write.
        Err(e) if e.kind() == ErrorKind::NotFound && untouched(overlay)? => return Ok(()),
        read => read.map_err(|e| format!("cannot read {}: {e}", list.display()))?,
    };
    let (_, sectors) = bytes
        .split_at_checked(8)
        .ok_or_else(|| format!("{} is cut short", list.display()))?;
    let mut from = File::open(overlay)?;
    for (index, number) in sectors.as_chunks::<8>().0.iter().enumerate() {
        if index.is_multiple_of(BLOCK / 512) {
            copied(size, size)?;
        }
        let at = u64::from_le_bytes(*number).saturating_mul(512);
        let mut sector = [0; 512];
        let sector = &mut sector[..size.saturating_sub(at).min(512) as usize];
        from.seek(SeekFrom::Start(at.min(size)))?;
        from.read_exact(sector)?;
        to.seek(SeekFrom::Start(at.min(size)))?;
        to.write_all(sector)?;
    }
    Ok(())
}

/// Whether nothing was ever written to `path`.
fn untouched(path: &Path) -> Result<bool> {
    let meta = path.metadata()?;
    #[cfg(unix)]
    let blocks = std::os::unix::fs::MetadataExt::blocks(&meta);
    #[cfg(not(unix))]
    let blocks = meta.len();
    Ok(blocks == 0)
}

fn stamp(path: &Path) -> Result<(u64, SystemTime)> {
    let meta = path.metadata()?;
    Ok((meta.len(), meta.modified()?))
}

fn remove_if_there(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Take the lock an iris takes on `file` before it writes there: `FILE.lock`,
/// which stays, as another may hold it by then. None where there is no such file and
/// none can be made.
fn lock_iris_out(file: &Path) -> Result<Option<File>> {
    let mut path = file.as_os_str().to_owned();
    path.push(".lock");
    let open = |writable| {
        let mut options = OpenOptions::new();
        options.read(true).write(writable).create(writable);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        options.open(&path)
    };
    // One that another user made can still be locked.
    let lock = match open(true).or_else(|_| open(false)) {
        Ok(lock) => lock,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            let (file, lock) = (file.display(), Path::new(&path).display());
            return Err(format!("cannot tell whether an iris uses {file}: {lock}: {e}").into());
        }
    };
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Err(format!(
            "{} is in use by another iris; stop it first",
            file.display()
        )
        .into()),
        Err(TryLockError::Error(_)) => Ok(None),
    }
}

fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_sectors_iris_lists_replace_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("disk.raw");
        let overlay = dir.path().join("disk.raw.overlay");
        fs::write(&base, [b'B'; 3 * 512]).unwrap();
        fs::write(&overlay, [b'N'; 3 * 512]).unwrap();
        // One counted sector, one appended after, and one past the end.
        let list = [1u64, 1, 2, 9].map(u64::to_le_bytes).concat();
        let new = dir.path().join("new.raw");
        let source = Source::Sectors(overlay);
        let write = || source.write_to(&base, &new, &|_, _| Ok(()));
        assert!(write().is_err(), "no list");
        fs::remove_file(&new).unwrap();
        fs::write(dir.path().join("disk.raw.overlay.dirty"), list).unwrap();
        write().unwrap();
        let want = [[b'B'; 512], [b'N'; 512], [b'N'; 512]].concat();
        assert_eq!(fs::read(&new).unwrap(), want);

        // A cancel is heard after the last block: at the sectors, and once they are on the disk.
        for asked in [2, 3] {
            fs::remove_file(&new).unwrap();
            let times = std::cell::Cell::new(0);
            let stop = |_, _| {
                times.set(times.get() + 1);
                match times.get() == asked {
                    true => Err("cancelled".into()),
                    false => Ok(()),
                }
            };
            assert!(source.write_to(&base, &new, &stop).is_err(), "{asked}");
        }
    }

    #[test]
    fn a_copy_of_iriss_sectors_that_no_machine_uses_goes_at_the_next_fold() {
        let root = tempfile::tempdir().unwrap();
        let drives = root.path().join("drives");
        fs::create_dir(&drives).unwrap();
        fs::write(drives.join("disk.raw"), [b'B'; 512]).unwrap();
        let at = drives.join("disk.raw.overlay");
        fs::write(&at, [b'N'; 512]).unwrap();
        fs::write(
            drives.join("disk.raw.overlay.dirty"),
            [1u64.to_le_bytes(), [0; 8]].concat(),
        )
        .unwrap();
        let drive = serde_json::json!({
            "name": "disk", "type": "disk", "image": "drives/disk.raw", "bus": 0, "target": 1,
        });
        let drive: Drive = serde_json::from_value(drive).unwrap();
        let mut held = Held::take(MachineDir::new(root.path()), drive, at).unwrap();
        let copy = held.fold(&|_, _| Ok(())).unwrap();
        assert!(root.path().join(&copy).exists());
        assert!(!held.finished().unwrap());
        assert!(!root.path().join(&copy).exists());

        // The machine got to use this one, whose own overlay is another.
        let copy = held.fold(&|_, _| Ok(())).unwrap();
        held.drive.image = copy.clone();
        assert!(!held.finished().unwrap());
        assert!(root.path().join(copy).exists() && !held.receipt().exists());
    }

    /// The first fold was cut short after the machine had its image.
    #[cfg(unix)]
    #[test]
    fn writes_made_since_a_fold_are_folded_and_not_dropped() {
        let root = tempfile::tempdir().unwrap();
        let (drives, disks) = (root.path().join("drives"), root.path().join("state/disks"));
        fs::create_dir(&drives).unwrap();
        fs::create_dir_all(&disks).unwrap();
        fs::write(drives.join(".fold-0-1.folded"), "drives/new.raw").unwrap();
        fs::write(drives.join("new.raw"), [b'B'; 512]).unwrap();
        fs::write(drives.join("old.raw"), [b'B'; 512]).unwrap();
        let at = disks.join("disk-1.raw.overlay");
        fs::write(&at, [b'N'; 512]).unwrap();
        let drive = serde_json::json!({
            "name": "disk", "type": "disk", "image": "drives/new.raw", "bus": 0, "target": 1,
        });
        let drive: Drive = serde_json::from_value(drive).unwrap();
        let held = Held::take(MachineDir::new(root.path()), drive, at).unwrap();
        let link = disks.join("disk-1.raw");
        std::os::unix::fs::symlink(drives.join("old.raw"), &link).unwrap();
        assert!(held.finished().unwrap());
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(drives.join("new.raw"), &link).unwrap();
        assert!(!held.finished().unwrap());
        assert!(drives.join("new.raw").exists() && !held.receipt().exists());
    }

    /// The first fold was cut short, iris ran again and the folder was renamed.
    #[cfg(unix)]
    #[test]
    fn writes_to_an_image_that_is_gone_are_kept_after_a_fold() {
        let root = tempfile::tempdir().unwrap();
        let old = root.path().join("old");
        fs::create_dir_all(old.join("drives")).unwrap();
        fs::write(old.join("drives/.fold-0-1.folded"), "drives/new.raw").unwrap();
        fs::write(old.join("drives/new.raw"), [b'B'; 512]).unwrap();
        let link = old.join("state/disks/disk-1.raw");
        let record = iris_disk_record(&link);
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        fs::write(link.with_extension("raw.overlay"), [b'N'; 512]).unwrap();
        std::os::unix::fs::symlink(old.join("drives/new.raw"), &link).unwrap();
        let image = BaseIdentity::read(&link).unwrap();
        fs::write(&record, serde_json::to_vec(&image).unwrap()).unwrap();

        let dir = root.path().join("renamed");
        fs::rename(&old, &dir).unwrap();
        let drive = serde_json::json!({
            "name": "disk", "type": "disk", "image": "drives/new.raw", "bus": 0, "target": 1,
        });
        let drive: Drive = serde_json::from_value(drive).unwrap();
        let at = dir.join("state/disks/disk-1.raw.overlay");
        let held = Held::take(MachineDir::new(&dir), drive, at).unwrap();
        for _ in ["record", "link"] {
            let error = held.finished().unwrap_err().to_string();
            assert!(error.contains("which is not there now"), "{error}");
            let _ = fs::remove_file(dir.join("state/disks/disk-1.raw.base/base.json"));
        }
        assert!(held.receipt().exists());
    }

    #[test]
    fn no_iris_writes_to_a_disk_while_it_is_folded() {
        let root = tempfile::tempdir().unwrap();
        let drive = serde_json::json!({
            "name": "disk", "type": "disk", "image": "disk.chd", "bus": 0, "target": 1,
        });
        let drive: Drive = serde_json::from_value(drive).unwrap();
        let take = |at: &Path| Held::take(MachineDir::new(root.path()), drive.clone(), at.into());
        let beside = root.path().join("disk.chd.diff.chd");
        let folder = root.path().join("state/iris-overlays/slot");
        fs::create_dir_all(&folder).unwrap();
        for (at, diff) in [
            (&beside, beside.clone()),
            (&folder, folder.join("diff.chd")),
        ] {
            fs::write(&diff, b"writes").unwrap();
            let lock = diff.with_extension("chd.lock");
            // QEMU made the file, so there is no lock beside it yet.
            let held = take(at).unwrap();
            let theirs = OpenOptions::new().write(true).open(&lock).unwrap();
            assert!(matches!(theirs.try_lock(), Err(TryLockError::WouldBlock)));
            drop(held);
            theirs.try_lock().unwrap();
            let error = take(at).err().unwrap().to_string();
            assert!(error.contains("in use by another iris"), "{error}");
            drop(theirs);

            #[cfg(unix)]
            {
                let elsewhere = root.path().join("elsewhere");
                fs::remove_file(&lock).unwrap();
                std::os::unix::fs::symlink(&elsewhere, &lock).unwrap();
                assert!(take(at).is_err() && !elsewhere.exists());

                // Root reads any file.
                use std::os::unix::fs::PermissionsExt;
                fs::remove_file(&lock).unwrap();
                File::create(&lock).unwrap();
                // SAFETY: geteuid has no preconditions.
                let root = unsafe { libc::geteuid() } == 0;
                for mode in [0o000, 0o200] {
                    fs::set_permissions(&lock, fs::Permissions::from_mode(mode)).unwrap();
                    assert!(root || take(at).is_err(), "{mode:o}");
                }
            }
        }
        // QEMU's folder has no use for one.
        let folder = root.path().join("state/overlays/slot");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("disk.qcow2"), b"writes").unwrap();
        take(&folder).unwrap();
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    }
}
