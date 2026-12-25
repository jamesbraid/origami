//! A stand-in for the QEMU runtime and Instigator, for tests that need the
//! product to launch, talk to and stop a machine without emulating one.
//!
//! One binary plays four programs, chosen by the name it is run under
//! (`qemu-system-mips64`, `qemu-img`, `qemu-sgi-machine-init` or
//! `instigator`, with or without `.exe`). Test support links it into a
//! temporary runtime directory under each name. It is built for tests only
//! and the release archive never carries it.
//!
//! It speaks the four interfaces the product uses:
//!
//! - arguments: `qemu-system-mips64` records its argv in `logs/fake-qemu.log`
//!   in its working directory, which is the machine directory;
//! - QMP: `-qmp stdio` answers the machine list; a second `-qmp tcp:` or
//!   `-qmp unix:` is an events monitor that hears RESET when the first one
//!   gets `system_reset`; the first answers
//!   `query-name`, `query-status`, `cont`, `stop`, `system_reset`,
//!   `system_powerdown`, `inject-nmi`, `blockdev-change-medium`, `eject`,
//!   `screendump` (writes a small PPM to `filename`) and `quit`. The arguments
//!   of the last three are logged as `qmp-args COMMAND JSON`;
//! - the console: a `-chardev socket` with `server=on` plays a guest script
//!   (see below) to each client, one client at a time as QEMU's chardev
//!   does, the next waiting in the listen backlog; QMP is single-client
//!   the same way;
//! - audio: `-audiodev help` lists the backends (`audio-drivers=a+b` below);
//! - stream netdevs: a `-netdev stream` client connects to its address and a
//!   server binds it, and the log says when either happened.
//!
//! Misbehaviour is asked for with `ORIGAMI_FAKE`, a comma-separated list:
//!
//! - `exit-early`: QEMU exits with status 1 before opening anything;
//! - `no-qmp`: QEMU stays alive and never opens QMP;
//! - `hang`: QEMU opens QMP, accepts clients and never answers;
//! - `ignore-term`: QEMU ignores SIGTERM, as a hung one does;
//! - `starting=PATH`: QEMU stays busy and opens QMP only once PATH exists, or
//!   exits with status 1 if PATH holds `exit`;
//! - `crash-when=PATH`: QEMU says so on standard error and exits with status 70
//!   once the test creates PATH;
//! - `fold=MS`: after `quit`, QEMU lingers MS milliseconds before it exits,
//!   as it does while it folds a CHD disk's changes into the image;
//! - `audio-drivers=a+b`: the backends `-audiodev help` lists;
//! - `guest=NAME` or `guest-file=PATH`: the guest script, one of the
//!   built-in ones (`login`, `install-6.5.30-minimal`) or a file;
//! - `lifetime=S`: exit after S seconds regardless (default 120), so a
//!   test that fails cannot leave a machine behind;
//! - `asked=PATH`: a QEMU asked what it can build never answers. It writes its
//!   arguments to PATH and adds a dot for as long as it runs;
//! - `drop-setting=NAME`: the machine list has no setting NAME, as a QEMU
//!   that retired it;
//! - `check-fails`: `instigator check` rejects its input;
//! - `serve-fails`: `instigator serve` writes to its output and its capture
//!   directory, then exits with status 7 (with `--json`: a `stopped` error
//!   line and status 1);
//! - `refuse=TEXT`: with `schema-5`, QEMU refuses any whole machine, saying TEXT;
//! - `schema-5`: QEMU and the init tool speak schema 5, not version 3;
//! - `json`: `instigator --version` says v0.6.0 and `serve --json` writes the
//!   events of one machine's start, then exits 0 when it leaves;
//! - `hold-loading`: with `json`, the installer load stops at 42% until the
//!   machine leaves.
//!
//! A guest script is one directive per line. `#` starts a comment line.
//! Text takes `\r`, `\n`, `\t`, `\\` and `\xHH`.
//!
//! - `out TEXT`: the guest writes TEXT;
//! - `outln TEXT`: the same, then a carriage return and line feed;
//! - `in TEXT`: the guest waits until the host has sent TEXT, and
//!   consumes the input through it;
//! - `wait MS`: pause;
//! - `until PATH`: the guest writes dots until the test creates PATH;
//! - `shell OS`: the guest is a shell of that `uname -s` which answers what
//!   `origami guest exec` sends it, until it is sent `halt -p`;
//! - `close`: the guest closes the console;
//! - `poweroff`: the guest powers the machine off, which ends this program;
//! - `crash`: QEMU dies with status 70.
//!
//! When the script ends the console stays open and discards input, as a
//! running guest's does.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

/// What QEMU's `query-sgi-machines` returns, in version 3 and in schema 4.
const MACHINE_LIST: &str = include_str!("../fixtures/sgi-machines.json");
const DESCRIPTION: &str = include_str!("../fixtures/describe-mips64.json");

fn described(schema_5: bool) -> Result<Value, String> {
    let text = if schema_5 { DESCRIPTION } else { MACHINE_LIST };
    serde_json::from_str(text).map_err(|error| error.to_string())
}

const GUEST_LOGIN: &str = include_str!("../fixtures/guests/login.txt");
const GUEST_INSTALL: &str = include_str!("../fixtures/guests/install-6.5.30-minimal.txt");

