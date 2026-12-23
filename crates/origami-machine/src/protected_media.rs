//! Identity of a protected disk base used by a private overlay.

use crate::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct BaseStat {
    device: u64,
    inode: u64,
    size: u64,
    modified: i64,
    modified_ns: i64,
    changed: i64,
    changed_ns: i64,
}

impl BaseStat {
    fn of(meta: &std::fs::Metadata) -> Result<Self> {
        if !meta.is_file() {
            return Err("overlay base is not a regular file".into());
        }
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            modified: meta.mtime(),
            modified_ns: meta.mtime_nsec(),
            changed: meta.ctime(),
            changed_ns: meta.ctime_nsec(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BaseIdentity {
    version: u32,
    pub path: PathBuf,
    sha256: String,
    stat: BaseStat,
}

impl BaseIdentity {
    pub fn read(path: &Path) -> Result<Self> {
        Self::read_checked(path, || Ok(()))
    }

    pub fn read_checked(path: &Path, mut check: impl FnMut() -> Result<()>) -> Result<Self> {
        let path = path.canonicalize()?;
        let mut file = std::fs::File::open(&path)?;
        let before = BaseStat::of(&file.metadata()?)?;
        let mut digest = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            check()?;
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        if before != BaseStat::of(&file.metadata()?)?
            || before != BaseStat::of(&std::fs::metadata(&path)?)?
        {
            return Err("overlay base changed while being checked".into());
        }
        Ok(Self {
            version: 1,
            path,
            sha256: digest
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            stat: before,
        })
    }

    /// Hash the base again, and accept a new stat for the same contents.
    pub fn reread(&self) -> Result<Self> {
        let current = Self::read(&self.path)?;
        if current.sha256 != self.sha256 {
            return Err("overlay base contents have changed".into());
        }
        Ok(current)
    }

    /// Bind a verified copy to its eventual path without trusting copied inode metadata.
    pub fn rebind_copy(&self, copy: &Path, destination: &Path) -> Result<Self> {
        if self.version != 1 || !destination.is_absolute() {
            return Err("invalid overlay base identity".into());
        }
        self.rebind_copy_checked(copy, destination, || Ok(()))
    }

    pub fn rebind_copy_checked(
        &self,
        copy: &Path,
        destination: &Path,
        check: impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        if self.version != 1 || !destination.is_absolute() {
            return Err("invalid overlay base identity".into());
        }
        let mut rebound = Self::read_checked(copy, check)?;
        if rebound.sha256 != self.sha256 {
            return Err("copied overlay base does not match its identity".into());
        }
        rebound.path = destination.to_path_buf();
        Ok(rebound)
    }

    /// Reissue a copied managed receipt for the verified copied base.
    pub fn reissue_managed_receipt(&self, machine: &Path, base: &Path) -> Result<bool> {
        let drives = machine.join("drives");
        let path = drives.join(RECEIPT);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= 4096 => meta,
            Ok(_) => return Err("managed disk receipt is invalid".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let _ = meta;
        let receipt: ManagedReceipt = serde_json::from_slice(&std::fs::read(&path)?)?;
        let name = base
            .strip_prefix(&drives)?
            .to_str()
            .ok_or("invalid managed disk name")?;
        if Path::new(name).components().count() != 1 || receipt.name != name {
            return Ok(false);
        }
        if receipt.version != 1
            || receipt.sha256 != self.sha256
            || self.stat != BaseStat::of(&std::fs::symlink_metadata(base)?)?
        {
            return Err("copied managed disk does not match its receipt".into());
        }
        let replacement = ManagedReceipt {
            version: 1,
            name: name.into(),
            sha256: self.sha256.clone(),
            stat: BaseStat::of(&std::fs::symlink_metadata(base)?)?,
        };
        let temporary = drives.join(".origami-base-receipt.import");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec(&replacement)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)?;
        std::fs::File::open(&drives)?.sync_all()?;
        Ok(true)
    }

    pub fn matches(&self, path: &Path) -> Result<bool> {
        if self.version != 1
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("overlay base metadata is invalid".into());
        }
        let path = path.canonicalize()?;
        Ok(self.path == path && self.stat == BaseStat::of(&std::fs::metadata(path)?)?)
    }
}

const RECEIPT: &str = ".origami-base-receipt.json";

#[derive(Serialize, Deserialize)]
struct ManagedReceipt {
    version: u32,
    name: String,
    sha256: String,
    stat: BaseStat,
}

/// Hashes bytes successfully written by the private import copy.
pub struct ImportDigest(Sha256);

impl ImportDigest {
    pub fn new() -> Self {
        Self(Sha256::new())
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn matches_sha256(&self, expected: &str) -> bool {
        let actual: String = self
            .0
            .clone()
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        actual == expected
    }

    pub fn finish(self, machine: &Path, base: &Path, file: &std::fs::File) -> Result<()> {
        let drives = machine.join("drives");
        let name = base
            .strip_prefix(&drives)?
            .to_str()
            .ok_or("invalid managed disk name")?;
        if name.is_empty() || Path::new(name).components().count() != 1 {
            return Err("invalid managed disk name".into());
        }
        let stat = BaseStat::of(&file.metadata()?)?;
        if stat != BaseStat::of(&std::fs::symlink_metadata(base)?)? {
            return Err("copied disk changed while writing receipt".into());
        }
        let receipt = ManagedReceipt {
            version: 1,
            name: name.into(),
            sha256: self
                .0
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            stat,
        };
        let path = drives.join(RECEIPT);
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        output.write_all(&serde_json::to_vec(&receipt)?)?;
        output.sync_all()?;
        std::fs::File::open(&drives)?.sync_all()?;
        Ok(())
    }
}

impl Default for ImportDigest {
    fn default() -> Self {
        Self::new()
    }
}

impl BaseIdentity {
    /// Reuse only an unchanged disk and receipt in an owned private machine directory.
    pub fn read_managed(machine: &Path, base: &Path) -> Result<Option<Self>> {
        let check = || -> Result<Self> {
            let machine_meta = std::fs::symlink_metadata(machine)?;
            let drives = machine.join("drives");
            let drives_meta = std::fs::symlink_metadata(&drives)?;
            // SAFETY: geteuid has no preconditions.
            let uid = unsafe { libc::geteuid() };
            if !machine_meta.is_dir()
                || machine_meta.uid() != uid
                || machine_meta.permissions().mode() & 0o077 != 0
                || !drives_meta.is_dir()
                || drives_meta.uid() != uid
                || drives_meta.permissions().mode() & 0o077 != 0
            {
                return Err("managed media directory is not private".into());
            }
            let machine = machine.canonicalize()?;
            let drives = drives.canonicalize()?;
            if drives.parent() != Some(machine.as_path()) {
                return Err("invalid managed drives directory".into());
            }
            let base_meta = std::fs::symlink_metadata(base)?;
            if !base_meta.is_file()
                || base_meta.uid() != uid
                || base_meta.nlink() != 1
                || base_meta.permissions().mode() & 0o077 != 0
            {
                return Err("managed disk is not private".into());
            }
            let canonical = base.canonicalize()?;
            if canonical.parent() != Some(drives.as_path()) {
                return Err("disk is outside managed drives".into());
            }
            let receipt_path = drives.join(RECEIPT);
            let meta = std::fs::symlink_metadata(&receipt_path)?;
            if !meta.is_file()
                || meta.uid() != uid
                || meta.nlink() != 1
                || meta.permissions().mode() & 0o077 != 0
                || meta.len() > 4096
            {
                return Err("managed disk receipt is not private".into());
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(receipt_path)?;
            let opened = file.metadata()?;
            if opened.dev() != meta.dev()
                || opened.ino() != meta.ino()
                || opened.len() != meta.len()
            {
                return Err("managed disk receipt changed while opening".into());
            }
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            let receipt: ManagedReceipt = serde_json::from_slice(&bytes)?;
            if receipt.version != 1
                || canonical.file_name().and_then(|n| n.to_str()) != Some(receipt.name.as_str())
                || receipt.sha256.len() != 64
                || !receipt
                    .sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                || receipt.stat != BaseStat::of(&base_meta)?
                || receipt.stat != BaseStat::of(&std::fs::metadata(&canonical)?)?
            {
                return Err("managed disk receipt is stale".into());
            }
            Ok(Self {
                version: 1,
                path: canonical,
                sha256: receipt.sha256,
                stat: receipt.stat,
            })
        };
        Ok(check().ok())
    }
}

/// Refuse multiple attachments of the same underlying protected base.
pub fn check_unique(paths: &[PathBuf]) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err("overlay base is not a regular file".into());
        }
        if !seen.insert((meta.dev(), meta.ino())) {
            return Err("the same CHD base is attached more than once".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_receipt_tracks_written_bytes_and_rejects_changes() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let machine = root.path().join("stage");
        let drives = machine.join("drives");
        std::fs::create_dir(&machine).unwrap();
        std::fs::set_permissions(&machine, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(&drives).unwrap();
        std::fs::set_permissions(&drives, std::fs::Permissions::from_mode(0o700)).unwrap();
        let base = drives.join("disk.chd");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&base)
            .unwrap();
        file.write_all(b"protected bytes").unwrap();
        file.sync_all().unwrap();
        let mut digest = ImportDigest::new();
        digest.update(b"protected bytes");
        digest.finish(&machine, &base, &file).unwrap();
        let published = root.path().join("published");
        std::fs::rename(&machine, &published).unwrap();
        let base = published.join("drives/disk.chd");
        let identity = BaseIdentity::read_managed(&published, &base)
            .unwrap()
            .unwrap();
        assert!(identity.matches(&base).unwrap());
        assert_eq!(identity.sha256, BaseIdentity::read(&base).unwrap().sha256);
        let external = root.path().join("external.chd");
        std::fs::write(&external, b"protected bytes").unwrap();
        assert!(BaseIdentity::read_managed(&published, &external)
            .unwrap()
            .is_none());
        std::fs::rename(&base, published.join("drives/old.chd")).unwrap();
        std::fs::write(&base, b"protected bytes").unwrap();
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(BaseIdentity::read_managed(&published, &base)
            .unwrap()
            .is_none());
        std::fs::remove_file(&base).unwrap();
        std::fs::rename(published.join("drives/old.chd"), &base).unwrap();
        std::fs::write(&base, b"modified bytes!").unwrap();
        assert!(BaseIdentity::read_managed(&published, &base)
            .unwrap()
            .is_none());
        let receipt = published.join("drives").join(RECEIPT);
        std::fs::remove_file(&receipt).unwrap();
        std::os::unix::fs::symlink(&base, &receipt).unwrap();
        assert!(BaseIdentity::read_managed(&published, &base)
            .unwrap()
            .is_none());
    }

    #[test]
    fn hashing_a_base_can_be_cancelled() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("disk.chd");
        std::fs::write(&base, vec![0u8; 128 * 1024]).unwrap();
        let mut calls = 0;
        let result = BaseIdentity::read_checked(&base, || {
            calls += 1;
            if calls == 2 {
                return Err("cancelled".into());
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
    }

    #[test]
    fn copied_base_identity_requires_matching_content() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original.chd");
        let stage = root.path().join("stage");
        std::fs::create_dir(&stage).unwrap();
        let copied = stage.join("disk.chd");
        std::fs::write(&original, b"protected bytes").unwrap();
        std::fs::copy(&original, &copied).unwrap();
        let identity = BaseIdentity::read(&original).unwrap();
        // Canonical, as on macOS the temporary folder is behind a symlink.
        let published = root.path().canonicalize().unwrap().join("published");
        let final_path = published.join("disk.chd");
        let rebound = identity.rebind_copy(&copied, &final_path).unwrap();
        std::fs::rename(&stage, &published).unwrap();
        assert!(rebound.matches(&final_path).unwrap());
        std::fs::write(&final_path, b"different bytes").unwrap();
        assert!(identity.rebind_copy(&final_path, &final_path).is_err());
    }

    #[test]
    fn hard_linked_bases_are_rejected_before_overlay_creation() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.chd");
        let alias = dir.path().join("alias.chd");
        std::fs::write(&first, b"base").unwrap();
        std::fs::hard_link(&first, &alias).unwrap();
        assert!(check_unique(&[first, alias]).is_err());
    }
}
