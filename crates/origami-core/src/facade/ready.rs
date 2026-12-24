//! Ready-made disks: which ones fit a machine, and the download behind Create.

use super::core::Core;
use super::disks::{free_space, size_label};
use super::error::{CoreError, CoreResult, ErrorKind};
use super::operation::Control;
use origami_machine::ready::{self, DownloadError, Event};
use std::path::PathBuf;

/// A disk the server offers for a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyDisk {
    /// Pass to `SystemDisk::Ready`.
    pub name: String,
    /// The IRIX release.
    pub version: String,
    pub bytes: u64,
    /// Already downloaded, so Create needs no download.
    pub cached: bool,
    /// What to show in the list, such as `IRIX 6.5.22, 835 MB`.
    pub label: String,
}

/// A downloaded disk, for Preferences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedDisk {
    /// Pass to `Core::remove_cached_disk`.
    pub key: String,
    /// What to call it, such as `IRIX 6.5.22 (ip30-uber-05d2f7a8.chd)`.
    pub label: String,
    pub bytes: u64,
}

/// Whether `disk` is for a machine of this product and topology. The board
/// matters only for the Indigo2, whose two boards share a product name.
fn fits(disk: &ready::Disk, product: &str, topology: &str) -> bool {
    // Iris names its one Indigo2, an IP22, without the board.
    let topology = if topology == "indigo2" {
        "indigo2_ip22"
    } else {
        topology
    };
    disk.machines
        .iter()
        .any(|m| m.eq_ignore_ascii_case(product))
        && (product != "indigo2" || topology.to_ascii_lowercase().contains(&disk.board))
}

/// The release, with a mark when the disk adds games to its base disk.
fn release_label(d: &ready::Disk) -> String {
    let with = if d.games.is_empty() {
        ""
    } else {
        " with games"
    };
    format!("IRIX {}{with}", d.version)
}

/// The list label, such as `IRIX 6.5.22, 835 MB`.
fn ready_label(d: &ready::Disk, cached: bool) -> String {
    format!(
        "{}, {}{}",
        release_label(d),
        size_label(d.size),
        if cached { ", downloaded" } else { "" }
    )
}

/// The Preferences label, such as `IRIX 6.5.22 (ip30-uber-05d2f7a8.chd)`.
fn cached_label(d: &ready::Disk, file: &str) -> String {
    format!("{} ({file})", release_label(d))
}

fn failure(error: DownloadError) -> CoreError {
    match error {
        DownloadError::Cancelled => {
            CoreError::new(ErrorKind::Cancelled, "the download was cancelled")
        }
        DownloadError::Failed(text) => CoreError::new(ErrorKind::Io, text),
    }
}

/// Whether the volumes of `a` and `b` are the same one, where that can be told.
fn same_volume(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((std::fs::metadata(a), std::fs::metadata(b)), (Ok(a), Ok(b)) if a.dev() == b.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        false
    }
}

