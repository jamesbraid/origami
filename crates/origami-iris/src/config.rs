//! A machine as an iris configuration.

use crate::describe::{self, Console, Iris, Model, Scsi};
use origami_machine::dir::MachineDir;
use origami_machine::{Build, Drive, MachineFile, Result};
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// The loopback ports iris serves on. Two iris processes at once need
/// different ones, and iris's defaults are shared.
#[derive(Clone, Copy, Debug)]
pub struct Ports {
    /// The PROM's console line.
    pub console: u16,
    /// The other serial channel; channel A where the console is on neither.
    pub second: u16,
    /// Channel B where the console is on neither.
    pub third: u16,
    /// 0 lets iris pick when it binds. A free port found here and released can
    /// be taken before iris binds it, and iris then runs without a monitor.
    pub monitor: u16,
}

impl Ports {
    pub fn free() -> Result<Self> {
        let mut ports = [0u16; 3];
        for i in 0..ports.len() {
            loop {
                let port = origami_machine::control::free_port()?;
                if !ports[..i].contains(&port) {
                    ports[i] = port;
                    break;
                }
            }
        }
        Ok(Self {
            console: ports[0],
            second: ports[1],
            third: ports[2],
            monitor: 0,
        })
    }
}

fn quote(path: &Path) -> String {
    quote_str(&path.display().to_string())
}

fn quote_str(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

/// Refuse what iris cannot run, in the model's words.
pub fn check(build: &Build, file: &MachineFile) -> Result<()> {
    check_mode(build, file, false)
}

pub fn check_private(build: &Build, file: &MachineFile) -> Result<()> {
    check_mode(build, file, true)
}

fn check_mode(build: &Build, file: &MachineFile, private: bool) -> Result<()> {
    let model = Model::of(build)?;
    if private && model.console == Console::L1 {
        return Err(format!(
            "iris serves the {} console on a TCP port only, and this app uses private sockets",
            build.product
        )
        .into());
    }
    if private
        && (!matches!(file.network.mode.as_str(), "none" | "user" | "private")
            || (file.network.mode == "private" && file.network.endpoint.is_some()))
    {
        return Err(
            "private Iris runners require offline, user, or hosted private networking".into(),
        );
    }
    if !private && !matches!(file.network.mode.as_str(), "user" | "private") {
        return Err(format!(
            "iris machines take user or private networking only, not {}",
            file.network.mode
        )
        .into());
    }
    if !private && file.network.mode == "private" && file.network.endpoint.is_none() {
        return Err("private network needs endpoint".into());
    }
    if !file.network.forward.is_empty() {
        return Err("iris machines do not take port forwards yet".into());
    }
    if !file.share.is_empty() && !matches!(file.network.mode.as_str(), "user" | "private") {
        return Err("iris shares require user or hosted private networking".into());
    }
    for drive in &file.drive {
        if drive.kind == "tape" {
            return Err(format!("iris machines have no tape drive ({})", drive.name).into());
        }
        check_disk(model, drive)?;
    }
    let console = model.line(model.console);
    if file
        .machine
        .console
        .as_deref()
        // A machine that lists its modules names the line's module too.
        .is_some_and(|c| c.rsplit('/').next() != Some(console))
    {
        return Err(format!("the PROM console of an iris {} is {console}", build.product).into());
    }
    Ok(())
}

pub(crate) fn check_disk(model: &Model, drive: &Drive) -> Result<()> {
    if model.scsi == Scsi::Fibre && drive.kind != "disk" {
        return Err(format!("only disks go on a Fibre Channel loop ({})", drive.name).into());
    }
    let identity = [
        &drive.vendor,
        &drive.product,
        &drive.serial,
        &drive.vendor_specific,
    ];
    if identity.iter().any(|value| value.is_some()) {
        return Err(format!(
            "iris cannot give {} its own vendor, product, serial or vendor-specific text; \
             run this machine on QEMU, or attach the drive again without them",
            drive.name
        )
        .into());
    }
    Ok(())
}

/// The lines that name the files of `stores`, and the module controller's, which
/// goes in the machine's own table. iris saves an NVRAM file even where the
/// machine has none (the Indigo2), by default into the working directory: that
/// goes in `state`.
pub(crate) fn store_lines<'a>(
    build: &Build,
    stores: &'a [(String, PathBuf)],
    state: &Path,
) -> Result<(String, Option<&'a Path>)> {
    let (mut lines, mut controller) = (String::new(), None);
    let mut spare = true;
    for (name, path) in stores {
        let key = match name.as_str() {
            "module0-nvram" => {
                controller = Some(path.as_path());
                continue;
            }
            name if crate::clock::named_after_flash(build, name) => continue,
            "nveeprom" => "nveeprom",
            // An O2's flash too, where its PROM keeps the settings.
            _ => "nvram",
        };
        spare &= key != "nvram";
        writeln!(lines, "{key} = {}", quote(path))?;
    }
    if spare {
        let path = state.join("iris-nvram.raw");
        lines.insert_str(0, &format!("nvram = {}\n", quote(&path)));
    }
    Ok((lines, controller))
}

