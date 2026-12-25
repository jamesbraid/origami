mod cli;
mod disk;
mod engines;
mod guest_interact;
mod mcp;
mod vnc;

use clap::Parser;
use cli::{
    Action, ButtonState, ConfigAction, DebugAction, DiskAction, DriveAction, EngineChoice,
    ForwardAction, GuestAction, InputAction, InstallAction, NetAction, NvramAction, PortAction,
    ScreenAction, SerialAction, SerialEncodingArg, ShareAction,
};
use origami_core::facade::{connect_install_console, InstallStart};
use origami_core::{Change, DriveRequest, InstallAddon, InstallInit, Report, Status, Stream};
use origami_engine::Engine;
use origami_host::client::WaitFailure;
use origami_iris::{IrisEngine, ServeOptions};
use origami_machine::error::{Kind, Kinded, BUSY_EXIT};
use origami_machine::{control, graphics, install, shares, Result};
use origami_qemu::{runtime, verify_android_launch_contract, AndroidLaunchContract, QemuEngine};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

fn main() -> ExitCode {
    // Rust ignores SIGPIPE, so printing to a closed pipe such as
    // `origami presets | head` panics. Exit the way other Unix tools do.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    if std::env::args_os().any(|arg| arg.to_str().is_none()) {
        eprintln!("origami: arguments must be valid UTF-8");
        return ExitCode::FAILURE;
    }
    let cli = cli::Cli::parse();
    let json_out = cli.json;
    let machine_arg = cli.machine.as_deref();
    let runner = matches!(cli.command, Some(Action::Serve(_)));
    let result = if cli.version {
        let rt = runtime::Runtime::locate();
        rt.map(|rt| version_report(&rt, json_out))
    } else if let Some(action) = cli.command {
        command(action, machine_arg, json_out)
    } else {
        Err("missing subcommand; run `origami --help`".into())
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // 1 is any other error and 2 bad usage, which clap reports.
            let (text, status) = match error.downcast_ref::<WaitFailure>() {
                Some(failure @ WaitFailure::TimedOut) => (failure.to_string(), 3),
                Some(failure @ WaitFailure::Ended(_)) => (wait_failure_text(failure), 4),
                None => (error.to_string(), 1),
            };
            if json_out {
                let text = json!({ "ok": false, "error": text });
                eprintln!("{text}");
            } else {
                eprintln!("origami: {text}");
            }
            match Kinded::kind_of(error.as_ref()) {
                Some(Kind::Busy) if runner => ExitCode::from(BUSY_EXIT),
                _ => ExitCode::from(status),
            }
        }
    }
}

/// A failed serial wait, saying how the machine ended if it did.
fn wait_failure_text(failure: &WaitFailure) -> String {
    let WaitFailure::Ended(exit) = failure else {
        return failure.to_string();
    };
    let report = Status::Stopped(exit.clone()).report();
    let how = report.lines.first().map_or("stopped", |l| l.text.as_str());
    format!("serial wait: the machine {how}")
}

/// Print what an operation had to say, warnings on the error stream.
fn emit(report: &Report, json_out: bool) {
    if json_out {
        println!(
            "{}",
            serde_json::to_string(report).expect("report serializes")
        );
        return;
    }
    for (stream, text) in report.rendered() {
        match stream {
            Stream::Out => println!("{text}"),
            Stream::Err => eprintln!("{text}"),
        }
    }
}

fn emit_json(value: &Value) {
    println!("{}", serde_json::to_string(value).expect("json serializes"));
}

/// The versions the apps show: the app, each engine this build has and Instigator.
fn version_report(rt: &runtime::Runtime, json_out: bool) {
    let engines: Vec<Arc<dyn Engine>> = vec![
        Arc::new(QemuEngine::new(rt.clone())),
        #[cfg(feature = "iris")]
        Arc::new(IrisEngine::new(std::env::current_exe().unwrap_or_default())),
    ];
    let instigator = rt.instigator().ok().map(|path| {
        let version = origami_core::facade::instigator_version(path);
        (path, version)
    });
    let parts = origami_core::facade::components(&engines, instigator);
    let text = origami_core::facade::version_text(&parts);
    if json_out {
        let components: Vec<Value> = parts
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "name": p.name,
                    "version": p.version,
                    "source": p.source,
                    "path": p.path.as_ref().map(|p| p.display().to_string()),
                })
            })
            .collect();
        emit_json(&json!({ "text": text, "components": components }));
    } else {
        print!("{text}");
    }
}

/// The engines this executable runs machines on.
struct Engines {
    qemu: QemuEngine,
    iris: IrisEngine,
}

impl Engines {
    fn new(rt: &runtime::Runtime) -> Result<Self> {
        Ok(Self {
            qemu: QemuEngine::new(rt.clone()),
            iris: IrisEngine::new(std::env::current_exe()?),
        })
    }

    fn by_choice(&self, choice: EngineChoice) -> &dyn Engine {
        match choice {
            EngineChoice::Qemu => &self.qemu,
            EngineChoice::Iris => &self.iris,
        }
    }

    /// The engine the machine in `dir` names; QEMU where the file cannot be
    /// read, so its own errors speak.
    fn of(&self, dir: &Path) -> &dyn Engine {
        match origami_machine::read_machine(dir) {
            Ok(file) if file.engine.id == origami_iris::ENGINE => &self.iris,
            _ => &self.qemu,
        }
    }

    /// Every engine this executable has linked in.
    fn all(&self) -> Vec<&dyn Engine> {
        let mut all: Vec<&dyn Engine> = vec![&self.qemu];
        if cfg!(feature = "iris") {
            all.push(&self.iris);
        }
        all
    }

    /// The engine that has `preset`.
    fn for_preset(&self, preset: &str) -> &dyn Engine {
        let offered = |engine: &dyn Engine| {
            engine
                .describe()
                .is_ok_and(|machines| origami_machine::preset(&machines, preset).is_ok())
        };
        if offered(&self.iris) {
            &self.iris
        } else {
            &self.qemu
        }
    }
}

/// Resolved target machine directory and (when matched to an ephemeral runner)
/// its live control directory.
struct Target {
    dir: PathBuf,
    control_dir: PathBuf,
}

fn find_ancestor_machine(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("machine.toml").is_file())
        .map(Path::to_path_buf)
}

fn same_canonical_dir(a: &Path, b: &str) -> bool {
    let bp = Path::new(b);
    if bp == a {
        return true;
    }
    dunce::canonicalize(bp).is_ok_and(|bc| bc == a)
}

fn resolve_machine_dir_with(
    dir: PathBuf,
    is_locked: impl FnOnce(&Path) -> bool,
    is_running: impl FnOnce(&Path) -> bool,
    list_sessions: impl FnOnce() -> Vec<origami_host::SessionInfo>,
) -> Result<Target> {
    // Fast path: a held machine.lock means the persistent runner owns this dir.
    if is_locked(&dir) {
        return Ok(Target {
            control_dir: dir.clone(),
            dir,
        });
    }
    let sessions = list_sessions();
    let matches: Vec<_> = sessions
        .iter()
        .filter(|s| s.ephemeral && same_canonical_dir(&dir, &s.dir))
        .collect();
    if matches.is_empty() {
        return Ok(Target {
            control_dir: dir.clone(),
            dir,
        });
    }
    if control::path(&dir).is_file() && is_running(&dir) {
        return Ok(Target {
            control_dir: dir.clone(),
            dir,
        });
    }
    match matches.as_slice() {
        [s] => {
            let control_dir = s
                .state_dir
                .as_deref()
                .map_or_else(|| dir.clone(), PathBuf::from);
            Ok(Target { dir, control_dir })
        }
        many => {
            let ids: Vec<&str> = many.iter().map(|s| s.id.as_str()).collect();
            Err(format!(
                "multiple ephemeral sessions match '{}': {} (pass -m <ID>)",
                dir.display(),
                ids.join(", ")
            )
            .into())
        }
    }
}

fn resolve_machine_dir(dir: PathBuf) -> Result<Target> {
    resolve_machine_dir_with(
        dir,
        |d| control::is_locked(d).unwrap_or(false),
        |d| origami_host::client::running(d).is_ok_and(|r| r.is_some()),
        || origami_host::client::list_sessions().unwrap_or_default(),
    )
}

fn resolve_value(value: &str) -> Result<Target> {
    let candidate = Path::new(value);
    if candidate.join("machine.toml").is_file() {
        return resolve_machine_dir(origami_core::directory(candidate)?);
    }
    let sessions = origami_host::client::list_sessions().unwrap_or_default();
    // An ephemeral run also answers to the directory `run` printed for it.
    let is_state_dir = |dir: &String| Path::new(dir) == candidate;
    if let Some(s) = sessions
        .iter()
        .find(|s| s.id == value || s.state_dir.as_ref().is_some_and(is_state_dir))
    {
        let dir = PathBuf::from(&s.dir);
        let control_dir = s
            .state_dir
            .as_deref()
            .map_or_else(|| dir.clone(), PathBuf::from);
        return Ok(Target { dir, control_dir });
    }
    let by_name: Vec<_> = sessions.iter().filter(|s| s.name == value).collect();
    if by_name.len() == 1 {
        let s = by_name[0];
        let dir = PathBuf::from(&s.dir);
        let control_dir = s
            .state_dir
            .as_deref()
            .map_or_else(|| dir.clone(), PathBuf::from);
        return Ok(Target { dir, control_dir });
    }
    if by_name.len() > 1 {
        let matches: Vec<String> = by_name
            .iter()
            .map(|s| format!("{} ({})", s.id, s.dir))
            .collect();
        return Err(format!(
            "machine name '{value}' matches multiple running sessions: {}",
            matches.join(", ")
        )
        .into());
    }
    Err(origami_core::directory(candidate).err().unwrap_or_else(|| {
        format!("no machine.toml in '{value}' and no matching running session").into()
    }))
}

fn format_ps_table(sessions: &[origami_host::SessionInfo]) -> String {
    let rows: Vec<[String; 7]> = sessions
        .iter()
        .map(|s| {
            let ports = if s.ports.is_empty() {
                "-".into()
            } else {
                s.ports.join(",")
            };
            [
                s.id.clone(),
                s.name.clone(),
                s.engine.clone(),
                s.preset.clone(),
                s.state.clone(),
                ports,
                s.dir.clone(),
            ]
        })
        .collect();
    let headers = ["ID", "NAME", "ENGINE", "PRESET", "STATE", "PORTS", "DIR"];
    let mut widths = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.len());
        }
    }
    let fmt_row = |cols: &[&str; 7]| {
        format!(
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {}\n",
            cols[0],
            cols[1],
            cols[2],
            cols[3],
            cols[4],
            cols[5],
            cols[6],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
            w5 = widths[5],
        )
    };
    let mut out = fmt_row(&headers);
    for row in &rows {
        out.push_str(&fmt_row(&[
            row[0].as_str(),
            row[1].as_str(),
            row[2].as_str(),
            row[3].as_str(),
            row[4].as_str(),
            row[5].as_str(),
            row[6].as_str(),
        ]));
    }
    out
}

fn resolve_target(explicit: Option<&str>, json_out: bool) -> Result<Target> {
    if let Some(value) = explicit {
        return resolve_value(value);
    }
    if let Ok(cwd) = std::env::current_dir() {
        if let Some(found) = find_ancestor_machine(&cwd) {
            return resolve_machine_dir(origami_core::directory(&found)?);
        }
    }
    if let Ok(value) = std::env::var("ORIGAMI_MACHINE") {
        if !value.is_empty() {
            return resolve_value(&value);
        }
    }
    let sessions = origami_host::client::list_sessions().unwrap_or_default();
    if json_out {
        return Err(
            "no target machine specified; pass -m <DIR_OR_ID>, cd into a machine directory, or set ORIGAMI_MACHINE"
                .into(),
        );
    }
    let table = format_ps_table(&sessions);
    Err(format!(
        "no target machine specified; pass -m <DIR_OR_ID>, cd into a machine directory, or set ORIGAMI_MACHINE\n\n{table}"
    )
    .into())
}

