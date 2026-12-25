//! Contract tests: the product's own commands against the real QEMU runtime
//! the product is pinned to, with no guest running. Every machine starts
//! paused (`-S`), so QEMU parses and accepts each argument the product
//! builds, and the machine list the fake serves is checked against the real
//! one. A change in QEMU that breaks the product shows here, not in a guest.
//!
//! They need a runtime directory: `ORIGAMI_RUNTIME_DIR` names the one
//! holding `qemu-system-mips64`, `qemu-img` and `qemu-sgi-machine-init`.
//! A plain `cargo test` lists these as ignored.
//!
//!     ORIGAMI_RUNTIME_DIR=DIR cargo test --test runtime -- --include-ignored

#[path = "../support/mod.rs"]
mod support;

use origami_engine::Engine;
use qapi::qmp;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// The runtime directory the tests were pointed at.
fn runtime() -> PathBuf {
    let dir = std::env::var_os("ORIGAMI_RUNTIME_DIR").unwrap_or_else(|| {
        panic!("ORIGAMI_RUNTIME_DIR names no QEMU runtime; set it to run these tests")
    });
    let dir = PathBuf::from(dir);
    assert!(
        dir.join(if cfg!(windows) {
            "qemu-system-mips64.exe"
        } else {
            "qemu-system-mips64"
        })
        .is_file(),
        "{} holds no qemu-system-mips64",
        dir.display()
    );
    dir
}

/// The real machine list.
fn machines() -> origami_machine::Description {
    runtime();
    let runtime = origami_qemu::Runtime::locate().expect("the origami test executable");
    origami_qemu::machines(&runtime).unwrap()
}

fn origami(root: &Path, args: &[&OsStr]) -> Output {
    Command::new(support::ORIGAMI)
        .args(args)
        .env("ORIGAMI_RUNTIME_DIR", runtime())
        .env("ORIGAMI_CACHE_DIR", root.join("cache"))
        .env_remove("ORIGAMI_FAKE")
        .output()
        .unwrap()
}

