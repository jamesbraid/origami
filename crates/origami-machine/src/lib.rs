use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};

pub mod addressing;
pub mod assets;
pub mod console;
pub mod control;
pub mod describe;
pub mod dir;
pub mod emu_id;
pub mod error;
pub mod graphics;
pub mod install;
pub mod instigator;
pub mod listing;
pub mod mac;
pub mod migrate;
pub mod model;
pub mod nvram;
pub mod profiles;
#[cfg(unix)]
pub mod protected_media;
pub mod ready;
pub mod serial;
pub mod settings;
pub mod shares;
pub mod spawn_backend;
pub mod stores;
pub mod supervisor;

/// The error every fallible call here returns. It is `Send + Sync`, so it
/// crosses threads and the facade's event queue; strings, I/O, TOML and JSON
/// errors convert with `?` and `.into()`, and `downcast_ref` still finds the
/// source.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub use describe::{Build, ConfigurationId, Description};
use error::{Kind, Kinded};

pub type Result<T> = std::result::Result<T, Error>;

/// The machine.toml format. Format 2 machines keep QEMU-created storage;
/// format 3 adds the module controller NVRAM; format 4 stores each graphics
/// pipe in place of one graphics name; format 5 names the engine in
/// `[engine]` and records the firmware that seeded the stores.
pub const MACHINE_FORMAT: u32 = 5;

/// The last format that kept QEMU's options in `[qemu]`. It is read, and
/// upgraded to the current format on `origami upgrade`.
pub const FORMAT_WITH_QEMU_TABLE: u32 = 4;

/// A machine.toml written by a later Origami than this one reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooNew {
    pub found: i64,
    pub path: Option<PathBuf>,
}

impl std::fmt::Display for TooNew {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{} is ", path.display())?;
        }
        write!(
            f,
            "machine format {}, which this Origami does not read (it reads up to format \
             {MACHINE_FORMAT}); use a newer Origami",
            self.found
        )
    }
}

impl std::error::Error for TooNew {}

/// Refuse a machine MAC the machine's PROM does not accept: one outside the
/// prefix the machine list names.
pub fn check_mac(build: &Build, mac: &str) -> Result<()> {
    let prefix = build.mac_prefix();
    if mac
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    {
        return Ok(());
    }
    Err(format!(
        "{} needs an Ethernet address starting {prefix}, not {mac}; its PROM refuses other addresses",
        listing::machine_name(&build.topology)
    )
    .into())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineFile {
    pub format: u32,
    pub machine: Machine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<Identity>,
    #[serde(default)]
    pub network: Network,
    /// The graphics pipes; none for a machine without graphics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pipe: Vec<graphics::Pipe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drive: Vec<Drive>,
    /// Host folders the guest mounts over NFS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub share: Vec<Share>,
    /// Peripheral port bindings (`raw` or `rfc2217`) for secondary UARTs and `plp0`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port: Vec<PortBinding>,
    /// The firmware images that seeded the stores, where known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<model::FirmwareRecord>,
    /// Settings applied once the PROM has initialised the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firstboot: Option<model::FirstBoot>,
    /// Which engine runs the machine, and the options only it reads.
    pub engine: model::EngineChoice,
}

impl MachineFile {
    /// Read `text` as a machine.toml of the current format, or of format 4,
    /// whose `[qemu]` table becomes `[engine]`. Older formats need an
    /// upgrade, which this refuses with the same words `read_machine` uses.
    pub fn parse(text: &str) -> Result<Self> {
        match migrate::format(text) {
            Some(found) if found > i64::from(MACHINE_FORMAT) => {
                Err(Box::new(TooNew { found, path: None }))
            }
            Some(found) if found == i64::from(FORMAT_WITH_QEMU_TABLE) => {
                let legacy: LegacyFile = toml::from_str(text)?;
                Ok(legacy.into())
            }
            _ => Ok(toml::from_str(text)?),
        }
    }
}

/// A format 4 machine.toml, which kept QEMU's options in `[qemu]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LegacyFile {
    format: u32,
    machine: Machine,
    identity: Option<Identity>,
    #[serde(default)]
    network: Network,
    #[serde(default)]
    pipe: Vec<graphics::Pipe>,
    #[serde(default)]
    drive: Vec<Drive>,
    #[serde(default)]
    share: Vec<Share>,
    #[serde(default)]
    qemu: LegacyQemu,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyQemu {
    #[serde(default, rename = "extra-args")]
    extra_args: Vec<String>,
}

impl From<LegacyFile> for MachineFile {
    fn from(old: LegacyFile) -> Self {
        debug_assert_eq!(old.format, FORMAT_WITH_QEMU_TABLE);
        Self {
            format: MACHINE_FORMAT,
            machine: old.machine,
            identity: old.identity,
            network: old.network,
            pipe: old.pipe,
            drive: old.drive,
            share: old.share,
            port: Vec::new(),
            firmware: None,
            firstboot: None,
            engine: model::EngineChoice::qemu(&old.qemu.extra_args),
        }
    }
}

/// Identity QEMU builds into the machine's own records. An SN1 machine's L1
/// serves `mac` to its firmware and gives it to the IOC3.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub mac: String,
    /// The `emu-id` QEMU builds the machine's serials and station address
    /// from, 1 to 4095. A machine made before emu-ids has none.
    #[serde(default, rename = "emu-id", skip_serializing_if = "Option::is_none")]
    pub emu_id: Option<u32>,
}

impl Identity {
    /// An identity with `mac`, lowercased as machine files keep it.
    pub fn new(mac: &str, emu_id: Option<u32>) -> Self {
        Self {
            mac: mac.to_ascii_lowercase(),
            emu_id,
        }
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The file's digest, read in pieces: disks are far larger than memory should hold.
pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(default = "default_network_mode")]
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Host interface a tap network attaches to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forward: Vec<PortForward>,
    /// The address the shares are served at on a tap or vmnet network,
    /// with the network's prefix length, such as `192.168.1.50/24`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_address: Option<String>,
    /// The `A.B.C.0/24` that user, private and install networking use;
    /// `10.98.0.0/24` when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<String>,
}

/// A host folder the guest mounts as `ADDRESS:/name`.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub name: String,
    pub path: PathBuf,
}

/// A peripheral socket binding for a secondary UART or parallel port (`plp0`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PortBinding {
    pub name: String,
    pub socket: String,
    #[serde(default = "default_port_protocol")]
    pub protocol: String,
}

fn default_port_protocol() -> String {
    "raw".into()
}

/// Parsed `--rtc` specification (`host`, `vm`, or ISO-8601 timestamp).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RtcSpec {
    Host,
    Vm,
    /// Normalized `YYYY-MM-DDTHH:MM:SS` for QEMU `-rtc base=`.
    DateTime(String),
}

impl RtcSpec {
    pub fn qemu_rtc_arg(&self) -> String {
        match self {
            RtcSpec::Host => "base=localtime".into(),
            RtcSpec::Vm => "clock=vm".into(),
            RtcSpec::DateTime(ts) => format!("base={ts}"),
        }
    }
}