const VERSION: &str = "0.0.0 (origami fake)";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let Some(program) = args.first() else {
        return ExitCode::FAILURE;
    };
    let name = Path::new(program)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let args: Vec<String> = args
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let result = match name.as_str() {
        "qemu-system-mips64" => qemu(&args),
        "qemu-img" => qemu_img(&args),
        "qemu-sgi-machine-init" => machine_init(&args),
        "instigator" => instigator(&args),
        other => Err(format!("origami-fake runs as one of qemu-system-mips64, qemu-img, qemu-sgi-machine-init or instigator, not {other}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{name}: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The `ORIGAMI_FAKE` switches.
#[derive(Default)]
struct Switches(BTreeMap<String, String>);

impl Switches {
    fn from_environment() -> Self {
        let text = std::env::var("ORIGAMI_FAKE").unwrap_or_default();
        Self(
            text.split(',')
                .filter(|item| !item.is_empty())
                .map(|item| match item.split_once('=') {
                    Some((key, value)) => (key.to_owned(), value.to_owned()),
                    None => (item.to_owned(), String::new()),
                })
                .collect(),
        )
    }

    fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    fn number(&self, key: &str) -> Option<u64> {
        self.0.get(key)?.parse().ok()
    }
}

// ---------------------------------------------------------------- QEMU

/// The parts of QEMU's command line the product depends on.
#[derive(Default)]
struct QemuArgs {
    qmp: Option<String>,
    /// Further `-qmp` endpoints: monitors that only hear events.
    events: Vec<String>,
    name: Option<String>,
    paused: bool,
    console: Option<Endpoint>,
    netdevs: Vec<(String, Endpoint)>,
    version: bool,
}

/// A socket address in a `-qmp`, `-chardev` or `-netdev` option.
#[derive(Clone, Debug)]
enum Endpoint {
    Tcp { address: String, server: bool },
    Unix { path: PathBuf, server: bool },
}

/// `key=value,key=value` with an optional leading bare word. QEMU writes a
/// comma inside a value as two.
fn options(text: &str) -> BTreeMap<String, String> {
    let mut items = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ',' {
            if chars.peek() == Some(&',') {
                chars.next();
                items.last_mut().unwrap().push(',');
            } else {
                items.push(String::new());
            }
        } else {
            items.last_mut().unwrap().push(c);
        }
    }
    items
        .into_iter()
        .filter(|item| !item.is_empty())
        .map(|item| match item.split_once('=') {
            Some((key, value)) => (key.to_owned(), value.to_owned()),
            None => (item, String::new()),
        })
        .collect()
}

fn parse_qemu(args: &[String]) -> Result<QemuArgs, String> {
    let mut parsed = QemuArgs::default();
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        let value = args.get(index + 1);
        match (option, value) {
            ("-S", _) => parsed.paused = true,
            ("--version" | "-version", _) => parsed.version = true,
            ("-qmp", Some(value)) => {
                if parsed.qmp.is_none() {
                    parsed.qmp = Some(value.clone());
                } else {
                    parsed.events.push(value.clone());
                }
                index += 1;
            }
            ("-name", Some(value)) => {
                parsed.name = Some(value.split(',').next().unwrap_or_default().to_owned());
                index += 1;
            }
            ("-chardev", Some(value)) => {
                let items = options(value);
                if items.contains_key("socket")
                    && items.get("id").is_some_and(|id| id == "origami-console")
                {
                    parsed.console = Some(socket_endpoint(&items)?);
                }
                index += 1;
            }
            ("-netdev", Some(value)) => {
                let items = options(value);
                if items.contains_key("stream") {
                    let id = items.get("id").cloned().unwrap_or_default();
                    parsed.netdevs.push((id, stream_endpoint(&items)?));
                }
                index += 1;
            }
            _ => {}
        }
        index += 1;
    }
    Ok(parsed)
}

/// The endpoint of a `-qmp tcp:ADDRESS,...` or `-qmp unix:PATH,...` option.
fn qmp_endpoint(value: &str) -> Result<Endpoint, String> {
    if let Some(rest) = value.strip_prefix("tcp:") {
        let address = rest.split(',').next().unwrap_or_default();
        return Ok(Endpoint::Tcp {
            address: address.into(),
            server: true,
        });
    }
    let rest = value
        .strip_prefix("unix:")
        .ok_or("-qmp takes tcp: or unix:")?;
    socket_endpoint(&options(&format!("path={rest}")))
}

fn socket_endpoint(items: &BTreeMap<String, String>) -> Result<Endpoint, String> {
    let server = items.get("server").is_some_and(|value| value != "off");
    if let Some(path) = items.get("path") {
        return Ok(Endpoint::Unix {
            path: path.into(),
            server,
        });
    }
    let host = items.get("host").ok_or("a socket chardev needs a host")?;
    let port = items.get("port").ok_or("a socket chardev needs a port")?;
    Ok(Endpoint::Tcp {
        address: format!("{host}:{port}"),
        server,
    })
}

fn stream_endpoint(items: &BTreeMap<String, String>) -> Result<Endpoint, String> {
    let server = items.get("server").is_some_and(|value| value != "off");
    match items.get("addr.type").map(String::as_str) {
        Some("inet") => Ok(Endpoint::Tcp {
            address: format!(
                "{}:{}",
                items
                    .get("addr.host")
                    .ok_or("a stream netdev needs addr.host")?,
                items
                    .get("addr.port")
                    .ok_or("a stream netdev needs addr.port")?
            ),
            server,
        }),
        Some("unix") => Ok(Endpoint::Unix {
            path: items
                .get("addr.path")
                .ok_or("a stream netdev needs addr.path")?
                .into(),
            server,
        }),
        other => Err(format!("unsupported stream netdev address type {other:?}")),
    }
}

/// Lines describing what the fake did, in `logs/fake-qemu.log`.
#[derive(Clone)]
struct Log(Arc<Mutex<Option<fs::File>>>);

impl Log {
    fn open() -> Self {
        let _ = fs::create_dir_all("logs");
        Self(Arc::new(Mutex::new(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open("logs/fake-qemu.log")
                .ok(),
        )))
    }

    fn line(&self, text: impl AsRef<str>) {
        if let Some(file) = self.0.lock().unwrap().as_mut() {
            let _ = writeln!(file, "{}", text.as_ref());
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Run {
    Prelaunch,
    Running,
    Paused,
}

impl Run {
    fn status(self) -> &'static str {
        match self {
            Run::Prelaunch => "prelaunch",
            Run::Running => "running",
            Run::Paused => "paused",
        }
    }
}

fn qemu(args: &[String]) -> Result<(), String> {
    let parsed = parse_qemu(args)?;
    if parsed.version {
        println!("QEMU emulator version {VERSION}");
        return Ok(());
    }
    let switches = Switches::from_environment();
    if args.windows(2).any(|pair| pair == ["-audiodev", "help"]) {
        return audio_drivers(&switches);
    }
    match parsed.qmp.as_deref() {
        Some("stdio") => {
            if let Some(path) = switches.text("asked") {
                return keep_writing(Path::new(path), &args.join(" "));
            }
            return describe(&switches);
        }
        Some(value) if value.starts_with("tcp:") || value.starts_with("unix:") => {}
        _ => return foreground(&switches),
    }
    let log = Log::open();
    log.line(format!("argv {}", json!(args)));
    if switches.has("exit-early") {
        return Err("exiting early, as asked".into());
    }
    log.line(format!("pid {}", std::process::id()));
    let lifetime = Duration::from_secs(switches.number("lifetime").unwrap_or(120));
    thread::spawn(move || {
        thread::sleep(lifetime);
        std::process::exit(71);
    });
    #[cfg(unix)]
    if switches.has("ignore-term") {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    }
    if switches.has("no-qmp") {
        log.line("no-qmp");
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }
    if let Some(path) = switches.text("starting") {
        log.line("starting");
        while !Path::new(path).exists() {
            // A little CPU every round, so the process shows it is working.
            let spin = Instant::now();
            while spin.elapsed() < Duration::from_millis(5) {}
            thread::sleep(Duration::from_millis(45));
        }
        if fs::read_to_string(path).is_ok_and(|text| text.trim() == "exit") {
            return Err("exiting while starting, as asked".into());
        }
    }
    let qmp = parsed.qmp.as_deref().ok_or("-qmp needs an address")?;
    let listener = bind(&qmp_endpoint(qmp)?).map_err(|error| format!("{qmp}: {error}"))?;
    let state = Arc::new(Mutex::new(if parsed.paused {
        Run::Prelaunch
    } else {
        Run::Running
    }));
    if let Some(console) = parsed.console.clone() {
        let script = guest_script(&switches)?;
        let log = log.clone();
        let listener = bind(&console).map_err(|error| format!("console: {error}"))?;
        let state = state.clone();
        thread::spawn(move || {
            serve_sequentially(listener, move |stream| {
                // A guest started paused has not run, so has said nothing.
                while *state.lock().unwrap() == Run::Prelaunch {
                    thread::sleep(Duration::from_millis(20));
                }
                play(stream, &script, &log)
            })
        });
    }
    for (id, endpoint) in parsed.netdevs.clone() {
        let log = log.clone();
        thread::spawn(move || join_netdev(&id, &endpoint, &log));
    }
    let events = Events::default();
    for endpoint in &parsed.events {
        let listener =
            bind(&qmp_endpoint(endpoint)?).map_err(|error| format!("{endpoint}: {error}"))?;
        let events = events.clone();
        thread::spawn(move || serve_sequentially(listener, |stream| monitor(stream, &events)));
    }
    if let Some(path) = switches.text("crash-when").map(PathBuf::from) {
        thread::spawn(move || {
            while !path.exists() {
                thread::sleep(Duration::from_millis(20));
            }
            eprintln!("qemu-system-mips64: crashing, as asked");
            std::process::exit(70);
        });
    }
    log.line("ready");
    let name = parsed.name.unwrap_or_default();
    let hang = switches.has("hang");
    let fold = Duration::from_millis(switches.number("fold").unwrap_or(0));
    // One client at a time, as QEMU's QMP serves: the next connection
    // completes in the backlog and hears nothing until this one leaves.
    serve_sequentially(listener, |stream| {
        if hang {
            // Accept and say nothing, as QEMU does when it is wedged.
            let mut sink = [0u8; 256];
            let mut stream = stream;
            while stream.read(&mut sink).is_ok_and(|count| count > 0) {}
        } else {
            qmp_session(stream, &state, &name, fold, &log, &events);
        }
    });
    Ok(())
}

/// `-audiodev help`: the backends this QEMU was built with, one per line
/// after QEMU's heading. `audio-drivers=a+b` in `ORIGAMI_FAKE` changes the
/// list.
fn audio_drivers(switches: &Switches) -> Result<(), String> {
    let list = switches.0.get("audio-drivers").map_or(
        "none+alsa+oss+pa+pipewire+coreaudio+wasapi+dsound",
        String::as_str,
    );
    println!("Available audio drivers:");
    for driver in list.split('+').filter(|driver| !driver.is_empty()) {
        println!("{driver}");
    }
    Ok(())
}

fn keep_writing(path: &Path, first: &str) -> Result<(), String> {
    let mut file = fs::File::create(path).map_err(|error| error.to_string())?;
    let _ = writeln!(file, "{first}");
    for _ in 0..1200 {
        let _ = file.write_all(b".");
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// `-qmp stdio` with no machine: what it can build, and nothing else.
fn describe(switches: &Switches) -> Result<(), String> {
    let mut machines = described(switches.has("schema-5"))?;
    if let Some(name) = switches.text("drop-setting") {
        let named = |setting: &Value| setting["name"] == name || *setting == name;
        for (list, key) in [("offerings", "settings"), ("configurations", "properties")] {
            for entry in machines[list].as_array_mut().into_iter().flatten() {
                if let Some(settings) = entry[key].as_array_mut() {
                    settings.retain(|setting| !named(setting));
                }
            }
        }
    }
    let configurations = machines["configurations"].take();
    let mut out = io::stdout();
    let reply = |out: &mut io::Stdout, value: Value| {
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    };
    reply(&mut out, greeting());
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let command = command_name(&line);
        match command.as_str() {
            "query-sgi-machines" => reply(&mut out, json!({"return": machines})),
            "check-sgi-machine" => {
                let asked = command_arguments(&line);
                let found = configuration(&configurations, &asked);
                let whole = !asked["memory-per-node-mib"].is_null();
                let answer = match switches.text("refuse").filter(|_| whole) {
                    Some(text) => json!({"problems": [problem(text)]}),
                    None if found.is_none() => json!({"problems": [problem("not in the fixture")]}),
                    None => json!({"problems": [], "configuration": found}),
                };
                reply(&mut out, json!({"return": answer}));
            }
            "quit" => {
                reply(&mut out, json!({"return": {}}));
                break;
            }
            _ => reply(&mut out, json!({"return": {}})),
        }
    }
    Ok(())
}

fn problem(text: &str) -> Value {
    json!({"code": "board", "part": "system", "message": text})
}

/// The one of `configurations` that `check-sgi-machine` was asked about.
fn configuration(configurations: &Value, asked: &Value) -> Option<Value> {
    let empty = Vec::new();
    let given = |key: &str| asked.get(key).filter(|value| !value.is_null());
    let matches = |config: &&Value| {
        let population = config["population"].as_array().unwrap_or(&empty);
        let cpus: u64 = population.iter().filter_map(Value::as_u64).sum();
        config["machine"] == asked["machine"]
            && given("processor").is_none_or(|id| config["processor"] == *id)
            && match given("modules") {
                Some(modules) => config["modules"] == *modules,
                None => config["listed"] != true,
            }
            && given("smp").is_none_or(|smp| *smp == json!(cpus))
            && given("nodes").is_none_or(|nodes| *nodes == json!(population.len()))
            && given("population").is_none_or(|given| given.as_array() == Some(population))
    };
    configurations.as_array()?.iter().find(matches).cloned()
}

/// A run without a QMP endpoint is a foreground run: the serial console is
/// this process's standard streams.
fn foreground(switches: &Switches) -> Result<(), String> {
    if switches.has("exit-early") {
        return Err("exiting early, as asked".into());
    }
    let script = guest_script(switches)?;
    let log = Log::open();
    log.line("foreground");
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    // Standard input is not a socket, so play the script against what it
    // held: enough for a run that only shows the guest's output.
    let mut sink = io::stdout();
    for step in parse_script(&script)? {
        match step {
            Step::Out(text) => {
                let _ = sink.write_all(&text);
                let _ = sink.flush();
            }
            Step::Close | Step::Poweroff | Step::Crash => break,
            Step::In(_) | Step::Wait(_) | Step::Until(_) | Step::Shell(_) => {}
        }
    }
    Ok(())
}

fn greeting() -> Value {
    json!({"QMP": {"version": {"qemu": {"major": 0, "minor": 0, "micro": 0}, "package": ""}, "capabilities": []}})
}

fn command_arguments(line: &str) -> Value {
    serde_json::from_str::<Value>(line)
        .map(|value| value["arguments"].clone())
        .unwrap_or(Value::Null)
}

fn command_name(line: &str) -> String {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|value| value["execute"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The connected events monitors, which hear QMP events.
type Events = Arc<Mutex<Vec<Sock>>>;

/// An events monitor: greet it, take its capabilities command and keep it for events.
fn monitor(stream: Sock, events: &Events) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let _ = writeln!(writer, "{}", greeting());
    let events = events.clone();
    thread::spawn(move || {
        let mut lines = BufReader::new(stream).lines();
        if lines.next().is_some() {
            let _ = writeln!(writer, "{}", json!({"return": {}}));
            if let Ok(kept) = writer.try_clone() {
                events.lock().unwrap().push(kept);
            }
        }
        for _ in lines {}
    });
}

fn broadcast(events: &Events, event: Value) {
    for stream in events.lock().unwrap().iter_mut() {
        let _ = writeln!(stream, "{event}");
    }
}

fn qmp_session(
    stream: Sock,
    state: &Mutex<Run>,
    name: &str,
    fold: Duration,
    log: &Log,
    events: &Events,
) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut send = |value: Value| {
        let _ = writeln!(writer, "{value}");
        let _ = writer.flush();
    };
    send(greeting());
    // Windows can lose a client's close to a read that is already waiting; the next read sees it.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(_) => return,
        }
        let line = std::mem::take(&mut line);
        let command = command_name(&line);
        log.line(format!("qmp {command}"));
        match command.as_str() {
            "query-name" => send(json!({"return": {"name": name}})),
            "query-status" => {
                let run = *state.lock().unwrap();
                send(json!({"return": {
                    "status": run.status(),
                    "running": run == Run::Running,
                    "singlestep": false,
                }}));
            }
            "system_reset" => {
                send(json!({"return": {}}));
                broadcast(
                    events,
                    json!({"event": "RESET", "data": {"guest": false, "reason": "host-qmp-system-reset"}}),
                );
            }
            "inject-nmi" => send(json!({"return": {}})),
            "blockdev-change-medium" | "eject" => {
                log.line(format!("qmp-args {command} {}", command_arguments(&line)));
                send(json!({"return": {}}));
            }
            "screendump" => {
                let arguments = command_arguments(&line);
                log.line(format!("qmp-args {command} {arguments}"));
                match arguments["filename"].as_str() {
                    Some(path) => match fs::write(path, b"P6\n1 1\n255\n\0\0\0") {
                        Ok(()) => send(json!({"return": {}})),
                        Err(error) => send(json!({"error": {
                            "class": "GenericError",
                            "desc": format!("{path}: {error}"),
                        }})),
                    },
                    None => send(json!({"error": {
                        "class": "GenericError",
                        "desc": "screendump needs a filename",
                    }})),
                }
            }
            "cont" => {
                *state.lock().unwrap() = Run::Running;
                send(json!({"return": {}}));
            }
            "stop" => {
                *state.lock().unwrap() = Run::Paused;
                send(json!({"return": {}}));
            }
            "quit" | "system_powerdown" => {
                send(json!({"return": {}}));
                // Like QEMU folding a CHD disk: the process outlives the
                // reply, and QMP stops answering.
                thread::sleep(fold);
                log.line("exit");
                std::process::exit(0);
            }
            "" => send(json!({"error": {"class": "GenericError", "desc": "not a QMP command"}})),
            "qmp_capabilities" => send(json!({"return": {}})),
            other => send(json!({"error": {
                "class": "CommandNotFound",
                "desc": format!("The command {other} has not been found"),
            }})),
        }
    }
}

enum Listener {
    Tcp(TcpListener),
    Unix(UnixListener),
}

enum Connection {
    Tcp(TcpStream),
    Unix(UnixStream),
}

/// A client of a QMP, console or events endpoint, over TCP or a Unix socket.
enum Sock {
    Tcp(TcpStream),
    Unix(UnixStream),
}

impl Sock {
    fn try_clone(&self) -> io::Result<Sock> {
        match self {
            Sock::Tcp(s) => s.try_clone().map(Sock::Tcp),
            Sock::Unix(s) => s.try_clone().map(Sock::Unix),
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Sock::Tcp(s) => s.set_read_timeout(timeout),
            Sock::Unix(s) => s.set_read_timeout(timeout),
        }
    }
}

impl Read for Sock {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Sock::Tcp(s) => s.read(buf),
            Sock::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Sock {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Sock::Tcp(s) => s.write(buf),
            Sock::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Sock::Tcp(s) => s.flush(),
            Sock::Unix(s) => s.flush(),
        }
    }
}

impl Listener {
    fn accept(&self) -> io::Result<Sock> {
        match self {
            Listener::Tcp(l) => l.accept().map(|(s, _)| Sock::Tcp(s)),
            Listener::Unix(l) => l.accept().map(|(s, _)| Sock::Unix(s)),
        }
    }
}

/// Serve the clients of `listener` with `serve`, one at a time.
fn serve_sequentially(listener: Listener, mut serve: impl FnMut(Sock)) {
    loop {
        if let Ok(stream) = listener.accept() {
            serve(stream);
        }
    }
}

fn bind(endpoint: &Endpoint) -> io::Result<Listener> {
    match endpoint {
        Endpoint::Tcp { address, .. } => Ok(Listener::Tcp(TcpListener::bind(address)?)),
        Endpoint::Unix { path, .. } => {
            let _ = fs::remove_file(path);
            Ok(Listener::Unix(UnixListener::bind(path)?))
        }
    }
}

fn connect(endpoint: &Endpoint) -> io::Result<Connection> {
    match endpoint {
        Endpoint::Tcp { address, .. } => Ok(Connection::Tcp(TcpStream::connect(address)?)),
        Endpoint::Unix { path, .. } => Ok(Connection::Unix(UnixStream::connect(path)?)),
    }
}

/// Serve the clients of `listener` with `serve`, one at a time as QEMU's
/// socket chardev does: a second client connects into the backlog and gets
/// nothing until the first leaves.
fn accept_loop(listener: Listener, serve: impl Fn(TcpStream) + Send + Sync + 'static) {
    match listener {
        Listener::Tcp(listener) => {
            for stream in listener.incoming().flatten() {
                serve(stream);
            }
        }
        Listener::Unix(listener) => {
            // Only the console chardev carries a script; hold the others open.
            for stream in listener.incoming().flatten() {
                thread::spawn(move || {
                    let mut stream = stream;
                    let mut sink = [0u8; 4096];
                    while stream.read(&mut sink).is_ok_and(|count| count > 0) {}
                });
            }
        }
    }
}

/// Attach to a stream netdev: connect to its address, retrying as QEMU does,
/// or bind it and wait for the peer. Frames are read and dropped.
fn join_netdev(id: &str, endpoint: &Endpoint, log: &Log) {
    let server = matches!(
        endpoint,
        Endpoint::Tcp { server: true, .. } | Endpoint::Unix { server: true, .. }
    );
    let connection = if server {
        let Ok(listener) = bind(endpoint) else {
            log.line(format!("netdev {id} cannot bind"));
            return;
        };
        match listener {
            Listener::Tcp(listener) => listener
                .accept()
                .ok()
                .map(|(stream, _)| Connection::Tcp(stream)),
            Listener::Unix(listener) => listener
                .accept()
                .ok()
                .map(|(stream, _)| Connection::Unix(stream)),
        }
    } else {
        loop {
            match connect(endpoint) {
                Ok(connection) => break Some(connection),
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
    };
    let Some(connection) = connection else { return };
    log.line(format!("netdev {id} connected"));
    let mut sink = [0u8; 4096];
    match connection {
        Connection::Tcp(mut stream) => while stream.read(&mut sink).is_ok_and(|count| count > 0) {},
        Connection::Unix(mut stream) => {
            while stream.read(&mut sink).is_ok_and(|count| count > 0) {}
        }
    }
    log.line(format!("netdev {id} closed"));
}

// ------------------------------------------------------- guest scripts

enum Step {
    Out(Vec<u8>),
    In(Vec<u8>),
    Wait(u64),
    Until(PathBuf),
    Close,
    Poweroff,
    Crash,
    Shell(String),
}

fn guest_script(switches: &Switches) -> Result<String, String> {
    if let Some(path) = switches.0.get("guest-file") {
        return fs::read_to_string(path).map_err(|error| format!("{path}: {error}"));
    }
    match switches
        .0
        .get("guest")
        .map(String::as_str)
        .unwrap_or("login")
    {
        "login" => Ok(GUEST_LOGIN.to_owned()),
        "install-6.5.30-minimal" => Ok(GUEST_INSTALL.to_owned()),
        other => Err(format!("no built-in guest named {other}")),
    }
}

fn unescape(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        match chars.next() {
            Some('r') => bytes.push(b'\r'),
            Some('n') => bytes.push(b'\n'),
            Some('t') => bytes.push(b'\t'),
            Some('\\') => bytes.push(b'\\'),
            Some('x') => {
                let digits: String = chars.by_ref().take(2).collect();
                bytes.push(
                    u8::from_str_radix(&digits, 16)
                        .map_err(|_| format!("bad escape \\x{digits}"))?,
                );
            }
            other => return Err(format!("bad escape \\{}", other.unwrap_or(' '))),
        }
    }
    Ok(bytes)
}

fn parse_script(script: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (number, line) in script.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (directive, text) = line.split_once(' ').unwrap_or((line, ""));
        let at = |error: String| format!("guest script line {}: {error}", number + 1);
        steps.push(match directive {
            "out" => Step::Out(unescape(text).map_err(at)?),
            "outln" => {
                let mut bytes = unescape(text).map_err(at)?;
                bytes.extend_from_slice(b"\r\n");
                Step::Out(bytes)
            }
            "in" => Step::In(unescape(text).map_err(at)?),
            "wait" => Step::Wait(
                text.parse()
                    .map_err(|_| at("wait needs milliseconds".into()))?,
            ),
            "until" => Step::Until(text.into()),
            "close" => Step::Close,
            "poweroff" => Step::Poweroff,
            "crash" => Step::Crash,
            "shell" => Step::Shell(text.to_owned()),
            other => return Err(at(format!("unknown directive {other}"))),
        });
    }
    Ok(steps)
}

/// Run the script against one console client.
fn play(mut stream: Sock, script: &str, log: &Log) {
    let steps = match parse_script(script) {
        Ok(steps) => steps,
        Err(error) => {
            log.line(format!("console {error}"));
            return;
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    log.line("console connected");
    let mut pending: Vec<u8> = Vec::new();
    let read = |stream: &mut Sock, pending: &mut Vec<u8>| -> bool {
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => false,
            Ok(count) => {
                pending.extend_from_slice(&chunk[..count]);
                true
            }
            Err(error) => matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
            ),
        }
    };
    for step in steps {
        match step {
            Step::Out(bytes) => {
                if stream
                    .write_all(&bytes)
                    .and_then(|_| stream.flush())
                    .is_err()
                {
                    return;
                }
            }
            Step::Wait(milliseconds) => thread::sleep(Duration::from_millis(milliseconds)),
            Step::Until(path) => {
                while !path.exists() {
                    if stream.write_all(b".").is_err() {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
            Step::Close => {
                log.line("console closed by the guest");
                return;
            }
            Step::Poweroff => {
                log.line("powered off by the guest");
                std::process::exit(0);
            }
            Step::Crash => std::process::exit(70),
            Step::Shell(os) => loop {
                let Some(at) = find(&pending, b"\r") else {
                    if !read(&mut stream, &mut pending) {
                        return;
                    }
                    continue;
                };
                // Left for the script to wait for.
                if pending[..at] == *b"halt -p" {
                    break;
                }
                let line: Vec<u8> = pending.drain(..=at).collect();
                let reply = shell_reply(&String::from_utf8_lossy(&line), &os);
                if stream.write_all(reply.as_bytes()).is_err() {
                    return;
                }
            },
            Step::In(wanted) => {
                let started = Instant::now();
                loop {
                    if let Some(at) = find(&pending, &wanted) {
                        pending.drain(..at + wanted.len());
                        break;
                    }
                    if !read(&mut stream, &mut pending) {
                        log.line("console client left");
                        return;
                    }
                    if started.elapsed() > Duration::from_secs(3600) {
                        return;
                    }
                }
            }
        }
    }
    log.line("script finished");
    while read(&mut stream, &mut pending) {
        pending.clear();
    }
}

/// The answer to one line of the shell session `guest exec` drives. Its
/// markers arrive split by `''`, which a shell removes.
fn shell_reply(line: &str, os: &str) -> String {
    let echo = line.trim();
    let line = echo.replace("''", "");
    let marker = |prefix: &str| {
        let rest = &line[line.find(prefix)?..];
        let end = rest.find([';', '$']).unwrap_or(rest.len());
        Some(&rest[..end])
    };
    let out = match (marker("_OB_"), marker("_OE_"), marker("_OP_")) {
        (Some(begin), Some(end), _) => format!("{begin}\r\n{os}\r\n{end}0\r\n"),
        (_, _, Some(ack)) => format!("{ack}\r\n"),
        _ if line.starts_with("uname") => format!("{os}\r\n"),
        _ => String::new(),
    };
    format!("{echo}\r\n{out}ORIGAMIsh> ")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// -------------------------------------------------------------- qemu-img

fn qemu_img(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("qemu-img version {VERSION}");
            Ok(())
        }
        Some("create") => {
            let mut format = "raw".to_owned();
            let mut backing_format: Option<String> = None;
            let mut backing_file: Option<String> = None;
            let mut positional = Vec::new();
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "-f" => {
                        format = args.get(index + 1).ok_or("-f needs a format")?.clone();
                        index += 1;
                    }
                    "-F" => {
                        backing_format =
                            Some(args.get(index + 1).ok_or("-F needs a format")?.clone());
                        index += 1;
                    }
                    "-b" => {
                        backing_file = Some(args.get(index + 1).ok_or("-b needs a file")?.clone());
                        index += 1;
                    }
                    other if other.starts_with('-') => {}
                    other => positional.push(other.to_owned()),
                }
                index += 1;
            }
            if let Some(base) = backing_file {
                let [path] = positional.as_slice() else {
                    return Err("usage: create [-f FORMAT] -F FMT -b BASE FILE".into());
                };
                let (bfmt, size) = fake_image_info(&base)?;
                let bfmt = backing_format.unwrap_or_else(|| bfmt.to_owned());
                fs::write(path, qcow2_header(size)).map_err(|error| format!("{path}: {error}"))?;
                let meta = json!({
                    "backing-filename": base,
                    "backing-filename-format": bfmt,
                    "virtual-size": size,
                });
                fs::write(fake_backing_meta(path), serde_json::to_vec(&meta).unwrap())
                    .map_err(|error| format!("{path}: {error}"))?;
                println!("Formatting '{path}', fmt={format} size={size} backing_file={base}");
                return Ok(());
            }
            let [path, size] = positional.as_slice() else {
                return Err("usage: create [-f FORMAT] FILE SIZE".into());
            };
            let size = parse_size(size)?;
            match format.as_str() {
                "raw" => {
                    let file =
                        fs::File::create(path).map_err(|error| format!("{path}: {error}"))?;
                    file.set_len(size).map_err(|error| error.to_string())?;
                }
                "qcow2" => fs::write(path, qcow2_header(size))
                    .map_err(|error| format!("{path}: {error}"))?,
                other => return Err(format!("unsupported format {other}")),
            }
            println!("Formatting '{path}', fmt={format} size={size}");
            Ok(())
        }
        Some("info") => {
            let path = args.last().ok_or("usage: info FILE")?;
            let chain = args.iter().any(|arg| arg == "--backing-chain");
            let json_out = args
                .iter()
                .any(|arg| arg.starts_with("--output=json") || arg == "json");
            let (format, size) = fake_image_info(path)?;
            let meta = fs::read(fake_backing_meta(path))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let mut obj = json!({"filename": path, "format": format, "virtual-size": size});
            let mut full_backing = None;
            if let Some(meta) = meta {
                if let Some(bf) = meta["backing-filename"].as_str() {
                    obj["backing-filename"] = json!(bf);
                    let resolved = if Path::new(bf).is_absolute() {
                        PathBuf::from(bf)
                    } else {
                        Path::new(path).parent().unwrap_or(Path::new(".")).join(bf)
                    };
                    obj["full-backing-filename"] = json!(resolved.to_string_lossy());
                    full_backing = Some(resolved);
                }
                if let Some(bfmt) = meta["backing-filename-format"].as_str() {
                    obj["backing-filename-format"] = json!(bfmt);
                }
            }
            if json_out && chain {
                let mut entries = vec![obj];
                if let Some(base) = full_backing {
                    let (bfmt, bsize) = fake_image_info(&base.to_string_lossy())?;
                    entries.push(json!({
                        "filename": base.to_string_lossy(),
                        "format": bfmt,
                        "virtual-size": bsize,
                    }));
                }
                println!("{}", Value::Array(entries));
            } else if json_out {
                println!("{obj}");
            } else {
                println!("image: {path}\nfile format: {format}\nvirtual size: {size} bytes");
            }
            Ok(())
        }
        Some("rebase") => {
            let mut backing_format: Option<String> = None;
            let mut backing_file: Option<String> = None;
            let mut positional = Vec::new();
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "-f" => index += 1,
                    "-F" => {
                        backing_format =
                            Some(args.get(index + 1).ok_or("-F needs a format")?.clone());
                        index += 1;
                    }
                    "-b" => {
                        backing_file = Some(args.get(index + 1).ok_or("-b needs a file")?.clone());
                        index += 1;
                    }
                    other if other.starts_with('-') => {}
                    other => positional.push(other.to_owned()),
                }
                index += 1;
            }
            let [path] = positional.as_slice() else {
                return Err("usage: rebase -u [-f FMT] -F BFMT -b BASE FILE".into());
            };
            let (_, size) = fake_image_info(path)?;
            let meta = json!({
                "backing-filename": backing_file.ok_or("rebase needs -b")?,
                "backing-filename-format": backing_format.unwrap_or_else(|| "raw".into()),
                "virtual-size": size,
            });
            fs::write(fake_backing_meta(path), serde_json::to_vec(&meta).unwrap())
                .map_err(|error| format!("{path}: {error}"))?;
            Ok(())
        }
        other => Err(format!("unsupported command {other:?}")),
    }
}