/// Apply one edit to the machine in `dir` and print what it says.
fn change(engines: &Engines, dir: &Path, change: Change, json_out: bool) -> Result<()> {
    emit(
        &origami_core::apply_change(engines.of(dir), dir, &change)?,
        json_out,
    );
    Ok(())
}

/// Host the iris machine in `dir` in this process, then leave without the
/// exit handlers: tearing down a stopped iris machine can fault.
#[cfg(feature = "iris")]
fn serve_iris(
    dir: &Path,
    machine_file: Option<&Path>,
    started_by: &str,
    options: ServeOptions,
) -> Result<()> {
    origami_host::apply_host_tuning();
    let exit = origami_iris::runner::serve_with_options(dir, machine_file, started_by, options)?;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    origami_iris::runner::exit_now(if exit.success() { 0 } else { 1 })
}

/// SDL runs on with nothing to draw on, so say so. It is not an error: SDL can
/// also draw on a Linux console.
fn no_desktop_warning(
    display: runtime::Display,
    is_set: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    let desktop = ["DISPLAY", "WAYLAND_DISPLAY", "SDL_VIDEODRIVER"];
    (cfg!(target_os = "linux")
        && matches!(display, runtime::Display::Local)
        && !desktop.into_iter().any(is_set))
    .then_some(
        "no desktop session (DISPLAY and WAYLAND_DISPLAY are unset), so no window may appear; \
         use --display vnc or --display none",
    )
}

#[cfg(not(feature = "iris"))]
fn serve_iris(_: &Path, _: Option<&Path>, _: &str, _: ServeOptions) -> Result<()> {
    Err(NO_IRIS.into())
}

const NO_IRIS: &str = "this origami was built without iris; rebuild it with --features iris, or pass --iris <BIN> / set ORIGAMI_IRIS";

/// Whether this origami can start an iris machine: linked in, or an external
/// binary named in the environment.
fn iris_available() -> bool {
    cfg!(feature = "iris") || matches!(resolve_iris_bin(origami_iris::ENGINE, None), Ok(Some(_)))
}

fn resolve_iris_bin(engine: &str, flag: Option<&Path>) -> Result<Option<PathBuf>> {
    if engine != origami_iris::ENGINE {
        return match flag {
            Some(_) => Err("this machine runs on QEMU; pass --engine iris with --iris".into()),
            None => Ok(None),
        };
    }
    Ok(flag.map(Path::to_path_buf).or_else(|| {
        std::env::var_os("ORIGAMI_IRIS")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }))
}