/// Parse `host`, `vm`, or an ISO-8601 date/datetime (`YYYY-MM-DD[THH:MM:SS[Z]]`).
pub fn parse_rtc(value: &str) -> Result<RtcSpec> {
    let trimmed = value.trim();
    match trimmed {
        "host" => return Ok(RtcSpec::Host),
        "vm" => return Ok(RtcSpec::Vm),
        _ => {}
    }
    let bad = || {
        format!(
            "invalid --rtc value '{value}': expected 'host', 'vm', or ISO-8601 YYYY-MM-DD[THH:MM:SS[Z]]"
        )
    };
    let s = trimmed.strip_suffix('Z').unwrap_or(trimmed);
    let (date, time) = match s.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => {
            if trimmed.ends_with('Z') {
                return Err(bad().into());
            }
            (s, None)
        }
    };
    let d_parts: Vec<&str> = date.split('-').collect();
    if d_parts.len() != 3 || d_parts[0].len() != 4 || d_parts[1].len() != 2 || d_parts[2].len() != 2
    {
        return Err(bad().into());
    }
    let year: u32 = d_parts[0].parse().map_err(|_| bad())?;
    let month: u32 = d_parts[1].parse().map_err(|_| bad())?;
    let day: u32 = d_parts[2].parse().map_err(|_| bad())?;
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return Err(bad().into());
    }
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => unreachable!(),
    };
    if !(1..=max_day).contains(&day) {
        return Err(bad().into());
    }
    let (hour, min, sec) = match time {
        None => (0, 0, 0),
        Some(t) => {
            let t_parts: Vec<&str> = t.split(':').collect();
            if t_parts.len() != 3
                || t_parts[0].len() != 2
                || t_parts[1].len() != 2
                || t_parts[2].len() != 2
            {
                return Err(bad().into());
            }
            let h: u32 = t_parts[0].parse().map_err(|_| bad())?;
            let m: u32 = t_parts[1].parse().map_err(|_| bad())?;
            let sc: u32 = t_parts[2].parse().map_err(|_| bad())?;
            if h > 23 || m > 59 || sc > 59 {
                return Err(bad().into());
            }
            (h, m, sc)
        }
    };
    Ok(RtcSpec::DateTime(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}"
    )))
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PortForward {
    pub name: String,
    pub protocol: String,
    pub host_port: u16,
    pub guest_port: u16,
}

fn default_network_mode() -> String {
    "user".into()
}

impl Default for Network {
    fn default() -> Self {
        Self {
            mode: default_network_mode(),
            endpoint: None,
            interface: None,
            forward: vec![],
            share_address: None,
            subnet: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub population: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub inputs: std::collections::BTreeMap<String, String>,
    pub model: String,
    pub nodes: u32,
    pub cpus_per_node: u32,
    /// The processor module, where the topology offers a choice; absent
    /// means its default. Each node's flash records the module when the
    /// machine is created, so it never changes afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processor: Option<String>,
    pub memory_per_node: String,
    /// The chardev name of the console line, such as `ioc3_a`, when it
    /// differs from the machine list's primary console.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console: Option<String>,
    /// Guest RTC mode (`host`, `vm`, or ISO-8601 timestamp).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtc: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Drive {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub bus: u32,
    pub target: u32,
    pub image: String,
    #[serde(default)]
    pub read_only: bool,
    /// Leave the image as it is: guest writes go to an overlay in the machine
    /// directory, or to a `.diff.chd` already beside a CHD image.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_specific: Option<String>,
}

/// `arg` quoted so a shell reads it back as one word.
pub fn shell_quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        arg.into()
    } else if cfg!(windows) {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Whether `path` names a MAME CHD image.
pub fn is_chd(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("chd"))
}

/// The files in `state/disks` that hold iris's changes to the disk at SCSI `target`.
pub fn iris_disk_writes(machine: &Path, target: u32) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(machine.join("state/disks")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let prefix = format!("disk-{target}.");
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && (name.ends_with(".overlay") || name.ends_with(".diff.chd"))
        {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// Whether `path` names a qcow2 image.
pub fn is_qcow2(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("qcow2"))
}

/// QEMU block format name for a disk image path.
pub fn disk_format(path: &Path) -> &'static str {
    if is_qcow2(path) {
        "qcow2"
    } else if is_chd(path) {
        "chd"
    } else {
        "raw"
    }
}

/// Refuse a file that is not a version 5 CHD hard disk with 512-byte
/// sectors, the only kind QEMU's chd driver opens. The check reads the
/// header only: the magic, the version and the unit size.
pub fn check_chd(path: &Path) -> Result<()> {
    use std::io::Read;
    let mut header = [0u8; 64];
    let read = fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::UnexpectedEof => {
                format!("{} is not a CHD image", path.display())
            }
            _ => format!("{}: {error}", path.display()),
        });
    read?;
    if &header[..8] != b"MComprHD" {
        return Err(format!("{} is not a CHD image", path.display()).into());
    }
    let version = u32::from_be_bytes(header[12..16].try_into()?);
    if version != 5 {
        return Err(format!(
            "{} is CHD version {version}; only version 5 is supported",
            path.display()
        )
        .into());
    }
    let unit = u32::from_be_bytes(header[60..64].try_into()?);
    if unit != 512 {
        return Err(format!(
            "{} has {unit}-byte units, not 512-byte sectors; only hard disk CHDs are supported",
            path.display()
        )
        .into());
    }
    Ok(())
}

/// The product's SGI name. Origin 3000 and Onyx 3000 share a product, so the
/// topology picks the model.
pub fn product_label(product: &str, topology: Option<&str>) -> String {
    let topology = topology.unwrap_or_default();
    let label = match product {
        "fuel" => "Fuel",
        "indigo2" => "Indigo2",
        "indy" => "Indy",
        "magnum" => "MIPS Magnum",
        "o2" => "O2",
        "o2plus" => "O2+",
        "octane" => "Octane",
        "octane2" => "Octane2",
        "onyx2" => "Onyx2",
        "onyx4" => "Onyx 4",
        "onyx350" => "Onyx 350",
        "origin200" => "Origin 200",
        "origin2000" => "Origin 2000",
        "origin300" => "Origin 300",
        "origin350" => "Origin 350",
        "tezro" => "Tezro",
        "origin3000" => match topology {
            "onyx3000" => "Onyx 3000",
            "onyx3400-ir" => "Onyx 3400",
            "origin3200" => "Origin 3200",
            "origin3400" => "Origin 3400",
            t if t.starts_with("origin3900") => "Origin 3900",
            _ => "Origin 3000",
        },
        other => return other.to_string(),
    };
    label.to_string()
}

pub fn presets(machines: &Description) -> Vec<(String, Build)> {
    profiles::presets(machines)
}

pub fn preset(machines: &Description, name: &str) -> Result<Build> {
    presets(machines)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, build)| build)
        .ok_or_else(|| format!("unknown or unimplemented preset: {name}").into())
}

