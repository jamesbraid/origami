//! Subprocess driver for running an external `iris` fork binary under `origami`.
//!
//! Avoids linking the pinned `iris` crate so newer local forks work without
//! updating `runtime.lock` or breaking default/Android builds.

use crate::describe;
use crate::SOCKET_PATH_MAX;
use origami_engine::{
    ConsoleInfo, ConsoleIo, Control, DisplayEndpoint, Facts, MachineId, Result, RunState, Session,
    Stop, Wake,
};
use origami_machine::dir::MachineDir;
use origami_machine::{MachineFile, PortForward};
use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// CLI flags advertised by `<bin> --help`.
#[derive(Clone, Debug, Default)]
pub struct FlagSet {
    pub flags: BTreeSet<String>,
}

impl FlagSet {
    pub fn probe(bin: &Path) -> Result<Self> {
        let out = Command::new(bin)
            .arg("--help")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("failed to run {} --help: {e}", bin.display()))?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(Self::parse(&text))
    }

    pub fn parse(help: &str) -> Self {
        let mut flags = BTreeSet::new();
        for token in help.split(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '=')) {
            if let Some(rest) = token.strip_prefix("--") {
                let name = rest.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
                if !name.is_empty() {
                    flags.insert(format!("--{name}"));
                }
            }
        }
        Self { flags }
    }

    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }
}

/// Target Iris machine profile derived from an Origami `MachineFile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileSpec {
    pub profile: &'static str,
    pub cpu: &'static str,
    pub bank_sizes: Vec<u32>,
    pub banks: usize,
    /// Iris serial channel carrying the primary console (`"a"` or `"b"`).
    pub console_channel: &'static str,
    /// Origami UART name for the primary console.
    pub primary_line: &'static str,
    /// Origami UART name for the secondary console.
    pub secondary_line: &'static str,
    /// Storage key Iris expects (`"nvram"`, `"nveeprom"`, `"flash"` or `"none"`).
    pub store_key: &'static str,
    /// Default graphics board when display output is enabled.
    pub board: Option<&'static str>,
    /// Whether `board = "none"` is accepted when headless.
    pub allows_no_graphics: bool,
}

impl ProfileSpec {
    pub fn secondary_channel(&self) -> &'static str {
        if self.console_channel == "a" {
            "b"
        } else {
            "a"
        }
    }
}

/// Map an Origami preset/topology onto a compatible Iris profile.
pub fn resolve_profile(file: &MachineFile) -> Result<ProfileSpec> {
    let model = file.machine.model.to_ascii_lowercase();
    let topo = file
        .machine
        .topology
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let key = if topo.is_empty() {
        model.as_str()
    } else {
        topo.as_str()
    };
    let cpu_hint = file
        .machine
        .processor
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    if key.starts_with("indy") {
        return Ok(ProfileSpec {
            profile: "indy_ip24",
            cpu: if cpu_hint.contains("r5000") {
                "r5000"
            } else {
                "r4400"
            },
            bank_sizes: vec![8, 16, 32, 64, 128],
            banks: 2,
            console_channel: "b",
            primary_line: "tty1",
            secondary_line: "tty2",
            store_key: "nvram",
            board: Some("newport"),
            allows_no_graphics: false,
        });
    }
    if key.starts_with("indigo2") && key.contains("ip28") {
        return Ok(ProfileSpec {
            profile: "indigo2_ip28",
            cpu: "r10000",
            bank_sizes: vec![8, 16, 32, 64, 128, 256, 512],
            banks: 4,
            console_channel: "b",
            primary_line: "tty1",
            secondary_line: "tty2",
            store_key: "nveeprom",
            board: Some("solidimpact"),
            allows_no_graphics: false,
        });
    }
    if key.starts_with("indigo2") {
        return Ok(ProfileSpec {
            profile: "indigo2_ip22",
            cpu: if cpu_hint.contains("r5000") {
                "r5000"
            } else {
                "r4400"
            },
            bank_sizes: vec![8, 16, 32, 64, 128],
            banks: 2,
            console_channel: "b",
            primary_line: "tty1",
            secondary_line: "tty2",
            store_key: "nveeprom",
            board: Some("newport"),
            allows_no_graphics: false,
        });
    }
    if key.starts_with("origin2000") {
        return Ok(ProfileSpec {
            profile: "origin2000_ip27",
            cpu: if cpu_hint.contains("r12000") {
                "r12000"
            } else {
                "r10000"
            },
            bank_sizes: vec![64, 128, 256, 512],
            banks: 4,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: None,
            allows_no_graphics: true,
        });
    }
    if key.starts_with("origin200") {
        let is_r12k = cpu_hint.contains("r12000");
        // The 180 MHz R10000 IP27 PROM disables 256 MiB banks, so cap at 128 MiB.
        let bank_sizes = if is_r12k {
            vec![64, 128, 256, 512]
        } else {
            vec![64, 128]
        };
        return Ok(ProfileSpec {
            profile: "origin200_ip29",
            cpu: if is_r12k { "r12000" } else { "r10000_180" },
            bank_sizes,
            banks: 4,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: None,
            allows_no_graphics: true,
        });
    }
    if key.starts_with("onyx2") {
        return Ok(ProfileSpec {
            profile: "onyx2_ip27",
            cpu: "r10000",
            bank_sizes: vec![64, 128, 256, 512],
            banks: 4,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: Some("ir2"),
            allows_no_graphics: true,
        });
    }
    if key.starts_with("octane") {
        let cpu = if cpu_hint.contains("r14000") {
            "r14000"
        } else if cpu_hint.contains("r12000") {
            "r12000"
        } else {
            "r10000_195"
        };
        let board = if file.pipe.iter().any(|p| p.product == "v12") {
            Some("v12")
        } else if file.pipe.iter().any(|p| p.product == "si") {
            Some("solidimpact")
        } else {
            None
        };
        return Ok(ProfileSpec {
            profile: "octane_ip30",
            cpu,
            bank_sizes: vec![64, 128, 256, 512, 1024, 2048],
            banks: 4,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "nvram",
            board,
            allows_no_graphics: true,
        });
    }
    if key == "o2" || key.starts_with("o2-") {
        return Ok(ProfileSpec {
            profile: "o2_ip32",
            cpu: if cpu_hint.contains("r12000") {
                "r12000"
            } else if cpu_hint.contains("r10000") {
                "r10000"
            } else {
                "r5000"
            },
            bank_sizes: vec![32, 64, 128, 256],
            banks: 4,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "flash",
            board: None,
            allows_no_graphics: true,
        });
    }
    if key.starts_with("fuel") {
        return Ok(ProfileSpec {
            profile: "fuel_ip34",
            cpu: "r14000",
            bank_sizes: vec![256],
            banks: 2,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: Some("v12"),
            allows_no_graphics: true,
        });
    }
    if key.starts_with("tezro") {
        return Ok(ProfileSpec {
            profile: "tezro_ip53",
            cpu: "r16000",
            bank_sizes: vec![512, 1024],
            banks: 8,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: Some("v12"),
            allows_no_graphics: true,
        });
    }
    if key.starts_with("origin3200") {
        return Ok(ProfileSpec {
            profile: "origin3200_ip35",
            cpu: "r12000",
            bank_sizes: vec![256, 512],
            banks: 8,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: None,
            allows_no_graphics: true,
        });
    }
    if key.starts_with("onyx3000") {
        return Ok(ProfileSpec {
            profile: "onyx3000_ip35",
            cpu: "r12000",
            bank_sizes: vec![256, 512],
            banks: 8,
            console_channel: "a",
            primary_line: "ioc3_a",
            secondary_line: "ioc3_b",
            store_key: "none",
            board: Some("v12"),
            allows_no_graphics: true,
        });
    }
    Err(format!(
        "machine topology '{}' has no compatible Iris profile",
        file.machine
            .topology
            .as_deref()
            .unwrap_or(&file.machine.model)
    )
    .into())
}

