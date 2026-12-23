//! Ethernet addresses for new machines, and the check that no two machines
//! side by side share one.
//!
//! A machine's identity MAC is also the base of any further onboard NIC the
//! machine list derives from it (the description's `mac.offset`), so a machine
//! claims the whole run of addresses from its MAC to its MAC plus the
//! largest offset. Machines are compared when they sit in the same parent
//! directory, which is where `create` puts them, or in the working directory.

use crate::describe::SGI_OUI;
use crate::{Build, Description, MachineFile, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// The addresses one machine uses, as 48-bit numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub dir: PathBuf,
    pub first: u64,
    pub last: u64,
}

impl Claim {
    fn overlaps(&self, first: u64, last: u64) -> bool {
        self.first <= last && first <= self.last
    }

    fn describe(&self) -> String {
        if self.first == self.last {
            format!("uses {}", text(self.first))
        } else {
            format!("uses {} to {}", text(self.first), text(self.last))
        }
    }
}

/// The largest offset the machine list derives a NIC at from the machine MAC.
pub fn span(build: &Build) -> u32 {
    build
        .networks
        .iter()
        .filter_map(|adapter| adapter.mac.as_ref())
        .map(|mac| mac.offset)
        .max()
        .unwrap_or(0)
}

fn number(mac: &str) -> Option<u64> {
    if !crate::valid_mac(mac) {
        return None;
    }
    let bytes: Vec<u8> = mac
        .split(':')
        .map(|part| u8::from_str_radix(part, 16).unwrap())
        .collect();
    Some(
        bytes
            .iter()
            .fold(0, |sum, byte| sum << 8 | u64::from(*byte)),
    )
}

fn text(number: u64) -> String {
    let bytes = number.to_be_bytes();
    bytes[2..]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// What one sibling machine claims, or nothing when it has no readable MAC.
fn claim_of(machines: &Description, dir: &Path) -> Option<Claim> {
    let text = fs::read_to_string(dir.join("machine.toml")).ok()?;
    let value: toml::Table = text.parse().ok()?;
    let mac = value.get("identity")?.get("mac")?.as_str()?;
    let first = number(mac)?;
    // A file that does not fit this release still claims its own address.
    let reach = MachineFile::parse(&text)
        .ok()
        .and_then(|file| machines.build(&file.machine).ok().map(|build| span(&build)))
        .unwrap_or(0);
    Some(Claim {
        dir: dir.to_path_buf(),
        first,
        last: first + u64::from(reach),
    })
}

/// The machine directories beside `dir`: the entries of its parent and of
/// the working directory, except `dir` itself. Unreadable entries are
/// skipped. Machine MACs and emu-ids are both checked against these.
pub(crate) fn siblings(dir: &Path) -> Vec<PathBuf> {
    let own = dunce::canonicalize(dir)
        .ok()
        .or_else(|| {
            let parent = dir.parent().filter(|p| !p.as_os_str().is_empty());
            let parent = dunce::canonicalize(parent.unwrap_or(Path::new("."))).ok()?;
            Some(parent.join(dir.file_name()?))
        })
        .unwrap_or_else(|| dir.to_path_buf());
    let mut scanned = Vec::new();
    let mut roots = Vec::new();
    if let Some(parent) = own.parent() {
        roots.push(parent.to_path_buf());
    }
    if let Some(cwd) = std::env::current_dir()
        .ok()
        .and_then(|cwd| dunce::canonicalize(cwd).ok())
    {
        roots.push(cwd);
    }
    roots.dedup();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(path) = dunce::canonicalize(path) else {
                continue;
            };
            if path == own || scanned.contains(&path) || !path.is_dir() {
                continue;
            }
            scanned.push(path);
        }
    }
    scanned
}

/// The claims of every machine in the directories beside `dir`: its parent
/// and the working directory. Unreadable entries are skipped.
pub fn claims(machines: &Description, dir: &Path) -> Vec<Claim> {
    let mut found: Vec<Claim> = siblings(dir)
        .iter()
        .filter_map(|path| claim_of(machines, path))
        .collect();
    found.sort_by(|a, b| a.dir.cmp(&b.dir));
    found
}

fn conflict(claims: &[Claim], first: u64, last: u64) -> Option<&Claim> {
    claims.iter().find(|claim| claim.overlaps(first, last))
}