/// The tables that say which machine it is. `l1` is the port of its system
/// controller, and `controller` the module controller's store.
pub(crate) fn machine_tables(
    build: &Build,
    l1: Option<u16>,
    controller: Option<&Path>,
) -> Result<String> {
    let model = Model::of(build)?;
    let mut t = String::new();
    writeln!(t, "\n[machine]\nprofile = \"{}\"", model.profile())?;
    writeln!(t, "cpu = \"{}\"", describe::cpu_word(build)?)?;
    let cpus = build.cpus_per_node[0];
    // iris fits a Tezro with four when none are named.
    if cpus != 1 || model.section == Some("tezro") {
        writeln!(t, "cpus = {cpus}")?;
    }
    let Some(section) = model.section else {
        return Ok(t);
    };
    let mut keys = String::new();
    match section {
        "origin2000" | "onyx2" => writeln!(keys, "nodes = {}", build.nodes)?,
        "origin3200" => writeln!(keys, "c_bricks = {}", build.nodes)?,
        _ => (),
    }
    if let Some(path) = controller {
        writeln!(keys, "controller_store = {}", quote(path))?;
    }
    if let Some(port) = l1 {
        writeln!(keys, "l1_port = {port}")?;
    }
    if !keys.is_empty() {
        write!(t, "\n[{section}]\n{keys}")?;
    }
    Ok(t)
}

/// The `[graphics]` table for `board`.
pub(crate) fn graphics_table(board: Option<&str>) -> String {
    match board {
        None => String::new(),
        Some("none") => "\n[graphics]\nboard = \"none\"\n".into(),
        // The raster runs on the CPU threads: no host GPU needed.
        Some(board) => format!("\n[graphics]\nboard = \"{board}\"\nraster = \"cpu\"\n"),
    }
}

/// The table that stands before the machine's drives.
pub(crate) fn drives_table(iris: Iris, model: &Model) -> &'static str {
    match (model.scsi, iris) {
        // The linked iris takes no `scsi` table where it has a loop.
        (Scsi::Fibre, Iris::Linked) => "",
        // Present, it replaces iris's default drives.
        _ => "\n[scsi]\n",
    }
}

/// iris's number for a drive: the second bus's targets start at 16.
pub(crate) fn drive_id(drive: &Drive) -> u32 {
    drive.bus * 16 + drive.target
}

/// The head of a drive's table.
pub(crate) fn drive_table(iris: Iris, model: &Model, drive: &Drive, image: &Path) -> String {
    let (target, path) = (drive.target, quote(image));
    match (model.scsi, iris) {
        (Scsi::Parallel(_), _) => format!("\n[scsi.{}]\npath = {path}\n", drive_id(drive)),
        (Scsi::Fibre, Iris::Linked) => format!("\n[fibre_channel.disk.{target}]\npath = {path}\n"),
        (Scsi::Fibre, Iris::External) => {
            let at = format!("xio15/pci0/1/loop{target}");
            format!("\n[[devices]]\ntype = \"hdd\"\nat = \"{at}\"\npath = {path}\n")
        }
    }
}

/// The PROM console a new machine is seeded with: the graphics head, since every
/// iris configuration has one, unless its first-boot settings name the serial line.
pub fn prom_console(file: &MachineFile) -> u8 {
    match file.firstboot.as_ref().and_then(|f| f.nvram.get("console")) {
        Some(c) if c == "d" => b'd',
        _ => b'g',
    }
}

/// The iris configuration of `file`, which `build` describes, in `dir`.
pub fn iris_toml(
    build: &Build,
    file: &MachineFile,
    dir: &MachineDir,
    ports: Ports,
    diffs: &[(u32, std::path::PathBuf)],
) -> Result<String> {
    iris_toml_for(
        build,
        file,
        dir,
        ports,
        Sockets {
            serial: None,
            guest: None,
        },
        true,
        diffs,
    )
}