/// Keep an earlier format's machine.toml as `machine.toml.format<N>` before
/// a newer one replaces it, so a release that reads only N still has it.
/// Returns the copy's path, or None when the file is current or absent.
pub fn keep_older_format(dir: &Path) -> Result<Option<PathBuf>> {
    let path = dir.join("machine.toml");
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(None);
    };
    let Some(old) = migrate::format(&text).filter(|f| (1..i64::from(MACHINE_FORMAT)).contains(f))
    else {
        return Ok(None);
    };
    let copy = dir.join(format!("machine.toml.format{old}"));
    fs::write(&copy, text)?;
    Ok(Some(copy))
}

/// Replace the machine.toml in `dir` with `file`. The new text is written
/// beside it first and moved into place last, and an earlier format's file
/// is kept (see [`keep_older_format`]). On failure the old file stays and
/// nothing else is left.
pub fn write_machine(dir: &Path, file: &MachineFile) -> Result<()> {
    let temporary = dir.join("machine.toml.upgrade");
    let mut kept = None;
    let result = (|| -> Result<()> {
        fs::write(&temporary, toml::to_string_pretty(file)?)?;
        kept = keep_older_format(dir)?;
        fs::rename(&temporary, dir.join("machine.toml"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
        if let Some(copy) = kept {
            let _ = fs::remove_file(copy);
        }
    }
    result
}

pub fn read_machine(dir: &Path) -> Result<MachineFile> {
    let path = dir.join("machine.toml");
    let text = fs::read_to_string(&path).map_err(|error| {
        Kinded::new(
            Kind::NotFound,
            format!(
                "cannot read {}: {error}. Use a machine directory created with origami create",
                path.display()
            ),
        )
    })?;
    if let Some(found) = migrate::format(&text).filter(|f| *f > i64::from(MACHINE_FORMAT)) {
        return Err(Box::new(TooNew {
            found,
            path: Some(path),
        }));
    }
    // Format 1 has sections the current format refuses, so check it first.
    let release = match migrate::format(&text) {
        Some(1) => Some("0.1"),
        Some(2) => Some("0.2"),
        Some(3) => Some("0.3"),
        _ => None,
    };
    if let Some(release) = release {
        return Err(Kinded::new(
            Kind::NeedsUpgrade,
            format!(
                "{} is from Origami {release}; upgrade it once with origami upgrade {}",
                path.display(),
                dir.display()
            ),
        )
        .into());
    }
    // A machine made against the version 2 machine list stored a node board,
    // which version 3 folds into the topology name.
    let stored_board = toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|table| table.get("machine")?.get("board").cloned());
    if stored_board.is_some() {
        return Err(Kinded::new(
            Kind::NeedsUpgrade,
            format!(
                "{} stores a node board, which the machine list no longer takes apart from the \
                 topology; upgrade it once with origami upgrade {}",
                path.display(),
                dir.display()
            ),
        )
        .into());
    }
    // An unreleased build kept the emu-id as `[identity] serial`, which is
    // QEMU's text serial now.
    let numbered_serial = toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|table| table.get("identity")?.get("serial")?.as_integer());
    if numbered_serial.is_some() {
        return Err(format!(
            "{} has the emu-id as [identity] serial, as an unreleased build wrote it; upgrade \
             it once with origami upgrade {}",
            path.display(),
            dir.display()
        )
        .into());
    }
    MachineFile::parse(&text).map_err(|error| {
        format!("invalid machine configuration {}: {error}", path.display()).into()
    })
}

pub fn tcp_endpoint(endpoint: &str) -> Result<Option<SocketAddrV4>> {
    let Some(address) = endpoint.strip_prefix("tcp:") else {
        return Ok(None);
    };
    let address: SocketAddrV4 = address
        .parse()
        .map_err(|_| "private TCP endpoint must be tcp:127.0.0.1:PORT")?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("private TCP endpoint needs a loopback IPv4 address and nonzero port".into());
    }
    Ok(Some(address))
}

/// Give the machine `mac`, the one Ethernet address QEMU uses for its
/// identity records and onboard adapter. A machine keeps the address it has:
/// changing it would change the identity an installed guest knows.
pub fn set_machine_mac(
    machines: &Description,
    dir: &Path,
    file: &mut MachineFile,
    mac: Option<&str>,
) -> Result<()> {
    let Some(mac) = mac else { return Ok(()) };
    if !valid_mac(mac) {
        return Err("--mac must contain six hexadecimal bytes".into());
    }
    if let Ok(build) = machines.build(&file.machine) {
        check_mac(&build, mac)?;
    }
    let mac = mac.to_ascii_lowercase();
    match &file.identity {
        Some(identity) if !identity.mac.eq_ignore_ascii_case(&mac) => Err(format!(
            "this machine's MAC is {}; omit --mac or pass that address",
            identity.mac
        )
        .into()),
        Some(_) => Ok(()),
        None => {
            mac::check_free(
                machines,
                dir,
                machines.build(&file.machine).ok().as_ref(),
                &mac,
            )?;
            file.identity = Some(Identity { mac, emu_id: None });
            Ok(())
        }
    }
}

/// Like `set_machine_mac`, for a change that needs the machine to have a MAC:
/// a machine with no identity gets an emu-id, as `create` would give it, and
/// the MAC that emu-id derives, unless one is asked for. Returns the address
/// it generated.
pub fn ensure_machine_mac(
    machines: &Description,
    dir: &Path,
    file: &mut MachineFile,
    mac: Option<&str>,
) -> Result<Option<String>> {
    let offer = &machines.build(&file.machine)?;
    if file.identity.is_some() {
        set_machine_mac(machines, dir, file, mac)?;
        return Ok(None);
    }
    let emu_id = emu_id::assign(machines, dir, offer, None, mac.is_none())?;
    if mac.is_some() {
        set_machine_mac(machines, dir, file, mac)?;
        if let Some(identity) = file.identity.as_mut() {
            identity.emu_id = Some(emu_id);
        }
        return Ok(None);
    }
    let generated = mac::assign(machines, dir, offer, None, Some(emu_id))?;
    if let Some(mac) = &generated {
        file.identity = Some(Identity::new(mac, Some(emu_id)));
    }
    Ok(generated)
}

pub fn valid_mac(mac: &str) -> bool {
    let parts: Vec<_> = mac.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|part| part.len() == 2 && u8::from_str_radix(part, 16).is_ok())
}

/// The memory each node of `machine` has, in MiB.
pub(crate) fn memory_mib(machine: &Machine) -> Result<u32> {
    Ok(machine
        .memory_per_node
        .strip_suffix("MiB")
        .ok_or("memory_per_node must use MiB")?
        .parse()?)
}

/// Refuse `memory` MiB per node unless `build` accepts it.
fn check_memory(build: &Build, memory: u32) -> Result<()> {
    if build.memory.accepted.contains(&memory) {
        return Ok(());
    }
    let accepted: Vec<_> = build.memory.accepted.iter().map(u32::to_string).collect();
    Err(format!(
        "{memory} MiB per node is not offered for {} with {} MHz {}; choose {}",
        build.topology,
        build.processor.clock_hz / 1_000_000,
        build.processor.part,
        accepted.join(", ")
    )
    .into())
}