/// Refuse `mac` when a neighbouring machine already uses an address in the
/// run that `build` would derive from it.
pub fn check_free(
    machines: &Description,
    dir: &Path,
    build: Option<&Build>,
    mac: &str,
) -> Result<()> {
    check_claims(&claims(machines, dir), build.map_or(0, span), mac)
}

/// [`check_free`] against claims already gathered.
pub fn check_claims(claims: &[Claim], reach: u32, mac: &str) -> Result<()> {
    let Some(first) = number(mac) else {
        return Ok(());
    };
    let last = first + u64::from(reach);
    match conflict(claims, first, last) {
        Some(other) => Err(format!(
            "{mac} collides with the machine in {}, which {}. Machines on one \
             network need different MACs; choose another",
            other.dir.display(),
            other.describe()
        )
        .into()),
        None => Ok(()),
    }
}

/// A fresh `08:00:69:XX:XX:XX` whose derived run overlaps no claim. The last
/// byte leaves room for the configuration's offsets, so the run never wraps it.
pub fn generate(build: &Build, claims: &[Claim]) -> Result<String> {
    generate_from(build, claims, || {
        let mut random = [0u8; 3];
        getrandom::fill(&mut random).map_err(|error| format!("no random bytes: {error}"))?;
        Ok(random)
    })
}

fn generate_from(
    build: &Build,
    claims: &[Claim],
    mut random: impl FnMut() -> Result<[u8; 3]>,
) -> Result<String> {
    let reach = span(build);
    let room = 256u32
        .checked_sub(reach)
        .filter(|room| *room > 0)
        .ok_or("the machine list derives NICs too far from the machine MAC")?;
    let prefix = Some(build.mac_prefix())
        .filter(|prefix| prefix.len() == SGI_OUI.len())
        .unwrap_or(SGI_OUI);
    for _ in 0..256 {
        let random = random()?;
        let low = u8::try_from(u32::from(random[2]) % room).unwrap();
        let mac = format!("{prefix}:{:02x}:{:02x}:{low:02x}", random[0], random[1]);
        let first = number(&mac).unwrap();
        if conflict(claims, first, first + u64::from(reach)).is_none() {
            return Ok(mac);
        }
    }
    Err("could not find an unused MAC beside this machine".into())
}

/// Addresses one emu-id-derived MAC leaves for the machine's own NICs.
const EMU_ID_ADDRESSES: u32 = 16;

/// The MAC QEMU's layout gives `emu_id`: SGI's prefix, `E1` for QEMU, the
/// emu-id's high eight bits, then its low four bits over a four-bit index
/// that numbers the machine's own NICs. Emu-id 42 gives `08:00:69:e1:02:a0`,
/// whose host id is `69e102a0`.
///
/// The index leaves room for 16 addresses, so a machine whose description
/// derives a NIC further from the machine MAC cannot take one: the offset
/// would carry into the emu-id.
pub fn from_emu_id(build: &Build, emu_id: u32) -> Result<String> {
    if !(1..=crate::emu_id::MAX).contains(&emu_id) {
        return Err(format!("emu-id {emu_id} is outside 1 to {}", crate::emu_id::MAX).into());
    }
    let reach = span(build);
    if reach >= EMU_ID_ADDRESSES {
        return Err(format!(
            "{} derives a NIC {reach} addresses past the machine MAC, but an address made from \
             an emu-id leaves room for {EMU_ID_ADDRESSES}. Choose the MAC with --mac",
            build.topology
        )
        .into());
    }
    let prefix = Some(build.mac_prefix())
        .filter(|prefix| prefix.len() == SGI_OUI.len())
        .unwrap_or(SGI_OUI);
    let adapter = build.default_network().and_then(|nic| nic.mac.as_ref());
    if adapter.is_some_and(|mac| mac.emu_id_prefix.is_some()) {
        let [_, high, middle, low] = emu_id.to_be_bytes();
        return Ok(format!("{prefix}:{high:02x}:{middle:02x}:{low:02x}"));
    }
    Ok(format!(
        "{prefix}:e1:{:02x}:{:02x}",
        (emu_id >> 4) & 0xff,
        (emu_id & 0xf) << 4
    ))
}