/// The cached file for `name`, downloading and checking it first when needed,
/// with the catalogue checksum and a hold the caller keeps while copying. Both
/// volumes must have room, and the disk must fit the offering before download.
pub(crate) fn acquire(
    name: &str,
    product: &str,
    topology: &str,
    library: &std::path::Path,
    cache_dir: Option<&std::path::Path>,
    control: &Control,
) -> CoreResult<(PathBuf, ready::Lock, String)> {
    let cache = ready::Cache::selected(cache_dir).map_err(CoreError::machine)?;
    let disk = cache
        .cached_index()
        .map_err(CoreError::machine)?
        .into_iter()
        .find(|d| d.name == name)
        .ok_or_else(|| CoreError::new(ErrorKind::NotFound, format!("no ready-made disk {name}")))?;
    if !fits(&disk, product, topology) {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            "That disk is not for the machine you chose. Pick the disk again.",
        ));
    }
    let hold = |disk: &ready::Disk| cache.hold(disk).map_err(failure);
    if cache.cached_path(&disk).is_none() {
        let cache_folder = cache.dir_of(&disk);
        std::fs::create_dir_all(&cache_folder)?;
        let mut room = library.to_path_buf();
        while !room.exists() && room.pop() {}
        let (cache_free, library_free) = (free_space(&cache_folder), free_space(&room));
        let (fetch, copy) = (cache.bytes_left(&disk), disk.size);
        let shared = same_volume(&cache_folder, &room);
        if fetch > cache_free || (shared && fetch + copy > cache_free) {
            return Err(CoreError::new(
                ErrorKind::Io,
                format!(
                    "The download needs {} and the download folder has {} free",
                    size_label(if shared { fetch + copy } else { fetch }),
                    size_label(cache_free)
                ),
            ));
        }
        if copy > library_free {
            return Err(CoreError::new(
                ErrorKind::Io,
                format!(
                    "The machine's copy needs {} and the library folder has {} free",
                    size_label(copy),
                    size_label(library_free)
                ),
            ));
        }
        cache
            .download(&disk, &mut |event| {
                match event {
                    Event::Downloading { done, total } => {
                        control.progress(format!(
                            "Downloading {} of {}",
                            size_label(done),
                            size_label(total)
                        ));
                        control.fraction(done as f32 / total.max(1) as f32);
                    }
                    Event::Checking => control.progress("Checking the download"),
                }
                !control.is_cancelled()
            })
            .map_err(failure)?;
    }
    let held = hold(&disk)?;
    let path = cache.cached_path(&disk).ok_or_else(|| {
        CoreError::new(
            ErrorKind::NotFound,
            "The downloaded disk is gone. Try again.",
        )
    })?;
    Ok((path, held, disk.sha256))
}

impl Core {
    /// The disks for the offering, in the server's order. Asks the server, so
    /// not on a UI thread; the last list is used when it cannot be reached,
    /// and an error says there is none.
    pub fn ready_disks(&self, offering: &str) -> CoreResult<Vec<ReadyDisk>> {
        let (_, offering) = self.inner.find_offering(offering, None)?;
        let cache = ready::Cache::selected(self.inner.config.cache_dir.as_deref())
            .map_err(CoreError::machine)?;
        Ok(cache
            .index()
            .map_err(CoreError::machine)?
            .iter()
            .filter(|d| fits(d, &offering.product, &offering.topology))
            .map(|d| {
                let cached = cache.cached_path(d).is_some();
                ReadyDisk {
                    name: d.name.clone(),
                    version: d.version.clone(),
                    bytes: d.size,
                    cached,
                    label: ready_label(d, cached),
                }
            })
            .collect())
    }

    pub fn cached_disks(&self) -> CoreResult<Vec<CachedDisk>> {
        let cache = ready::Cache::selected(self.inner.config.cache_dir.as_deref())
            .map_err(CoreError::machine)?;
        let index = cache.cached_index().unwrap_or_default();
        Ok(cache
            .cached()
            .map_err(CoreError::machine)?
            .into_iter()
            .map(|c| {
                let label = match index.iter().find(|d| d.sha256 == c.key) {
                    Some(d) => cached_label(d, &c.file),
                    None => c.file,
                };
                CachedDisk {
                    key: c.key,
                    label,
                    bytes: c.bytes,
                }
            })
            .collect())
    }

    pub fn check_cached_disks(&self, thorough: bool) -> super::operation::Operation {
        let cache_dir = self.inner.config.cache_dir.clone();
        self.inner.operation(
            "Checking downloaded disks",
            None,
            true,
            self.inner.slot.clone(),
            move |control| {
                let cache =
                    ready::Cache::selected(cache_dir.as_deref()).map_err(CoreError::machine)?;
                let cached = cache.cached_for_check().map_err(CoreError::machine)?;
                if cached.is_empty() {
                    return Ok(None);
                }
                let index = cache.cached_index().map_err(CoreError::machine)?;
                for (i, item) in cached.iter().enumerate() {
                    if control.is_cancelled() {
                        return Err(CoreError::new(
                            ErrorKind::Cancelled,
                            "The check was cancelled.",
                        ));
                    }
                    let disk = index
                        .iter()
                        .find(|d| {
                            d.sha256 == item.key
                                && d.name.rsplit('/').next() == Some(item.file.as_str())
                        })
                        .ok_or_else(|| {
                            CoreError::new(
                                ErrorKind::Invalid,
                                "A downloaded disk is not in the saved catalogue.",
                            )
                        })?;
                    control.progress(format!("Checking {}", item.file));
                    if thorough {
                        cache
                            .check(disk, &mut |done, total| {
                                control.fraction(
                                    (i as f32 + done as f32 / total.max(1) as f32)
                                        / cached.len() as f32,
                                );
                                !control.is_cancelled()
                            })
                            .map_err(failure)?;
                    } else {
                        let _hold = cache.hold(disk).map_err(failure)?;
                        if cache.cached_path(disk).is_none() {
                            return Err(CoreError::new(
                                ErrorKind::Invalid,
                                "A downloaded disk is missing or damaged.",
                            ));
                        }
                        control.fraction((i + 1) as f32 / cached.len() as f32);
                    }
                }
                Ok(None)
            },
        )
    }