fn fake_backing_meta(path: &str) -> String {
    format!("{path}.fake-backing.json")
}

fn fake_image_info(path: &str) -> Result<(&'static str, u64), String> {
    let mut head = [0u8; 32];
    let mut file = fs::File::open(path).map_err(|error| format!("{path}: {error}"))?;
    let length = file.metadata().map_err(|error| error.to_string())?.len();
    let read = file.read(&mut head).map_err(|error| error.to_string())?;
    Ok(if read >= 32 && head[..4] == *b"QFI\xfb" {
        (
            "qcow2",
            u64::from_be_bytes(head[24..32].try_into().unwrap()),
        )
    } else if Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("chd"))
    {
        ("chd", length.max(512))
    } else {
        ("raw", length)
    })
}

fn parse_size(text: &str) -> Result<u64, String> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let number: u64 = digits.parse().map_err(|_| format!("bad size {text}"))?;
    let unit = match text[digits.len()..].to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        other => return Err(format!("bad size unit {other}")),
    };
    Ok(number * unit)
}

/// A qcow2 version 3 header for an empty image of `size` bytes: four 64 KiB
/// clusters holding the header, the refcount table, one refcount block and
/// the L1 table at the offsets the header names. QEMU opens it and finds
/// no data clusters.
fn qcow2_header(size: u64) -> Vec<u8> {
    const CLUSTER: u64 = 1 << 16;
    let l2_entries = CLUSTER / 8;
    let l1_size = size.div_ceil(CLUSTER * l2_entries).max(1);
    let mut header = Vec::with_capacity(4 * CLUSTER as usize);
    header.extend_from_slice(b"QFI\xfb");
    header.extend_from_slice(&3u32.to_be_bytes()); // version
    header.extend_from_slice(&0u64.to_be_bytes()); // backing file offset
    header.extend_from_slice(&0u32.to_be_bytes()); // backing file size
    header.extend_from_slice(&16u32.to_be_bytes()); // cluster bits
    header.extend_from_slice(&size.to_be_bytes());
    header.extend_from_slice(&0u32.to_be_bytes()); // no encryption
    header.extend_from_slice(&(l1_size as u32).to_be_bytes());
    header.extend_from_slice(&(3 * CLUSTER).to_be_bytes()); // L1 table
    header.extend_from_slice(&CLUSTER.to_be_bytes()); // refcount table
    header.extend_from_slice(&1u32.to_be_bytes()); // refcount table clusters
    header.extend_from_slice(&0u32.to_be_bytes()); // snapshots
    header.extend_from_slice(&0u64.to_be_bytes()); // snapshots offset
    header.extend_from_slice(&0u64.to_be_bytes()); // incompatible features
    header.extend_from_slice(&0u64.to_be_bytes()); // compatible features
    header.extend_from_slice(&0u64.to_be_bytes()); // autoclear features
    header.extend_from_slice(&4u32.to_be_bytes()); // refcount order
    header.extend_from_slice(&104u32.to_be_bytes()); // header length
    header.resize(4 * CLUSTER as usize, 0);
    header
}