/// The MAC a new machine in `dir` gets: the one asked for, refused when a
/// neighbour has it, else the one `emu_id` gives, else a generated one.
pub fn assign(
    machines: &Description,
    dir: &Path,
    build: &Build,
    requested: Option<&str>,
    emu_id: Option<u32>,
) -> Result<Option<String>> {
    if let Some(mac) = requested {
        check_free(machines, dir, Some(build), mac)?;
        return Ok(Some(mac.to_ascii_lowercase()));
    }
    if let Some(emu_id) = emu_id {
        let mac = from_emu_id(build, emu_id)?;
        check_free(machines, dir, Some(build), &mac)?;
        return Ok(Some(mac));
    }
    generate(build, &claims(machines, dir)).map(Some)
}

/// Choose a fresh identity for a cloned machine that does not collide with
/// siblings of `dst` or with `old`.
pub fn fresh_identity(
    machines: &Description,
    dst: &Path,
    build: &Build,
    old: Option<&crate::Identity>,
) -> Result<crate::Identity> {
    let mut all_claims = claims(machines, dst);
    let reach = u64::from(span(build));
    if let Some(old_mac) = old.and_then(|id| number(&id.mac)) {
        all_claims.push(Claim {
            dir: dst.to_path_buf(),
            first: old_mac,
            last: old_mac + reach,
        });
    }
    let old_emu_id = old.and_then(|id| id.emu_id).filter(|id| *id != 0);
    let mut held: std::collections::HashSet<u32> = crate::emu_id::taken(dst)
        .into_iter()
        .map(|(_, s)| s)
        .collect();
    if let Some(id) = old_emu_id {
        held.insert(id);
    }
    if from_emu_id(build, 1).is_ok() {
        for emu_id in (1..=crate::emu_id::LAST_MINTED).filter(|id| !held.contains(id)) {
            let mac = from_emu_id(build, emu_id)?;
            if check_claims(&all_claims, span(build), &mac).is_ok() {
                return Ok(crate::Identity::new(&mac, Some(emu_id)));
            }
        }
    }
    let mac = generate(build, &all_claims)?;
    let emu_id =
        old_emu_id.and_then(|_| (1..=crate::emu_id::LAST_MINTED).find(|id| !held.contains(id)));
    Ok(crate::Identity::new(&mac, emu_id))
}