/// `origami command machine`, or why it failed.
fn run(root: &Path, command: &str, machine: &Path, extra: &[&str]) -> Result<Output, String> {
    let mut args: Vec<&OsStr> = command.split_whitespace().map(OsStr::new).collect();
    if command != "create" {
        args.push(OsStr::new("-m"));
    }
    args.push(machine.as_os_str());
    args.extend(extra.iter().map(OsStr::new));
    let output = origami(root, &args);
    if output.status.success() {
        Ok(output)
    } else {
        Err(format!(
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Start `machine` paused, ask QEMU over QMP what it is doing, and stop it.
/// QEMU must accept every argument the product builds for the machine,
/// open its storage and answer on QMP. A machine that has not been told to
/// run reports `prelaunch`; `paused` is what it reports after `stop`.
fn start_and_stop(root: &Path, machine: &Path) -> Result<(), String> {
    // Windows charges a started machine its whole RAM against the commit limit, so there
    // one machine runs at a time, from its start until it is stopped and reaped.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = cfg!(windows).then(|| ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner()));
    let start = ["-d", "--display", "none", "--engine-arg=-S"];
    run(root, "run", machine, &start).map_err(|error| {
        let log = fs::read_to_string(machine.join("logs/runner.log")).unwrap_or_default();
        format!("{error}\n{log}")
    })?;
    let _guard = support::Running::new(root, machine);
    let record = origami_machine::control::read(machine).map_err(|error| error.to_string())?;
    let mut qmp =
        origami_qemu::control::verified_qmp(&record).map_err(|error| error.to_string())?;
    let status = qmp
        .execute(&qmp::query_status {})
        .map_err(|error| error.to_string())?;
    // QEMU serves one QMP client at a time, and `stop` is another.
    drop(qmp);
    if status.status != qmp::RunState::prelaunch {
        return Err(format!("QEMU did not wait for `cont`: {:?}", status.status));
    }
    run(root, "stop", machine, &[])?;
    let stopped = |machine: &Path| {
        run(root, "info", machine, &[]).map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|l| l.starts_with("status: stopped"))
        })
    };
    for _ in 0..200 {
        if stopped(machine)? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("QEMU did not stop".into())
}

/// A synthetic image of a size the init tool accepts for `kind`: a MIPS
/// branch-to-self and its delay slot, zero-padded. It is not SGI firmware.
fn synthetic_image(path: &Path, kind: &str) -> Vec<u8> {
    let size = match kind {
        // An IP35 image must decode to exactly the PROM size QEMU loads.
        "ip35-prom" => 1_476_264,
        _ => 64 * 1024,
    };
    let mut image = vec![0x10, 0x00, 0xff, 0xff, 0, 0, 0, 0];
    image.resize(size, 0);
    fs::write(path, &image).unwrap();
    image
}

/// A machine from `preset` with synthetic PROMs; its directory.
fn create(
    root: &Path,
    name: &str,
    preset: &str,
    build: &origami_machine::Build,
    extra: &[&str],
) -> Result<PathBuf, String> {
    let machine = root.join(name);
    let mut args: Vec<OsString> = vec!["--preset".into(), preset.into()];
    for input in &build.firmware {
        let image = root.join(format!("{name}-{}.bin", input.name));
        synthetic_image(&image, &input.kind);
        let option = if input.name == "boot-prom" {
            "--prom"
        } else {
            "--io-prom"
        };
        args.extend([option.into(), image.into()]);
    }
    args.extend(extra.iter().map(OsString::from));
    let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
    run(root, "create", &machine, &args)?;
    Ok(machine)
}

/// Whether the runtime's QEMU was built with the configuration's machine type. The
/// release leaves out the O2's, which only a test build has.
fn builds_machine_type(build: &origami_machine::Build) -> bool {
    static TYPES: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let listed = TYPES.get_or_init(|| {
        let qemu = runtime().join(if cfg!(windows) {
            "qemu-system-mips64.exe"
        } else {
            "qemu-system-mips64"
        });
        let out = Command::new(qemu).args(["-machine", "help"]).output();
        String::from_utf8_lossy(&out.unwrap().stdout).into_owned()
    });
    listed
        .lines()
        .any(|line| line.split_whitespace().next() == Some(&build.product))
}

/// The machines whose I-brick has no PS/2 ports.
const USB_ONLY: &[&str] = &[
    "onyx3000",
    "onyx3400",
    "origin3200",
    "origin3400",
    "origin3800",
    "origin3900",
];

/// MiB of memory the host can give a new process, where it says (Linux).
fn available_mib() -> Option<u64> {
    let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
    let line = meminfo.lines().find(|l| l.starts_with("MemAvailable:"))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

/// Create `name` from its preset, check its storage and arguments, and start
/// it paused; what went wrong, if anything.
fn check_preset(root: &Path, name: &str, build: &origami_machine::Build) -> Vec<String> {
    let mut failures = Vec::new();
    // QEMU maps all guest RAM up front, so the smallest memory the configuration
    // accepts is enough to start it; a preset still too big is not started.
    let min_memory = *build.memory.accepted.iter().min().unwrap();
    let memory = min_memory.to_string();
    let extra = ["--memory-per-node", memory.as_str()];
    let machine = match create(root, &format!("{name}, with comma"), name, build, &extra) {
        Ok(machine) => machine,
        Err(error) => {
            failures.push(format!("{name}: {error}"));
            return failures;
        }
    };
    for item in &build.stores {
        let path = origami_machine::stores::state_path(&machine, item);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.len() == item.size => (),
            other => failures.push(format!("{name}: {}: {other:?}", path.display())),
        }
    }
    // The machine has the system disk its machine list offers, so QEMU
    // is also handed that drive.
    match run(root, "drive create", &machine, &["16"]) {
        Ok(_) => {
            let image = machine.join("drives/system.qcow2");
            let head = fs::read(&image).unwrap_or_default();
            if head.get(..4) != Some(b"QFI\xfb") {
                failures.push(format!("{name}: qemu-img made no qcow2 image"));
            }
        }
        Err(error) if error.contains("no system disk target") => {}
        Err(error) => failures.push(format!("{name}: {error}")),
    }
    let result = run(root, "config validate", &machine, &[])
        .and_then(|_| run(root, "info", &machine, &["--command"]))
        .and_then(|shown| {
            // Only an Origin 3000, whose I-brick has no PS/2, gets USB
            // input; Fuel and Tezro keep theirs.
            let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
            let usb =
                shown.contains(" -device usb-kbd,bus=usb-bus.0 -device usb-mouse,bus=usb-bus.0");
            if usb == USB_ONLY.contains(&&*build.product) && !shown.contains("usb-tablet") {
                Ok(())
            } else {
                Err(format!("show-command USB input is {usb}: {shown}"))
            }
        })
        .and_then(|_| {
            // QEMU maps all guest RAM up front, every node's: a preset whose
            // smallest total exceeds what the host has cannot start.
            let total = u64::from(min_memory) * u64::from(build.nodes);
            let too_big = available_mib().filter(|have| total > *have);
            if let Some(have) = too_big {
                eprintln!("{name}: not started, needs {total} MiB and the host has {have}");
                Ok(())
            } else if builds_machine_type(build) {
                start_and_stop(root, &machine)
            } else {
                Ok(())
            }
        });
    if let Err(error) = result {
        failures.push(format!("{name}: {error}"));
    }
    failures
}

#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn every_preset_creates_reopens_and_starts_paused() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machines = machines();
    let mut failures = Vec::new();
    // Each starter must name a configuration of this QEMU, and the registry
    // must have every image kind a preset's configuration reads.
    let iris = origami_iris::IrisEngine::new(PathBuf::from(support::ORIGAMI))
        .describe()
        .unwrap();
    for profile in &origami_machine::vocabulary::get().starters {
        // The Indy, Indigo2 and iris's Octane2 are iris's, not QEMU's.
        if origami_machine::preset(&iris, &profile.id).is_ok() {
            continue;
        }
        if let Err(error) = origami_machine::preset(&machines, &profile.id) {
            failures.push(format!("{}: {error}", profile.id));
        }
    }
    let manifest = origami_machine::assets::manifest().unwrap();
    // Only presets create machines, so a configuration with no preset, such as
    // the O2 whose PROM has no download, needs none.
    for (_, build) in origami_machine::presets(&machines) {
        for input in &build.firmware {
            if manifest.get(&input.kind).is_err() {
                failures.push(format!("{}: no {} download", build.product, input.kind));
            }
        }
    }
    // A few at a time: most of a start is QEMU allocating and the product
    // waiting for it, and each command asks a fresh QEMU for its machine list.
    let workers = 4;
    let presets = origami_machine::presets(&machines);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some((name, build)) = presets.get(index) else {
                    break;
                };
                let failed = check_preset(root, name, build);
                found.lock().unwrap().extend(failed);
            });
        }
    });
    failures.extend(found.into_inner().unwrap());
    // The init tool refuses an image the machine does not read.
    let image = root.join("ip27.bin");
    synthetic_image(&image, "ip27-prom");
    let image = image.to_str().unwrap();
    let machine = root.join("origin200 with an IO PROM");
    match run(
        root,
        "create",
        &machine,
        &[
            "--preset",
            "origin200-1",
            "--prom",
            image,
            "--io-prom",
            image,
        ],
    ) {
        Err(error) if error.contains("takes no --io-prom") && !machine.exists() => (),
        other => failures.push(format!("origin200-1 with --io-prom: {other:?}")),
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every way the product connects a machine to a network, on the preset
/// every other test starts. The host-dependent modes need a device or a
/// daemon and are left to the functional and integration tests.
#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn each_network_mode_starts_paused() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machines = machines();
    let build = &origami_machine::preset(&machines, "origin200-1").unwrap();
    let code = root.join("code");
    fs::create_dir(&code).unwrap();
    let peer = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("tcp:{}", peer.local_addr().unwrap());
    let forward_port = origami_machine::control::free_port().unwrap().to_string();
    let cases: [(&str, Vec<&str>); 5] = [
        ("user", vec![]),
        ("none", vec!["--mode", "none"]),
        (
            "private",
            vec!["--mode", "private", "--endpoint", endpoint.as_str()],
        ),
        // Without an endpoint, `run` hosts the private network itself.
        ("hosted", vec!["--mode", "private"]),
        ("shared", vec![]),
    ];
    let mut failures = Vec::new();
    for (name, network) in cases {
        let machine = create(root, name, "origin200-1", build, &[]).unwrap();
        let mut set = vec!["--mode", "user"];
        if !network.is_empty() {
            set = network;
        }
        let result = run(root, "net set", &machine, &set)
            .and_then(|_| {
                if name == "user" {
                    run(
                        root,
                        "net forward add",
                        &machine,
                        &["web", &format!("{forward_port}:80/tcp")],
                    )
                    .map(drop)
                } else if name == "shared" {
                    run(
                        root,
                        "share add",
                        &machine,
                        &["src", code.to_str().unwrap()],
                    )
                    .map(drop)
                } else {
                    Ok(())
                }
            })
            .and_then(|_| start_and_stop(root, &machine));
        if let Err(error) = result {
            failures.push(format!("{name}: {error}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The harness has to be able to see QEMU refuse: an argument it does not
/// know must fail the start, with QEMU's own message.
#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn qemu_refusing_an_argument_fails_the_start() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machines = machines();
    let build = &origami_machine::preset(&machines, "origin200-1").unwrap();
    let machine = create(root, "machine", "origin200-1", build, &[]).unwrap();
    let error = run(
        root,
        "run",
        &machine,
        &[
            "-d",
            "--display",
            "none",
            "--engine-arg=-S",
            "--engine-arg=-no-such-option",
        ],
    )
    .unwrap_err();
    assert!(error.contains("machine failed to start"), "{error}");
    assert!(error.contains("no-such-option"), "{error}");
}

/// The machine list the fake runtime serves is cut from a real QEMU's
/// reply and says so in `tests/fixtures/generate-machines.py`. When QEMU's
/// list changes under a field the tests copy, the fake would go on serving
/// the old one and the component tests would pass against a description that
/// no longer exists.
#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn the_fakes_machine_list_is_cut_from_the_real_one() {
    let real = real_machine_list();
    let described = real.get("machines").is_some();
    let name = if described {
        "describe-mips64.json"
    } else {
        "sgi-machines.json"
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let fixture: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path.join(name)).unwrap()).unwrap();
    assert_eq!(
        fixture["version"], real["version"],
        "the machine list version moved"
    );
    assert_eq!(fixture["schema"], real["schema"], "the schema moved");
    let keys: &[&str] = match described {
        true => &["machines", "modules", "properties"],
        false => &["offerings", "topologies", "setting-definitions"],
    };
    let mut stale = Vec::new();
    for &key in keys {
        for record in fixture[key].as_array().unwrap() {
            if !real[key]
                .as_array()
                .unwrap()
                .iter()
                .any(|candidate| is_cut_from(record, candidate))
            {
                stale.push(format!("{key}: {record}"));
            }
        }
    }
    assert!(
        stale.is_empty(),
        "regenerate tests/fixtures/{name} with generate-machines.py; the real list has no record for:\n{}",
        stale.iter().map(|record| record.chars().take(300).collect::<String>()).collect::<Vec<_>>().join("\n")
    );
}

/// Whether every field of `cut` is in `whole`, with the same value.
fn is_cut_from(cut: &serde_json::Value, whole: &serde_json::Value) -> bool {
    match (cut, whole) {
        (serde_json::Value::Object(cut), serde_json::Value::Object(whole)) => {
            cut.iter().all(|(key, value)| {
                whole
                    .get(key)
                    .is_some_and(|other| is_cut_from(value, other))
            })
        }
        (serde_json::Value::Array(cut), serde_json::Value::Array(whole)) => {
            cut.len() == whole.len() && cut.iter().zip(whole).all(|(a, b)| is_cut_from(a, b))
        }
        _ => cut == whole,
    }
}

/// QEMU's `query-sgi-machines` reply, unparsed.
fn real_machine_list() -> serde_json::Value {
    let qemu = runtime().join(if cfg!(windows) {
        "qemu-system-mips64.exe"
    } else {
        "qemu-system-mips64"
    });
    let mut child = Command::new(qemu)
        .args([
            "-M",
            "none",
            "-qmp",
            "stdio",
            "-nodefaults",
            "-display",
            "none",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    lines.next().unwrap().unwrap(); // greeting
    let mut ask = |command: &str| -> serde_json::Value {
        writeln!(stdin, r#"{{"execute": "{command}"}}"#).unwrap();
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap()
    };
    ask("qmp_capabilities");
    let reply = ask("query-sgi-machines");
    let _ = child.kill();
    let _ = child.wait();
    reply["return"].clone()
}

/// The runtime's own tools answer, so a layout or packaging change that
/// loses one shows here.
#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn the_runtime_carries_its_tools() {
    let root = tempfile::tempdir().unwrap();
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    for tool in ["qemu-system-mips64", "qemu-img", "qemu-sgi-machine-init"] {
        assert!(
            runtime().join(format!("{tool}{suffix}")).is_file(),
            "{tool}"
        );
    }
    let img = Command::new(runtime().join(format!("qemu-img{suffix}")))
        .arg("--version")
        .output()
        .unwrap();
    assert!(img.status.success());
    let version = String::from_utf8_lossy(&origami(root.path(), &[OsStr::new("version")]).stdout)
        .into_owned();
    assert!(!version.contains("QEMU not found"), "{version}");
}

/// Machines Origami 0.5.1 made name the Tezro and Onyx 350 topologies it
/// listed then. They take the description's node-board names, keep their state, and
/// start on this QEMU.
#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn machines_with_the_051_topology_names_upgrade_and_start() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machines = machines();
    for (preset, old) in [
        ("tezro", "tezro-tower-multi"),
        ("onyx350", "onyx350-compat"),
    ] {
        let build = &origami_machine::preset(&machines, preset).unwrap();
        let machine = root.join(preset);
        let mut args: Vec<OsString> = vec!["--preset".into(), preset.into()];
        for input in &build.firmware {
            let image = root.join(format!("{preset}-{}.bin", input.name));
            synthetic_image(&image, &input.kind);
            args.extend(["--prom".into(), image.into()]);
        }
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
        run(root, "create", &machine, &args).unwrap();
        // 0.5.1 wrote the old topology name, in one file.
        let file = origami_machine::read_machine(&machine).unwrap();
        let m = &file.machine;
        let mut text = format!(
            "format = 5\n[machine]\ntopology = \"{old}\"\npopulation = {:?}\nmodel = \"{}\"\n\
             nodes = {}\ncpus_per_node = {}\nmemory_per_node = \"{}\"\n\
             [identity]\nmac = \"{}\"\n[engine]\nid = \"qemu\"\n",
            build.cpus_per_node,
            m.product,
            build.nodes,
            m.cpus_per_node(),
            m.memory_per_node,
            file.identity.as_ref().unwrap().mac
        );
        for pipe in &file.pipe {
            text += &format!(
                "[[pipe]]\nslot = \"{}\"\nfamily = \"{}\"\nproduct = \"{}\"\n",
                pipe.slot, pipe.family, pipe.product
            );
        }
        fs::write(machine.join("machine.toml"), text).unwrap();
        fs::remove_file(machine.join("host.toml")).unwrap();
        let before = fs::read(machine.join(format!("state/{}.raw", build.stores[0].name))).unwrap();

        run(root, "config validate", &machine, &[]).unwrap();
        run(root, "config upgrade", &machine, &[]).unwrap();
        run(root, "config validate", &machine, &[]).unwrap();
        let after = fs::read(machine.join(format!("state/{}.raw", build.stores[0].name))).unwrap();
        assert!(
            before == after,
            "{preset}: the upgrade changed the machine's state"
        );
        start_and_stop(root, &machine).unwrap();
    }
}

#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn format1_origin2000_without_a_topology_upgrades_and_starts() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = root.join("origin2000");
    for sub in ["firmware", "drives", "logs", "state/node-proms"] {
        fs::create_dir_all(machine.join(sub)).unwrap();
    }
    fs::write(
        machine.join("machine.toml"),
        "format = 1\n\n[machine]\nmodel = \"origin2000\"\nnodes = 4\ncpus_per_node = 2\n\
         memory_per_node = \"64MiB\"\ngraphics = \"none\"\n\n[firmware]\n\
         image = \"firmware/prom.bin\"\n\n[network]\nmode = \"user\"\n",
    )
    .unwrap();
    let prom = synthetic_image(&machine.join("firmware/prom.bin"), "ip27-prom");
    // Origami 0.1.1 built each node's flash from the PROM, erased past it.
    for node in 1..=4 {
        let mut flash = vec![0xff; 1048576];
        flash[..prom.len()].copy_from_slice(&prom);
        flash[prom.len()] = node;
        fs::write(
            machine.join(format!("state/node-proms/node{node}.bin")),
            flash,
        )
        .unwrap();
    }
    fs::write(machine.join("state/nvram0.raw"), vec![0x5a; 32768]).unwrap();
    fs::write(machine.join("state/nvram0.raw.clock"), [0; 16]).unwrap();
    let io_prom = root.join("io6prom.bin");
    synthetic_image(&io_prom, "io6-prom");

    run(
        root,
        "config upgrade",
        &machine,
        &["--io-prom", io_prom.to_str().unwrap()],
    )
    .unwrap();
    for node in 0..4u8 {
        let flash = fs::read(machine.join(format!("state/node{node}-flash.raw"))).unwrap();
        assert_eq!(flash[prom.len()], node + 1, "node {node} flash");
    }
    assert_eq!(
        fs::read(machine.join("state/nvram0.raw")).unwrap(),
        [0x5a; 32768]
    );
    run(root, "config validate", &machine, &[]).unwrap();
    start_and_stop(root, &machine).unwrap();
}

/// QEMU numbers the parts of a machine through all its modules. The files of a
/// module must not go by a number that another module changes.
#[test]
#[ignore = "needs the QEMU runtime: set ORIGAMI_RUNTIME_DIR"]
fn a_module_keeps_its_files_when_others_come_and_go() {
    use origami_machine::describe::Request;
    use origami_machine::modules::Module;
    let machines = machines();
    let mut failures = vec![];
    for machine in &machines.machines {
        let find = |modules: &[Module]| {
            let request = Request {
                product: machine.name.clone(),
                modules: modules.to_vec(),
                ..Request::default()
            };
            machines.find(&request).ok()
        };
        let mut compared = 0;
        for kind in &machine.modules {
            let known = machines.module(kind).unwrap();
            let standard = find(&[]).unwrap().modules;
            let (like, others): (Vec<_>, Vec<_>) = standard
                .into_iter()
                .partition(|module| module.kind == *kind);
            let full = known.processors.first().map(|p| p.cpus_per_node[0]);
            let nodes = match like.first() {
                Some(module) => module.nodes.clone(),
                None => vec![full.unwrap_or(0); known.nodes as usize],
            };
            let four: Vec<Module> = (1..=4)
                .map(|n| Module {
                    at: match &known.letter {
                        Some(letter) => format!("001{letter}{:02}", 30 + n),
                        None => format!("{}", n + others.len()),
                    },
                    kind: kind.clone(),
                    nodes: nodes.clone(),
                    partition: None,
                })
                .collect();
            let alone = [&others[..], &four[..1]].concat();
            let stored =
                |store: &origami_machine::describe::Store| store.at.as_ref() == Some(&four[0].at);
            // One that stores nothing takes no number either.
            if !find(&alone).is_some_and(|build| build.stores.iter().any(stored)) {
                continue;
            }
            let builds: Vec<_> = (0..16)
                .map(|set| {
                    let mut modules = others.clone();
                    let chosen = four.iter().enumerate().filter(|(n, _)| set & (1 << n) != 0);
                    modules.extend(chosen.map(|(_, module)| module.clone()));
                    find(&modules).filter(|_| !modules.is_empty())
                })
                .collect();
            for (set, bit) in (0..16).flat_map(|set| (0..4).map(move |bit| (set, 1 << bit))) {
                let (Some(with), Some(without)) = (&builds[set | bit], &builds[set & !bit]) else {
                    continue;
                };
                if set & bit == 0 {
                    continue;
                }
                for module in &without.modules {
                    let files = |build: &origami_machine::Build| {
                        let here = build.stores.iter();
                        let here = here.filter(|store| store.at.as_ref() == Some(&module.at));
                        let mut files: Vec<_> = here.map(|store| store.file()).collect();
                        files.sort();
                        files
                    };
                    let (then, now) = (files(with), files(without));
                    compared += then.len();
                    if then != now {
                        let places: Vec<_> = with.modules.iter().map(|m| &*m.at).collect();
                        failures.push(format!(
                            "{} {places:?}: {} has {then:?}, with one module fewer {now:?}",
                            machine.name, module.at
                        ));
                    }
                }
            }
        }
        println!("{}: {compared} files compared", machine.name);
        if !machine.modules.is_empty() && machine.max_modules != Some(1) && compared == 0 {
            failures.push(format!("{}: nothing to compare", machine.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