// ------------------------------------------------- qemu-sgi-machine-init

/// Create zero-filled storage for the configuration named by `--machine`, as
/// the init tool does, and record the arguments beside the tool.
fn machine_init(args: &[String]) -> Result<(), String> {
    // The tool is run by its path in the runtime directory; a link to the
    // fake would otherwise record beside the fake's own binary.
    let tool = std::env::args_os()
        .next()
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::current_exe().ok());
    if let Some(directory) = tool.as_deref().and_then(Path::parent) {
        let _ = fs::write(
            directory.join("qemu-sgi-machine-init.args"),
            args.join("\n") + "\n",
        );
    }
    let mut machine = None;
    let mut proms = Vec::new();
    let mut state = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--machine" => {
                machine = args.get(index + 1);
                index += 1;
            }
            "--boot-prom" | "--io-prom" => {
                proms.push(args.get(index + 1).ok_or("a PROM option needs an image")?);
                index += 1;
            }
            other => state = Some(other),
        }
        index += 1;
    }
    let machine = machine.ok_or("--machine is required")?;
    let state = state.ok_or("a state directory is required")?;
    for prom in proms {
        if !Path::new(prom).is_file() {
            return Err(format!("cannot read {prom}"));
        }
    }
    let schema_5 = Switches::from_environment().has("schema-5");
    let machines = described(schema_5)?;
    let stores = if schema_5 {
        stores_of(&machines, machine)
    } else {
        machines["offerings"]
            .as_array()
            .and_then(|all| all.iter().find(|o| o["machine-options"] == **machine))
            .and_then(|offering| offering["storage"].as_array().cloned())
    }
    .ok_or_else(|| format!("unknown machine {machine}"))?;
    fs::create_dir(state).map_err(|error| format!("{state}: {error}"))?;
    for item in stores {
        let name = item["name"].as_str().ok_or("storage without a name")?;
        let size = item["size"].as_u64().ok_or("storage without a size")?;
        fs::File::create(Path::new(state).join(format!("{name}.raw")))
            .and_then(|file| file.set_len(size))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The stores of the machine `-M` option `machine` names in full.
fn stores_of(machines: &Value, machine: &str) -> Option<Vec<Value>> {
    let given = options(machine);
    let count = |text: &str| text.parse::<u32>().ok();
    let mut asked = json!({ "processor": given.get("processor")? });
    if let Some(population) = given.get("population") {
        let population: Option<Vec<_>> = population.split(':').map(count).collect();
        asked["population"] = json!(population?);
    }
    let module = |index: usize| {
        let key = |name: &str| format!("modules.{index}.{name}");
        let nodes = (0..).map_while(|board| given.get(&key(&format!("nodes.{board}"))));
        let nodes: Option<Vec<_>> = nodes.map(|text| count(text)).collect();
        let (at, kind) = (given.get(&key("at"))?, given.get(&key("type"))?);
        let mut module = json!({"at": at, "type": kind});
        if let Some(nodes) = nodes.filter(|nodes| !nodes.is_empty()) {
            module["nodes"] = json!(nodes);
        }
        Some(module)
    };
    let modules: Vec<_> = (0..).map_while(module).collect();
    if !modules.is_empty() {
        asked["modules"] = modules.into();
    }
    let known = machines["machines"].as_array()?.iter();
    let mut names = known.filter_map(|known| known["name"].as_str());
    asked["machine"] = names.find(|name| given.contains_key(*name))?.into();
    let found = configuration(&machines["configurations"], &asked)?;
    found["stores"].as_array().cloned()
}

// ------------------------------------------------------------- Instigator

/// One line of `serve --json` output.
fn event(kind: &str, fields: Value) {
    let mut line = json!({"v": 1, "time": "2026-11-24T10:00:00.000000000Z", "type": kind});
    line.as_object_mut()
        .unwrap()
        .extend(fields.as_object().cloned().unwrap_or_default());
    println!("{line}");
    let _ = io::stdout().flush();
}

/// `serve --json` for one machine, as the real server writes it: `ready`
/// once the machine connects, then its start, and `stopped` when it leaves.
fn serve_json(listener: Listener, hold_loading: bool) -> Result<(), String> {
    let mut peer: Box<dyn Read> = match listener {
        Listener::Tcp(listener) => Box::new(listener.accept().map_err(|e| e.to_string())?.0),
        Listener::Unix(listener) => Box::new(listener.accept().map_err(|e| e.to_string())?.0),
    };
    event(
        "ready",
        json!({"server_ip": "10.98.0.2", "network": "tcp", "sets": []}),
    );
    event(
        "bootp",
        json!({"client": "indy", "file": "/6.5.30/stand/fx.64", "result": "answered"}),
    );
    let sa = |phase: &str, extra: Value| {
        let mut fields =
            json!({"client": "indy", "file": "6.5.30/dist/sa", "phase": phase, "size": 1000});
        fields
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap());
        event("tftp", fields);
    };
    sa("start", json!({}));
    sa("progress", json!({"bytes_sent": 420}));
    if !hold_loading {
        sa(
            "end",
            json!({"bytes_sent": 640, "result": "client_stopped"}),
        );
        event("inst", json!({"client": "indy", "phase": "session_start"}));
    }
    let mut sink = [0u8; 4096];
    while peer.read(&mut sink).is_ok_and(|count| count > 0) {}
    event("stopped", json!({"reason": "guest_disconnected"}));
    Ok(())
}