/// Check the network choice against what this host's QEMU can run. Tap
/// names the host interface in `interface`; private and vmnet use `endpoint`.
pub fn validate_network(file: &MachineFile) -> Result<()> {
    let mode = file.network.mode.as_str();
    addressing::Addresses::of(file)?;
    match mode {
        "none" | "user" if file.network.endpoint.is_none() && file.network.interface.is_none() => {
            return Ok(())
        }
        // Without an endpoint, `run` hosts the network itself.
        "private" => {
            if let Some(endpoint) = file.network.endpoint.as_deref() {
                if endpoint.is_empty() {
                    return Err("private network endpoint cannot be empty".into());
                }
                let tcp = tcp_endpoint(endpoint)?;
                if cfg!(windows) && tcp.is_none() {
                    return Err("Windows private network requires a loopback TCP endpoint".into());
                }
            }
        }
        // tap-bsd needs a third-party kernel extension that Apple silicon
        // does not load, so macOS uses vmnet instead.
        "tap" if cfg!(target_os = "macos") => {
            return Err("tap networking is unavailable on macOS; use --mode vmnet".into())
        }
        "tap" => {
            if file.network.interface.as_deref().unwrap_or("").is_empty() {
                return Err("tap network needs --interface".into());
            }
        }
        "vmnet" if !cfg!(target_os = "macos") => return Err("vmnet networking needs macOS".into()),
        "vmnet" => {
            let endpoint = file.network.endpoint.as_deref().unwrap_or("");
            if endpoint.is_empty() || endpoint.starts_with("tcp:") {
                return Err("vmnet network needs the socket_vmnet socket path".into());
            }
        }
        _ => return Err("network mode must be user, none, private, tap or vmnet".into()),
    }
    // Installation serves the guest by its Ethernet address, and machines
    // sharing a LAN or vmnet subnet would collide on QEMU's default one.
    if file.identity.is_none() {
        return Err(format!("{mode} networking needs the machine's MAC; supply --mac").into());
    }
    Ok(())
}

/// Validate configured peripheral port bindings (`[[port]]`).
pub fn validate_ports(build: &Build, ports: &[PortBinding]) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for port in ports {
        if port.name.is_empty() {
            return Err("port binding name must not be empty".into());
        }
        if !names.insert(&port.name) {
            return Err(format!("duplicate port binding: {}", port.name).into());
        }
        if port.socket.trim().is_empty() {
            return Err(format!("port {} needs a socket path or host:port", port.name).into());
        }
        if !matches!(port.protocol.as_str(), "raw" | "rfc2217") {
            return Err(format!(
                "port {} protocol must be 'raw' or 'rfc2217' (got '{}')",
                port.name, port.protocol
            )
            .into());
        }
        let is_parallel = port.name == "plp0";
        let is_uart = serial::console_choices(build)
            .iter()
            .any(|c| c.name == port.name);
        if !is_parallel && !is_uart {
            let mut choices: Vec<String> = serial::console_choices(build)
                .into_iter()
                .map(|c| c.name)
                .collect();
            choices.push("plp0".into());
            return Err(format!(
                "{} has no port '{}'; choose {}",
                build.topology,
                port.name,
                choices.join(", ")
            )
            .into());
        }
    }
    Ok(())
}

/// Check `file` against the rules every engine shares. The engine's own
/// checks, such as its extra arguments, are its adapter's to run.
pub fn validate(machines: &Description, dir: &Path, file: &MachineFile) -> Result<Build> {
    if file.format != MACHINE_FORMAT {
        return Err(format!("unsupported machine format {}", file.format).into());
    }
    memory_mib(&file.machine)?;
    let build = machines.build(&file.machine)?;
    if let Some(problem) = machines.part_problems(&build, file).into_iter().next() {
        return Err(match problem.code.as_str() {
            "graphics" => error::Kinded::new(error::Kind::Graphics, problem.message).into(),
            _ => problem.message.into(),
        });
    }
    if let Some(rtc) = file.machine.rtc.as_deref() {
        parse_rtc(rtc)?;
    }
    validate_ports(&build, &file.port)?;
    validate_network(file)?;
    shares::validate(file)?;
    let mut names = std::collections::HashSet::new();
    let mut host_ports = std::collections::HashSet::new();
    for forward in &file.network.forward {
        if forward.name.is_empty()
            || !forward
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err("forward name must use letters, digits, hyphens, or underscores".into());
        }
        if !matches!(forward.protocol.as_str(), "tcp" | "udp") {
            return Err(format!("forward {} must use tcp or udp", forward.name).into());
        }
        if forward.guest_port == 0 {
            return Err(format!("forward {} needs a nonzero guest port", forward.name).into());
        }
        if !names.insert(&forward.name) {
            return Err(format!("duplicate forward name: {}", forward.name).into());
        }
        if forward.host_port != 0 && !host_ports.insert((&forward.protocol, forward.host_port)) {
            return Err(format!(
                "duplicate {} host port {}",
                forward.protocol, forward.host_port
            )
            .into());
        }
    }
    stores::check_state(dir, &build)?;
    if let Some(identity) = &file.identity {
        if !valid_mac(&identity.mac) {
            return Err("identity MAC must contain six hexadecimal bytes".into());
        }
        // 0 is "not configured", valid in a hand-edited file; the CLI never
        // writes it.
        if identity.emu_id.is_some_and(|emu_id| emu_id > emu_id::MAX) {
            return Err(format!(
                "identity emu-id must be from 0 to {}. Change [identity] emu-id in {}",
                emu_id::MAX,
                dir.join("machine.toml").display()
            )
            .into());
        }
        // An older machine may hold an address its PROM refuses. Say so,
        // rather than change the identity an installed guest knows.
        check_mac(&build, &identity.mac).map_err(|error| {
            format!(
                "{error}. Change [identity] mac in {}",
                dir.join("machine.toml").display()
            )
        })?;
    }
    let mut occupied = std::collections::HashSet::new();
    for drive in &file.drive {
        let bus = build.scsi_bus_name(drive.bus);
        check_target(&build, drive)?;
        if !occupied.insert((drive.bus, drive.target)) {
            return Err(format!("duplicate SCSI target {} on {}", drive.target, bus).into());
        }
        if !matches!(drive.kind.as_str(), "disk" | "cdrom" | "tape") {
            return Err(format!("unsupported drive type {}", drive.kind).into());
        }
        if drive.kind == "cdrom" && !drive.read_only {
            return Err("CD-ROM must be read-only".into());
        }
        let image = resolve(dir, &drive.image);
        if !image.is_file() {
            return Err(format!("missing drive image {}", drive.image).into());
        }
        if is_chd(&image) {
            if drive.kind != "disk" {
                return Err(format!(
                    "{} is a CHD image, which attaches as a disk only; CD-ROM and tape CHDs are not supported",
                    drive.image
                )
                .into());
            }
            check_chd(&image)?;
        } else if drive.overlay && drive.kind != "disk" {
            return Err(format!("overlay applies to disk images, not {}", drive.kind).into());
        }
    }
    Ok(build)
}