/// One warning for each neighbouring machine whose addresses overlap `file`'s.
pub fn duplicate_warnings(machines: &Description, dir: &Path, file: &MachineFile) -> Vec<String> {
    let Some(first) = file.identity.as_ref().and_then(|id| number(&id.mac)) else {
        return vec![];
    };
    let reach = machines
        .build(&file.machine)
        .map_or(0, |build| span(&build));
    let last = first + u64::from(reach);
    claims(machines, dir)
        .iter()
        .filter(|claim| claim.overlaps(first, last))
        .map(|other| {
            format!(
                "this machine's MAC {} collides with the machine in {}, which {}",
                text(first),
                other.dir.display(),
                other.describe()
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{preset, test_machines};

    /// A sibling machine directory that holds only an identity.
    fn sibling(root: &Path, name: &str, mac: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("machine.toml"),
            format!("[identity]\nmac = \"{mac}\"\n"),
        )
        .unwrap();
        dir
    }

    fn with_offset(offset: u32) -> Build {
        let machines = test_machines();
        let mut offer = preset(&machines, "origin200-1").unwrap().clone();
        offer.networks[0].mac.as_mut().unwrap().offset = offset;
        offer
    }

    #[test]
    fn generated_macs_are_sgi_and_leave_room_for_the_offset() {
        let offer = with_offset(200);
        for _ in 0..500 {
            let mac = generate(&offer, &[]).unwrap();
            assert!(mac.starts_with("08:00:69:"), "{mac}");
            assert!(number(&mac).unwrap() & 0xff <= 55, "{mac}");
        }
        let mac = generate_from(&offer, &[], || Ok([1, 2, 255])).unwrap();
        assert_eq!(mac, "08:00:69:01:02:1f");
    }

    #[test]
    fn an_emu_id_gives_the_mac_the_layout_names() {
        let offer = with_offset(0);
        assert_eq!(from_emu_id(&offer, 42).unwrap(), "08:00:69:e1:02:a0");
        assert_eq!(from_emu_id(&offer, 1).unwrap(), "08:00:69:e1:00:10");
        assert_eq!(from_emu_id(&offer, 0x0fff).unwrap(), "08:00:69:e1:ff:f0");
        assert!(from_emu_id(&offer, 0).is_err());
        assert!(from_emu_id(&offer, 4096).is_err());
    }

    #[test]
    fn the_layout_matches_the_vectors_qemu_tests() {
        // QEMU's test-sgi-board-identity: 42 is 08:00:69:E1:02:A0 with host
        // id 69e102a0 (the last four bytes), and every emu-id's address
        // holds the kind byte, then the emu-id across the next 12 bits, with
        // the low nibble left for a node or port.
        let offer = with_offset(0);
        let host_id = |mac: &str| {
            let bytes: Vec<u8> = mac
                .split(':')
                .map(|byte| u8::from_str_radix(byte, 16).unwrap())
                .collect();
            u32::from_be_bytes(bytes[2..].try_into().unwrap())
        };
        assert_eq!(host_id(&from_emu_id(&offer, 42).unwrap()), 0x69e102a0);
        for emu_id in [1, 42, 255, 4094, 4095] {
            let mac = from_emu_id(&offer, emu_id).unwrap();
            let bytes: Vec<u32> = mac
                .split(':')
                .map(|byte| u32::from_str_radix(byte, 16).unwrap())
                .collect();
            assert_eq!(bytes[..4], [0x08, 0x00, 0x69, 0xe1], "{mac}");
            assert_eq!((bytes[4] << 4) | (bytes[5] >> 4), emu_id, "{mac}");
            assert_eq!(bytes[5] & 0xf, 0, "{mac}");
        }
    }

    #[test]
    fn a_nic_past_the_low_nibble_refuses_an_emu_id_mac() {
        // 15 is the last index the emu-id's low nibble leaves.
        assert!(from_emu_id(&with_offset(15), 42).is_ok());
        let error = from_emu_id(&with_offset(16), 42).unwrap_err().to_string();
        assert!(error.contains("16 addresses past"), "{error}");
        assert!(error.contains("--mac"), "{error}");
    }

    #[test]
    fn assign_derives_from_the_emu_id_unless_a_mac_is_asked_for() {
        let root = tempfile::tempdir().unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let new = root.path().join("new");
        assert_eq!(
            assign(&machines, &new, offer, None, Some(42)).unwrap(),
            Some("08:00:69:e1:02:a0".into())
        );
        assert_eq!(
            assign(&machines, &new, offer, Some("08:00:69:12:34:56"), Some(42)).unwrap(),
            Some("08:00:69:12:34:56".into())
        );
        // A neighbour already on that address refuses it.
        sibling(root.path(), "other", "08:00:69:e1:02:a0");
        assert!(assign(&machines, &new, offer, None, Some(42)).is_err());
    }

    #[test]
    fn a_sibling_that_holds_the_address_forces_regeneration() {
        let root = tempfile::tempdir().unwrap();
        let machines = test_machines();
        let other = sibling(root.path(), "other", "08:00:69:01:02:10");
        let claims = claims(&machines, &root.path().join("new"));
        assert_eq!(claims.len(), 1);
        let mut draws = vec![[1, 2, 0x10], [3, 4, 5]].into_iter();
        let mac = generate_from(&with_offset(0), &claims, || Ok(draws.next().unwrap())).unwrap();
        assert_eq!(mac, "08:00:69:03:04:05");
        // A neighbour's derived run counts as taken, not only its base.
        let ranged = [Claim {
            dir: other,
            first: number("08:00:69:01:02:10").unwrap(),
            last: number("08:00:69:01:02:20").unwrap(),
        }];
        let mut draws = vec![[1, 2, 0x18], [3, 4, 5]].into_iter();
        let mac = generate_from(&with_offset(0), &ranged, || Ok(draws.next().unwrap())).unwrap();
        assert_eq!(mac, "08:00:69:03:04:05");
    }

    #[test]
    fn an_explicit_duplicate_is_refused_naming_the_sibling() {
        let root = tempfile::tempdir().unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let other = sibling(root.path(), "other", "08:00:69:01:02:10");
        let new = root.path().join("new");
        let error = assign(&machines, &new, offer, Some("08:00:69:01:02:10"), None)
            .unwrap_err()
            .to_string();
        let canonical = dunce::canonicalize(&other).unwrap();
        assert!(error.contains(canonical.to_str().unwrap()), "{error}");
        assert!(error.contains("08:00:69:01:02:10"), "{error}");
        assert_eq!(
            assign(&machines, &new, offer, Some("08:00:69:01:02:11"), None).unwrap(),
            Some("08:00:69:01:02:11".into())
        );
    }
}