fn instigator(args: &[String]) -> Result<(), String> {
    let switches = Switches::from_environment();
    match args.first().map(String::as_str) {
        Some("--version") | Some("version") => {
            if switches.has("json") {
                println!("instigator version v0.6.0");
            } else {
                println!("instigator version {VERSION}");
            }
            Ok(())
        }
        Some("check") => {
            let mut input = String::new();
            io::stdin()
                .read_to_string(&mut input)
                .map_err(|error| error.to_string())?;
            serde_json::from_str::<Value>(&input)
                .map_err(|error| format!("configuration is not JSON: {error}"))?;
            if switches.has("check-fails") {
                return Err("install media rejected, as asked".into());
            }
            println!("ok");
            Ok(())
        }
        Some("serve") => {
            let mut endpoint = None;
            let mut capture = None;
            let mut json = false;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--json" => json = true,
                    "--network-tcp" => {
                        endpoint = Some(Endpoint::Tcp {
                            address: args
                                .get(index + 1)
                                .ok_or("--network-tcp needs an address")?
                                .clone(),
                            server: true,
                        });
                        index += 1;
                    }
                    "--network-socket" => {
                        endpoint = Some(Endpoint::Unix {
                            path: args
                                .get(index + 1)
                                .ok_or("--network-socket needs a path")?
                                .into(),
                            server: true,
                        });
                        index += 1;
                    }
                    "--capture-dir" => {
                        capture = args.get(index + 1).map(PathBuf::from);
                        index += 1;
                    }
                    _ => {}
                }
                index += 1;
            }
            let endpoint = endpoint.ok_or("serve needs --network-tcp or --network-socket")?;
            if switches.has("serve-fails") && json {
                event(
                    "stopped",
                    json!({"reason": "error", "error": "cannot serve, as asked"}),
                );
                std::process::exit(1);
            }
            if switches.has("serve-fails") {
                // As a server does that dies after leaving a capture behind.
                println!("server stdout");
                eprintln!("server stderr");
                if let Some(capture) = capture {
                    let events = "{\"event\":\"command_exit\",\"elapsed_ms\":125}\n";
                    fs::write(capture.join("events.jsonl"), events)
                        .map_err(|error| error.to_string())?;
                }
                std::process::exit(7);
            }
            let listener = bind(&endpoint).map_err(|error| format!("cannot listen: {error}"))?;
            let lifetime = Duration::from_secs(switches.number("lifetime").unwrap_or(120));
            thread::spawn(move || {
                thread::sleep(lifetime);
                std::process::exit(71);
            });
            if json {
                return serve_json(listener, switches.has("hold-loading"));
            }
            println!("serving");
            let _ = io::stdout().flush();
            accept_loop(listener, |stream| {
                println!("peer connected");
                let mut stream = stream;
                let mut sink = [0u8; 4096];
                while stream.read(&mut sink).is_ok_and(|count| count > 0) {}
            });
            Ok(())
        }
        other => Err(format!("unsupported command {other:?}")),
    }
}
