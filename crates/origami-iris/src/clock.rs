//! The guest's clock, passed between iris and QEMU.
//!
//! Both keep what the clock chip needs to go on ticking while the machine is
//! off in a file of the same bytes: a tag naming the chip, then the host's time
//! at the save. A DS1685's adds the guest's time. iris reads
//! `<store>.raw.clock`, QEMU the store `<store>-clock`.

use origami_machine::describe::Store;
use origami_machine::stores::state_path;
use origami_machine::{Build, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Passes the clocks on when the machine has stopped: hold it while iris runs,
/// and drop it before the machine's lock.
pub struct Clocks(Vec<Pair>);

struct Pair {
    iris: PathBuf,
    qemu: PathBuf,
}

impl Clocks {
    /// Give iris the clocks QEMU last kept for the machine in `dir`.
    pub fn take(dir: &Path, build: &Build) -> Result<Self> {
        if !crate::describe::Model::of(build)?.shares_clock {
            return Ok(Self(vec![]));
        }
        let pair = |store: &Store| {
            let path = state_path(dir, store);
            Pair {
                iris: path.with_extension("raw.clock"),
                qemu: path.with_file_name(format!("{}-clock.raw", store.name)),
            }
        };
        let clocks = Self(build.stores.iter().map(pair).collect());
        for pair in &clocks.0 {
            pass(&pair.qemu, &pair.iris)?;
        }
        Ok(clocks)
    }
}

impl Drop for Clocks {
    fn drop(&mut self) {
        for pair in &self.0 {
            if let Err(error) = pass(&pair.iris, &pair.qemu) {
                eprintln!("warning: QEMU will not see the guest's clock: {error}");
            }
        }
    }
}

/// Copy the clock in `from` over the one in `to`, unless `to` was saved later.
fn pass(from: &Path, to: &Path) -> Result<()> {
    let record = |path: &Path| match std::fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    };
    let bytes = record(from)?;
    if saved_at(&bytes) <= saved_at(&record(to)?) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(to.parent().unwrap_or(Path::new(".")))?;
    file.write_all(&bytes)?;
    file.persist(to).map_err(|error| error.error)?;
    Ok(())
}

/// The host time a record was saved at; None for the zeros of a new store.
fn saved_at(record: &[u8]) -> Option<i64> {
    let (tag, rest) = record.split_first_chunk::<8>()?;
    let time = rest.first_chunk::<8>()?;
    (*tag != [0; 8]).then(|| i64::from_le_bytes(*time))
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
        let builds = machines.configurations();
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
        drop(Clocks::take(dir.path(), octane2).unwrap());
        assert!(!iris.exists());
        assert_eq!(std::fs::read(&qemu).unwrap(), [0; 24]);

        std::fs::write(&qemu, record(100)).unwrap();
        let clocks = Clocks::take(dir.path(), octane2).unwrap();
        assert_eq!(std::fs::read(&iris).unwrap(), record(100));
        std::fs::write(&iris, record(200)).unwrap();
        drop(clocks);
        assert_eq!(std::fs::read(&qemu).unwrap(), record(200));

        // What iris kept is never put back in time.
        std::fs::write(&qemu, record(150)).unwrap();
        drop(Clocks::take(dir.path(), octane2).unwrap());
        assert_eq!(std::fs::read(&iris).unwrap(), record(200));

        // A Fuel's record ends with the time of the save.
        let fuel = builds.iter().find(|b| b.product == "fuel").unwrap();
        let short = [&b"M48TREF1"[..], &300_i64.to_le_bytes()].concat();
        std::fs::write(&qemu, &short).unwrap();
        drop(Clocks::take(dir.path(), fuel).unwrap());
        assert_eq!(std::fs::read(&iris).unwrap(), short);

        let indy = builds.iter().find(|b| b.product == "indy").unwrap();
        assert!(Clocks::take(dir.path(), indy).unwrap().0.is_empty());
    }
}