/// Options for launching an external `iris` binary.
#[derive(Clone, Debug)]
pub struct ExternalOptions {
    pub bin: PathBuf,
    pub display: bool,
    pub hold: bool,
    pub no_audio: bool,
    pub ephemeral: bool,
    pub prom_only: bool,
    pub gdb_port: Option<u16>,
    /// Optional network switch guest stream (`unix:...` or `tcp:...`).
    pub guest_stream: Option<String>,
    pub extra_args: Vec<String>,
}

/// Handles returned to the runner host after spawning the external `iris` child.
pub struct ExternalLaunched {
    pub session: Arc<ExternalIrisSession>,
    pub primary_line: String,
    pub primary_socket: PathBuf,
    pub secondary_line: String,
    pub secondary_socket: PathBuf,
    pub monitor_port: Arc<AtomicU16>,
    pub gdb_port: Option<u16>,
    pub pid: u32,
    pub command_line: Vec<String>,
    pub removable: Vec<String>,
    /// Port forwards iris was given, with their host ports.
    pub forwards: Vec<PortForward>,
    pub keep: Box<dyn std::any::Any + Send>,
}

fn quote(path: &Path) -> String {
    quote_str(&path.display().to_string())
}

fn quote_str(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

fn find_prom(dir: &Path) -> Option<PathBuf> {
    for rel in [
        "state/iris-prom.bin",
        "state/node0-flash.raw",
        "state/prom.bin",
    ] {
        let candidate = dir.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn is_ip27(spec: &ProfileSpec) -> bool {
    matches!(
        spec.profile,
        "origin200_ip29" | "origin2000_ip27" | "onyx2_ip27"
    )
}

/// After iris has saved the shared Timekeeper image, date QEMU's clock record to
/// that save, or QEMU would count the time of the iris run twice.
fn date_clock_record(image: &Path, before: SystemTime) -> Result<()> {
    let record = image.with_file_name("nvram0-clock.raw");
    let saved = image.metadata()?.modified()?;
    if saved == before || !record.is_file() {
        return Ok(());
    }
    // The M48T35 record both engines read: a tag and the host time of the save.
    let mut bytes = *b"M48TREF1\0\0\0\0\0\0\0\0";
    let seconds = saved.duration_since(UNIX_EPOCH)?.as_secs() as i64;
    bytes[8..].copy_from_slice(&seconds.to_le_bytes());
    fs::write(record, bytes)?;
    Ok(())
}

fn prepare_store(dir: &Path, state_dir: &Path, spec: &ProfileSpec) -> Result<PathBuf> {
    let (target_name, candidates): (&str, &[&str]) = match spec.store_key {
        "nveeprom" => ("nveeprom.raw", &["nveeprom.raw"]),
        // The O2 keeps its settings in the PROM's flash. iris's copy starts as
        // QEMU's; nvram0 is only the O2's clock chip.
        "flash" => ("iris-flash.raw", &["iris-flash.raw", "node0-flash.raw"]),
        _ => ("nvram.raw", &["nvram0.raw", "nvram.raw"]),
    };
    let mut target = state_dir.join("state").join(target_name);
    for src_name in candidates {
        let src = dir.join("state").join(src_name);
        if src.is_file() {
            if is_ip27(spec) && *src_name == "nvram0.raw" {
                // Both engines model this chip, so a saved run uses QEMU's image in
                // place. iris looks for the clock record under its own name.
                if dir == state_dir {
                    target = src.clone();
                }
                let record = dir.join("state/nvram0-clock.raw");
                if record.is_file() {
                    fs::copy(record, format!("{}.clock", target.display()))?;
                }
            }
            if src != target {
                fs::copy(&src, &target)?;
            }
            return Ok(target);
        }
    }
    // Leave missing NVRAM absent so Iris's Timekeeper/DS1744 initializes it cleanly.
    Ok(target)
}

fn prepare_controller_store(
    dir: &Path,
    state_dir: &Path,
    spec: &ProfileSpec,
) -> Result<Option<PathBuf>> {
    if !is_ip27(spec) {
        return Ok(None);
    }
    let src = dir.join("state").join("module0-nvram.raw");
    if !src.is_file() {
        return Ok(None);
    }
    let target = state_dir.join("state").join("module0-nvram.raw");
    if src != target {
        fs::copy(&src, &target)?;
    }
    Ok(Some(target))
}

fn is_qcow2(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == *b"QFI\xfb"
}

/// QEMU's overlay for `drive`, when it holds anything written.
fn qemu_writes(dir: &MachineDir, drive: &origami_machine::Drive) -> Result<Option<PathBuf>> {
    let slot = format!("{}:{}", drive.bus, drive.target);
    for key in [format!("{slot}:{}", drive.name), slot] {
        let path = dir
            .resolve("state/overlays")
            .join(origami_machine::sha256_hex(key.as_bytes()))
            .join("disk.qcow2");
        if !path.is_file() {
            continue;
        }
        // A new qcow2's top-level table is all zeros until a cluster is written.
        let mut file = fs::File::open(&path)?;
        let mut header = [0u8; 48];
        file.read_exact(&mut header)?;
        let entries = u32::from_be_bytes(header[36..40].try_into()?);
        let offset = u64::from_be_bytes(header[40..48].try_into()?);
        file.seek(SeekFrom::Start(offset))?;
        let mut table = Vec::new();
        file.take(u64::from(entries) * 8).read_to_end(&mut table)?;
        if table.iter().any(|&b| b != 0) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The disks to give a separate iris, with their writes sent to `state_dir`.
#[cfg(unix)]
fn stage_disks(inp: &TomlInputs<'_>) -> Result<MachineFile> {
    let machine = inp.dir.path();
    if inp.ephemeral {
        return Ok(crate::overlay::disposable(inp.state_dir, machine, inp.file, true)?.file);
    }
    crate::overlay::external_disks(machine, inp.file)
}

#[cfg(not(unix))]
fn stage_disks(inp: &TomlInputs<'_>) -> Result<MachineFile> {
    let mut file = inp.file.clone();
    let disk_dir = inp.state_dir.join("state/disks");
    for drive in &mut file.drive {
        if drive.kind != "disk" || !(inp.ephemeral || drive.overlay) {
            continue;
        }
        let base = inp.dir.resolve(&drive.image);
        let ext = base.extension().and_then(|e| e.to_str()).unwrap_or("raw");
        fs::create_dir_all(&disk_dir)?;
        let copy = disk_dir.join(format!("disk-{}.{ext}", drive.target));
        fs::copy(&base, &copy)?;
        drive.image = copy.to_string_lossy().into_owned();
        drive.overlay = true;
    }
    Ok(file)
}

/// Whether a run must write, or start from, a raw disk's overlay. iris `--ci`
/// gives each start a new one in TMPDIR instead.
fn needs_own_overlay(
    file: &MachineFile,
    dir: &Path,
    state_dir: &Path,
    ephemeral: bool,
) -> Result<bool> {
    for drive in &file.drive {
        let base = origami_machine::resolve(dir, &drive.image);
        if drive.kind == "disk"
            && drive.overlay
            && !origami_machine::is_chd(&base)
            && (!ephemeral
                || !origami_machine::iris_disk_writes(state_dir, drive.target)?.is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub struct TomlInputs<'a> {
    pub file: &'a MachineFile,
    pub spec: &'a ProfileSpec,
    pub dir: &'a MachineDir,
    pub state_dir: &'a Path,
    pub serial_a: &'a Path,
    pub serial_b: &'a Path,
    pub nvram_path: &'a Path,
    pub controller_store: Option<&'a Path>,
    pub prom_path: Option<&'a Path>,
    pub display: bool,
    pub no_audio: bool,
    pub ephemeral: bool,
    pub prom_only: bool,
    pub guest_stream: Option<&'a str>,
}

/// The forwards iris's NAT serves, each with its host port chosen. iris only
/// logs a port it cannot bind, so that is refused here.
fn resolve_forwards(file: &MachineFile, guest_stream: Option<&str>) -> Result<Vec<PortForward>> {
    // Other modes leave forwards inactive, as they do on QEMU.
    if file.network.mode != "user" {
        return Ok(Vec::new());
    }
    if guest_stream.is_some() && !file.network.forward.is_empty() {
        return Err(
            "external iris cannot forward ports on a machine with shares; \
                    remove the shares or the forwards, or run it with QEMU"
                .into(),
        );
    }
    let mut resolved = file.network.forward.clone();
    for rule in &mut resolved {
        if rule.host_port == 0 {
            rule.host_port = origami_machine::control::free_port()?;
            continue;
        }
        let address = ("127.0.0.1", rule.host_port);
        let bound = if rule.protocol == "udp" {
            std::net::UdpSocket::bind(address).map(drop)
        } else {
            std::net::TcpListener::bind(address).map(drop)
        };
        bound.map_err(|e| {
            format!(
                "port forward {}: host port {} is not available: {e}",
                rule.name, rule.host_port
            )
        })?;
    }
    Ok(resolved)
}

/// Generate a verified `iris.toml` for the external `iris` binary.
pub fn render_external_toml(inp: &TomlInputs<'_>) -> Result<String> {
    let memory = inp
        .file
        .machine
        .memory_per_node
        .strip_suffix("MiB")
        .ok_or("memory_per_node must use MiB")?
        .parse::<u32>()?;
    let mut filled =
        describe::banks_for(memory, &inp.spec.bank_sizes, inp.spec.banks).ok_or_else(|| {
            format!(
                "{memory} MiB cannot be made from {:?} MiB banks for {}",
                inp.spec.bank_sizes, inp.spec.profile
            )
        })?;
    filled.resize(inp.spec.banks, 0);

    let mut t = String::new();
    match inp.prom_path {
        Some(p) => writeln!(t, "prom = {}", quote(p))?,
        None => writeln!(t, "prom = \"(embedded)\"")?,
    }
    if inp.spec.store_key == "nveeprom" {
        writeln!(t, "nveeprom = {}", quote(inp.nvram_path))?;
        let spare = inp.state_dir.join("state/iris-nvram.raw");
        writeln!(t, "nvram = {}", quote(&spare))?;
    } else {
        writeln!(t, "nvram = {}", quote(inp.nvram_path))?;
    }
    writeln!(t, "banks = {filled:?}")?;
    writeln!(t, "headless = {}", !inp.display)?;
    writeln!(t, "no_audio = {}", inp.no_audio)?;
    let subnet = origami_machine::addressing::Addresses::of(inp.file)?;
    writeln!(t, "nat_subnet = {}", quote_str(&subnet.cidr()))?;
    // Port 0 lets Iris bind a free loopback port and print it on stdout.
    writeln!(t, "monitor_port = 0")?;
    writeln!(t, "serial_socket_a = {}", quote(inp.serial_a))?;
    writeln!(t, "serial_socket_b = {}", quote(inp.serial_b))?;
    writeln!(
        t,
        "\n[machine]\nprofile = {}\ncpu = {}",
        quote_str(inp.spec.profile),
        quote_str(inp.spec.cpu)
    )?;

    if let Some(store) = inp.controller_store {
        let section = match inp.spec.profile {
            "origin2000_ip27" => "origin2000",
            "onyx2_ip27" => "onyx2",
            _ => "origin200",
        };
        writeln!(t, "\n[{section}]\ncontroller_store = {}", quote(store))?;
    }

    if inp.display {
        if let Some(board) = inp.spec.board {
            writeln!(
                t,
                "\n[graphics]\nboard = {}\nraster = \"cpu\"",
                quote_str(board)
            )?;
        }
    } else if inp.spec.allows_no_graphics {
        writeln!(t, "\n[graphics]\nboard = \"none\"")?;
    }

    match (
        inp.file.network.mode.as_str(),
        inp.file.network.endpoint.as_deref(),
        inp.guest_stream,
    ) {
        ("user" | "private", _, Some(stream)) => {
            writeln!(
                t,
                "\n[network]\nmode = \"stream\"\nstream = {}",
                quote_str(stream)
            )?;
        }
        ("none", _, _) => {
            writeln!(t, "\n[network]\nmode = \"off\"")?;
        }
        ("private", Some(endpoint), _) => {
            let peer = if endpoint.starts_with("tcp:") {
                endpoint.to_owned()
            } else {
                format!("unix:{}", inp.dir.resolve(endpoint).display())
            };
            writeln!(
                t,
                "\n[network]\nmode = \"stream\"\nstream = {}",
                quote_str(&peer)
            )?;
        }
        _ => {
            writeln!(t, "\n[network]\nmode = \"nat\"")?;
        }
    }
    let mac = inp
        .file
        .identity
        .as_ref()
        .map_or(crate::nvram::DEFAULT_MAC, |i| &i.mac);
    writeln!(t, "mac = {}", quote_str(mac))?;
    if inp.file.network.mode == "user" {
        for rule in &inp.file.network.forward {
            writeln!(
                t,
                "\n[[port_forward]]\nproto = {}\nhost_port = {}\nguest_port = {}",
                quote_str(&rule.protocol),
                rule.host_port,
                rule.guest_port
            )?;
        }
    }

    writeln!(t, "\n[scsi]")?;
    if !inp.prom_only {
        for drive in &inp.file.drive {
            if drive.kind == "tape" {
                continue;
            }
            // `[scsi.N]` names the target alone, so iris would put this drive on bus 0.
            if drive.bus != 0 {
                return Err(format!(
                    "an external iris takes drives on SCSI bus 0 only; {} is on bus {}",
                    drive.name, drive.bus
                )
                .into());
            }
            let base = inp.dir.resolve(&drive.image);
            if is_qcow2(&base) {
                return Err(format!(
                    "external iris does not support qcow2 image {}; attach a raw or CHD image",
                    base.display()
                )
                .into());
            }
            if drive.kind == "disk" && drive.overlay {
                if let Some(saved) = qemu_writes(inp.dir, drive)? {
                    return Err(format!(
                        "external iris cannot read what QEMU saved for {} in {}; run this \
                         machine with QEMU, or convert that file to a raw image with qemu-img \
                         and attach the copy to another machine without --overlay",
                        drive.name,
                        saved.display()
                    )
                    .into());
                }
            }
        }
        for drive in &stage_disks(inp)?.drive {
            if drive.kind == "tape" {
                continue;
            }
            writeln!(
                t,
                "\n[scsi.{}]\npath = {}",
                drive.target,
                quote(&inp.dir.resolve(&drive.image))
            )?;
            if drive.kind == "cdrom" {
                writeln!(t, "cdrom = true")?;
            } else if inp.ephemeral || drive.overlay {
                writeln!(t, "overlay = true")?;
            }
        }
    }
    Ok(t)
}

fn pick_socket_dir(state_dir: &Path) -> Result<(PathBuf, Option<tempfile::TempDir>)> {
    let candidate = state_dir.join("state");
    let longest = candidate.join("serial-a.sock");
    if longest.as_os_str().len() <= SOCKET_PATH_MAX {
        fs::create_dir_all(&candidate)?;
        return Ok((candidate, None));
    }
    // Fall back to runtime_dir (never host /tmp when XDG_RUNTIME_DIR is set).
    let base = origami_machine::control::runtime_dir().unwrap_or_else(|_| std::env::temp_dir());
    let _ = fs::create_dir_all(&base);
    let tmp = tempfile::Builder::new().prefix("oi-").tempdir_in(&base)?;
    Ok((tmp.path().to_path_buf(), Some(tmp)))
}

fn parse_monitor_port(line: &str) -> Option<u16> {
    let rest = line.split("Monitor listening on ").nth(1)?;
    let addr = rest.split_whitespace().next()?;
    addr.rsplit(':').next()?.parse::<u16>().ok()
}

fn send_monitor_cmd(port: u16, cmd: &str) -> Result<String> {
    if port == 0 {
        return Err("Iris monitor port is not ready".into());
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    read_until_prompt(&mut stream)?;
    writeln!(stream, "{cmd}")?;
    stream.flush()?;
    let out = read_until_prompt(&mut stream)?;
    let _ = writeln!(stream, "quit");
    let _ = stream.flush();
    Ok(out)
}

fn read_until_prompt(stream: &mut TcpStream) -> Result<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut iac = 0u8;
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        for &b in &chunk[..n] {
            match iac {
                1 => iac = if matches!(b, 251..=254) { 2 } else { 0 },
                2 => iac = 0,
                _ if b == 255 => iac = 1,
                _ => buf.push(b),
            }
        }
        if buf.ends_with(b"> ") {
            buf.truncate(buf.len() - 2);
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).replace("\r\n", "\n"))
}

fn ci_call(socket: Option<&Path>, cmd: &str, args: Value) -> Result<Value> {
    let path = socket.ok_or("Iris CI control socket is not enabled")?;
    #[cfg(unix)]
    {
        let mut stream = std::os::unix::net::UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        let req = json!({ "cmd": cmd, "args": args });
        writeln!(stream, "{req}")?;
        stream.flush()?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        let resp: Value = serde_json::from_str(&line)?;
        if resp.get("ok").and_then(Value::as_bool) != Some(true) {
            let msg = resp
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("iris CI command failed");
            return Err(msg.to_owned().into());
        }
        Ok(resp.get("data").cloned().unwrap_or(Value::Null))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, cmd, args);
        Err("Iris CI Unix sockets are not supported on this platform".into())
    }
}

struct ExitInfo {
    code: Option<i32>,
    last_error: Option<String>,
}

struct Inner {
    child: Mutex<Child>,
    exit: Mutex<Option<ExitInfo>>,
    exited: Condvar,
}

/// Live session wrapping an external `iris` subprocess.
pub struct ExternalIrisSession {
    inner: Arc<Inner>,
    monitor_port: Arc<AtomicU16>,
    ci_socket: Option<PathBuf>,
    removable: Vec<(String, u32)>,
    paused: Mutex<bool>,
    resets: AtomicU32,
    wake: Wake,
}

impl ExternalIrisSession {
    fn is_exited(&self) -> bool {
        self.inner
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn wait_exit(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut exit = self.inner.exit.lock().unwrap_or_else(|e| e.into_inner());
        while exit.is_none() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            exit = self
                .inner
                .exited
                .wait_timeout(exit, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }
}

impl Session for ExternalIrisSession {
    fn id(&self) -> MachineId {
        MachineId(0)
    }

    fn display(&self) -> DisplayEndpoint {
        DisplayEndpoint::None
    }

    fn consoles(&self) -> Vec<ConsoleInfo> {
        vec![ConsoleInfo {
            name: "console".into(),
            primary: true,
        }]
    }

    fn open_console(&self, _name: &str) -> Result<Box<dyn ConsoleIo>> {
        Err("the runner serves the console through its broker".into())
    }

    fn control(&self, c: Control) -> Result<()> {
        let port = self.monitor_port.load(Ordering::Acquire);
        match c {
            Control::Pause => {
                send_monitor_cmd(port, "machine-stop")?;
                *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = true;
                (self.wake)(MachineId(0));
            }
            Control::Resume => {
                send_monitor_cmd(port, "machine-start")?;
                *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = false;
                (self.wake)(MachineId(0));
            }
            Control::Reset => {
                send_monitor_cmd(port, "reset")?;
                // iris leaves the CPU stopped after a reset.
                if !*self.paused.lock().unwrap_or_else(|e| e.into_inner()) {
                    send_monitor_cmd(port, "machine-start")?;
                }
                self.resets.fetch_add(1, Ordering::Release);
            }
            Control::PowerButton => return Err("iris does not model a power button".into()),
            Control::Nmi => return Err("iris does not model an NMI".into()),
        }
        Ok(())
    }

    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()> {
        let Some(&(_, target)) = self.removable.iter().find(|(n, _)| n == drive) else {
            return Err(format!("{drive} is not a removable drive of this machine").into());
        };
        match image {
            Some(path) => {
                ci_call(
                    self.ci_socket.as_deref(),
                    "cdrom-load",
                    json!({ "id": target, "path": path.display().to_string() }),
                )?;
            }
            None => {
                ci_call(
                    self.ci_socket.as_deref(),
                    "cdrom-eject",
                    json!({ "id": target }),
                )?;
            }
        }
        Ok(())
    }

    fn screendump(&self, head: usize, path: &Path) -> Result<()> {
        ci_call(
            self.ci_socket.as_deref(),
            "screenshot",
            json!({ "head": head, "path": path.display().to_string() }),
        )?;
        Ok(())
    }

    fn stop(&self, how: Stop) -> Result<()> {
        if self.is_exited() {
            return Ok(());
        }
        match how {
            Stop::Clean { timeout } => {
                let wait = timeout.unwrap_or(Duration::from_secs(10));
                let asked = ci_call(self.ci_socket.as_deref(), "quit", json!({})).is_ok();
                if !asked {
                    #[cfg(unix)]
                    if let Ok(child) = self.inner.child.lock() {
                        // SAFETY: sends SIGTERM to our own child pid.
                        unsafe {
                            libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
                        }
                    }
                    #[cfg(not(unix))]
                    if let Ok(mut child) = self.inner.child.lock() {
                        let _ = child.kill();
                    }
                }
                if !self.wait_exit(wait) {
                    if let Ok(mut child) = self.inner.child.lock() {
                        let _ = child.kill();
                    }
                    let _ = self.wait_exit(Duration::from_secs(5));
                }
            }
            Stop::Force => {
                if let Ok(mut child) = self.inner.child.lock() {
                    let _ = child.kill();
                }
                let _ = self.wait_exit(Duration::from_secs(5));
            }
        }
        Ok(())
    }

    fn resets(&self) -> u32 {
        self.resets.load(Ordering::Acquire)
    }

    fn status(&self) -> Facts {
        let pid = self.inner.child.lock().ok().map(|c| c.id());
        if let Some(exit) = self
            .inner
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return Facts {
                state: RunState::Exited {
                    code: exit.code,
                    signal: None,
                    last_error: exit.last_error.clone(),
                },
                pid: None,
            };
        }
        let state = if *self.paused.lock().unwrap_or_else(|e| e.into_inner()) {
            RunState::Paused
        } else {
            RunState::Running
        };
        Facts { state, pid }
    }
}

/// Keep the newest lines of iris's output.
fn keep_line(tail: &Mutex<VecDeque<String>>, line: String) {
    let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
    if tail.len() == 10 {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// Generate `iris.toml`, spawn the external `iris` binary, and wait for its sockets.
pub fn launch(
    dir: &Path,
    state_dir: &Path,
    file: &MachineFile,
    opts: &ExternalOptions,
    wake: Wake,
) -> Result<ExternalLaunched> {
    if !opts.bin.is_file() {
        return Err(format!("iris binary not found: {}", opts.bin.display()).into());
    }
    let flags = FlagSet::probe(&opts.bin)?;
    let spec = resolve_profile(file)?;
    fs::create_dir_all(state_dir.join("state"))?;
    let (sock_dir, sock_tmp) = pick_socket_dir(state_dir)?;
    let serial_a = sock_dir.join("serial-a.sock");
    let serial_b = sock_dir.join("serial-b.sock");
    for s in [&serial_a, &serial_b] {
        let _ = fs::remove_file(s);
    }

    let nvram_path = prepare_store(dir, state_dir, &spec)?;
    let controller_store = prepare_controller_store(dir, state_dir, &spec)?;
    let shared_store = if nvram_path == dir.join("state/nvram0.raw") {
        Some((nvram_path.clone(), nvram_path.metadata()?.modified()?))
    } else {
        None
    };
    let prom_path = find_prom(dir);
    let mut file = file.clone();
    file.network.forward = resolve_forwards(&file, opts.guest_stream.as_deref())?;
    let file = &file;
    let toml_text = render_external_toml(&TomlInputs {
        file,
        spec: &spec,
        dir: &MachineDir::new(dir),
        state_dir,
        serial_a: &serial_a,
        serial_b: &serial_b,
        nvram_path: &nvram_path,
        controller_store: controller_store.as_deref(),
        prom_path: prom_path.as_deref(),
        display: opts.display,
        no_audio: opts.no_audio,
        ephemeral: opts.ephemeral,
        prom_only: opts.prom_only,
        guest_stream: opts.guest_stream.as_deref(),
    })?;
    let config_path = state_dir.join("state/iris.toml");
    fs::write(&config_path, &toml_text)?;
    let ci = opts.prom_only || !needs_own_overlay(file, dir, state_dir, opts.ephemeral)?;
    if !ci {
        eprintln!(
            "origami: iris --ci would discard --overlay writes; running without it, \
             so this run has no screenshot or media change"
        );
    }
    let ci_socket = (ci && flags.has("--ci-socket")).then(|| sock_dir.join("ci.sock"));
    if let Some(ci) = &ci_socket {
        let _ = fs::remove_file(ci);
    }

    // Allocate an ephemeral GDB port by default so `debug regs`/`mem` work out of the box.
    let gdb_port = if flags.has("--gdb-port") {
        match opts.gdb_port {
            Some(0) | None => Some(origami_machine::control::free_port()?),
            Some(p) => Some(p),
        }
    } else {
        None
    };

    let mut cmd = Command::new(&opts.bin);
    let mut cmdline = vec![opts.bin.display().to_string()];
    let mut push = |arg: String| {
        cmd.arg(&arg);
        cmdline.push(arg);
    };
    push("--config".into());
    push(config_path.display().to_string());
    if !opts.display && flags.has("--headless") {
        push("--headless".into());
    }
    if opts.no_audio && flags.has("--noaudio") {
        push("--noaudio".into());
    }
    if ci && flags.has("--ci") {
        push("--ci".into());
    }
    if let (true, Some(ci)) = (flags.has("--ci-socket"), &ci_socket) {
        push("--ci-socket".into());
        push(ci.display().to_string());
    }
    if flags.has("--monitor-port") {
        push("--monitor-port".into());
        push("0".into());
    }
    if let Some(port) = gdb_port {
        push("--gdb-port".into());
        push(port.to_string());
    }
    for extra in &opts.extra_args {
        push(extra.clone());
    }

    // Keep Iris's CI overlay files inside state_dir instead of host /tmp.
    let mut child = cmd
        .env("TMPDIR", state_dir.join("state"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", opts.bin.display()))?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let monitor_port = Arc::new(AtomicU16::new(0));
    let last_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    // For the report of a failed start; iris may say why on either stream.
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    let mut readers = Vec::new();

    if let Some(out) = stdout {
        let mon = monitor_port.clone();
        let tail = tail.clone();
        let reader = thread::Builder::new()
            .name("iris-stdout".into())
            .spawn(move || {
                for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
                    if let Some(p) = parse_monitor_port(&line) {
                        mon.store(p, Ordering::Release);
                    }
                    eprintln!("[iris] {line}");
                    keep_line(&tail, line);
                }
            })
            .ok();
        readers.extend(reader);
    }
    if let Some(err) = stderr {
        let le = last_err.clone();
        let tail = tail.clone();
        let reader = thread::Builder::new()
            .name("iris-stderr".into())
            .spawn(move || {
                for line in BufReader::new(err).lines().map_while(|l| l.ok()) {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        *le.lock().unwrap_or_else(|e| e.into_inner()) = Some(trimmed.to_owned());
                    }
                    eprintln!("[iris] {line}");
                    keep_line(&tail, line);
                }
            })
            .ok();
        readers.extend(reader);
    }

    let inner = Arc::new(Inner {
        child: Mutex::new(child),
        exit: Mutex::new(None),
        exited: Condvar::new(),
    });
    let watcher_inner = inner.clone();
    let watcher_wake = wake.clone();
    let watcher_err = last_err.clone();
    thread::Builder::new()
        .name("iris-wait".into())
        .spawn(move || {
            let status = loop {
                let waited = watcher_inner
                    .child
                    .lock()
                    .ok()
                    .and_then(|mut c| c.try_wait().ok());
                match waited {
                    Some(Some(s)) => break Some(s),
                    Some(None) => thread::sleep(Duration::from_millis(50)),
                    None => break None,
                }
            };
            let code = status.and_then(|s| s.code());
            // Before the exit is published: `stop` returns once it is.
            if let Some((image, before)) = &shared_store {
                if let Err(e) = date_clock_record(image, *before) {
                    eprintln!("origami: could not date the clock record: {e}");
                }
            }
            let err = if code == Some(0) {
                None
            } else {
                watcher_err
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            };
            *watcher_inner.exit.lock().unwrap_or_else(|e| e.into_inner()) = Some(ExitInfo {
                code,
                last_error: err,
            });
            watcher_inner.exited.notify_all();
            watcher_wake(MachineId(0));
        })
        .ok();

    let (primary_socket, secondary_socket) = if spec.console_channel == "a" {
        (serial_a.clone(), serial_b.clone())
    } else {
        (serial_b.clone(), serial_a.clone())
    };
    // Wait until Iris binds the primary serial socket or exits early.
    let deadline = Instant::now() + READY_TIMEOUT;
    while !primary_socket.exists() {
        if inner
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            // Its last lines may still be in the pipes.
            let drained = Instant::now() + Duration::from_secs(1);
            while !readers.iter().all(|r| r.is_finished()) && Instant::now() < drained {
                thread::sleep(Duration::from_millis(10));
            }
            let status = inner
                .child
                .lock()
                .ok()
                .and_then(|mut c| c.try_wait().ok().flatten())
                .map_or_else(|| "unknown status".into(), |s| s.to_string());
            let lines = tail.lock().unwrap_or_else(|e| e.into_inner());
            let mut msg = format!(
                "external iris failed to start: it ended ({status}) before binding its serial socket"
            );
            for line in lines.iter() {
                write!(msg, "\n  {line}")?;
            }
            return Err(msg.into());
        }
        if Instant::now() >= deadline {
            if let Ok(mut c) = inner.child.lock() {
                let _ = c.kill();
            }
            return Err(format!(
                "external iris did not bind {} within {}s",
                primary_socket.display(),
                READY_TIMEOUT.as_secs()
            )
            .into());
        }
        thread::sleep(Duration::from_millis(50));
    }

    let removable: Vec<(String, u32)> = file
        .drive
        .iter()
        .filter(|d| d.kind == "cdrom")
        .map(|d| (d.name.clone(), d.target))
        .collect();
    let session = Arc::new(ExternalIrisSession {
        inner,
        monitor_port: monitor_port.clone(),
        ci_socket: ci_socket.clone(),
        removable: removable.clone(),
        paused: Mutex::new(opts.hold),
        resets: AtomicU32::new(0),
        wake,
    });
    // Iris --ci boots into "starting" state and waits for explicit CI `start`.
    if let (false, Some(sock)) = (opts.hold, ci_socket.as_deref()) {
        let ci_deadline = Instant::now() + Duration::from_secs(10);
        while !sock.exists() && Instant::now() < ci_deadline {
            thread::sleep(Duration::from_millis(25));
        }
        ci_call(Some(sock), "start", json!({}))?;
    } else if opts.hold {
        let port_deadline = Instant::now() + Duration::from_secs(5);
        while monitor_port.load(Ordering::Acquire) == 0 && Instant::now() < port_deadline {
            thread::sleep(Duration::from_millis(25));
        }
        let port = monitor_port.load(Ordering::Acquire);
        if port != 0 {
            let _ = send_monitor_cmd(port, "machine-stop");
        }
    }

    Ok(ExternalLaunched {
        forwards: file.network.forward.clone(),
        session,
        primary_line: spec.primary_line.into(),
        primary_socket,
        secondary_line: spec.secondary_line.into(),
        secondary_socket,
        monitor_port,
        gdb_port,
        pid,
        command_line: cmdline,
        removable: removable.into_iter().map(|(n, _)| n).collect(),
        keep: Box::new(sock_tmp),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_machine::model::Machine;

    #[test]
    fn flag_probe_extracts_long_options() {
        let flags = FlagSet::parse(
            "  --config <FILE>\n  --headless\n  --ci-socket <PATH>\n  --gdb-port <P>\n",
        );
        assert!(flags.has("--config"));
        assert!(flags.has("--headless"));
        assert!(flags.has("--ci-socket"));
        assert!(flags.has("--gdb-port"));
        assert!(!flags.has("--bogus"));
    }

    #[test]
    fn origin200_caps_r10000_180_banks_and_renders_valid_toml() {
        let dir = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let raw = dir.path().join("disk.raw");
        fs::write(&raw, vec![0u8; 512]).unwrap();
        let mut m = Machine::from_build(
            &describe::description().configurations()[0],
            None,
            None,
            vec![],
            Default::default(),
        );
        m.topology = Some("origin200".into());
        m.product = "origin200".into();
        m.memory.per_node_mib = 256;
        let mut file = m.to_file();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: raw.display().to_string(),
            read_only: false,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        let spec = resolve_profile(&file).unwrap();
        assert_eq!(spec.profile, "origin200_ip29");
        assert_eq!(spec.primary_line, "ioc3_a");
        let render = |file: &MachineFile| {
            render_external_toml(&TomlInputs {
                file,
                spec: &spec,
                dir: &MachineDir::new(dir.path()),
                state_dir: state.path(),
                serial_a: Path::new("/s/a.sock"),
                serial_b: Path::new("/s/b.sock"),
                nvram_path: Path::new("/s/nvram.raw"),
                controller_store: None,
                prom_path: None,
                display: false,
                no_audio: true,
                ephemeral: true,
                prom_only: false,
                guest_stream: None,
            })
        };
        let text = render(&file).unwrap();
        assert!(text.contains("banks = [128, 128, 0, 0]"), "{text}");
        assert!(text.contains("monitor_port = 0"), "{text}");
        assert!(text.contains("nat_subnet = \"10.98.0.0/24\""), "{text}");
        assert!(text.contains("serial_socket_a = \"/s/a.sock\""), "{text}");
        assert!(text.contains("serial_socket_b = \"/s/b.sock\""), "{text}");
        assert!(text.contains("overlay = true"), "{text}");
        assert!(
            !text.contains(&raw.display().to_string()),
            "ephemeral must symlink into state_dir"
        );
        text.parse::<toml::Table>().unwrap();

        file.drive[0].bus = 1;
        let error = render(&file).unwrap_err().to_string();
        assert!(error.contains("disk1 is on bus 1"), "{error}");
    }

    #[test]
    fn an_o2_starts_from_its_flash_and_keeps_what_iris_saved() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("nvram0.raw"), "clock").unwrap();
        fs::write(state.join("node0-flash.raw"), "flash").unwrap();
        let mut o2 = origin200_with_disk("disk.raw", false);
        o2.machine.topology = Some("o2".into());
        let spec = resolve_profile(&o2).unwrap();
        let store = prepare_store(dir.path(), dir.path(), &spec).unwrap();
        assert_eq!(fs::read(&store).unwrap(), b"flash");
        fs::write(&store, "saved").unwrap();
        prepare_store(dir.path(), dir.path(), &spec).unwrap();
        assert_eq!(fs::read(&store).unwrap(), b"saved");
        assert_eq!(fs::read(state.join("node0-flash.raw")).unwrap(), b"flash");
    }

    #[cfg(unix)]
    #[test]
    fn reset_starts_the_cpu_again_unless_paused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming().map_while(|s| s.ok()) {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut stream = stream;
                stream.write_all(b"> ").unwrap();
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                log.lock().unwrap().push(line.trim().to_owned());
                stream.write_all(b"> ").unwrap();
                let _ = reader.read_line(&mut line);
            }
        });
        let session = ExternalIrisSession {
            inner: Arc::new(Inner {
                child: Mutex::new(Command::new("true").spawn().unwrap()),
                exit: Mutex::new(None),
                exited: Condvar::new(),
            }),
            monitor_port: Arc::new(AtomicU16::new(port)),
            ci_socket: None,
            removable: vec![],
            paused: Mutex::new(false),
            resets: AtomicU32::new(0),
            wake: Arc::new(|_| {}),
        };
        session.control(Control::Reset).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["reset", "machine-start"]);
        seen.lock().unwrap().clear();
        session.control(Control::Pause).unwrap();
        session.control(Control::Reset).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["machine-stop", "reset"]);
    }

    #[test]
    fn a_disk_with_writes_in_qemus_overlay_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let folder = dir
            .path()
            .join("state/overlays")
            .join(origami_machine::sha256_hex(b"0:1"));
        fs::create_dir_all(&folder).unwrap();
        // A qcow2 header whose one-entry top-level table follows it.
        let mut overlay = [0u8; 56];
        overlay[..4].copy_from_slice(b"QFI\xfb");
        overlay[39] = 1;
        overlay[47] = 48;
        fs::write(folder.join("disk.qcow2"), overlay).unwrap();
        let file = origin200_with_disk("disk.raw", true);
        render(dir.path(), &file).unwrap();
        overlay[55] = 1;
        fs::write(folder.join("disk.qcow2"), overlay).unwrap();
        let error = render(dir.path(), &file).unwrap_err().to_string();
        assert!(error.contains("QEMU saved for disk1"), "{error}");
    }

    fn origin200_with_disk(image: &str, overlay: bool) -> MachineFile {
        let machines = crate::describe::description();
        let mut m = Machine::from_build(
            &machines.configurations()[0],
            None,
            None,
            vec![],
            Default::default(),
        );
        m.topology = Some("origin200".into());
        m.product = "origin200".into();
        m.memory.per_node_mib = 256;
        let mut file = m.to_file();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: image.into(),
            read_only: false,
            overlay,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        file
    }

    fn render(dir: &Path, file: &MachineFile) -> Result<String> {
        let state = tempfile::tempdir().unwrap();
        render_in(dir, state.path(), file, false)
    }

    fn render_in(dir: &Path, state: &Path, file: &MachineFile, ephemeral: bool) -> Result<String> {
        render_external_toml(&TomlInputs {
            file,
            spec: &resolve_profile(file)?,
            dir: &MachineDir::new(dir),
            state_dir: state,
            serial_a: Path::new("/s/a.sock"),
            serial_b: Path::new("/s/b.sock"),
            nvram_path: Path::new("/s/nvram.raw"),
            controller_store: None,
            prom_path: None,
            display: false,
            no_audio: true,
            ephemeral,
            prom_only: false,
            guest_stream: None,
        })
    }

    #[test]
    fn an_origin_keeps_one_nvram_for_both_engines() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for root in [dir.path(), other.path()] {
            fs::create_dir(root.join("state")).unwrap();
        }
        let image = dir.path().join("state/nvram0.raw");
        let record = dir.path().join("state/nvram0-clock.raw");
        fs::write(&image, b"qemu settings").unwrap();
        fs::write(&record, b"M48TREF1........").unwrap();
        let spec = resolve_profile(&origin200_with_disk("disk.raw", false)).unwrap();

        let used = prepare_store(dir.path(), dir.path(), &spec).unwrap();
        assert_eq!(used, image);
        let companion = dir.path().join("state/nvram0.raw.clock");
        assert_eq!(fs::read(companion).unwrap(), b"M48TREF1........");
        // A disposable run gets a copy.
        let copy = prepare_store(dir.path(), other.path(), &spec).unwrap();
        assert_eq!(copy, other.path().join("state/nvram.raw"));
        assert_eq!(fs::read(copy).unwrap(), b"qemu settings");

        date_clock_record(&image, image.metadata().unwrap().modified().unwrap()).unwrap();
        assert_eq!(fs::read(&record).unwrap(), b"M48TREF1........");
        date_clock_record(&image, UNIX_EPOCH).unwrap();
        let saved = image.metadata().unwrap().modified().unwrap();
        let seconds = saved.duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(fs::read(&record).unwrap()[8..], seconds.to_le_bytes());
    }

    #[test]
    fn port_forwards_reach_iris_or_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let mut file = origin200_with_disk("disk.raw", false);
        file.network.mode = "user".into();
        file.network.forward.push(PortForward {
            name: "telnet".into(),
            protocol: "tcp".into(),
            host_port: 0,
            guest_port: 23,
        });
        file.network.forward = resolve_forwards(&file, None).unwrap();
        let port = file.network.forward[0].host_port;
        assert_ne!(port, 0);
        let text = render(dir.path(), &file).unwrap();
        let toml: toml::Table = text.parse().unwrap();
        let rule = &toml["port_forward"][0];
        assert_eq!(rule["host_port"].as_integer(), Some(port.into()), "{text}");
        assert_eq!(rule["guest_port"].as_integer(), Some(23), "{text}");

        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        file.network.forward[0].host_port = taken.local_addr().unwrap().port();
        let error = resolve_forwards(&file, None).unwrap_err().to_string();
        assert!(error.contains("is not available"), "{error}");
        let error = resolve_forwards(&file, Some("unix:/s")).unwrap_err();
        assert!(error.to_string().contains("shares"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_start_reports_the_status_and_last_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let bin = dir.path().join("iris");
        fs::write(
            &bin,
            "#!/bin/sh\n[ \"$1\" = --help ] && exit 0\necho no PROM here\nexit 3\n",
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let options = ExternalOptions {
            bin,
            display: false,
            hold: false,
            no_audio: true,
            ephemeral: false,
            prom_only: true,
            gdb_port: None,
            guest_stream: None,
            extra_args: vec![],
        };
        let file = origin200_with_disk("disk.raw", false);
        let error = launch(dir.path(), dir.path(), &file, &options, Arc::new(|_| {}))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("exit status: 3"), "{error}");
        assert!(error.contains("no PROM here"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn saved_overlay_writes_stay_with_their_image() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::write(dir.join("a.raw"), [1u8; 512]).unwrap();
        fs::write(dir.join("b.raw"), [2u8; 512]).unwrap();
        let file = origin200_with_disk("a.raw", true);
        render_in(dir, dir, &file, false).unwrap();
        assert!(dir.join("state/disks/disk-1.raw.base/base.json").is_file());
        let writes = dir.join("state/disks/disk-1.raw.overlay");
        fs::write(&writes, b"saved").unwrap();
        render_in(dir, dir, &file, false).unwrap();

        let other = origin200_with_disk("b.raw", true);
        for ephemeral in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let state = if ephemeral { scratch.path() } else { dir };
            let error = render_in(dir, state, &other, ephemeral).unwrap_err();
            assert!(error.to_string().contains("a.raw"), "{error}");
        }

        let scratch = tempfile::tempdir().unwrap();
        render_in(dir, scratch.path(), &file, true).unwrap();
        let copy = scratch.path().join("state/disks/disk-1.raw.overlay");
        assert_eq!(fs::read(&copy).unwrap(), b"saved");
        fs::write(&copy, b"thrown away").unwrap();
        assert_eq!(fs::read(&writes).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn chd_writes_of_the_built_in_engine_are_not_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        fs::create_dir(dir.join("state")).unwrap();
        fs::write(dir.join("base.chd"), b"base").unwrap();
        let file = origin200_with_disk("base.chd", true);
        let built_in = crate::overlay::machine_disks(dir, &file, false).unwrap();
        fs::write(&built_in.diffs[0].1, b"built-in").unwrap();
        built_in.attached().unwrap();

        let error = render_in(dir, dir, &file, false).unwrap_err();
        assert!(error.to_string().contains("built-in"), "{error}");
        let scratch = tempfile::tempdir().unwrap();
        render_in(dir, scratch.path(), &file, true).unwrap();
        let copy = scratch.path().join("state/disks/disk-1.chd.diff.chd");
        assert_eq!(fs::read(copy).unwrap(), b"built-in");
    }

    #[cfg(unix)]
    #[test]
    fn a_disk_that_keeps_writes_runs_without_ci_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("disk.raw"), [0u8; 512]).unwrap();
        let bin = dir.path().join("iris");
        let args = dir.path().join("args");
        fs::write(
            &bin,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --help ]; then echo '  --ci'; echo '  --ci-socket <P>'; exit; fi\necho \"$@\" > {}\nexit 1\n",
                args.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let options = ExternalOptions {
            bin,
            display: false,
            hold: false,
            no_audio: true,
            ephemeral: false,
            prom_only: false,
            gdb_port: None,
            guest_stream: None,
            extra_args: vec![],
        };
        for (overlay, ci) in [(true, false), (false, true)] {
            let file = origin200_with_disk("disk.raw", overlay);
            assert!(launch(dir.path(), dir.path(), &file, &options, Arc::new(|_| {})).is_err());
            let passed = fs::read_to_string(&args).unwrap();
            assert_eq!(passed.contains("--ci"), ci, "{passed}");
        }
    }

    #[test]
    fn parses_the_monitor_port() {
        assert_eq!(
            parse_monitor_port("Monitor listening on 127.0.0.1:41234"),
            Some(41234)
        );
        assert_eq!(parse_monitor_port("other line"), None);
    }

    #[test]
    fn ip35_profiles_match_iris_bank_rules() {
        let cases = [
            ("fuel", "fuel_ip34", 2usize, vec![256u32]),
            ("tezro", "tezro_ip53", 8usize, vec![512, 1024]),
            ("origin3200", "origin3200_ip35", 8usize, vec![256, 512]),
            ("onyx3000", "onyx3000_ip35", 8usize, vec![256, 512]),
        ];
        for (topo, profile, banks, sizes) in cases {
            let mut m = Machine::from_build(
                &describe::description().configurations()[0],
                None,
                None,
                vec![],
                Default::default(),
            );
            m.topology = Some(topo.into());
            m.product = topo.into();
            let spec = resolve_profile(&m.to_file()).unwrap();
            assert_eq!(spec.profile, profile);
            assert_eq!(spec.banks, banks);
            assert_eq!(spec.bank_sizes, sizes);
        }
    }
}
