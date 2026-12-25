//! The clock chips' files, passed between iris and QEMU. iris keeps the time
//! beside the chip's RAM, in `<store>.raw.clock`, and QEMU in the store
//! `<store>-clock`, as a tag naming the chip, the host's time and a DS1685's own.
//! An O2's chip is one more file to iris, named after the flash.

use origami_machine::stores::state_path;
use origami_machine::{Build, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Where bank 1 of the chip's RAM starts in its file, and the century in it.
const BANK_1: usize = 0x80;
const CENTURY: usize = 0x08;

/// Passes the chips on when the machine has stopped: hold it while iris runs,
/// and drop it before the machine's lock.
pub struct Clocks(Vec<Pair>);

struct Pair {
    iris: PathBuf,
    ours: PathBuf,
    /// Whether this is the chip's RAM, else its time.
    ram: bool,
    /// When the RAM was last saved before the run.
    before: Option<SystemTime>,
}

impl Clocks {
    /// Give iris, whose files are in `run`, the clocks of the machine in `dir`.
    /// A run with files of its own gives nothing back.
    pub fn take(dir: &Path, run: &Path, build: &Build) -> Result<Self> {
        let mut pairs = vec![];
        if !crate::describe::Model::of(build)?.shares_clock {
            return Ok(Self(pairs));
        }
        for store in &build.stores {
            let ours = state_path(dir, store);
            let beside = |what: &str| {
                let file = store.file();
                ours.with_file_name(file.replace(".raw", &format!("-{what}.raw")))
            };
            let mut iris = state_path(run, store);
            if named_after_flash(build, &store.name) {
                iris.set_file_name("node0-flash.raw.rtc");
                pairs.push(Pair {
                    iris: iris.clone(),
                    ours: ours.clone(),
                    ram: true,
                    before: None,
                });
            }
            iris.as_mut_os_string().push(".clock");
            pairs.push(Pair {
                iris,
                ours: beside("clock"),
                ram: false,
                before: None,
            });
        }
        for pair in &mut pairs {
            pair.give()?;
            pair.before = pair.ram_saved();
        }
        Ok(Self(if dir == run { pairs } else { vec![] }))
    }
}

/// Blank QEMU's record of an O2's flash as iris starts on it. QEMU takes a blank one,
/// but does not start with one of a flash that iris has written since.
pub(crate) fn forget_flash_record(dir: &Path, run: &Path, build: &Build) -> Result<()> {
    for store in &build.stores {
        let record = state_path(dir, store);
        let record = record.with_file_name(store.file().replace(".raw", "-state.raw"));
        if dir == run && record.is_file() {
            std::fs::write(&record, vec![0; record.metadata()?.len() as usize])?;
        }
    }
    Ok(())
}

impl Drop for Clocks {
    fn drop(&mut self) {
        for pair in &self.0 {
            if let Err(error) = pair.take_back() {
                eprintln!("warning: QEMU will not see the guest's clock: {error}");
            }
        }
    }
}

/// Whether iris names the file of store `name` after the flash.
pub(crate) fn named_after_flash(build: &Build, name: &str) -> bool {
    build.product == "o2" && name == "nvram0"
}

impl Pair {
    fn give(&self) -> Result<()> {
        let ours = read(&self.ours)?;
        if self.saved_at(&self.ours, &ours) > self.saved_at(&self.iris, &read(&self.iris)?) {
            write(&self.iris, &ours)?;
        }
        Ok(())
    }

    fn take_back(&self) -> Result<()> {
        let (mut theirs, ours) = (read(&self.iris)?, read(&self.ours)?);
        if self.saved_at(&self.iris, &theirs) > self.saved_at(&self.ours, &ours) {
            if self.ram {
                keep_bank_1(&mut theirs, &ours);
            }
            write(&self.ours, &theirs)?;
        }
        if !self.ram && self.ram_saved() != self.before {
            self.date(read(&self.ours)?)?;
        }
        if self.ram && self.iris.exists() {
            std::fs::remove_file(&self.iris)?;
        }
        Ok(())
    }

    /// iris keeps an old record while the guest has not set the clock, and some
    /// builds stamp a fixed date. One without the guest's time has to say when the
    /// RAM was saved, or QEMU would add the time of the run again.
    fn date(&self, mut record: Vec<u8>) -> Result<()> {
        let Some(saved) = self.ram_saved().filter(|_| record.len() == 16) else {
            return Ok(());
        };
        let seconds = saved.duration_since(UNIX_EPOCH)?.as_secs() as i64;
        if self.saved_at(&self.ours, &record) < Some(seconds.into()) && record[..8] != [0; 8] {
            record[8..].copy_from_slice(&seconds.to_le_bytes());
            write(&self.ours, &record)?;
        }
        Ok(())
    }

    /// When the RAM whose time this is was last saved.
    fn ram_saved(&self) -> Option<SystemTime> {
        let ram = self.iris.with_extension("");
        ram.metadata().and_then(|meta| meta.modified()).ok()
    }

    /// When the bytes of `path` were saved, to tell the later of two; None for
    /// the zeros of a new store.
    fn saved_at(&self, path: &Path, bytes: &[u8]) -> Option<i128> {
        if self.ram {
            bytes.iter().find(|&&b| b != 0)?;
            let written = path.metadata().and_then(|m| m.modified()).ok()?;
            let since = written.duration_since(UNIX_EPOCH).ok()?;
            return Some(since.as_nanos() as i128);
        }
        let (tag, rest) = bytes.split_first_chunk::<8>()?;
        let time = rest.first_chunk::<8>()?;
        (*tag != [0; 8]).then(|| i64::from_le_bytes(*time).into())
    }
}

/// The linked iris keeps only the century of an O2's bank 1 and writes zeros
/// for the rest: leave what the machine had there.
fn keep_bank_1(theirs: &mut [u8], ours: &[u8]) {
    let Some(bank) = theirs.get_mut(BANK_1..) else {
        return;
    };
    let kept = bank
        .iter()
        .enumerate()
        .any(|(i, &b)| b != 0 && i != CENTURY);
    if let (false, Some(ours)) = (kept, ours.get(BANK_1..).filter(|o| o.len() == bank.len())) {
        let century = bank[CENTURY];
        bank.copy_from_slice(ours);
        bank[CENTURY] = century;
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        read => read.map_err(|error| format!("cannot read {}: {error}", path.display()).into()),
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(bytes)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(saved_at: i64) -> Vec<u8> {
        let words = [saved_at, 1_000_000_000];
        let times = words.iter().flat_map(|word| word.to_le_bytes());
        b"DS168RF1".iter().copied().chain(times).collect()
    }

    #[test]
    fn the_later_clock_wins_in_both_directions() {
        let machines = crate::describe::description(crate::describe::Iris::Linked);
        let builds = &machines.builds;
        let octane2 = builds.iter().find(|b| b.product == "octane2").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let (iris, qemu) = (
            state.join("nvram0.raw.clock"),
            state.join("nvram0-clock.raw"),
        );

        // A store QEMU has yet to write gives iris nothing.
        std::fs::write(&qemu, [0; 24]).unwrap();
        drop(Clocks::take(dir.path(), dir.path(), octane2).unwrap());
        assert!(!iris.exists());
        assert_eq!(std::fs::read(&qemu).unwrap(), [0; 24]);

        std::fs::write(&qemu, record(100)).unwrap();
        let clocks = Clocks::take(dir.path(), dir.path(), octane2).unwrap();
        assert_eq!(std::fs::read(&iris).unwrap(), record(100));
        std::fs::write(&iris, record(200)).unwrap();
        drop(clocks);
        assert_eq!(std::fs::read(&qemu).unwrap(), record(200));

        // What iris kept is never put back in time.
        std::fs::write(&qemu, record(150)).unwrap();
        drop(Clocks::take(dir.path(), dir.path(), octane2).unwrap());
        assert_eq!(std::fs::read(&iris).unwrap(), record(200));

        // A Fuel's record ends with the time of the save.
        let fuel = builds.iter().find(|b| b.product == "fuel").unwrap();
        let short = [&b"M48TREF1"[..], &300_i64.to_le_bytes()].concat();
        std::fs::write(&qemu, &short).unwrap();
        drop(Clocks::take(dir.path(), dir.path(), fuel).unwrap());
        assert_eq!(std::fs::read(&iris).unwrap(), short);

        // iris saved the chip's RAM, and left the record or stamped an old date.
        for (stamp, save) in [(None, 900), (Some(1000_i64), 1200_i64)] {
            let clocks = Clocks::take(dir.path(), dir.path(), fuel).unwrap();
            if let Some(stamp) = stamp {
                let short = [&b"M48TREF1"[..], &stamp.to_le_bytes()].concat();
                std::fs::write(&iris, short).unwrap();
            }
            let ram = std::fs::File::create(state.join("nvram0.raw")).unwrap();
            let saved = UNIX_EPOCH + std::time::Duration::from_secs(save as u64);
            ram.set_modified(saved).unwrap();
            drop(clocks);
            assert_eq!(std::fs::read(&qemu).unwrap()[8..], save.to_le_bytes());
        }

        let indy = builds.iter().find(|b| b.product == "indy").unwrap();
        assert!(Clocks::take(dir.path(), dir.path(), indy)
            .unwrap()
            .0
            .is_empty());
    }

    /// iris names the files of an O2's chip after the flash, and writes zeros
    /// over the part of its RAM it does not keep.
    #[test]
    fn an_o2_has_one_flash_and_chip_on_both_engines() {
        let machines = crate::describe::description(crate::describe::Iris::Linked);
        let o2 = machines.configuration(&"o2.1".parse().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir(&state).unwrap();
        let file = |name: &str| state.join(name);
        std::fs::write(file("nvram0.raw"), [1; 512]).unwrap();
        std::fs::write(file("nvram0-clock.raw"), record(100)).unwrap();
        std::fs::write(file("node0-flash-state.raw"), [9; 512]).unwrap();

        let clocks = Clocks::take(dir.path(), dir.path(), &o2).unwrap();
        assert_eq!(
            std::fs::read(file("node0-flash.raw.rtc")).unwrap(),
            [1; 512]
        );
        assert_eq!(
            std::fs::read(file("node0-flash.raw.rtc.clock")).unwrap(),
            record(100)
        );

        let digest = || std::fs::read(file("node0-flash-state.raw")).unwrap();
        let own = tempfile::tempdir().unwrap();
        forget_flash_record(dir.path(), own.path(), &o2).unwrap();
        assert_eq!(digest(), [9; 512], "a start alone, or a disposable run");
        forget_flash_record(dir.path(), dir.path(), &o2).unwrap();
        assert_eq!(digest(), [0; 512]);

        let mut kept = [0; 512];
        kept[..0x80].fill(2);
        kept[0x88] = 0x20;
        std::fs::write(file("node0-flash.raw.rtc"), kept).unwrap();
        std::fs::write(file("node0-flash.raw.rtc.clock"), record(200)).unwrap();
        drop(clocks);
        let mut ours = [1; 512];
        ours[..0x80].fill(2);
        ours[0x88] = 0x20;
        assert_eq!(std::fs::read(file("nvram0.raw")).unwrap(), ours);
        assert_eq!(
            std::fs::read(file("nvram0-clock.raw")).unwrap(),
            record(200)
        );
        // Later runs start from the machine's own file.
        assert!(!file("node0-flash.raw.rtc").exists());

        // An O2 made before had its chip in iris's file alone.
        std::fs::write(file("nvram0.raw"), [0; 512]).unwrap();
        std::fs::write(file("node0-flash.raw.rtc"), [3; 512]).unwrap();
        drop(Clocks::take(dir.path(), dir.path(), &o2).unwrap());
        assert_eq!(std::fs::read(file("nvram0.raw")).unwrap(), [3; 512]);
    }
}