/// Build a configuration with one private primary console socket.
pub fn iris_toml_private(
    build: &Build,
    file: &MachineFile,
    dir: &MachineDir,
    ports: Ports,
    serial_socket: &Path,
    no_audio: bool,
    diffs: &[(u32, PathBuf)],
) -> Result<String> {
    iris_toml_for(
        build,
        file,
        dir,
        ports,
        Sockets {
            serial: Some(serial_socket),
            guest: None,
        },
        no_audio,
        diffs,
    )
}

/// The console socket and the share switch's guest stream (`unix:PATH` or
/// `tcp:HOST:PORT`) of a private runner.
#[cfg(any(test, feature = "runner"))]
pub(crate) struct SharedSockets<'a> {
    pub serial: &'a Path,
    pub guest: &'a str,
}

struct Sockets<'a> {
    serial: Option<&'a Path>,
    guest: Option<&'a str>,
}

/// [`iris_toml`] with the NIC joined to the share switch's guest stream.
#[cfg(any(test, feature = "runner"))]
pub(crate) fn iris_toml_switched(
    build: &Build,
    file: &MachineFile,
    dir: &MachineDir,
    ports: Ports,
    guest: &str,
    diffs: &[(u32, std::path::PathBuf)],
) -> Result<String> {
    iris_toml_for(
        build,
        file,
        dir,
        ports,
        Sockets {
            serial: None,
            guest: Some(guest),
        },
        true,
        diffs,
    )
}

#[cfg(any(test, feature = "runner"))]
pub(crate) fn iris_toml_shared(
    build: &Build,
    file: &MachineFile,
    dir: &MachineDir,
    ports: Ports,
    sockets: SharedSockets<'_>,
    no_audio: bool,
    diffs: &[(u32, PathBuf)],
) -> Result<String> {
    iris_toml_for(
        build,
        file,
        dir,
        ports,
        Sockets {
            serial: Some(sockets.serial),
            guest: Some(sockets.guest),
        },
        no_audio,
        diffs,
    )
}

/// The `banks` line of each node of `build`, which has `mib` a node.
pub(crate) fn banks_line(build: &Build, mib: u32) -> Result<String> {
    let mut banks = describe::banks_for(build, mib)?;
    banks.resize(banks.len().max(4), 0);
    Ok(format!("banks = {banks:?}"))
}