/// `--icount` and `--rtc` set QEMU's clock; neither iris acts on them.
fn refuse_qemu_clock(icount: bool, rtc: Option<&str>) -> Result<()> {
    if icount {
        return Err("--icount does not apply to the iris engine".into());
    }
    if rtc.is_some() {
        return Err("--rtc does not apply to the iris engine".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn serve_external_iris(
    dir: &Path,
    read: &origami_machine::MachineFile,
    file: &origami_machine::MachineFile,
    bin: &Path,
    display: runtime::Display,
    started_by: &str,
    foreground: bool,
    hold: bool,
    no_audio: bool,
    ephemeral: bool,
    ephemeral_dir: Option<&Path>,
    prom_only: bool,
    gdb_port: Option<u16>,
    extra_args: &[String],
) -> Result<()> {
    let eph = if let Some(path) = ephemeral_dir {
        Some(control::EphemeralDir::attach(path)?)
    } else if ephemeral {
        control::reap_orphaned_ephemerals();
        Some(control::EphemeralDir::create()?)
    } else {
        None
    };
    let is_ephemeral = eph.is_some();
    let state_dir = eph.as_ref().map_or(dir, |e| e.path.as_path());
    // Where the run record is: `stop` asks the runner only when this is held.
    let lock = control::lock_to_start(dir, state_dir, read)?;
    let _signals = origami_qemu::interrupt::Interrupt::catch();
    let shares =
        if !file.share.is_empty() && matches!(file.network.mode.as_str(), "user" | "private") {
            shares::start(dir, file)?
        } else {
            None
        };
    let guest_stream = shares.as_ref().map(|running| match &running.ports().guest {
        shares::Listen::Tcp(port) => format!("tcp:127.0.0.1:{port}"),
        shares::Listen::Unix(path) => format!("unix:{}", path.display()),
    });
    let show_display = !matches!(display, runtime::Display::None);
    let opts = origami_iris::external::ExternalOptions {
        bin: bin.to_path_buf(),
        display: show_display,
        hold,
        no_audio,
        ephemeral: is_ephemeral,
        prom_only,
        gdb_port,
        guest_stream,
        extra_args: extra_args.to_vec(),
    };
    let exit = origami_host::host_session(
        dir,
        state_dir,
        is_ephemeral,
        started_by,
        foreground,
        true,
        |wake| {
            let launched = origami_iris::external::launch(dir, state_dir, file, &opts, wake)?;
            let debug_backend = Arc::new(origami_host::IrisDebugBackend::new_shared(
                launched.monitor_port.clone(),
                launched.gdb_port,
                "mips64",
            ));
            let mut lines = launched.lines.into_iter();
            let console = lines.next().ok_or("iris serves no console")?;
            let extra = lines.map(|line| origami_host::ExtraConsole {
                name: line.name,
                port: line.port,
                socket: line.socket,
            });
            Ok(origami_host::Hosted {
                session: launched.session,
                engine: origami_iris::ENGINE,
                engine_console: console.port,
                engine_socket: console.socket,
                primary_console: Some(console.name),
                extra_consoles: extra.collect(),
                port_bindings: file.port.clone(),
                qmp_port: 0,
                qmp_socket: None,
                events_port: 0,
                events_socket: None,
                gdb_port: launched.gdb_port,
                debug_backend: Some(debug_backend),
                name: format!("iris-{}", launched.pid),
                engine_pid: launched.pid,
                display_protocol: 0,
                display_socket: None,
                engine_version: None,
                command_line: launched.command_line,
                forwards: launched.forwards,
                pcap: None,
                removable: launched.removable,
                connect_console: true,
                line_input: vec![],
                keep: Box::new((launched.keep, lock, shares)),
            })
        },
    )?;
    drop(eph);
    if !exit.success() {
        return Err(format!("iris exited with {exit}").into());
    }
    Ok(())
}

/// The runtime a runner process serves with: the paths its parent passed, or the located product.
fn serve_runtime(args: &cli::ServeArgs) -> Result<runtime::Runtime> {
    if let Some(dir) = &args.qemu {
        if args.qemu_executable.is_some()
            || args.qemu_img_executable.is_some()
            || args.machine_init_executable.is_some()
            || args.qemu_data.is_some()
        {
            return Err("--qemu cannot be combined with explicit executable paths".into());
        }
        return runtime::Runtime::locate_with_qemu(Some(dir));
    }
    Ok(
        match (
            &args.qemu_executable,
            &args.qemu_img_executable,
            &args.machine_init_executable,
            &args.qemu_data,
        ) {
            (Some(qemu), Some(img), Some(init), data) => {
                let runtime = runtime::Runtime::with_executables(
                    qemu.clone(),
                    img.clone(),
                    init.clone(),
                    data.clone().unwrap_or_default(),
                    args.instigator_executable.clone(),
                );
                let runtime = match data {
                    Some(_) => runtime,
                    None => runtime.without_data(),
                };
                let runtime = match &args.cache_dir {
                    Some(cache) => runtime.with_cache_dir(cache),
                    None => runtime,
                };
                match &args.android_release_digest {
                    Some(digest) => runtime.with_release_digest(digest),
                    None => runtime,
                }
            }
            (None, None, None, None)
                if args.instigator_executable.is_none()
                    && args.cache_dir.is_none()
                    && args.android_release_digest.is_none() =>
            {
                runtime::Runtime::locate()?
            }
            _ => return Err("all QEMU executable paths are required together".into()),
        },
    )
}

fn live_status(control_dir: &Path) -> Result<Value> {
    if let Some(record) = origami_host::client::running(control_dir)? {
        if origami_host::client::runner_gone(control_dir, &record)? {
            return Ok(json!({
                "state": "runner-gone",
                "summary": format!("runner gone, QEMU pid {} still running", record.qemu_pid),
                "pid": record.pid,
                "qemu_pid": record.qemu_pid,
            }));
        }
        let mut val = origami_host::client::status_json(control_dir)?
            .unwrap_or_else(|| json!({ "state": "running", "pid": record.pid }));
        if val.get("summary").is_none() {
            let pid = val["pid"].as_u64().unwrap_or(record.pid as u64);
            val["summary"] = json!(format!("running (pid {pid})"));
        }
        return Ok(val);
    }
    if let Some(record) = origami_host::client::saving(control_dir) {
        return Ok(json!({
            "state": "saving",
            "summary": format!("saving disks, QEMU pid {} has not exited", record.qemu_pid),
            "qemu_pid": record.qemu_pid,
        }));
    }
    if control::is_locked(control_dir)? {
        let report = Status::Starting.report();
        let summary = report.lines.first().map_or("starting", |l| l.text.as_str());
        return Ok(json!({ "state": "starting", "summary": summary }));
    }
    let exit = control::read_exit(control_dir);
    let report = Status::Stopped(exit).report();
    let summary = report.lines.first().map_or("stopped", |l| l.text.as_str());
    Ok(json!({ "state": "stopped", "summary": summary }))
}

fn read_logs(
    control_dir: &Path,
    stream: &str,
    lines: Option<usize>,
    follow: bool,
    json_out: bool,
) -> Result<()> {
    if json_out && follow {
        return Err("--follow cannot be combined with --json".into());
    }
    if follow {
        if origami_host::client::logs_follow(control_dir, stream, lines, |chunk| {
            let _ = std::io::stdout().write_all(chunk.as_bytes());
            let _ = std::io::stdout().flush();
        })? {
            return Ok(());
        }
    } else if let Some(data) = origami_host::client::logs_read(control_dir, stream, None, lines)? {
        if json_out {
            emit_json(&data);
        } else if let Some(arr) = data["lines"].as_array() {
            for line in arr.iter().filter_map(|v| v.as_str()) {
                println!("{line}");
            }
        }
        return Ok(());
    }
    let filename = match stream {
        "runner" => "runner.log".to_owned(),
        "serial" => "serial.log".to_owned(),
        "shares" => "shares.log".to_owned(),
        other if other.contains('\\') || other.contains("..") => {
            return Err(format!("invalid log stream '{other}'").into());
        }
        other => origami_machine::serial::log_name(other),
    };
    let path = control_dir.join("logs").join(&filename);
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read log {}: {e}", path.display()))?;
    let all_lines: Vec<&str> = content.lines().collect();
    let selected: &[&str] = match lines {
        Some(n) if n < all_lines.len() => &all_lines[all_lines.len() - n..],
        _ => &all_lines,
    };
    if json_out {
        emit_json(&json!({
            "stream": stream,
            "path": path.display().to_string(),
            "lines": selected,
            "content": selected.join("\n"),
            "offset": 0,
            "next_offset": content.len(),
        }));
        return Ok(());
    }
    for line in selected {
        println!("{line}");
    }
    if follow {
        let mut pos = content.len() as u64;
        let mut buf = [0u8; 8192];
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let Ok(mut file) = std::fs::File::open(&path) else {
                continue;
            };
            let Ok(len) = file.metadata().map(|m| m.len()) else {
                continue;
            };
            if len < pos {
                pos = 0;
            }
            if len == pos || file.seek(SeekFrom::Start(pos)).is_err() {
                continue;
            }
            while let Ok(n) = file.read(&mut buf) {
                if n == 0 {
                    break;
                }
                pos += n as u64;
                let _ = std::io::stdout().write_all(&buf[..n]);
                let _ = std::io::stdout().flush();
            }
        }
    }
    Ok(())
}

fn command(action: Action, machine_arg: Option<&str>, json_out: bool) -> Result<()> {
    if matches!(action, Action::Mcp) {
        return mcp::McpServer::new().serve_stdio();
    }
    if matches!(
        action,
        Action::Debug {
            action: DebugAction::Sym { .. }
        }
    ) {
        let Action::Debug {
            action: DebugAction::Sym { elf, target },
        } = action
        else {
            unreachable!();
        };
        let image = origami_debug::ElfImage::from_path(&elf)?;
        if let Some(addr) = mcp::parse_u64_radix(&target) {
            let m = image.lookup_addr(addr);
            if json_out {
                emit_json(&json!({
                    "query": target,
                    "addr": format!("0x{addr:x}"),
                    "match": m.as_ref().map(ToString::to_string),
                    "symbol": m.as_ref().map(|s| &s.symbol.name),
                    "offset": m.as_ref().map(|s| s.offset),
                }));
            } else if let Some(found) = m {
                println!("{found}");
            } else {
                println!("no symbol at 0x{addr:x}");
            }
        } else {
            let sym = image.lookup_name(&target);
            if json_out {
                emit_json(&json!({
                    "query": target,
                    "name": sym.map(|s| &s.name),
                    "addr": sym.map(|s| format!("0x{:x}", s.addr)),
                    "size": sym.map(|s| s.size),
                }));
            } else if let Some(s) = sym {
                println!("{} = 0x{:x} (size {})", s.name, s.addr, s.size);
            } else {
                return Err(format!("symbol '{target}' not found in {}", elf.display()).into());
            }
        }
        return Ok(());
    }
    if matches!(action, Action::Ps) {
        let sessions = origami_host::client::list_sessions()?;
        if json_out {
            let rows: Vec<Value> = sessions
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "name": s.name,
                        "engine": s.engine,
                        "preset": s.preset,
                        "state": s.state,
                        "ports": s.ports,
                        "dir": s.dir,
                        "pid": s.pid,
                        "ephemeral": s.ephemeral,
                        "state_dir": s.state_dir,
                    })
                })
                .collect();
            emit_json(&Value::Array(rows));
        } else {
            print!("{}", format_ps_table(&sessions));
        }
        return Ok(());
    }
    if matches!(action, Action::Disk { .. }) {
        let Action::Disk { action } = action else {
            unreachable!();
        };
        match action {
            DiskAction::Info { target } => {
                let (val, text) = disk::info(&target)?;
                if json_out {
                    emit_json(&val);
                } else {
                    print!("{text}");
                }
            }
            DiskAction::Ls { target, path } => {
                let (val, text) = disk::ls(&target, &path)?;
                if json_out {
                    emit_json(&val);
                } else {
                    print!("{text}");
                }
            }
            DiskAction::Cat { target, path } => {
                disk::cat(&target, &path)?;
            }
            DiskAction::Get {
                target,
                guest_path,
                dest,
            } => {
                let (val, text) = disk::get(&target, &guest_path, &dest)?;
                if json_out {
                    emit_json(&val);
                } else {
                    print!("{text}");
                }
            }
        }
        return Ok(());
    }
    let rt = match &action {
        Action::Serve(args) => serve_runtime(args)?,
        Action::Run(args) => runtime::Runtime::locate_with_qemu(args.qemu.as_deref())?,
        Action::Info(args) => runtime::Runtime::locate_with_qemu(args.qemu.as_deref())?,
        _ => runtime::Runtime::locate()?,
    };
    let engines = Engines::new(&rt)?;
    match action {
        Action::Ps | Action::Disk { .. } | Action::Mcp => unreachable!(),
        Action::Presets { preset, all } => {
            let engine = preset
                .as_deref()
                .map_or(&engines.qemu as &dyn Engine, |p| engines.for_preset(p));
            let iris =
                (preset.is_none() && iris_available()).then_some(&engines.iris as &dyn Engine);
            let text = origami_core::listing(engine, iris, preset.as_deref(), all)?;
            if json_out {
                let machines = engine.describe()?;
                let extra = iris.map(|iris| iris.describe()).transpose()?;
                let mut listed = origami_machine::profiles::presets(&machines);
                for (name, build) in extra
                    .iter()
                    .flat_map(|c| origami_machine::profiles::presets(c))
                {
                    if !listed.iter().any(|(known, _)| *known == name) {
                        listed.push((name, build));
                    }
                }
                let presets: Vec<Value> = listed
                    .into_iter()
                    .filter(|(name, _)| preset.as_deref().is_none_or(|p| p == *name))
                    .map(|(name, build)| {
                        json!({
                            "preset": name,
                            "id": build.id.to_string(),
                            "product": build.product,
                            "cpus": build.cpus,
                            "nodes": build.nodes,
                            "processor": build.processor.id,
                            "memory_per_node_mib": origami_machine::profiles::default_memory(&build),
                        })
                    })
                    .collect();
                emit_json(&json!({ "presets": presets, "text": text }));
            } else {
                print!("{text}");
            }
        }
        Action::Create(args) => {
            let spec = args.spec()?;
            if let Some(product) = args.product()? {
                let able: Vec<&dyn Engine> = match args.engine {
                    Some(choice) => vec![engines.by_choice(choice)],
                    None => engines.all(),
                };
                let report = origami_core::create_product(&able, &spec, &product)?;
                emit(&report, json_out);
                return Ok(());
            }
            let engine: &dyn Engine = match args.engine {
                Some(choice) => {
                    let chosen = engines.by_choice(choice);
                    let cat = chosen.describe()?;
                    origami_machine::preset(&cat, &spec.preset).map_err(|_| {
                        format!(
                            "engine {} does not offer preset '{}'",
                            choice.as_str(),
                            spec.preset
                        )
                    })?;
                    chosen
                }
                None => engines.for_preset(&spec.preset),
            };
            if engine.info().id == origami_iris::ENGINE && !iris_available() {
                return Err(format!("cannot create an iris machine: {NO_IRIS}").into());
            }
            emit(&origami_core::create(engine, &spec)?, json_out);
        }
        Action::Clone { src, dst, keep_mac } => {
            let src = origami_core::directory(&src)?;
            emit(
                &origami_core::clone_machine(engines.of(&src), &src, &dst, keep_mac)?,
                json_out,
            );
        }
        Action::Info(args) => {
            let target = resolve_target(machine_arg, json_out)?;
            if args.command {
                let loaded = origami_core::open(engines.of(&target.dir), &target.dir)?;
                let (machines, file) = (&loaded.machines, &loaded.file);
                if file.engine.id != origami_machine::model::QEMU_ENGINE {
                    return Err(format!("{} machines have no QEMU command", file.engine.id).into());
                }
                let offer = loaded.build()?;
                let display = args.display.resolve(file.has_display())?;
                let exe = rt.qemu_for_build(&offer);
                let ports = (!file.share.is_empty() && file.network.mode != "private")
                    .then(shares::Ports::placeholder);
                let mut arguments = runtime::arguments_with(
                    machines,
                    &target.dir,
                    file,
                    &offer,
                    display,
                    ports.as_ref(),
                    args.icount,
                )?;
                arguments.splice(0..0, rt.data_arguments());
                runtime::append_extra_args(&mut arguments, file, &args.engine_args)?;
                let mut line = runtime::shell_quote(&exe.display().to_string());
                for arg in &arguments {
                    line.push(' ');
                    line.push_str(&runtime::shell_quote(arg));
                }
                if json_out {
                    emit_json(&json!({
                        "executable": exe.display().to_string(),
                        "args": arguments,
                        "command": line,
                    }));
                } else {
                    println!("{line}");
                }
                return Ok(());
            }
            let report = match origami_core::show(engines.of(&target.dir), &target.dir) {
                Ok(report) => report,
                Err(incomplete) => {
                    emit(&incomplete.report, json_out);
                    return Err(incomplete.error);
                }
            };
            let options = origami_core::engine_options(&engines.all(), &target.dir, &[])?;
            let status = live_status(&target.control_dir)?;
            if json_out {
                emit_json(&json!({
                    "dir": target.dir.display().to_string(),
                    "config": report,
                    "engines": options.iter().map(engines::json).collect::<Vec<_>>(),
                    "status": status,
                }));
            } else {
                emit(&report, false);
                emit(&engines::report(&options), false);
                if let Some(summary) = status["summary"].as_str() {
                    println!("status: {summary}");
                }
            }
        }
        Action::Run(args) => {
            let target = match machine_arg {
                Some(value)
                    if args.ephemeral && Path::new(value).join("machine.toml").is_file() =>
                {
                    let dir = origami_core::directory(Path::new(value))?;
                    Target {
                        control_dir: dir.clone(),
                        dir,
                    }
                }
                _ => resolve_target(machine_arg, json_out)?,
            };
            let dir = &target.dir;
            let file = origami_machine::read_machine(dir)?;
            let current = file.engine.id;
            let effective_engine = args.engine.map_or(&*current, |choice| choice.as_str());
            let iris = effective_engine == origami_iris::ENGINE;
            let iris_bin = resolve_iris_bin(effective_engine, args.iris.as_deref())?;
            let wanted = args.engine.map(EngineChoice::as_str);
            let all = engines.all();
            let mut chosen = None;
            if iris_bin.is_none() && (!iris || cfg!(feature = "iris")) {
                let put = if args.ephemeral {
                    origami_core::choose_engine
                } else {
                    origami_core::put_on_engine
                };
                let put = put(&all, dir, wanted, &args.stand_ins).map_err(engines::with_hints)?;
                let put = chosen.insert(put);
                for difference in &put.differences {
                    eprintln!("note: {}", difference.message);
                }
            } else if !args.stand_ins.is_empty() {
                return Err("--stand-in does not apply to an external iris".into());
            } else {
                origami_core::check_guest_writes(&all, dir, origami_iris::ENGINE)
                    .map_err(engines::with_hints)?;
            }
            if !args.ephemeral {
                match origami_core::apply_first_boot(engines.of(dir), dir) {
                    Ok(report) => {
                        if !json_out {
                            emit(&report, false);
                        }
                    }
                    Err(error) => {
                        eprintln!("warning: could not apply the first-boot settings: {error}")
                    }
                }
            }
            let engine = chosen.as_ref().map_or(engines.of(dir), |c| all[c.engine]);
            let iris = iris || engine.info().id == origami_iris::ENGINE;
            let loaded = origami_core::open(engine, dir)?;
            let (machines, file) = (&loaded.machines, &loaded.file);
            if iris && file.engine.id != origami_iris::ENGINE && iris_bin.is_none() {
                return Err(
                    "--engine iris on a QEMU machine requires --iris <BIN> or ORIGAMI_IRIS here"
                        .into(),
                );
            }
            let offer = loaded.build()?;
            // An external iris has defaults of its own.
            let mut file = file.clone();
            if iris_bin.is_some() {
                file.record_processor(&offer);
                origami_iris::external::resolve(&file)?;
            }
            let file = &file;
            let display = args.display.resolve_for(file.has_display(), args.detach)?;
            if let Some(warning) = no_desktop_warning(display, |name| {
                std::env::var_os(name).is_some_and(|value| !value.is_empty())
            }) {
                eprintln!("origami: {warning}");
            }
            if iris && iris_bin.is_none() && !args.engine_args.is_empty() {
                return Err("--engine-arg does not apply to the linked-in iris engine".into());
            }
            if iris {
                refuse_qemu_clock(args.icount.is_some(), args.rtc.as_deref())?;
            }
            if !json_out {
                match display {
                    runtime::Display::Vnc { port } => {
                        let servers = runtime::vnc_ports(&offer, file, port)?;
                        if servers.len() > 1 {
                            for (head, port) in servers {
                                println!("vnc 127.0.0.1:{port}: {} head {}", head.slot, head.head);
                            }
                        }
                    }
                    runtime::Display::Local => {
                        let heads = graphics::heads(&offer, &file.pipe);
                        if heads.len() > 1 {
                            println!("{} windows, one for each head", heads.len());
                        }
                    }
                    runtime::Display::Shm { .. }
                    | runtime::Display::ShmV4 { .. }
                    | runtime::Display::None => (),
                }
            }
            if args.detach {
                for warning in origami_machine::emu_id::running_twin_warnings(dir, file) {
                    eprintln!("warning: {warning}");
                }
                let qemu_override = args.qemu.is_some()
                    || std::env::var_os("ORIGAMI_QEMU").is_some_and(|v| !v.is_empty());
                let start = runtime::Start {
                    hold: args.hold,
                    no_audio: args.no_audio,
                    ephemeral: args.ephemeral,
                    prom_only: args.prom_only,
                    rtc: args.rtc.clone(),
                    icount: args.icount,
                    pcap_file: args.pcap.clone(),
                    gdb_port: args.gdb,
                    engine: args.engine.map(|e| e.as_str().to_owned()),
                    iris: iris_bin.clone(),
                    started_by: "cli",
                    runtime: qemu_override.then(|| rt.clone()),
                    options: Default::default(),
                };
                let interrupt = origami_qemu::interrupt::Interrupt::catch();
                let cancelled = origami_qemu::interrupt::raised;
                let started = runtime::start_background_ephemeral(
                    &std::env::current_exe()?,
                    dir,
                    display,
                    &args.engine_args,
                    &start,
                    &cancelled,
                );
                drop(interrupt);
                // Say what cancelled: a caller's time limit signals a slow start too.
                const SIGNALLED: &str = "the start was cancelled: origami got SIGINT or SIGTERM (Ctrl-C, or a caller's time limit)";
                let (pid, eph_dir) = started.map_err(|e| {
                    if cancelled() && e.to_string() == "the start was cancelled" {
                        SIGNALLED.into()
                    } else {
                        e
                    }
                })?;
                if cancelled() {
                    let stop_dir = eph_dir.as_deref().unwrap_or(dir);
                    origami_host::client::force_stop(stop_dir)?;
                    return Err(SIGNALLED.into());
                }
                chosen.iter_mut().for_each(origami_core::Chosen::keep);
                if json_out {
                    emit_json(&json!({
                        "running": true,
                        "pid": pid,
                        "dir": dir.display().to_string(),
                        "ephemeral_dir": eph_dir.as_ref().map(|p| p.display().to_string()),
                    }));
                } else {
                    println!("running: pid {pid}");
                    if let Some(eph_dir) = eph_dir {
                        println!("ephemeral: {}", eph_dir.display());
                    }
                }
            } else if iris {
                if let Some(bin) = &iris_bin {
                    serve_external_iris(
                        dir,
                        &loaded.file,
                        file,
                        bin,
                        display,
                        "cli",
                        true,
                        args.hold,
                        args.no_audio,
                        args.ephemeral,
                        None,
                        args.prom_only,
                        args.gdb,
                        &args.engine_args,
                    )?;
                } else {
                    let shared = matches!(display, runtime::Display::Shm { .. });
                    serve_iris(
                        dir,
                        None,
                        "cli",
                        ServeOptions {
                            foreground: true,
                            hold: args.hold,
                            display: shared,
                            no_audio: args.no_audio,
                            ephemeral: args.ephemeral,
                            ephemeral_dir: None,
                            planned: false,
                            runner: Default::default(),
                        },
                    )?;
                }
            } else {
                let exit = origami_host::serve(origami_host::ServeArgs {
                    rt: &rt,
                    machines,
                    dir,
                    file,
                    build: &offer,
                    display,
                    once: &args.engine_args,
                    started_by: "cli",
                    foreground: true,
                    interrupt: Some(origami_qemu::interrupt::Interrupt::catch()),
                    options: runtime::LaunchOptions {
                        hold: args.hold,
                        no_audio: args.no_audio,
                        ephemeral: args.ephemeral,
                        ephemeral_dir: None,
                        prom_only: args.prom_only,
                        rtc: args.rtc.clone(),
                        icount: args.icount,
                        pcap_file: args.pcap.clone(),
                        gdb_port: args.gdb,
                        foreground: true,
                        runner: Default::default(),
                    },
                })?;
                chosen.iter_mut().for_each(origami_core::Chosen::keep);
                if !exit.success() {
                    if let Some(hint) = runtime::network_hint(file) {
                        eprintln!("{hint}");
                    }
                    return Err(format!("QEMU exited with {exit}").into());
                }
            }
        }
        Action::Serve(args) => {
            let dir = origami_core::directory(&args.dir)?;
            if args.machine_file.is_some() {
                let shared = matches!(args.display.resolve(false)?, runtime::Display::Shm { .. });
                return serve_iris(
                    &dir,
                    args.machine_file.as_deref(),
                    &args.started_by,
                    ServeOptions {
                        foreground: false,
                        hold: args.hold,
                        display: shared,
                        no_audio: args.no_audio,
                        ephemeral: args.ephemeral,
                        ephemeral_dir: args.ephemeral_dir.clone(),
                        planned: args.planned,
                        runner: args.runner_options(),
                    },
                );
            }
            if !args.ephemeral && args.ephemeral_dir.is_none() {
                match origami_core::apply_first_boot(engines.of(&dir), &dir) {
                    Ok(report) => emit(&report, json_out),
                    Err(error) => {
                        eprintln!("warning: could not apply the first-boot settings: {error}")
                    }
                }
            }
            let loaded = match args.engine {
                Some(EngineChoice::Qemu) => origami_core::open(&engines.qemu, &dir)?,
                _ => origami_core::open(engines.of(&dir), &dir)?,
            };
            let (machines, file) = (&loaded.machines, &loaded.file);
            let effective_engine = match args.engine {
                Some(choice) => choice.as_str(),
                None => file.engine.id.as_str(),
            };
            let iris_bin = resolve_iris_bin(effective_engine, args.iris.as_deref())?;
            let offer = loaded.build()?;
            #[cfg(target_os = "android")]
            if args.private_sockets.is_none()
                || (effective_engine == origami_qemu::ENGINE && args.admission.is_none())
            {
                return Err(
                    origami_core::facade::AndroidError::OrigamiCouldntCheckTheMemoryAvailable
                        .text()
                        .into(),
                );
            }
            if let Some(encoded) = args.admission.as_deref() {
                let expected: AndroidLaunchContract = serde_json::from_str(encoded)?;
                verify_android_launch_contract(&expected, machines, file).map_err(|_| {
                    origami_core::facade::AndroidError::TheMachinesSettingsChangedWhileOrigami
                        .text()
                })?;
            }
            if effective_engine == origami_iris::ENGINE {
                refuse_qemu_clock(args.icount.is_some(), args.rtc.as_deref())?;
                let mut file = file.clone();
                file.record_processor(&offer);
                let file = &file;
                let display = args.display.resolve(file.has_display())?;
                if let Some(bin) = &iris_bin {
                    return serve_external_iris(
                        &dir,
                        &loaded.file,
                        file,
                        bin,
                        display,
                        &args.started_by,
                        false,
                        args.hold,
                        args.no_audio,
                        args.ephemeral,
                        args.ephemeral_dir.as_deref(),
                        args.prom_only,
                        args.gdb,
                        &args.engine_args,
                    );
                }
                let shared = matches!(display, runtime::Display::Shm { .. });
                return serve_iris(
                    &dir,
                    None,
                    &args.started_by,
                    ServeOptions {
                        foreground: false,
                        hold: args.hold,
                        display: shared,
                        no_audio: args.no_audio,
                        ephemeral: args.ephemeral,
                        ephemeral_dir: args.ephemeral_dir.clone(),
                        planned: false,
                        runner: args.runner_options(),
                    },
                );
            }
            let display = args.display.resolve(file.has_display())?;
            let exit = origami_host::serve(origami_host::ServeArgs {
                rt: &rt,
                machines,
                dir: &dir,
                file,
                build: &offer,
                display,
                once: &args.engine_args,
                started_by: &args.started_by,
                foreground: false,
                interrupt: Some(origami_qemu::interrupt::Interrupt::catch()),
                options: runtime::LaunchOptions {
                    hold: args.hold,
                    no_audio: args.no_audio,
                    ephemeral: args.ephemeral,
                    ephemeral_dir: args.ephemeral_dir.clone(),
                    prom_only: args.prom_only,
                    rtc: args.rtc.clone(),
                    icount: args.icount,
                    pcap_file: args.pcap.clone(),
                    gdb_port: args.gdb,
                    foreground: false,
                    runner: args.runner_options(),
                },
            })?;
            if !exit.success() {
                return Err(format!("QEMU exited with {exit}").into());
            }
        }
        Action::Stop(args) => {
            let target = resolve_target(machine_arg, json_out)?;
            let dir = &target.control_dir;
            let no_record = control::read(dir).is_err_and(|e| {
                e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            });
            let cancelled = if !args.halt && no_record && control::is_locked(dir)? {
                Some(runtime::cancel_start(dir)?)
            } else {
                None
            };
            if args.halt {
                if !control::is_locked(dir)? {
                    emit(&Report::one("not running"), json_out);
                } else {
                    origami_host::client::halt(dir, Duration::from_millis(args.timeout_ms))?;
                    emit(&Report::one("stopped"), json_out);
                }
            } else if no_record && cancelled.is_none() {
                emit(&Report::one("not running"), json_out);
            } else if cancelled == Some(runtime::StartCancel::Edited) {
                return Err("the machine is being changed; try again when that is done".into());
            } else if cancelled == Some(runtime::StartCancel::Cancelled) {
                emit(&Report::one("stopped"), json_out);
            } else {
                if args.force {
                    origami_host::client::force_stop(dir)?;
                } else {
                    origami_host::client::stop(dir)?;
                }
                emit(&Report::one("stopped"), json_out);
            }
        }
        Action::Reset => {
            let target = resolve_target(machine_arg, json_out)?;
            origami_host::client::reset(&target.control_dir)?;
            emit(&Report::one("reset"), json_out);
        }
        Action::Pause => {
            let target = resolve_target(machine_arg, json_out)?;
            origami_host::client::pause(&target.control_dir)?;
            emit(&Report::one("paused"), json_out);
        }
        Action::Resume => {
            let target = resolve_target(machine_arg, json_out)?;
            origami_host::client::resume(&target.control_dir)?;
            emit(&Report::one("resumed"), json_out);
        }
        Action::Console { line } => {
            let target = resolve_target(machine_arg, json_out)?;
            origami_host::client::console_line(&target.control_dir, line.as_deref().unwrap_or(""))?;
        }
        Action::Ssh(args) => {
            let target = resolve_target(machine_arg, json_out)?;
            let Some(status) = origami_host::client::status_json(&target.control_dir)? else {
                return Err("machine is not running".into());
            };
            let host_port = find_ssh_host_port(&status, args.port).ok_or_else(|| {
                format!(
                    "no TCP port forward to guest port {} is configured; run `origami net forward add ssh {}`",
                    args.port, args.port
                )
            })?;
            let dest = match &args.user {
                Some(u) => format!("{u}@127.0.0.1"),
                None => "127.0.0.1".into(),
            };
            let status = std::process::Command::new("ssh")
                .args([
                    "-o",
                    "StrictHostKeyChecking=no",
                    "-o",
                    "UserKnownHostsFile=/dev/null",
                    "-p",
                ])
                .arg(host_port.to_string())
                .arg(&dest)
                .args(&args.command)
                .status()?;
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
        Action::Logs(args) => {
            let target = resolve_target(machine_arg, json_out)?;
            read_logs(
                &target.control_dir,
                &args.stream,
                args.lines,
                args.follow,
                json_out,
            )?;
        }
        Action::Config { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            let dir = &target.dir;
            match action {
                ConfigAction::Show => match origami_core::show(engines.of(dir), dir) {
                    Ok(report) => emit(&report, json_out),
                    Err(incomplete) => {
                        emit(&incomplete.report, json_out);
                        return Err(incomplete.error);
                    }
                },
                ConfigAction::Set {
                    engine,
                    processor,
                    cpus_per_node,
                    memory_per_node,
                    console,
                    rtc,
                    settings,
                } => {
                    let mut report = Report::default();
                    let mut chosen = None;
                    if let Some(choice) = engine {
                        let current = origami_machine::read_machine(dir)?.engine.id;
                        if choice.as_str() != current {
                            let all = engines.all();
                            let wanted = Some(choice.as_str());
                            let put = origami_core::put_on_engine(&all, dir, wanted, &[])
                                .map_err(engines::with_hints)?;
                            let put = chosen.insert(put);
                            let name = origami_core::facade::engine_name(choice.as_str());
                            report.result(format!("runs on {name}"));
                            for difference in &put.differences {
                                report.detail(difference.message.clone());
                            }
                        }
                    }
                    let mut changes = vec![];
                    if processor.is_some() || cpus_per_node.is_some() {
                        changes.push(Change::SetProcessor {
                            module: processor,
                            cpus_per_node,
                        });
                    }
                    changes.extend(memory_per_node.map(Change::SetMemory));
                    if let Some(port) = console {
                        let selected = if port == "default" { None } else { Some(port) };
                        changes.push(Change::SetConsole(selected));
                    }
                    if let Some(value) = rtc {
                        let selected = if value == "default" {
                            None
                        } else {
                            Some(value)
                        };
                        changes.push(Change::SetRtc(selected));
                    }
                    if !settings.is_empty() {
                        let mut named = BTreeMap::new();
                        for (name, value) in settings {
                            if named.insert(name.clone(), value).is_some() {
                                return Err(format!("--set {name} given twice").into());
                            }
                        }
                        changes.push(Change::SetSettings(named));
                    }
                    if !changes.is_empty() {
                        report.extend(origami_core::apply_changes(engines.of(dir), dir, &changes)?);
                    } else if chosen.is_none() {
                        report.result("no changes");
                    }
                    chosen.iter_mut().for_each(origami_core::Chosen::keep);
                    emit(&report, json_out);
                }
                ConfigAction::Modules(args) => {
                    let change = args.change();
                    let report = match change.edits.is_empty() {
                        true => origami_core::module_list(engines.of(dir), dir)?,
                        false => origami_core::apply_change(
                            engines.of(dir),
                            dir,
                            &Change::EditModules(change),
                        )?,
                    };
                    emit(&report, json_out);
                }
                ConfigAction::Nvram { action } => match action {
                    None => emit(
                        &origami_core::nvram_read(engines.of(dir), dir, None)?,
                        json_out,
                    ),
                    Some(NvramAction::Get { name }) => emit(
                        &origami_core::nvram_read(engines.of(dir), dir, Some(&name))?,
                        json_out,
                    ),
                    Some(NvramAction::Set { settings }) => emit(
                        &origami_core::apply_change(
                            engines.of(dir),
                            dir,
                            &Change::SetNvram(settings),
                        )?,
                        json_out,
                    ),
                },
                ConfigAction::Validate => {
                    let report = origami_core::validate(engines.of(dir), dir);
                    emit(&report.map_err(engines::with_hints)?, json_out);
                }
                ConfigAction::Upgrade { prom, io_prom } => {
                    match origami_core::upgrade(
                        engines.of(dir),
                        dir,
                        prom.as_deref(),
                        io_prom.as_deref(),
                    ) {
                        Ok(report) => emit(&report, json_out),
                        Err(incomplete) => {
                            emit(&incomplete.report, json_out);
                            return Err(incomplete.error);
                        }
                    }
                }
            }
        }
        Action::Drive { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            let dir = &target.dir;
            match action {
                DriveAction::Ls => {
                    let loaded = origami_core::open(engines.of(dir), dir)?;
                    let offer = loaded.build()?;
                    if json_out {
                        let drives: Vec<Value> = loaded
                            .file
                            .drive
                            .iter()
                            .map(|d| {
                                json!({
                                    "name": d.name,
                                    "kind": d.kind,
                                    "bus": offer.scsi_bus_name(d.bus),
                                    "target": d.target,
                                    "image": d.image,
                                    "overlay": d.overlay,
                                })
                            })
                            .collect();
                        emit_json(&json!({ "drives": drives }));
                    } else {
                        for d in &loaded.file.drive {
                            println!(
                                "{}: {} at {}:{} ({})",
                                d.name,
                                d.kind,
                                offer.scsi_bus_name(d.bus),
                                d.target,
                                d.image
                            );
                        }
                    }
                }
                DriveAction::Create { size } => {
                    change(
                        &engines,
                        dir,
                        Change::CreateDisk { size_mib: size },
                        json_out,
                    )?;
                }
                DriveAction::Attach {
                    file,
                    kind,
                    target: address,
                    overlay,
                    vendor,
                    product,
                    serial,
                    vendor_specific,
                } => {
                    change(
                        &engines,
                        dir,
                        Change::AttachDrive(DriveRequest {
                            file,
                            kind: kind.into(),
                            bus: address.bus,
                            target: address.target,
                            overlay,
                            vendor,
                            product,
                            serial,
                            vendor_specific,
                        }),
                        json_out,
                    )?;
                }
                DriveAction::Fold { name } => {
                    eprintln!("Writing {name} to a new image. A large disk takes minutes.");
                    change(&engines, dir, Change::FoldDrive(name), json_out)?;
                }
                DriveAction::Detach { name } => {
                    change(&engines, dir, Change::DetachDrive(name), json_out)?;
                }
                DriveAction::Load {
                    first,
                    second,
                    drive,
                    from,
                    format,
                    volume_id,
                } => {
                    if let Some(src) = from {
                        if second.is_some() {
                            return Err("do not pass both FILE and --from".into());
                        }
                        if first.is_some() && drive.is_some() {
                            return Err(
                                "specify the drive either positionally or with --drive, not both"
                                    .into(),
                            );
                        }
                        let drive_name = drive.or(first);
                        let res = origami_host::client::drive_load_from(
                            &target.control_dir,
                            &src,
                            drive_name.as_deref(),
                            format.map(|f| f.as_str()),
                            volume_id.as_deref(),
                        )?;
                        if json_out {
                            emit_json(&res);
                        } else {
                            emit(
                                &Report::one(format!(
                                    "loaded {} as {} into {}",
                                    src.display(),
                                    res["format"].as_str().unwrap_or("media"),
                                    res["drive"].as_str().unwrap_or("default"),
                                )),
                                false,
                            );
                        }
                    } else {
                        if format.is_some() || volume_id.is_some() {
                            return Err("--format and --volume-id require --from".into());
                        }
                        let (drive_name, file) = match (first, second, drive) {
                            (Some(drv), Some(file), None) => (Some(drv), file),
                            (Some(file), None, drv) => (drv, PathBuf::from(file)),
                            (Some(_), Some(_), Some(_)) => {
                                return Err("specify the drive either positionally or with --drive, not both".into());
                            }
                            (None, _, _) => {
                                return Err("pass a media FILE or --from <HOST_PATH>".into());
                            }
                        };
                        let abs = dunce::canonicalize(&file).unwrap_or_else(|_| file.clone());
                        origami_host::client::drive_load(
                            &target.control_dir,
                            &abs,
                            drive_name.as_deref(),
                        )?;
                        emit(&Report::one(format!("loaded {}", file.display())), json_out);
                    }
                }
                DriveAction::Eject {
                    drive_pos,
                    drive,
                    extract,
                } => {
                    if drive_pos.is_some() && drive.is_some() {
                        return Err(
                            "specify the drive either positionally or with --drive, not both"
                                .into(),
                        );
                    }
                    let drive_name = drive.or(drive_pos);
                    if let Some(extract_dir) = extract {
                        origami_host::client::drive_eject_extract(
                            &target.control_dir,
                            drive_name.as_deref(),
                            &extract_dir,
                        )?;
                        emit(
                            &Report::one(format!(
                                "ejected and extracted to {}",
                                extract_dir.display()
                            )),
                            json_out,
                        );
                    } else {
                        origami_host::client::drive_eject(
                            &target.control_dir,
                            drive_name.as_deref(),
                        )?;
                        emit(&Report::one("ejected"), json_out);
                    }
                }
            }
        }
        Action::Net { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            let dir = &target.dir;
            match action {
                NetAction::Set {
                    mode,
                    endpoint,
                    interface,
                    share_address,
                    subnet,
                    mac,
                } => change(
                    &engines,
                    dir,
                    cli::network_change(mode, endpoint, interface, share_address, subnet, mac)?,
                    json_out,
                )?,
                NetAction::Forward { action } => match action {
                    ForwardAction::Ls => {
                        let file = origami_machine::read_machine(dir)?;
                        if json_out {
                            emit_json(&serde_json::to_value(&file.network.forward)?);
                        } else {
                            for f in &file.network.forward {
                                if f.host_port == 0 {
                                    println!(
                                        "{}: {} 127.0.0.1:ephemeral -> guest:{}",
                                        f.name, f.protocol, f.guest_port
                                    );
                                } else {
                                    println!(
                                        "{}: {} 127.0.0.1:{} -> guest:{}",
                                        f.name, f.protocol, f.host_port, f.guest_port
                                    );
                                }
                            }
                        }
                    }
                    ForwardAction::Add { name, spec } => {
                        change(
                            &engines,
                            dir,
                            Change::AddForward(origami_machine::PortForward {
                                name,
                                protocol: spec.protocol.as_str().into(),
                                host_port: spec.host_port,
                                guest_port: spec.guest_port,
                            }),
                            json_out,
                        )?;
                    }
                    ForwardAction::Rm { name } => {
                        change(&engines, dir, Change::RemoveForward(name), json_out)?;
                    }
                },
                NetAction::Pcap { output } => match output {
                    Some(path) => {
                        let file = std::fs::File::create(&path)?;
                        origami_host::client::stream_pcap(&target.control_dir, file)?;
                    }
                    None => {
                        let stdout = std::io::stdout();
                        origami_host::client::stream_pcap(&target.control_dir, stdout.lock())?;
                    }
                },
            }
        }
        Action::Share { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            let dir = &target.dir;
            match action {
                ShareAction::Ls => {
                    let file = origami_machine::read_machine(dir)?;
                    if json_out {
                        let list: Vec<Value> = file
                            .share
                            .iter()
                            .map(
                                |s| json!({ "name": s.name, "path": s.path.display().to_string() }),
                            )
                            .collect();
                        emit_json(&json!({ "shares": list }));
                    } else {
                        for s in &file.share {
                            println!("{}: {}", s.name, s.path.display());
                        }
                    }
                }
                ShareAction::Add { name, host_dir } => {
                    change(&engines, dir, Change::AddShare { name, host_dir }, json_out)?;
                }
                ShareAction::Rm { name } => {
                    change(&engines, dir, Change::RemoveShare(name), json_out)?;
                }
            }
        }
        Action::Serial { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            match action {
                SerialAction::Ls => {
                    if let Ok(live) = origami_host::client::serial_list(&target.control_dir) {
                        if json_out {
                            emit_json(&live);
                        } else if let Some(arr) = live["lines"].as_array() {
                            for l in arr {
                                let name = l["name"].as_str().unwrap_or("");
                                let primary = if l["primary"].as_bool().unwrap_or(false) {
                                    " (console)"
                                } else {
                                    ""
                                };
                                let bound = l["bound_socket"]["socket"]
                                    .as_str()
                                    .map(|s| format!(" -> {s}"))
                                    .unwrap_or_default();
                                println!("{name}{primary}{bound}");
                            }
                        }
                        return Ok(());
                    }
                    let loaded = origami_core::open(engines.of(&target.dir), &target.dir)?;
                    let offer = loaded.build()?;
                    let default_line = origami_machine::serial::default_console(&offer)?;
                    let active = loaded
                        .file
                        .machine
                        .console
                        .as_deref()
                        .unwrap_or(default_line);
                    let choices = origami_machine::serial::console_choices(&offer);
                    if json_out {
                        let lines: Vec<Value> = choices
                            .iter()
                            .map(|p| json!({ "name": p.name, "primary": p.primary, "active": p.name == active }))
                            .collect();
                        emit_json(
                            &json!({ "active": active, "default": default_line, "lines": lines }),
                        );
                    } else {
                        for port in &choices {
                            let mark = if port.name == active {
                                " (console)"
                            } else {
                                ""
                            };
                            println!("{}{mark}", port.name);
                        }
                    }
                }
                SerialAction::Read { line, since, max } => {
                    let data = origami_host::client::serial_read_line(
                        &target.control_dir,
                        line.as_deref().unwrap_or(""),
                        since,
                        max,
                    )?;
                    if json_out {
                        emit_json(&data);
                    } else if let Some(text) = data["data"].as_str() {
                        print!("{text}");
                        let _ = std::io::stdout().flush();
                    }
                }
                SerialAction::Send {
                    mut data,
                    enter,
                    line,
                } => {
                    if enter {
                        data.push('\r');
                    }
                    origami_host::client::serial_send_line(
                        &target.control_dir,
                        line.as_deref().unwrap_or(""),
                        &data,
                    )?;
                    emit(&Report::one("sent"), json_out);
                }
                SerialAction::Wait {
                    patterns,
                    line,
                    timeout_ms,
                    since,
                } => {
                    let data = origami_host::client::serial_wait_line(
                        &target.control_dir,
                        line.as_deref().unwrap_or(""),
                        patterns,
                        timeout_ms,
                        since,
                    )?;
                    if json_out {
                        emit_json(&data);
                    } else if let Some(offset) = data["offset"].as_u64() {
                        match data["pattern"].as_str() {
                            Some(pattern) => println!("matched at offset {offset}: {pattern}"),
                            // An earlier runner, asked by an earlier client.
                            None => println!("matched at offset {offset}"),
                        }
                    }
                }
                SerialAction::Put {
                    local,
                    remote,
                    line,
                    encoding,
                    gzip,
                } => {
                    let enc = match encoding {
                        SerialEncodingArg::Auto => origami_host::serial_xfer::SerialEncoding::Auto,
                        SerialEncodingArg::Uuencode => {
                            origami_host::serial_xfer::SerialEncoding::Uuencode
                        }
                        SerialEncodingArg::Base64 => {
                            origami_host::serial_xfer::SerialEncoding::Base64
                        }
                    };
                    let res = origami_host::client::serial_put(
                        &target.control_dir,
                        line.as_deref().unwrap_or(""),
                        &local,
                        &remote,
                        enc,
                        gzip,
                    )?;
                    if json_out {
                        emit_json(&json!({
                            "local": local.display().to_string(),
                            "remote": remote,
                            "crc": res.crc,
                            "bytes": res.bytes,
                            "encoding": res.encoding.as_str(),
                            "gzip": res.gzip,
                        }));
                    } else {
                        emit(
                            &Report::one(format!(
                                "sent {} -> {} ({} bytes, cksum {} {})",
                                local.display(),
                                remote,
                                res.bytes,
                                res.crc,
                                res.bytes
                            )),
                            false,
                        );
                    }
                }
                SerialAction::Get {
                    remote,
                    local,
                    line,
                    encoding,
                    gzip,
                } => {
                    let enc = match encoding {
                        SerialEncodingArg::Auto => origami_host::serial_xfer::SerialEncoding::Auto,
                        SerialEncodingArg::Uuencode => {
                            origami_host::serial_xfer::SerialEncoding::Uuencode
                        }
                        SerialEncodingArg::Base64 => {
                            origami_host::serial_xfer::SerialEncoding::Base64
                        }
                    };
                    let res = origami_host::client::serial_get(
                        &target.control_dir,
                        line.as_deref().unwrap_or(""),
                        &remote,
                        &local,
                        enc,
                        gzip,
                    )?;
                    if json_out {
                        emit_json(&json!({
                            "remote": remote,
                            "local": local.display().to_string(),
                            "crc": res.crc,
                            "bytes": res.bytes,
                            "encoding": res.encoding.as_str(),
                            "gzip": res.gzip,
                        }));
                    } else {
                        emit(
                            &Report::one(format!(
                                "fetched {} -> {} ({} bytes, cksum {} {})",
                                remote,
                                local.display(),
                                res.bytes,
                                res.crc,
                                res.bytes
                            )),
                            false,
                        );
                    }
                }
            }
        }
        Action::Port { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            match action {
                PortAction::Ls => {
                    if let Ok(live) = origami_host::client::port_list(&target.control_dir) {
                        if json_out {
                            emit_json(&live);
                        } else if let Some(arr) = live["ports"].as_array() {
                            for p in arr {
                                println!(
                                    "{}: {} ({})",
                                    p["name"].as_str().unwrap_or(""),
                                    p["socket"].as_str().unwrap_or(""),
                                    p["protocol"].as_str().unwrap_or("raw"),
                                );
                            }
                        }
                    } else {
                        let file = origami_machine::read_machine(&target.dir)?;
                        if json_out {
                            emit_json(&json!({ "ports": file.port }));
                        } else {
                            for p in &file.port {
                                println!("{}: {} ({})", p.name, p.socket, p.protocol);
                            }
                        }
                    }
                }
                PortAction::Bind {
                    port,
                    socket,
                    protocol,
                } => {
                    let proto = protocol.as_str();
                    if origami_host::client::running(&target.control_dir)?.is_some() {
                        let res = origami_host::client::port_bind(
                            &target.control_dir,
                            &port,
                            &socket,
                            proto,
                        )?;
                        if json_out {
                            emit_json(&res);
                        } else {
                            println!("bound {port} -> {socket} ({proto})");
                        }
                    } else {
                        change(
                            &engines,
                            &target.dir,
                            Change::BindPort(origami_machine::PortBinding {
                                name: port,
                                socket,
                                protocol: proto.into(),
                            }),
                            json_out,
                        )?;
                    }
                }
                PortAction::Unbind { port } => {
                    if origami_host::client::running(&target.control_dir)?.is_some() {
                        let res = origami_host::client::port_unbind(&target.control_dir, &port)?;
                        if json_out {
                            emit_json(&res);
                        } else {
                            println!("unbound {port}");
                        }
                    } else {
                        change(&engines, &target.dir, Change::UnbindPort(port), json_out)?;
                    }
                }
            }
        }
        Action::Guest { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            match action {
                GuestAction::State { line } => {
                    let data = origami_host::client::guest_state(
                        &target.control_dir,
                        line.as_deref().unwrap_or(""),
                    )?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        let st = data["state"].as_str().unwrap_or("unknown");
                        let matched = data["matched_line"].as_str().unwrap_or("");
                        if matched.is_empty() {
                            println!("{st}");
                        } else {
                            println!("{st}: {matched}");
                        }
                    }
                }
                GuestAction::Boot {
                    to,
                    user,
                    password,
                    line,
                    timeout_ms,
                    take_lease,
                } => {
                    let data = origami_host::client::guest_boot(
                        &target.control_dir,
                        to.as_str(),
                        Some(&user),
                        password.as_deref(),
                        line.as_deref().unwrap_or(""),
                        timeout_ms,
                        take_lease,
                    )?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        let st = data["state"].as_str().unwrap_or("unknown");
                        println!("guest reached {st}");
                        if let Some(warning) = data["warning"].as_str() {
                            eprintln!("origami: warning: {warning}");
                        }
                    }
                }
                GuestAction::Exec {
                    command,
                    script,
                    user,
                    password,
                    line,
                    timeout_ms,
                    take_lease,
                } => {
                    let cmd = match (command, script) {
                        (Some(c), None) => c,
                        (None, Some(path)) => std::fs::read_to_string(&path)
                            .map_err(|e| format!("read script {}: {e}", path.display()))?,
                        _ => return Err("provide either COMMAND or --script FILE".into()),
                    };
                    let data = origami_host::client::guest_exec(
                        &target.control_dir,
                        &cmd,
                        Some(&user),
                        password.as_deref(),
                        line.as_deref().unwrap_or(""),
                        timeout_ms,
                        take_lease,
                    )?;
                    let rc = data["exit_code"].as_i64().unwrap_or(1) as i32;
                    if json_out {
                        emit_json(&data);
                    } else if let Some(stdout) = data["stdout"].as_str() {
                        print!("{stdout}");
                        let _ = std::io::stdout().flush();
                    }
                    if rc != 0 {
                        return Err(format!("guest command exited with status {rc}").into());
                    }
                }
                GuestAction::Cp {
                    src,
                    dst,
                    via,
                    line,
                    take_lease,
                } => {
                    let spec = guest_interact::parse_guest_cp(&src, &dst)?;
                    let data = match spec {
                        guest_interact::GuestPathSpec::Push { local, remote } => {
                            origami_host::client::guest_cp_put(
                                &target.control_dir,
                                Path::new(&local),
                                &remote,
                                via.as_str(),
                                line.as_deref().unwrap_or(""),
                                take_lease,
                            )?
                        }
                        guest_interact::GuestPathSpec::Pull { remote, local } => {
                            origami_host::client::guest_cp_get(
                                &target.control_dir,
                                &remote,
                                Path::new(&local),
                                via.as_str(),
                                line.as_deref().unwrap_or(""),
                                take_lease,
                            )?
                        }
                    };
                    if json_out {
                        emit_json(&data);
                    } else {
                        let transport = data["transport"].as_str().unwrap_or("unknown");
                        let bytes = data["bytes"].as_u64().unwrap_or(0);
                        println!("copied {src} -> {dst} ({bytes} bytes via {transport})");
                    }
                }
                GuestAction::Interact {
                    scenario,
                    line,
                    take_lease,
                } => {
                    let text = std::fs::read_to_string(&scenario)
                        .map_err(|e| format!("read scenario {}: {e}", scenario.display()))?;
                    let steps = guest_interact::parse_scenario(&text)?;
                    let report = guest_interact::run_scenario(
                        &target.control_dir,
                        &steps,
                        line.as_deref().unwrap_or(""),
                        take_lease,
                    );
                    let ok = report["ok"].as_bool().unwrap_or(false);
                    if json_out {
                        emit_json(&report);
                    } else if let Some(arr) = report["steps"].as_array() {
                        for step in arr {
                            let idx = step["index"].as_u64().unwrap_or(0);
                            let kind = step["kind"].as_str().unwrap_or("step");
                            let passed = step["ok"].as_bool().unwrap_or(false);
                            let ms = step["elapsed_ms"].as_u64().unwrap_or(0);
                            if passed {
                                println!("step {idx} ({kind}): ok ({ms} ms)");
                            } else {
                                let err = step["error"].as_str().unwrap_or("failed");
                                println!("step {idx} ({kind}): FAILED ({ms} ms) — {err}");
                            }
                        }
                    }
                    if !ok {
                        return Err("guest interact scenario failed".into());
                    }
                }
            }
        }
        Action::Attach => {
            let target = resolve_target(machine_arg, json_out)?;
            let (viewer, sock) = vnc::attach(&target.dir, &target.control_dir)?;
            if json_out {
                emit_json(&json!({
                    "ok": true,
                    "viewer": viewer.display().to_string(),
                    "display_socket": sock.display().to_string(),
                    "machine": target.dir.display().to_string(),
                    "detached": true,
                }));
            }
        }
        Action::Vnc { listen, head } => {
            let target = resolve_target(machine_arg, json_out)?;
            vnc::serve_vnc(&target.control_dir, &listen, head, |addr, sock| {
                if json_out {
                    emit_json(&json!({
                        "listen": addr.to_string(),
                        "display_socket": sock.display().to_string(),
                        "head": head,
                    }));
                } else {
                    println!("VNC listening on {addr} (bridging {}; Ctrl-C detaches without stopping the VM)", sock.display());
                }
            })?;
        }
        Action::Screen { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            match action {
                ScreenAction::Shot {
                    output,
                    head,
                    crop,
                    max_width,
                } => {
                    if json_out && output.is_none() {
                        return Err("--json requires --output for screen shot".into());
                    }
                    let png = origami_host::client::screen_shot(
                        &target.control_dir,
                        head,
                        crop.as_deref(),
                        max_width,
                    )?;
                    match output {
                        Some(path) => {
                            if let Some(parent) =
                                path.parent().filter(|p| !p.as_os_str().is_empty())
                            {
                                std::fs::create_dir_all(parent)?;
                            }
                            std::fs::write(&path, &png)?;
                            if json_out {
                                emit_json(&json!({
                                    "ok": true,
                                    "output": path.display().to_string(),
                                    "bytes": png.len(),
                                    "head": head,
                                }));
                            } else {
                                println!("wrote {} bytes to {}", png.len(), path.display());
                            }
                        }
                        None => {
                            let stdout = std::io::stdout();
                            let mut lock = stdout.lock();
                            lock.write_all(&png)?;
                            lock.flush()?;
                        }
                    }
                }
                ScreenAction::Pixel { x, y, head } => {
                    let data = origami_host::client::screen_pixel(&target.control_dir, head, x, y)?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        println!(
                            "rgb({},{},{}) hash={}",
                            data["r"],
                            data["g"],
                            data["b"],
                            data["frame_hash"].as_str().unwrap_or("")
                        );
                    }
                }
                ScreenAction::Wait {
                    head,
                    quiet_ms,
                    timeout_ms,
                    golden,
                    max_diff,
                } => {
                    let golden_b64 = golden
                        .map(|path| -> Result<String> {
                            let bytes = std::fs::read(&path)
                                .map_err(|e| format!("read golden {}: {e}", path.display()))?;
                            Ok(origami_host::serial_xfer::encode_base64(&bytes))
                        })
                        .transpose()?;
                    let data = origami_host::client::screen_wait(
                        &target.control_dir,
                        head,
                        quiet_ms,
                        timeout_ms,
                        golden_b64.as_deref(),
                        max_diff,
                    )?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        let stable = data["stable"].as_bool().unwrap_or(false);
                        let matched = data["matched"].as_bool().unwrap_or(false);
                        let hash = data["frame_hash"].as_str().unwrap_or("");
                        let elapsed = data["elapsed_ms"].as_u64().unwrap_or(0);
                        if let Some(diff) = data["diff"].as_f64() {
                            println!("stable={stable} matched={matched} diff={diff:.6} hash={hash} elapsed={elapsed}ms");
                        } else {
                            println!("stable={stable} hash={hash} elapsed={elapsed}ms");
                        }
                    }
                    let ok = data["stable"].as_bool().unwrap_or(false)
                        || data["matched"].as_bool().unwrap_or(false);
                    if !ok {
                        return Err("screen wait timed out".into());
                    }
                }
            }
        }
        Action::Input { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            let (head, step) = match action {
                InputAction::Key { key, hold_ms, head } => (
                    head,
                    json!({ "action": "key", "key": key, "hold_ms": hold_ms }),
                ),
                InputAction::Type { text, head } => {
                    (head, json!({ "action": "type", "text": text }))
                }
                InputAction::Move {
                    x,
                    y,
                    relative,
                    head,
                } => {
                    let step = if relative {
                        json!({ "action": "move", "dx": x, "dy": y })
                    } else {
                        json!({ "action": "move", "x": x, "y": y })
                    };
                    (head, step)
                }
                InputAction::Button {
                    state,
                    button,
                    head,
                } => (
                    head,
                    json!({
                        "action": "button",
                        "button": button,
                        "down": state == ButtonState::Down,
                    }),
                ),
                InputAction::Click {
                    x,
                    y,
                    button,
                    hold_ms,
                    head,
                } => {
                    let mut step =
                        json!({ "action": "click", "button": button, "hold_ms": hold_ms });
                    if let (Some(x), Some(y)) = (x, y) {
                        step["x"] = json!(x);
                        step["y"] = json!(y);
                    }
                    (head, step)
                }
                InputAction::Drag {
                    x1,
                    y1,
                    x2,
                    y2,
                    button,
                    head,
                } => (
                    head,
                    json!({
                        "action": "drag",
                        "from_x": x1,
                        "from_y": y1,
                        "to_x": x2,
                        "to_y": y2,
                        "button": button,
                    }),
                ),
            };
            let data = origami_host::client::input(&target.control_dir, head, &[step])?;
            if json_out {
                emit_json(&data);
            } else {
                let n = data["events_sent"].as_u64().unwrap_or(0);
                println!("sent {n} input event(s)");
            }
        }
        Action::Debug { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            match action {
                DebugAction::Sym { .. } => unreachable!(),
                DebugAction::Status => {
                    let data = origami_host::client::debug_status(&target.control_dir)?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        let running = data["running"].as_bool().unwrap_or(false);
                        let arch = data["arch"].as_str().unwrap_or("unknown");
                        let gdb = data["gdb_port"]
                            .as_u64()
                            .map_or_else(|| "off".into(), |p| p.to_string());
                        println!(
                            "state={} arch={arch} gdb_port={gdb}",
                            if running { "running" } else { "paused" }
                        );
                        if let Some(cpus) = data["cpus"].as_array() {
                            for cpu in cpus {
                                let idx = cpu["index"].as_u64().unwrap_or(0);
                                let pc = cpu["pc"].as_str().unwrap_or("-");
                                let halted = cpu["halted"].as_bool().unwrap_or(false);
                                println!("  cpu {idx}: pc={pc} halted={halted}");
                            }
                        }
                    }
                }
                DebugAction::Pause => {
                    let data = origami_host::client::debug_pause(&target.control_dir)?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        println!("paused");
                    }
                }
                DebugAction::Resume => {
                    let data = origami_host::client::debug_resume(&target.control_dir)?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        println!("running");
                    }
                }
                DebugAction::Regs { cpu } => {
                    let data = origami_host::client::debug_regs(&target.control_dir, cpu)?;
                    if json_out {
                        emit_json(&data);
                    } else if let Some(raw) = data["raw"].as_str() {
                        println!("{raw}");
                    } else {
                        emit_json(&data);
                    }
                }
                DebugAction::Mem {
                    addr,
                    len,
                    physical,
                    cpu,
                    output,
                } => {
                    let parsed_addr = mcp::parse_u64_radix(&addr)
                        .ok_or_else(|| format!("invalid address '{addr}'"))?;
                    let space = if physical { "physical" } else { "virtual" };
                    let bytes = origami_host::client::debug_mem(
                        &target.control_dir,
                        cpu,
                        space,
                        parsed_addr,
                        len,
                    )?;
                    if let Some(path) = output {
                        std::fs::write(&path, &bytes)?;
                        if json_out {
                            emit_json(&json!({
                                "cpu": cpu,
                                "space": space,
                                "addr": format!("0x{parsed_addr:x}"),
                                "len": bytes.len(),
                                "output": path.display().to_string(),
                            }));
                        } else {
                            println!("wrote {} bytes to {}", bytes.len(), path.display());
                        }
                    } else if json_out {
                        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                        emit_json(&json!({
                            "cpu": cpu,
                            "space": space,
                            "addr": format!("0x{parsed_addr:x}"),
                            "len": bytes.len(),
                            "hex": hex,
                        }));
                    } else {
                        for (i, chunk) in bytes.chunks(16).enumerate() {
                            print!("{:08x}:", parsed_addr + (i * 16) as u64);
                            for b in chunk {
                                print!(" {b:02x}");
                            }
                            println!();
                        }
                    }
                }
                DebugAction::Tlb { addr, cpu } => {
                    let wanted = addr
                        .map(|addr| {
                            mcp::parse_u64_radix(&addr)
                                .ok_or_else(|| format!("invalid address '{addr}'"))
                        })
                        .transpose()?;
                    let mut data = origami_host::client::debug_translate(
                        &target.control_dir,
                        cpu,
                        wanted.unwrap_or(0),
                    )?;
                    if let Some(addr) = wanted {
                        origami_host::retain_tlb_entries_mapping(&mut data, addr);
                    }
                    if json_out {
                        emit_json(&data);
                    } else if let Some(raw) = data["raw"].as_str() {
                        println!("{raw}");
                    } else {
                        emit_json(&data);
                    }
                }
                DebugAction::Jit => {
                    let data = origami_host::client::debug_jit(&target.control_dir)?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        let storm = data["storm"].as_bool().unwrap_or(false);
                        println!("storm={storm}");
                        if let Some(raw) = data["raw"].as_str() {
                            println!("{raw}");
                        } else {
                            emit_json(&data);
                        }
                    }
                }
                DebugAction::Hang {
                    samples,
                    interval_ms,
                } => {
                    let data = origami_host::client::debug_hang(
                        &target.control_dir,
                        samples,
                        interval_ms,
                    )?;
                    if json_out {
                        emit_json(&data);
                    } else {
                        let verdict = data["verdict"].as_str().unwrap_or("unknown");
                        let distinct = data["distinct_pcs"].as_u64().unwrap_or(0);
                        let storm = data["storm"].as_bool().unwrap_or(false);
                        println!("verdict={verdict} distinct_pcs={distinct} storm={storm}");
                        if let Some(pcs) = data["pcs"].as_array() {
                            let list: Vec<&str> = pcs.iter().filter_map(Value::as_str).collect();
                            if !list.is_empty() {
                                println!("pcs: {}", list.join(", "));
                            }
                        }
                    }
                }
                DebugAction::Crash { elf, eframe, cpu } => {
                    let image = origami_debug::ElfImage::from_path(&elf)?;
                    let eframe_addr = eframe
                        .as_deref()
                        .map(|s| {
                            mcp::parse_u64_radix(s)
                                .ok_or_else(|| format!("invalid eframe address '{s}'"))
                        })
                        .transpose()?;
                    let report = origami_debug::decode_crash(&image, eframe_addr, |addr, len| {
                        origami_host::client::debug_mem(
                            &target.control_dir,
                            cpu,
                            "virtual",
                            addr,
                            len,
                        )
                        .map_err(|e| e.to_string())
                    })?;
                    if json_out {
                        emit_json(&json!({
                            "os": format!("{:?}", report.os_hint),
                            "log_text": report.log_text,
                            "resolved_epc": report.resolved_epc.as_ref().map(ToString::to_string),
                            "frame": report.frame.as_ref().map(|f| json!({
                                "sr": format!("0x{:x}", f.sr),
                                "cause": format!("0x{:x}", f.cause),
                                "epc": format!("0x{:x}", f.epc),
                                "badvaddr": format!("0x{:x}", f.badvaddr),
                                "sp": format!("0x{:x}", f.sp()),
                                "ra": format!("0x{:x}", f.ra()),
                            })),
                        }));
                    } else {
                        println!("os: {:?}", report.os_hint);
                        if let Some(frame) = &report.frame {
                            println!(
                                "epc=0x{:x} ({}) cause=0x{:x} sr=0x{:x} badvaddr=0x{:x}",
                                frame.epc,
                                report
                                    .resolved_epc
                                    .as_ref()
                                    .map_or_else(|| "unknown".into(), ToString::to_string),
                                frame.cause,
                                frame.sr,
                                frame.badvaddr,
                            );
                        }
                        if !report.log_text.is_empty() {
                            println!("{}", report.log_text);
                        }
                    }
                }
                DebugAction::Gdb { elf, print } => {
                    let port = origami_host::client::debug_gdb(&target.control_dir)?;
                    let target_cmd = format!("target remote 127.0.0.1:{port}");
                    let setup = gdb_setup(elf.is_some());
                    if print {
                        if json_out {
                            emit_json(&json!({
                                "gdb_port": port,
                                "connect": target_cmd,
                                "setup": setup,
                                "elf": elf.as_ref().map(|p| p.display().to_string()),
                            }));
                        } else {
                            for line in setup {
                                println!("{line}");
                            }
                            println!("{target_cmd}");
                        }
                        return Ok(());
                    }
                    let gdb_bin = mips_gdb(debugs_mips).ok_or(
                        "no gdb on PATH can debug MIPS; install gdb-multiarch, or pass --print \
                         and connect from another machine",
                    )?;
                    let mut cmd = std::process::Command::new(gdb_bin);
                    if let Some(path) = &elf {
                        cmd.arg(path);
                    }
                    for line in setup.iter().copied().chain([target_cmd.as_str()]) {
                        cmd.args(["-ex", line]);
                    }
                    let status = cmd.status()?;
                    if !status.success() {
                        std::process::exit(status.code().unwrap_or(1));
                    }
                }
                DebugAction::Raw { command, hmp } => {
                    let data = origami_host::client::debug_raw(&target.control_dir, &command, hmp)?;
                    if json_out {
                        emit_json(&data);
                    } else if let Some(out) = data["output"].as_str() {
                        print!("{out}");
                    } else {
                        emit_json(&data);
                    }
                }
            }
        }
        Action::Install { action } => {
            let target = resolve_target(machine_arg, json_out)?;
            let dir = &target.dir;
            match action {
                InstallAction::Init {
                    media_root,
                    mac,
                    profile,
                    release,
                } => {
                    if let Some(old) = profile.old_name() {
                        return Err(format!(
                            "--profile {old} is now --profile {}",
                            profile.as_str()
                        )
                        .into());
                    }
                    let init = InstallInit {
                        media_root,
                        mac,
                        release: release.as_str().into(),
                        profile: profile.as_str().into(),
                    };
                    emit(
                        &origami_core::install_init(engines.of(dir), dir, &init)?,
                        json_out,
                    );
                }
                InstallAction::Addon {
                    name,
                    source,
                    install: selections,
                    base,
                    dist,
                    media_root,
                } => {
                    let addon = InstallAddon {
                        name,
                        source,
                        install: selections,
                        base,
                        dist,
                        media_root,
                    };
                    emit(
                        &origami_core::install_addon(engines.of(dir), dir, &addon)?,
                        json_out,
                    );
                }
                InstallAction::Check { full, instigator } => {
                    emit(
                        &origami_core::install_check(engines.of(dir), dir, full, || {
                            if instigator.is_some()
                                || origami_machine::instigator::env_override().is_some()
                            {
                                origami_machine::instigator::locate(instigator.as_deref(), None)
                            } else {
                                rt.instigator().map(Path::to_path_buf)
                            }
                        })?,
                        json_out,
                    );
                }
                InstallAction::Serve { instigator } => {
                    let loaded = origami_core::open(engines.of(dir), dir)?;
                    let status = install::serve(
                        || {
                            if instigator.is_some()
                                || origami_machine::instigator::env_override().is_some()
                            {
                                origami_machine::instigator::locate(instigator.as_deref(), None)
                            } else {
                                Ok(rt.instigator()?.to_path_buf())
                            }
                        },
                        dir,
                        &loaded.file,
                    )?;
                    if !status.success() {
                        return Err(format!("Instigator exited with {status}").into());
                    }
                }
                InstallAction::Apply => {
                    let loaded = origami_core::open(engines.of(dir), dir)?;
                    install::apply(
                        &target.control_dir,
                        &loaded.file,
                        &|dir| {
                            let attached = InstallStart::Attached;
                            connect_install_console(dir, attached, Arc::new(|| false))
                        },
                        &mut std::io::stdout(),
                        false,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// The first gdb that `usable` accepts, preferring the multi-target build.
fn mips_gdb(usable: impl Fn(&str) -> bool) -> Option<&'static str> {
    ["gdb-multiarch", "gdb"].into_iter().find(|b| usable(b))
}

/// What gdb must be told before it connects. An ELF says it; without one gdb
/// assumes 32-bit registers and drops the connection with the guest paused.
fn gdb_setup(has_elf: bool) -> &'static [&'static str] {
    if has_elf {
        &[]
    } else {
        &[
            "set architecture mips:isa64",
            "set mips abi n64",
            "set endian big",
        ]
    }
}

/// A gdb built without MIPS fails to connect with an unreadable register error.
fn debugs_mips(gdb: &str) -> bool {
    std::process::Command::new(gdb)
        .args(["-nx", "-batch", "-ex", "set architecture mips"])
        .output()
        .is_ok_and(|out| out.status.success())
}

fn find_ssh_host_port(status: &Value, guest_port: u16) -> Option<u16> {
    if let Some(rules) = status["ports"]["forward_rules"].as_array() {
        for r in rules {
            if r["protocol"].as_str() == Some("tcp")
                && r["guest_port"].as_u64() == Some(guest_port as u64)
            {
                if let Some(hp) = r["host_port"].as_u64().filter(|&p| p > 0 && p <= 65535) {
                    return Some(hp as u16);
                }
            }
        }
    }
    let suffix = format!("->{guest_port}/tcp");
    if let Some(forwards) = status["ports"]["forwards"].as_array() {
        for entry in forwards.iter().filter_map(|v| v.as_str()) {
            if let Some(host) = entry.strip_suffix(&suffix) {
                if let Ok(hp) = host.parse::<u16>() {
                    if hp > 0 {
                        return Some(hp);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{cli, find_ssh_host_port, gdb_setup, mips_gdb, serve_runtime};
    use clap::Parser;
    use serde_json::json;

    fn serve_args(extra: &[&str]) -> cli::ServeArgs {
        let mut argv = vec!["origami", "serve", "/machines/octane"];
        argv.extend(extra);
        match cli::Cli::try_parse_from(argv).unwrap().command {
            Some(cli::Action::Serve(args)) => *args,
            _ => panic!("expected the Serve action"),
        }
    }

    #[test]
    fn a_gdb_that_cannot_debug_mips_is_passed_over() {
        assert_eq!(mips_gdb(|b| b == "gdb"), Some("gdb"));
        assert_eq!(mips_gdb(|_| true), Some("gdb-multiarch"));
        assert_eq!(mips_gdb(|_| false), None);
    }

    #[test]
    fn gdb_without_an_elf_is_told_the_guest_is_big_endian_64_bit() {
        assert_eq!(
            gdb_setup(false),
            [
                "set architecture mips:isa64",
                "set mips abi n64",
                "set endian big"
            ]
        );
        assert!(gdb_setup(true).is_empty());
    }

    #[test]
    fn a_release_digest_without_the_executable_paths_is_an_error() {
        let digest = "ab".repeat(32);
        let args = serve_args(&["--android-release-digest", &digest]);
        let error = serve_runtime(&args).unwrap_err().to_string();
        assert!(error.contains("required together"), "{error}");
    }

    #[test]
    fn the_paths_and_digest_together_make_a_runtime_that_forwards_both() {
        let digest = "ab".repeat(32);
        let args = serve_args(&[
            "--qemu-executable",
            "/q",
            "--qemu-img-executable",
            "/i",
            "--machine-init-executable",
            "/m",
            "--qemu-data",
            "/d",
            "--android-release-digest",
            &digest,
        ]);
        let runtime = serve_runtime(&args).unwrap();
        assert_eq!(runtime.release_digest(), Some(digest.as_str()));
    }

    #[test]
    fn find_ssh_host_port_reads_rules_and_falls_back_to_strings() {
        let structured = json!({
            "ports": {
                "forward_rules": [
                    { "name": "dns", "protocol": "udp", "host_port": 5353, "guest_port": 22 },
                    { "name": "ssh", "protocol": "tcp", "host_port": 41234, "guest_port": 22 }
                ],
                "forwards": ["5353->22/udp", "41234->22/tcp"]
            }
        });
        assert_eq!(find_ssh_host_port(&structured, 22), Some(41234));
        assert_eq!(find_ssh_host_port(&structured, 80), None);

        let fallback = json!({
            "ports": {
                "forwards": ["0->22/tcp", "55022->22/tcp", "60000->22/udp"]
            }
        });
        assert_eq!(find_ssh_host_port(&fallback, 22), Some(55022));
    }

    #[test]
    fn resolve_machine_dir_handles_single_and_multiple_ephemeral_sessions() {
        let base = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(base.path()).unwrap();
        let eph = |id: &str, state_dir: &str| origami_host::SessionInfo {
            id: id.into(),
            name: "octane".into(),
            engine: "qemu".into(),
            preset: "octane".into(),
            state: "running".into(),
            ports: Vec::new(),
            dir: dir.display().to_string(),
            pid: 123,
            ephemeral: true,
            state_dir: Some(state_dir.into()),
        };

        let none = super::resolve_machine_dir_with(
            dir.clone(),
            |_| false,
            |_| panic!("should not probe QMP when no ephemeral session matches"),
            Vec::new,
        )
        .unwrap();
        assert_eq!(none.dir, dir);
        assert_eq!(none.control_dir, dir);

        let one = super::resolve_machine_dir_with(
            dir.clone(),
            |_| false,
            |_| false,
            || vec![eph("eph1", "/run/state-1")],
        )
        .unwrap();
        assert_eq!(one.dir, dir);
        assert_eq!(one.control_dir, std::path::PathBuf::from("/run/state-1"));

        let err = super::resolve_machine_dir_with(
            dir.clone(),
            |_| false,
            |_| false,
            || vec![eph("eph1", "/run/state-1"), eph("eph2", "/run/state-2")],
        )
        .err()
        .unwrap()
        .to_string();
        assert!(err.contains("eph1") && err.contains("eph2"), "{err}");

        let persistent = super::resolve_machine_dir_with(
            dir.clone(),
            |_| true,
            |_| panic!("should not probe QMP when machine.lock is held"),
            || panic!("should not probe sessions when machine.lock is held"),
        )
        .unwrap();
        assert_eq!(persistent.control_dir, dir);
    }

    #[test]
    fn a_window_with_no_desktop_is_warned_about() {
        use super::{no_desktop_warning, runtime};
        let warns = |set: &str| no_desktop_warning(runtime::Display::Local, |name| name == set);
        assert_eq!(warns("").is_some(), cfg!(target_os = "linux"));
        assert_eq!(warns("WAYLAND_DISPLAY"), None);
        assert_eq!(warns("DISPLAY"), None);
        assert_eq!(no_desktop_warning(runtime::Display::None, |_| false), None);
    }
}