    pub fn remove_cached_disk(&self, key: &str) -> CoreResult<()> {
        ready::Cache::selected(self.inner.config.cache_dir.as_deref())
            .map_err(CoreError::machine)?
            .remove(key)
            .map_err(CoreError::machine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(board: &str, machines: &[&str]) -> ready::Disk {
        ready::Disk {
            name: "irix/x.chd".into(),
            url: String::new(),
            sha256: String::new(),
            size: 1,
            version: "6.5.22".into(),
            board: board.into(),
            machines: machines.iter().map(|m| m.to_string()).collect(),
            games: Vec::new(),
        }
    }

    #[test]
    fn check_rejects_an_unknown_file_in_a_known_cache_directory() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let key = origami_machine::sha256_hex(b"abc");
        let folder = cache.join("disks").join(&key);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("x.chd"), b"abc").unwrap();
        std::fs::write(folder.join("unexpected.chd"), b"abc").unwrap();
        let index = format!(
            r#"{{"format":1,"disks":[{{"name":"irix/x.chd","url":"https://origami-dist.irix.fans/irix/x.chd","sha256":"{key}","size":3,"version":"6.5.22","board":"ip30","machines":["octane"]}}]}}"#
        );
        std::fs::write(cache.join("disks/index.json"), index).unwrap();
        let mut config = super::super::Config::new(root.path().join("library"));
        config.cache_dir = Some(cache);
        let core = Core::new(
            config,
            vec![std::sync::Arc::new(origami_engine::fake::FakeEngine::new())],
            None,
        )
        .unwrap();
        for thorough in [false, true] {
            assert!(matches!(
                core.check_cached_disks(thorough)
                    .wait(Some(std::time::Duration::from_secs(10))),
                super::super::OperationState::Failed(_)
            ));
        }
        std::fs::remove_file(folder.join("unexpected.chd")).unwrap();
        assert_eq!(
            core.check_cached_disks(true)
                .wait(Some(std::time::Duration::from_secs(10))),
            super::super::OperationState::Succeeded
        );
    }

    #[test]
    fn a_games_disk_is_listed_apart_from_its_base_disk() {
        let base = ready::Disk {
            size: 1_400_000_000,
            ..disk("ip30", &["octane2"])
        };
        let games = ready::Disk {
            size: 1_500_000_000,
            games: vec!["SGI Quake".into(), "SGI Doom".into()],
            ..base.clone()
        };
        assert_eq!(ready_label(&base, false), "IRIX 6.5.22, 1.4 GB");
        assert_eq!(ready_label(&games, false), "IRIX 6.5.22 with games, 1.5 GB");
        assert_eq!(
            ready_label(&games, true),
            "IRIX 6.5.22 with games, 1.5 GB, downloaded"
        );
    }

    #[test]
    fn a_disk_fits_its_products_and_an_indigo2_disk_its_board() {
        let ip30 = disk("ip30", &["octane2", "octane"]);
        assert!(fits(&ip30, "octane", "octane"));
        assert!(!fits(&ip30, "indy", "indy_ip24"));
        let ip28 = disk("ip28", &["indigo2"]);
        assert!(fits(&ip28, "indigo2", "indigo2_ip28"));
        assert!(!fits(&ip28, "indigo2", "indigo2_ip22"));
        assert!(fits(&disk("ip22", &["indigo2"]), "indigo2", "indigo2"));
        assert!(!fits(&ip28, "indigo2", "indigo2"));
    }
}