fn iris_toml_for(
    build: &Build,
    file: &MachineFile,
    dir: &MachineDir,
    ports: Ports,
    sockets: Sockets<'_>,
    no_audio: bool,
    diffs: &[(u32, PathBuf)],
) -> Result<String> {
    let Sockets {
        serial: serial_socket,
        guest: guest_socket,
    } = sockets;
    if serial_socket.is_some() {
        check_mode(build, file, true)?;
    } else {
        check(build, file)?;
    }
    let model = Model::of(build)?;
    let memory = file
        .machine
        .memory_per_node
        .strip_suffix("MiB")
        .ok_or("memory_per_node must use MiB")?
        .parse::<u32>()?;
    let banks = banks_line(build, memory)?;
    let mut t = String::new();
    let prom = dir.path().join("state/iris-prom.bin");
    if prom.is_file() {
        writeln!(t, "prom = {}", quote(&prom))?;
    } else {
        writeln!(t, "prom = \"(embedded)\"")?;
    }
    let state_path = |item| origami_machine::stores::state_path(dir.path(), item);
    let stores = build.stores.iter();
    let stores: Vec<_> = stores.map(|s| (s.name.clone(), state_path(s))).collect();
    let (lines, controller) = store_lines(build, &stores, &dir.state())?;
    t += &lines;
    writeln!(t, "{banks}")?;
    writeln!(t, "no_audio = {no_audio}")?;
    // Without the line iris binds its default monitor port, which a second
    // machine cannot share.
    writeln!(t, "monitor_port = {}", ports.monitor)?;
    let subnet = origami_machine::addressing::Addresses::of(file)?;
    writeln!(t, "nat_subnet = {}", quote_str(&subnet.cidr()))?;
    let mut l1 = None;
    if let Some(path) = serial_socket {
        let channel = if model.console == Console::A {
            "a"
        } else {
            "b"
        };
        writeln!(t, "serial_socket_{channel} = {}", quote(path))?;
    } else {
        let (a, b) = match model.console {
            Console::A => (ports.console, ports.second),
            Console::B => (ports.second, ports.console),
            Console::L1 => {
                l1 = Some(ports.console);
                (ports.second, ports.third)
            }
        };
        writeln!(t, "serial_port_a = {a}")?;
        writeln!(t, "serial_port_b = {b}")?;
    }
    t += &machine_tables(build, l1, controller)?;
    t += &graphics_table(model.board(&file.pipe).as_deref());
    // A private network is the install server's, which iris joins as a client.
    match (
        file.network.mode.as_str(),
        file.network.endpoint.as_deref(),
        guest_socket,
    ) {
        ("user" | "private", _, Some(socket)) => writeln!(
            t,
            "\n[network]\nmode = \"stream\"\nstream = {}",
            quote_str(socket)
        )?,
        ("none", _, _) => writeln!(t, "\n[network]\nmode = \"off\"")?,
        ("private", Some(endpoint), _) => {
            let peer = if endpoint.starts_with("tcp:") {
                endpoint.to_owned()
            } else {
                format!("unix:{}", dir.resolve(endpoint).display())
            };
            writeln!(
                t,
                "\n[network]\nmode = \"stream\"\nstream = {}",
                quote_str(&peer)
            )?;
        }
        _ => writeln!(t, "\n[network]\nmode = \"nat\"")?,
    }
    let mac = file
        .identity
        .as_ref()
        .map_or(crate::nvram::DEFAULT_MAC, |i| &i.mac);
    writeln!(t, "mac = \"{mac}\"")?;
    t += drives_table(Iris::Linked, model);
    for drive in &file.drive {
        let image = dir.resolve(&drive.image);
        t += &drive_table(Iris::Linked, model, drive, &image);
        if drive.kind == "cdrom" {
            writeln!(t, "cdrom = true")?;
        }
        if drive.overlay {
            writeln!(t, "overlay = true")?;
            match diffs.iter().find(|(id, _)| *id == drive_id(drive)) {
                Some((_, path)) => writeln!(t, "chd_diff_path = {}", quote(path))?,
                None if serial_socket.is_some() => {
                    return Err("private CHD diff path is missing".into())
                }
                None => (),
            }
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_machine::model::Machine;

    fn indy() -> (Build, MachineFile) {
        let machines = describe::description(Iris::Linked);
        let build = machines.builds[0].clone();
        let mut machine = Machine::from_build(&build, None, None, vec![], Default::default());
        machine.engine.id = crate::ENGINE.into();
        (build, machine.to_file())
    }

    #[test]
    fn an_indy_becomes_a_profile_with_banks_and_ports() {
        let (build, file) = indy();
        let ports = Ports {
            console: 1001,
            second: 1002,
            third: 0,
            monitor: 1003,
        };
        let text = iris_toml(&build, &file, &MachineDir::new("/m"), ports, &[]).unwrap();
        assert!(text.contains("banks = [128, 0, 0, 0]"), "{text}");
        assert!(text.contains("serial_port_b = 1001"));
        assert!(text.contains("profile = \"indy_ip24\""));
        assert!(
            text.contains("\n[scsi]\n"),
            "no drives must not mean iris's default ones"
        );
        let nvram = quote(&Path::new("/m").join("state").join("nvram.raw"));
        assert!(text.contains(&format!("nvram = {nvram}")));
        text.parse::<toml::Table>().unwrap();
    }

    /// Machines people already run keep the configuration they have.
    #[test]
    fn generated_configurations_are_unchanged() {
        let ports = Ports {
            console: 1001,
            second: 1002,
            third: 0,
            monitor: 0,
        };
        let dir = MachineDir::new("/m");
        let machines = describe::description(Iris::Linked);
        let mut text = String::new();
        for (id, sizes) in [
            ("indy.1", [32, 64, 128, 256]),
            ("indigo2.1", [32, 64, 128, 256]),
            ("octane2.1", [128, 256, 512, 1024]),
        ] {
            let build = machines.configuration(&id.parse().unwrap()).unwrap();
            let machine = |memory: Option<u32>| {
                let (model, memory) = (&build.product, memory.unwrap_or(build.memory.default));
                MachineFile::parse(&format!(
                    "format = 5\n[engine]\nid = \"iris\"\n[machine]\nmodel = \"{model}\"\n\
                     topology = \"{model}\"\nnodes = 1\ncpus_per_node = 1\n\
                     memory_per_node = \"{memory}MiB\"\n"
                ))
                .unwrap()
            };
            for memory in sizes {
                let toml = iris_toml(&build, &machine(Some(memory)), &dir, ports, &[]).unwrap();
                text += &format!("## {id}, {memory} MiB\n{toml}\n");
            }
            let mut file = machine(None);
            for (name, kind, target, overlay) in
                [("disk1", "disk", 1, true), ("cd", "cdrom", 4, false)]
            {
                file.drive.push(origami_machine::Drive {
                    name: name.into(),
                    kind: kind.into(),
                    bus: 0,
                    target,
                    image: format!("/{name}.chd"),
                    read_only: false,
                    overlay,
                    vendor: None,
                    product: None,
                    serial: None,
                    vendor_specific: None,
                });
            }
            file.network.mode = "none".into();
            let diffs = [(1, "/diff.chd".into())];
            let toml = iris_toml_private(
                &build,
                &file,
                &dir,
                ports,
                Path::new("/serial"),
                false,
                &diffs,
            );
            text += &format!("## {id}, private, two drives\n{}\n", toml.unwrap());
        }
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/iris-toml.txt"
        );
        if std::env::var_os("ORIGAMI_UPDATE_SNAPSHOT").is_some() {
            std::fs::write(path, &text).unwrap();
        }
        let expected = std::fs::read_to_string(path).unwrap();
        for (now, then) in text.lines().zip(expected.lines()) {
            assert_eq!(now, then);
        }
        assert_eq!(text.len(), expected.len());
    }

    #[test]
    fn a_staged_prom_is_used_by_the_runner() {
        let (build, file) = indy();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let prom = dir.path().join("state/iris-prom.bin");
        std::fs::write(&prom, b"prom").unwrap();
        let ports = Ports {
            console: 1,
            second: 2,
            third: 0,
            monitor: 3,
        };
        let text = iris_toml(&build, &file, &MachineDir::new(dir.path()), ports, &[]).unwrap();
        assert!(text.contains(&format!("prom = {}", quote(&prom))), "{text}");
    }

    #[test]
    fn private_indy_console_uses_the_serial_b_socket() {
        let (build, mut file) = indy();
        file.network.mode = "none".into();
        let ports = Ports {
            console: 0,
            second: 0,
            third: 0,
            monitor: 0,
        };
        let text = iris_toml_private(
            &build,
            &file,
            &MachineDir::new("/m"),
            ports,
            Path::new("/private/serial"),
            false,
            &[],
        )
        .unwrap();
        assert!(
            text.contains("serial_socket_b = \"/private/serial\""),
            "{text}"
        );
        assert!(!text.contains("serial_socket_a"), "{text}");
        assert!(text.contains("no_audio = false"), "{text}");
    }

    #[test]
    fn private_indy_configuration_names_the_machine_local_diff() {
        let (build, mut file) = indy();
        file.network.mode = "none".into();
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 1,
            target: 1,
            image: "/base.chd".into(),
            read_only: false,
            overlay: true,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        });
        let ports = Ports {
            console: 0,
            second: 0,
            third: 0,
            monitor: 0,
        };
        let diffs = [(1, "/other.chd".into()), (17, "/private/diff.chd".into())];
        let text = iris_toml_private(
            &build,
            &file,
            &MachineDir::new("/m"),
            ports,
            Path::new("/private/serial"),
            false,
            &diffs,
        )
        .unwrap();
        assert!(
            text.contains("chd_diff_path = \"/private/diff.chd\""),
            "{text}"
        );
        assert!(text.contains("monitor_port = 0\n"), "{text}");
    }

    #[test]
    fn private_indy_can_disable_host_audio() {
        let (build, mut file) = indy();
        file.network.mode = "none".into();
        let ports = Ports {
            console: 0,
            second: 0,
            third: 0,
            monitor: 0,
        };
        let text = iris_toml_private(
            &build,
            &file,
            &MachineDir::new("/m"),
            ports,
            Path::new("/private/serial"),
            true,
            &[],
        )
        .unwrap();
        assert!(text.contains("no_audio = true"), "{text}");
    }

    #[test]
    fn shares_keep_user_mode_and_join_the_switch() {
        let (build, mut file) = indy();
        file.share.push(origami_machine::Share {
            name: "shared".into(),
            path: "/private/shared".into(),
        });
        assert!(check_private(&build, &file).is_ok());
        assert!(check(&build, &file).is_ok());
        file.network.mode = "tap".into();
        assert!(check(&build, &file).is_err());
        file.network.mode = "user".into();
        let ports = Ports {
            console: 0,
            second: 0,
            third: 0,
            monitor: 0,
        };
        for mode in ["user", "private"] {
            file.network.mode = mode.into();
            let text = iris_toml_shared(
                &build,
                &file,
                &MachineDir::new("/m"),
                ports,
                SharedSockets {
                    serial: Path::new("/private/serial"),
                    guest: "unix:/private/switch/guest",
                },
                true,
                &[],
            )
            .unwrap();
            assert!(text.contains("mode = \"stream\""));
            assert!(text.contains("stream = \"unix:/private/switch/guest\""));
        }
        file.network.mode = "user".into();
        let text = iris_toml_switched(
            &build,
            &file,
            &MachineDir::new("/m"),
            Ports {
                console: 1,
                second: 2,
                third: 0,
                monitor: 3,
            },
            "tcp:127.0.0.1:4000",
            &[],
        )
        .unwrap();
        assert!(text.contains("serial_port_a"), "{text}");
        assert!(text.contains("stream = \"tcp:127.0.0.1:4000\""), "{text}");
        file.network.mode = "none".into();
        assert!(check_private(&build, &file).is_err());
    }

    #[test]
    fn private_indy_allows_only_saved_offline_or_user_network() {
        let (build, mut file) = indy();
        let ports = Ports {
            console: 0,
            second: 0,
            third: 0,
            monitor: 0,
        };
        let user = iris_toml_private(
            &build,
            &file,
            &MachineDir::new("/m"),
            ports,
            Path::new("/private/serial"),
            false,
            &[],
        );
        let text = user.unwrap();
        assert!(text.contains("mode = \"nat\""), "{text}");
        file.network.mode = "tap".into();
        assert!(check_private(&build, &file).is_err());
        file.network.mode = "private".into();
        assert!(check_private(&build, &file).is_ok());
        file.network.endpoint = Some("tcp:127.0.0.1:1234".into());
        assert!(check_private(&build, &file).is_err());
        file.network.endpoint = None;
        file.network.mode = "none".into();
        let text = iris_toml_private(
            &build,
            &file,
            &MachineDir::new("/m"),
            ports,
            Path::new("/private/serial"),
            false,
            &[],
        )
        .unwrap();
        assert!(text.contains("mode = \"off\""), "{text}");
    }

    #[test]
    fn the_console_is_graphics_unless_first_boot_says_serial() {
        let (_, mut file) = indy();
        assert_eq!(prom_console(&file), b'g');
        let mut firstboot = origami_machine::model::FirstBoot::default();
        firstboot.nvram.insert("console".into(), "d".into());
        file.firstboot = Some(firstboot);
        assert_eq!(prom_console(&file), b'd');
    }

    #[test]
    fn what_iris_cannot_run_is_refused() {
        let (build, mut file) = indy();
        file.network.mode = "tap".into();
        let ports = Ports {
            console: 1,
            second: 2,
            third: 0,
            monitor: 3,
        };
        let error = iris_toml(&build, &file, &MachineDir::new("/m"), ports, &[]).unwrap_err();
        assert!(
            error.to_string().contains("user or private networking"),
            "{error}"
        );
    }

    #[test]
    fn a_private_network_is_a_stream_to_the_install_server() {
        let (build, mut file) = indy();
        let ports = Ports {
            console: 1,
            second: 2,
            third: 0,
            monitor: 3,
        };
        let toml = |file: &MachineFile| iris_toml(&build, file, &MachineDir::new("/m"), ports, &[]);
        file.network.mode = "private".into();
        assert!(toml(&file)
            .unwrap_err()
            .to_string()
            .contains("needs endpoint"));
        file.network.endpoint = Some("tcp:127.0.0.1:4000".into());
        let text = toml(&file).unwrap();
        assert!(
            text.contains("mode = \"stream\"\nstream = \"tcp:127.0.0.1:4000\""),
            "{text}"
        );
        // Windows reaches the install server over TCP; only Unix hosts serve a socket.
        #[cfg(unix)]
        {
            file.network.endpoint = Some("install.sock".into());
            assert!(toml(&file)
                .unwrap()
                .contains("stream = \"unix:/m/install.sock\""));
        }
    }
}
