//! Write a disk's image, together with what the guest wrote outside it, to a
//! new raw image, which every engine reads. The files it reads stay as they are.

use disk_detect::image;
use origami_machine::dir::MachineDir;
use origami_machine::{disk_format, Drive, Result};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// In an overlay's folder, the image its writes went to. Written before the
/// image gets its name, so a fold that was cut short can be told from a new one.
const RECEIPT: &str = "folded";
const BLOCK: usize = 64 << 10;

/// The writes an engine holds for one drive.
pub(crate) struct Held {
    pub dir: MachineDir,
    pub drive: Drive,
    /// An overlay's folder in the machine, or a file beside the image.
    pub at: PathBuf,
}

impl Held {
    /// The image an earlier fold wrote and the machine now uses. One the
    /// machine never got to use is removed.
    pub fn finished(&self) -> Result<bool> {
        let receipt = self.at.join(RECEIPT);
        let named = match fs::read_to_string(&receipt) {
            // The disk was full when it was made.
            Ok(named) if named.is_empty() => return Ok(false),
            Ok(named) => named,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(false)
            }
            Err(e) => return Err(e.into()),
        };
        if named == self.drive.image {
            return Ok(true);
        }
        remove_if_there(&self.dir.resolve(&named))?;
        fs::remove_file(receipt)?;
        Ok(false)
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
        if self.at.is_dir() {
            let new = self.at.join(format!("{RECEIPT}.new"));
            let mut receipt = File::create(&new)?;
            receipt.write_all(name.as_bytes())?;
            receipt.sync_all()?;
            fs::rename(new, self.at.join(RECEIPT))?;
            sync_dir(&self.at)?;
        }
        fs::rename(&partial, self.dir.path().join(&name))?;
        sync_dir(&drives)?;
        Ok(name)
    }

    /// Drop an overlay's folder once the machine uses the folded image. A file
    /// beside an image stays: the image may not be this machine's alone.
    pub fn retire(&self) -> Result<()> {
        if !self.at.is_dir() {
            return Ok(());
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

    fn source(&self, base: &Path) -> Result<Source> {
        let at = &self.at;
        if at.is_dir() {
            return self.overlay(base);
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
        if at.extension().is_some_and(|e| e == "chd") {
            return Ok(Source::Chd(at.clone()));
        }
        if disk_format(base) != "raw" {
            return Err(format!("{} is not over a raw image", at.display()).into());
        }
        Ok(Source::Sectors(at.clone()))
    }

    #[cfg(unix)]
    fn overlay(&self, base: &Path) -> Result<Source> {
        use origami_machine::protected_media::BaseIdentity;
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
        if !identity.matches(base)? {
            return Err(format!(
                "{} holds writes to {} as it was when they were made, not to {}",
                at.display(),
                identity.path.display(),
                base.display()
            )
            .into());
        }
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
            copy_sectors(overlay, &mut to, size)?;
        }
        to.sync_all()?;
        Ok(())
    }
}

/// Copy the sectors iris's overlay holds: `.dirty` is a count, then sector
/// numbers to the end of the file, all little-endian and eight bytes each.
fn copy_sectors(overlay: &Path, to: &mut File, size: u64) -> Result<()> {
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
    for number in sectors.as_chunks::<8>().0 {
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
        assert_eq!(fs::read(new).unwrap(), want);
    }
}