/// Refuse a drive at a SCSI address `build` lacks.
pub(crate) fn check_target(build: &Build, drive: &Drive) -> Result<()> {
    let targets = build.scsi_bus(drive.bus).map_or(&[][..], |s| &s.targets);
    if targets.contains(&drive.target) {
        return Ok(());
    }
    let bus = build.scsi_bus_name(drive.bus);
    Err(format!(
        "unsupported SCSI target {} on {bus}, which takes {targets:?}",
        drive.target
    )
    .into())
}

pub fn resolve(dir: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    }
}

pub fn validate_create_inputs(
    dir: &Path,
    build: &Build,
    memory_per_node: Option<u32>,
    mac: Option<&str>,
) -> Result<()> {
    validate_create_settings(build, memory_per_node, mac)?;
    match fs::symlink_metadata(dir) {
        Ok(_) => Err(format!("destination already exists: {}", dir.display()).into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn validate_create_settings(
    build: &Build,
    memory_per_node: Option<u32>,
    mac: Option<&str>,
) -> Result<()> {
    check_memory(
        build,
        memory_per_node.unwrap_or(profiles::default_memory(build)),
    )?;
    if mac.is_some_and(|mac| !valid_mac(mac)) {
        return Err("--mac must contain six hexadecimal bytes".into());
    }
    if let Some(mac) = mac {
        check_mac(build, mac)?;
    }
    Ok(())
}

/// What creates a new machine's storage: the engine that makes the files
/// and the original firmware images it reads.
pub struct MachineInit<'a> {
    pub stores: &'a dyn stores::StorePreparer,
    pub boot_prom: &'a Path,
    pub io_prom: Option<&'a Path>,
}

/// Initial settings written when a machine is created.
pub struct MachineCreateOptions {
    pub memory_per_node: Option<u32>,
    pub identity: Option<Identity>,
    pub pipes: Vec<graphics::Pipe>,
    pub inputs: std::collections::BTreeMap<String, String>,
    pub network: Option<Network>,
}

pub fn create_configured(
    dir: &Path,
    build: &Build,
    init: &MachineInit<'_>,
    memory_per_node: Option<u32>,
    identity: Option<Identity>,
    pipes: Vec<graphics::Pipe>,
    inputs: std::collections::BTreeMap<String, String>,
) -> Result<()> {
    create_configured_with_network(
        dir,
        build,
        init,
        MachineCreateOptions {
            memory_per_node,
            identity,
            pipes,
            inputs,
            network: None,
        },
    )
}

/// Create a machine with an explicit initial network configuration.
pub fn create_configured_with_network(
    dir: &Path,
    build: &Build,
    init: &MachineInit<'_>,
    options: MachineCreateOptions,
) -> Result<()> {
    create_configured_inner(dir, build, init, options, false)
}

/// Populate a directory exclusively reserved by the caller.
pub fn create_configured_in_reserved_dir(
    dir: &Path,
    build: &Build,
    init: &MachineInit<'_>,
    options: MachineCreateOptions,
) -> Result<()> {
    create_configured_inner(dir, build, init, options, true)
}

fn create_configured_inner(
    dir: &Path,
    build: &Build,
    init: &MachineInit<'_>,
    options: MachineCreateOptions,
    reserved: bool,
) -> Result<()> {
    let MachineCreateOptions {
        memory_per_node,
        identity,
        pipes,
        inputs,
        network,
    } = options;
    let memory_per_node = memory_per_node.unwrap_or(profiles::default_memory(build));
    let padded = init.stores.stage_boot_prom(build, init.boot_prom)?;
    let boot_prom = padded.as_ref().map_or(init.boot_prom, |file| file.as_ref());
    if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    if !reserved {
        fs::create_dir(dir)?;
    }
    let result = (|| -> Result<()> {
        for name in ["drives", "logs"] {
            fs::create_dir(dir.join(name))?;
        }
        init.stores
            .create_stores(build, boot_prom, init.io_prom, &dir.join("state"))?;
        let mut machine =
            model::Machine::from_build(build, Some(memory_per_node), identity, pipes, inputs);
        if let Some(network) = network {
            machine.network = network;
        }
        machine.firmware = model::FirmwareRecord::of(init.boot_prom, init.io_prom);
        machine.engine.id = init.stores.engine_id();
        let file = machine.to_file();
        fs::write(dir.join("machine.toml"), toml::to_string_pretty(&file)?)?;
        Ok(())
    })();
    if result.is_err() && !reserved {
        let _ = fs::remove_dir_all(dir);
    }
    result
}

/// What a QEMU can build, cut from its reply, with the boards' names from the
/// older machine list.
#[cfg(test)]
pub(crate) fn test_machines() -> Description {
    let json = |text| serde_json::from_str::<serde_json::Value>(text).unwrap();
    let reply = json(include_str!("../../../tests/fixtures/describe-mips64.json"));
    let named = json(include_str!("../../../tests/fixtures/sgi-machines.json"));
    let mut machines = Description::read(model::QEMU_ENGINE, reply).unwrap();
    for topology in &mut machines.topologies {
        let old = named["topologies"].as_array().unwrap();
        let old = old.iter().find(|t| t["name"] == *topology.name).unwrap();
        if old["graphics"].is_object() {
            topology.graphics = serde_json::from_value(old["graphics"].clone()).unwrap();
        }
    }
    machines
}

/// The stand-in stores the unit tests use.
#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_configuration_has_its_sgi_product_name() {
        let labels = [
            ("fuel.1", "Fuel"),
            ("o2.1", "O2"),
            ("o2plus.1", "O2+"),
            ("octane.1", "Octane"),
            ("octane2.1", "Octane2"),
            ("onyx2-deskside.2-2", "Onyx2"),
            ("onyx2-deskside.2", "Onyx2"),
            ("onyx2-rack.1", "Onyx2"),
            ("onyx2-rack.1-1", "Onyx2"),
            ("onyx2-rack.2-2", "Onyx2"),
            ("onyx2-rack.2-1", "Onyx2"),
            ("onyx3000.4-4.r12000-400mhz-8mb", "Onyx 3000"),
            ("onyx3000.4-4.r14000-500mhz-8mb", "Onyx 3000"),
            ("onyx3000.4-4.r14000-600mhz-8mb", "Onyx 3000"),
            ("onyx3000.4-4.r16000-800mhz-8mb", "Onyx 3000"),
            ("onyx3400-ir.4-4-4-4", "Onyx 3400"),
            ("origin3200.4-4.r12000-400mhz-8mb", "Origin 3200"),
            ("origin3200.4-4.r14000-500mhz-8mb", "Origin 3200"),
            ("origin3200.4-4.r14000-600mhz-8mb", "Origin 3200"),
            ("origin3200.4-4.r16000-800mhz-8mb", "Origin 3200"),
            ("origin3400.4-4-4-4.r12000-400mhz-8mb", "Origin 3400"),
            ("origin3400.4-4-4-4.r14000-600mhz-8mb", "Origin 3400"),
            ("origin3900-ip53.4-4-4-4", "Origin 3900"),
            ("origin3900-ip59.4-4-4-4", "Origin 3900"),
            ("onyx350-ip53.4", "Onyx 350"),
            ("onyx350-ip59.4", "Onyx 350"),
            ("onyx4.4", "Onyx 4"),
            ("origin200.1.r10000-180mhz-1mb", "Origin 200"),
            ("origin200.2.r10000-180mhz-1mb", "Origin 200"),
            ("origin200.2.r12000-270mhz-4mb", "Origin 200"),
            ("origin200.2.r10000-180mhz-2mb", "Origin 200"),
            ("origin200-dual.2-2.r10000-180mhz-1mb", "Origin 200"),
            ("origin200-gigachannel.1.r10000-180mhz-1mb", "Origin 200"),
            ("origin2000-deskside.2", "Origin 2000"),
            ("origin2000-rack.2-2-2-2", "Origin 2000"),
            ("origin300.2", "Origin 300"),
            ("origin300.4", "Origin 300"),
            ("origin300-pci-expansion.2", "Origin 300"),
            ("origin300-numalink-pci-expansion.2-2", "Origin 300"),
            ("origin350-ip53.4.r16000-700mhz-4mb", "Origin 350"),
            ("origin350-ip53.4.r16000-800mhz-8mb-rev22", "Origin 350"),
            ("origin350-ip59.4", "Origin 350"),
            ("tezro-ip53.4.r16000-700mhz-4mb", "Tezro"),
            ("tezro-ip53.2.r16000-700mhz-4mb", "Tezro"),
            ("tezro-ip53.4.r16000-800mhz-8mb-rev22", "Tezro"),
            ("tezro-ip59.4", "Tezro"),
            ("tezro-ip59.2", "Tezro"),
            ("tezro-one-processor.1", "Tezro"),
            ("tezro-rack-ip53.4.r16000-700mhz-4mb", "Tezro"),
            ("tezro-rack-ip59.4", "Tezro"),
        ];
        let machines = test_machines();
        for (id, want) in labels {
            let build = machines.configuration(&id.parse().unwrap()).unwrap();
            assert_eq!(build.id, id);
            let got = product_label(&build.product, Some(&build.topology));
            assert_eq!(got, want, "{id}");
        }
        assert_eq!(product_label("magnum", Some("magnum")), "MIPS Magnum");
    }

    #[test]
    fn engine_section_round_trips_and_private_is_omitted_when_empty() {
        let base = "format = 5\n[machine]\nmodel = \"origin200\"\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"256MiB\"\n[engine]\nid = \"qemu\"\n";
        let plain = MachineFile::parse(base).unwrap();
        assert!(plain.engine.extra_args().is_empty());
        let text = toml::to_string_pretty(&plain).unwrap();
        assert!(text.contains("[engine]\nid = \"qemu\"\n"), "{text}");
        assert!(!text.contains("private"), "{text}");

        let with = format!(
            "{base}[engine.private]\nextra-args = [\"-global\", \"bcm570x.mac=08:00:69:12:34:56\"]\n"
        );
        let file = MachineFile::parse(&with).unwrap();
        assert_eq!(
            file.engine.extra_args(),
            ["-global", "bcm570x.mac=08:00:69:12:34:56"]
        );
        let again = MachineFile::parse(&toml::to_string_pretty(&file).unwrap()).unwrap();
        assert_eq!(again.engine, file.engine);
    }

    #[test]
    fn a_format_4_file_reads_with_its_qemu_table_as_the_engine() {
        let old = "format = 4\n[machine]\nmodel = \"origin200\"\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"256MiB\"\n[qemu]\nextra-args = [\"-d\", \"guest_errors\"]\n";
        let file = MachineFile::parse(old).unwrap();
        assert_eq!(file.format, MACHINE_FORMAT);
        assert_eq!(file.engine.id, "qemu");
        assert_eq!(file.engine.extra_args(), ["-d", "guest_errors"]);
        let text = toml::to_string_pretty(&file).unwrap();
        assert!(text.starts_with("format = 5\n"), "{text}");
        assert!(!text.contains("[qemu]"), "{text}");
    }

    /// Each format 4 fixture reads as the format 5 fixture beside it, and a
    /// format 5 file writes back byte for byte.
    #[test]
    fn machine_fixtures_convert_and_round_trip() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/machines");
        let update = std::env::var_os("ORIGAMI_UPDATE_SNAPSHOT").is_some();
        for name in ["origin200", "octane2-everything"] {
            let old = fs::read_to_string(dir.join(format!("format4-{name}.toml"))).unwrap();
            let new = toml::to_string_pretty(&MachineFile::parse(&old).unwrap()).unwrap();
            let expected = dir.join(format!("format5-{name}.toml"));
            if update {
                fs::write(&expected, &new).unwrap();
            }
            assert_eq!(new, fs::read_to_string(expected).unwrap(), "{name}");
        }
        for name in ["origin200", "octane2-everything", "firmware"] {
            let text = fs::read_to_string(dir.join(format!("format5-{name}.toml"))).unwrap();
            let file = MachineFile::parse(&text).unwrap();
            assert_eq!(toml::to_string_pretty(&file).unwrap(), text, "{name}");
        }
    }

    #[test]
    fn a_newer_format_is_too_new_to_read() {
        let error = MachineFile::parse("format = 6\n[future]\nx = 1\n").unwrap_err();
        let too_new = error.downcast_ref::<TooNew>().unwrap();
        assert_eq!(too_new.found, 6);
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("machine.toml"), "format = 99\n").unwrap();
        let error = read_machine(dir.path()).unwrap_err();
        assert!(error.downcast_ref::<TooNew>().is_some(), "{error}");
        assert!(error.to_string().contains("use a newer Origami"), "{error}");
    }

    #[test]
    fn private_tcp_endpoint_stays_on_loopback() {
        assert!(tcp_endpoint("tcp:127.0.0.1:49173").unwrap().is_some());
        for endpoint in [
            "tcp:0.0.0.0:49173",
            "tcp:192.0.2.1:49173",
            "tcp:127.0.0.1:0",
        ] {
            assert!(tcp_endpoint(endpoint).is_err(), "{endpoint}");
        }
    }

    #[test]
    fn drives_name_their_bus_as_the_machine_list_does() {
        let machines = test_machines();
        let by_id = |id: &str| machines.configuration(&id.parse().unwrap()).unwrap();
        // The O2's onboard controllers are aic0.0 and aic1.0, not scsi.N.
        let o2 = by_id("o2.1");
        assert_eq!(o2.scsi_bus_name(0), "aic0.0");
        assert_eq!(o2.scsi_bus_name(1), "aic1.0");
        assert!(o2.scsi_bus(2).is_none());
        assert_eq!(o2.scsi_bus_name(2), "scsi.2");
        // Every other machine's buses are scsi.0, scsi.1 and so on.
        let octane = by_id("octane.1");
        assert_eq!(octane.scsi_bus_name(1), "scsi.1");
    }

    #[cfg(unix)]
    #[test]
    fn create_accepts_listed_memory_and_rejects_unsupported_memory() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let root = std::env::temp_dir().join(format!(
            "sgi-create-memory-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let prom = root.join("prom.bin");
        fs::write(&prom, [0u8; 1]).unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let stores = test_support::ZeroStores { fail: false };
        let init = MachineInit {
            stores: &stores,
            boot_prom: &prom,
            io_prom: None,
        };
        let machine = root.join("nested/machine");
        create_configured(
            &machine,
            offer,
            &init,
            Some(128),
            None,
            vec![],
            Default::default(),
        )
        .unwrap();
        let file = read_machine(&machine).unwrap();
        assert_eq!(file.machine.memory_per_node, "128MiB");
        validate(&machines, &machine, &file).unwrap();
        // Without a size an Origin 200 gets the preset's 256 MiB.
        let default_size = root.join("default-size");
        create_configured(
            &default_size,
            offer,
            &init,
            None,
            None,
            vec![],
            Default::default(),
        )
        .unwrap();
        let file = read_machine(&default_size).unwrap();
        assert_eq!(file.machine.memory_per_node, "256MiB");
        let failing = test_support::ZeroStores { fail: true };
        let broken = MachineInit {
            stores: &failing,
            ..init
        };
        let interrupted = root.join("new/parents/machine");
        assert!(create_configured(
            &interrupted,
            offer,
            &broken,
            None,
            None,
            vec![],
            Default::default()
        )
        .is_err());
        assert!(!interrupted.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn create_preflight_rejects_inputs_before_firmware_fetch() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let absent = std::env::temp_dir().join(format!("origami-absent-{}", std::process::id()));
        assert!(validate_create_inputs(&absent, offer, Some(96), None).is_err());
        assert!(validate_create_inputs(Path::new("."), offer, None, None).is_err());
        let sn1 = &preset(&machines, "fuel-1").unwrap();
        assert!(validate_create_inputs(&absent, sn1, None, None).is_ok());
        assert!(!absent.exists());
    }

    #[test]
    fn the_machine_list_gives_the_mac_prefix() {
        let machines = test_machines();
        let mut offer = preset(&machines, "onyx350").unwrap().clone();
        assert_eq!(offer.mac_prefix(), "08:00:69");
        // A required prefix wins over the default address's.
        let mac = offer.networks[0].mac.as_mut().unwrap();
        mac.required_prefix = Some("08:00:6a".into());
        assert_eq!(offer.mac_prefix(), "08:00:6a");
        assert!(check_mac(&offer, "08:00:69:00:00:01").is_err());
        check_mac(&offer, "08:00:6A:00:00:01").unwrap();
        // NICs that take their own addresses, as on the Origin 300 NUMAlink
        // topologies, still need SGI's prefix.
        let mac = offer.networks[0].mac.as_mut().unwrap();
        *mac = describe::AdapterMac {
            derived: false,
            offset: 0,
            default_address: None,
            required_prefix: None,
            machine_property: None,
        };
        assert_eq!(offer.mac_prefix(), "08:00:69");
        assert!(check_mac(&offer, "52:54:00:12:34:56").is_err());
        check_mac(&offer, "08:00:69:00:00:01").unwrap();
    }

    #[test]
    fn every_machine_refuses_a_non_sgi_address() {
        let machines = test_machines();
        let absent = Path::new("/nonexistent/origami-mac-prefix");
        let onyx = &preset(&machines, "onyx350").unwrap();
        let origin = &preset(&machines, "origin200-1").unwrap();
        for (offer, name) in [(onyx, "Onyx 350"), (origin, "Origin 200")] {
            let error = validate_create_inputs(absent, offer, None, Some("52:54:00:12:34:56"))
                .unwrap_err()
                .to_string();
            assert_eq!(
                error,
                format!(
                    "{name} needs an Ethernet address starting 08:00:69, \
                     not 52:54:00:12:34:56; its PROM refuses other addresses"
                )
            );
            validate_create_inputs(absent, offer, None, Some("08:00:69:AB:CD:EF")).unwrap();
        }

        let mut file = MachineFile {
            format: MACHINE_FORMAT,
            machine: Machine {
                topology: Some(onyx.topology.clone()),
                population: onyx.cpus_per_node.clone(),
                inputs: Default::default(),
                model: onyx.product.clone(),
                nodes: onyx.nodes,
                cpus_per_node: onyx.cpus_per_node[0],
                processor: None,
                memory_per_node: format!("{}MiB", onyx.memory.default),
                console: None,
                rtc: None,
            },
            identity: None,
            network: Network::default(),
            pipe: vec![],
            drive: vec![],
            share: vec![],
            port: vec![],
            firmware: None,
            firstboot: None,
            engine: model::EngineChoice::qemu(&[]),
        };
        let error = set_machine_mac(
            &machines,
            Path::new("/nonexistent/machine"),
            &mut file,
            Some("52:54:00:12:34:56"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("needs an Ethernet address starting 08:00:69"),
            "{error}"
        );
        assert!(file.identity.is_none());
        set_machine_mac(
            &machines,
            Path::new("/nonexistent/machine"),
            &mut file,
            Some("08:00:69:12:34:56"),
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn private_networking_uses_the_machine_mac() {
        let root = std::env::temp_dir().join(format!("origami-identity-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let stores = test_support::ZeroStores { fail: false };
        let prom = root.join("prom.img");
        let init = MachineInit {
            stores: &stores,
            boot_prom: &prom,
            io_prom: None,
        };
        let machine = root.join("machine");
        assert!(validate_create_inputs(&machine, offer, None, Some("08:00:69:zz:34:56")).is_err());
        create_configured(
            &machine,
            offer,
            &init,
            None,
            Some(Identity::new("08:00:69:aa:bb:cc", None)),
            vec![],
            Default::default(),
        )
        .unwrap();
        let mut file = read_machine(&machine).unwrap();
        assert_eq!(file.identity.as_ref().unwrap().mac, "08:00:69:aa:bb:cc");
        file.network = Network {
            mode: "private".into(),
            endpoint: Some("tcp:127.0.0.1:4242".into()),
            interface: None,
            forward: vec![],
            share_address: None,
            subnet: None,
        };
        validate(&machines, &machine, &file).unwrap();
        let error = set_machine_mac(
            &machines,
            Path::new("/nonexistent/machine"),
            &mut file,
            Some("08:00:69:12:34:56"),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("08:00:69:aa:bb:cc"), "{error}");
        set_machine_mac(
            &machines,
            Path::new("/nonexistent/machine"),
            &mut file,
            Some("08:00:69:AA:BB:CC"),
        )
        .unwrap();
        file.identity = None;
        let error = validate(&machines, &machine, &file)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--mac"), "{error}");
        set_machine_mac(
            &machines,
            Path::new("/nonexistent/machine"),
            &mut file,
            Some("08:00:69:12:34:56"),
        )
        .unwrap();
        validate(&machines, &machine, &file).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_machine_without_a_mac_is_assigned_one_where_networking_needs_it() {
        let root = tempfile::tempdir().unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let stores = test_support::ZeroStores { fail: false };
        let prom = root.path().join("prom.img");
        let init = MachineInit {
            stores: &stores,
            boot_prom: &prom,
            io_prom: None,
        };
        let machine = root.path().join("old");
        create_configured(
            &machine,
            offer,
            &init,
            None,
            None,
            vec![],
            Default::default(),
        )
        .unwrap();
        let other = root.path().join("other");
        create_configured(
            &other,
            offer,
            &init,
            None,
            Some(Identity::new("08:00:69:01:02:03", None)),
            vec![],
            Default::default(),
        )
        .unwrap();
        let mut file = read_machine(&machine).unwrap();
        file.network = Network {
            mode: "private".into(),
            endpoint: Some("tcp:127.0.0.1:4242".into()),
            interface: None,
            forward: vec![],
            share_address: None,
            subnet: None,
        };
        let mac = ensure_machine_mac(&machines, &machine, &mut file, None)
            .unwrap()
            .unwrap();
        // No sibling holds an emu-id, so it is emu-id 1 and its derived MAC.
        assert_eq!(mac, "08:00:69:e1:00:10");
        assert_eq!(file.identity.as_ref().unwrap().emu_id, Some(1));
        assert_eq!(file.identity.as_ref().unwrap().mac, mac);
        validate(&machines, &machine, &file).unwrap();
        // It keeps that address, and an explicit duplicate is still refused.
        assert_eq!(
            ensure_machine_mac(&machines, &machine, &mut file, None).unwrap(),
            None
        );
        file.identity = None;
        assert!(
            ensure_machine_mac(&machines, &machine, &mut file, Some("08:00:69:01:02:03")).is_err()
        );
    }
    #[cfg(unix)]
    #[test]
    fn a_graphics_problem_is_of_the_graphics_kind_where_it_is_raised() {
        let root = tempfile::tempdir().unwrap();
        let prom = root.path().join("prom.bin");
        fs::write(&prom, [0u8; 1]).unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let stores = test_support::ZeroStores { fail: false };
        let init = MachineInit {
            stores: &stores,
            boot_prom: &prom,
            io_prom: None,
        };
        let machine = root.path().join("machine");
        create_configured(
            &machine,
            offer,
            &init,
            None,
            None,
            vec![],
            Default::default(),
        )
        .unwrap();
        let mut file = read_machine(&machine).unwrap();
        file.pipe.push(graphics::Pipe {
            slot: "nowhere".into(),
            family: "none".into(),
            product: "none".into(),
            settings: Default::default(),
        });
        let error = validate(&machines, &machine, &file).unwrap_err();
        assert_eq!(kind_of(&error), Some(error::Kind::Graphics));
    }

    fn kind_of(error: &Error) -> Option<error::Kind> {
        error::Kinded::kind_of(error.as_ref())
    }

    #[test]
    fn a_missing_or_old_machine_file_says_what_it_is_by_kind() {
        let dir = tempfile::tempdir().unwrap();
        let missing = read_machine(dir.path()).unwrap_err();
        assert_eq!(kind_of(&missing), Some(error::Kind::NotFound));
        for text in ["format = 1\n", "format = 5\n[machine]\nboard = \"x\"\n"] {
            std::fs::write(dir.path().join("machine.toml"), text).unwrap();
            let old = read_machine(dir.path()).unwrap_err();
            assert_eq!(kind_of(&old), Some(error::Kind::NeedsUpgrade), "{text}");
        }
    }

    #[test]
    fn parse_rtc_accepts_host_vm_and_iso8601_and_rejects_bad_values() {
        assert_eq!(parse_rtc("host").unwrap(), RtcSpec::Host);
        assert_eq!(parse_rtc("host").unwrap().qemu_rtc_arg(), "base=localtime");
        assert_eq!(parse_rtc("vm").unwrap(), RtcSpec::Vm);
        assert_eq!(parse_rtc("vm").unwrap().qemu_rtc_arg(), "clock=vm");
        assert_eq!(
            parse_rtc("2001-09-09").unwrap().qemu_rtc_arg(),
            "base=2001-09-09T00:00:00"
        );
        assert_eq!(
            parse_rtc("2001-09-09T01:46:40Z").unwrap().qemu_rtc_arg(),
            "base=2001-09-09T01:46:40"
        );
        for bad in [
            "bogus",
            "2001-02-29",
            "2001-13-01",
            "2001-01-01T25:00:00Z",
            "2001-01-01Z",
        ] {
            assert!(parse_rtc(bad).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn validate_ports_allows_node0_uarts_and_plp0_only() {
        let machines = test_machines();
        let fuel = &preset(&machines, "fuel-1").unwrap();
        validate_ports(
            fuel,
            &[
                PortBinding {
                    name: "ioc3_b".into(),
                    socket: "/tmp/dongle.sock".into(),
                    protocol: "rfc2217".into(),
                },
                PortBinding {
                    name: "plp0".into(),
                    socket: "127.0.0.1:9100".into(),
                    protocol: "raw".into(),
                },
            ],
        )
        .unwrap();
        assert!(validate_ports(
            fuel,
            &[PortBinding {
                name: "ioc3_b".into(),
                socket: "/tmp/a".into(),
                protocol: "telnet".into(),
            }]
        )
        .is_err());
        assert!(validate_ports(
            fuel,
            &[PortBinding {
                name: "bogus".into(),
                socket: "/tmp/a".into(),
                protocol: "raw".into(),
            }]
        )
        .is_err());
    }

    #[test]
    fn drive_inquiry_fields_are_optional_in_machine_toml() {
        let text = "format = 5\n[engine]\nid = \"qemu\"\n[machine]\nmodel = \"origin200\"\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"64MiB\"\n[[drive]]\nname = \"disk0\"\ntype = \"disk\"\nbus = 0\ntarget = 1\nimage = \"disks/os.raw\"\n";
        let file = MachineFile::parse(text).unwrap();
        assert_eq!(file.drive[0].vendor, None);
        assert_eq!(file.drive[0].product, None);
        assert_eq!(file.drive[0].serial, None);
        assert_eq!(file.drive[0].vendor_specific, None);
        assert!(file.port.is_empty());
        assert_eq!(file.machine.rtc, None);
    }

    #[test]
    fn validate_allows_multiple_ephemeral_host_ports() {
        let machines = test_machines();
        let dir = tempfile::tempdir().unwrap();
        let prom = dir.path().join("prom.bin");
        std::fs::write(&prom, [0u8; 4096]).unwrap();
        let build = &preset(&machines, "origin200-1").unwrap();
        let stores = test_support::ZeroStores { fail: false };
        let init = MachineInit {
            stores: &stores,
            boot_prom: &prom,
            io_prom: None,
        };
        let machine = dir.path().join("machine");
        create_configured(
            &machine,
            build,
            &init,
            None,
            None,
            vec![],
            Default::default(),
        )
        .unwrap();
        let mut file = read_machine(&machine).unwrap();
        file.network.forward = vec![
            PortForward {
                name: "ssh".into(),
                protocol: "tcp".into(),
                host_port: 0,
                guest_port: 22,
            },
            PortForward {
                name: "http".into(),
                protocol: "tcp".into(),
                host_port: 0,
                guest_port: 80,
            },
        ];
        validate(&machines, &machine, &file).unwrap();
        file.network.forward[0].guest_port = 0;
        assert!(validate(&machines, &machine, &file).is_err());
        file.network.forward[0].guest_port = 22;
        file.network.forward[0].host_port = 2222;
        file.network.forward[1].host_port = 2222;
        assert!(validate(&machines, &machine, &file).is_err());
    }
}
