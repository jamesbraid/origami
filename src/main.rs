mod cli;

use clap::Parser;
use cli::{Action, NvramAction};
use origami_core::facade::{connect_install_console, InstallStart};
use origami_core::{Change, DriveRequest, InstallAddon, InstallInit, Report, Status, Stream};
use origami_engine::Engine;
use origami_iris::{IrisEngine, ServeOptions};
use origami_machine::{control, graphics, install, shares, Result};
use origami_qemu::{runtime, verify_android_launch_contract, AndroidLaunchContract, QemuEngine};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

fn main() -> ExitCode {
    // Rust ignores SIGPIPE, so printing to a closed pipe such as
    // `origami machines | head` panics. Exit the way other Unix tools do.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    if std::env::args_os().any(|arg| arg.to_str().is_none()) {
        eprintln!("origami: arguments must be valid UTF-8");
        return ExitCode::FAILURE;
    }
    let cli = cli::Cli::parse();
    let action = if cli.version {
        Action::Version
    } else {
        cli.command.expect("Clap requires a command")
    };
    match command(action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("origami: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Print what an operation had to say, warnings on the error stream.
fn emit(report: &Report) {
    for (stream, text) in report.rendered() {
        match stream {
            Stream::Out => println!("{text}"),
            Stream::Err => eprintln!("{text}"),
        }
    }
}

/// The versions the apps show: the app, each engine this build has and Instigator.
fn version_report(rt: &runtime::Runtime) {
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
    print!("{}", origami_core::facade::version_text(&parts));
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

    /// The engine the machine in `dir` names; QEMU where the file cannot be
    /// read, so its own errors speak.
    fn of(&self, dir: &Path) -> &dyn Engine {
        match origami_machine::read_machine(dir) {
            Ok(file) if file.engine.id == origami_iris::ENGINE => &self.iris,
            _ => &self.qemu,
        }
    }

    /// The engine that offers `preset`.
    fn offering(&self, preset: &str) -> &dyn Engine {
        let offered = |engine: &dyn Engine| {
            engine
                .catalogue()
                .is_ok_and(|machines| origami_machine::preset(&machines, preset).is_ok())
        };
        if offered(&self.iris) {
            &self.iris
        } else {
            &self.qemu
        }
    }
}

/// Apply one edit to the machine in `dir` and print what it says.
fn change(engines: &Engines, dir: &Path, change: Change) -> Result<()> {
    let dir = origami_core::directory(dir)?;
    emit(&origami_core::apply_change(
        engines.of(&dir),
        &dir,
        &change,
    )?);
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
    use std::io::Write;
    origami_host::apply_host_tuning();
    let exit = origami_iris::runner::serve_with_options(dir, machine_file, started_by, options)?;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    origami_iris::runner::exit_now(if exit.success() { 0 } else { 1 })
}

#[cfg(not(feature = "iris"))]
fn serve_iris(_: &Path, _: Option<&Path>, _: &str, _: ServeOptions) -> Result<()> {
    Err("this origami was built without iris; rebuild it with --features iris".into())
}

/// The runtime a runner process serves with: the paths its parent passed, or the located product.
fn serve_runtime(args: &cli::ServeArgs) -> Result<runtime::Runtime> {
    Ok(
        match (
            &args.qemu_executable,
            &args.qemu_img_executable,
            &args.machine_init_executable,
            &args.qemu_data,
        ) {
            (Some(qemu), Some(img), Some(init), Some(data)) => {
                let runtime = runtime::Runtime::with_executables(
                    qemu.clone(),
                    img.clone(),
                    init.clone(),
                    data.clone(),
                    args.instigator_executable.clone(),
                );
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
            _ => return Err("all QEMU executable and data paths are required together".into()),
        },
    )
}

fn print_ps(sessions: &[origami_host::SessionInfo]) {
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
    let print_row = |cols: &[&str; 7]| {
        println!(
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {:<w5$}  {}",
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
        );
    };
    print_row(&headers);
    for row in &rows {
        let refs = [
            row[0].as_str(),
            row[1].as_str(),
            row[2].as_str(),
            row[3].as_str(),
            row[4].as_str(),
            row[5].as_str(),
            row[6].as_str(),
        ];
        print_row(&refs);
    }
}

fn command(action: Action) -> Result<()> {
    if matches!(action, Action::Ps) {
        print_ps(&origami_host::client::list_sessions()?);
        return Ok(());
    }
    let rt = match &action {
        Action::Serve(args) => serve_runtime(args)?,
        _ => runtime::Runtime::locate()?,
    };
    if matches!(action, Action::Version) {
        version_report(&rt);
        return Ok(());
    }
    let engines = Engines::new(&rt)?;
    match action {
        Action::Ps | Action::Version => unreachable!(),
        // The list is QEMU's. iris's machines are experimental: named, they
        // show and create like any other.
        Action::Machines { preset, all } => {
            let engine = preset
                .as_deref()
                .map_or(&engines.qemu as &dyn Engine, |p| engines.offering(p));
            print!("{}", origami_core::listing(engine, preset.as_deref(), all)?);
        }
        Action::Create(args) => {
            let spec = args.spec()?;
            emit(&origami_core::create(
                engines.offering(&args.preset),
                &spec,
            )?)
        }
        Action::Clone { src, dst, keep_mac } => {
            let src = origami_core::directory(&src)?;
            emit(&origami_core::clone_machine(
                engines.of(&src),
                &src,
                &dst,
                keep_mac,
            )?);
        }
        Action::Validate(args) => {
            let dir = origami_core::directory(&args.dir)?;
            emit(&origami_core::validate(engines.of(&dir), &dir)?);
        }
        Action::Upgrade { dir, prom, io_prom } => {
            let dir = origami_core::directory(&dir)?;
            match origami_core::upgrade(engines.of(&dir), &dir, prom.as_deref(), io_prom.as_deref())
            {
                Ok(report) => emit(&report),
                Err(incomplete) => {
                    emit(&incomplete.report);
                    return Err(incomplete.error);
                }
            }
        }
        Action::Show(args) => {
            let dir = origami_core::directory(&args.dir)?;
            match origami_core::show(engines.of(&dir), &dir) {
                Ok(report) => emit(&report),
                Err(incomplete) => {
                    emit(&incomplete.report);
                    return Err(incomplete.error);
                }
            }
        }
        Action::ShowCommand(args) => {
            let dir = origami_core::directory(&args.machine.dir)?;
            let loaded = origami_core::open(engines.of(&dir), &dir)?;
            let (machines, file) = (&loaded.catalogue, &loaded.file);
            if file.engine.id != origami_machine::model::QEMU_ENGINE {
                return Err(format!("{} machines have no QEMU command", file.engine.id).into());
            }
            let offer = loaded.offering()?;
            let display = args.display.resolve(!file.pipe.is_empty())?;
            let exe = rt.qemu();
            let ports = (!file.share.is_empty() && file.network.mode != "private")
                .then(shares::Ports::placeholder);
            let arguments =
                runtime::arguments_with(machines, &dir, file, offer, display, ports.as_ref())?;
            let mut arguments = arguments;
            arguments.splice(0..0, rt.data_arguments());
            runtime::append_extra_args(&mut arguments, file, &args.qemu_args)?;
            // One line, runnable as printed: one shell word per argument.
            print!("{}", runtime::shell_quote(&exe.display().to_string()));
            for arg in arguments {
                print!(" {}", runtime::shell_quote(&arg));
            }
            println!();
        }
        Action::Run(args) => {
            let dir = origami_core::directory(&args.launch.machine.dir)?;
            if !args.ephemeral {
                match origami_core::apply_first_boot(engines.of(&dir), &dir) {
                    Ok(report) => emit(&report),
                    Err(error) => {
                        eprintln!("warning: could not apply the first-boot settings: {error}")
                    }
                }
            }
            let loaded = origami_core::open(engines.of(&dir), &dir)?;
            let (machines, file) = (&loaded.catalogue, &loaded.file);
            let offer = loaded.offering()?;
            let display = args.launch.display.resolve(!file.pipe.is_empty())?;
            let iris = file.engine.id == origami_iris::ENGINE;
            if iris && !args.launch.qemu_args.is_empty() {
                return Err("--qemu-arg does not apply to an iris machine".into());
            }
            match display {
                runtime::Display::Vnc { port } => {
                    let servers = runtime::vnc_ports(machines, offer, file, port)?;
                    if servers.len() > 1 {
                        for (head, port) in servers {
                            println!("vnc 127.0.0.1:{port}: {} head {}", head.slot, head.head);
                        }
                    }
                }
                runtime::Display::Local => {
                    let heads = graphics::heads(machines, &offer.topology, &file.pipe);
                    if heads.len() > 1 {
                        println!("{} windows, one for each head", heads.len());
                    }
                }
                runtime::Display::Shm { .. }
                | runtime::Display::ShmV4 { .. }
                | runtime::Display::None => (),
            }
            if args.background {
                // The runner process warns into its log; say it here too.
                for warning in origami_machine::emu_id::running_twin_warnings(&dir, file) {
                    eprintln!("warning: {warning}");
                }
                let start = runtime::Start {
                    hold: args.hold,
                    no_audio: args.no_audio,
                    ephemeral: args.ephemeral,
                    prom_only: args.prom_only,
                    started_by: "cli",
                    runtime: None,
                    options: Default::default(),
                };
                // Ctrl-C cancels a start that is still waiting for QEMU.
                let interrupt = origami_qemu::interrupt::Interrupt::catch();
                let cancelled = origami_qemu::interrupt::raised;
                let started = runtime::start_background_ephemeral(
                    &std::env::current_exe()?,
                    &dir,
                    display,
                    &args.launch.qemu_args,
                    &start,
                    &cancelled,
                );
                drop(interrupt);
                let (pid, eph_dir) = started?;
                // A signal that came as the machine did still cancels the start.
                if origami_qemu::interrupt::raised() {
                    let stop_dir = eph_dir.as_deref().unwrap_or(&dir);
                    origami_host::client::force_stop(stop_dir)?;
                    return Err("the start was cancelled".into());
                }
                println!("running: pid {pid}");
                if let Some(eph_dir) = eph_dir {
                    println!("ephemeral: {}", eph_dir.display());
                }
            } else if iris {
                let shared = matches!(display, runtime::Display::Shm { .. });
                serve_iris(
                    &dir,
                    None,
                    "cli",
                    ServeOptions {
                        foreground: true,
                        hold: args.hold,
                        display: shared,
                        no_audio: args.no_audio,
                        runner: Default::default(),
                    },
                )?;
            } else {
                let exit = origami_host::serve(origami_host::ServeArgs {
                    rt: &rt,
                    machines,
                    dir: &dir,
                    file,
                    offering: offer,
                    display,
                    once: &args.launch.qemu_args,
                    started_by: "cli",
                    foreground: true,
                    interrupt: Some(origami_qemu::interrupt::Interrupt::catch()),
                    options: runtime::LaunchOptions {
                        hold: args.hold,
                        no_audio: args.no_audio,
                        ephemeral: args.ephemeral,
                        ephemeral_dir: None,
                        prom_only: args.prom_only,
                        foreground: true,
                        runner: Default::default(),
                    },
                })?;
                if !exit.success() {
                    if let Some(hint) = runtime::network_hint(file) {
                        eprintln!("{hint}");
                    }
                    return Err(format!("QEMU exited with {exit}").into());
                }
            }
        }
        Action::Serve(args) => {
            let launch = &args.launch;
            let dir = origami_core::directory(&launch.machine.dir)?;
            if args.machine_file.is_some() {
                let shared = matches!(launch.display.resolve(false)?, runtime::Display::Shm { .. });
                return serve_iris(
                    &dir,
                    args.machine_file.as_deref(),
                    &args.started_by,
                    ServeOptions {
                        foreground: false,
                        hold: args.hold,
                        display: shared,
                        no_audio: args.no_audio,
                        runner: args.runner_options(),
                    },
                );
            }
            if !args.ephemeral && args.ephemeral_dir.is_none() {
                match origami_core::apply_first_boot(engines.of(&dir), &dir) {
                    Ok(report) => emit(&report),
                    Err(error) => {
                        eprintln!("warning: could not apply the first-boot settings: {error}")
                    }
                }
            }
            let loaded = origami_core::open(engines.of(&dir), &dir)?;
            let (machines, file) = (&loaded.catalogue, &loaded.file);
            let offer = loaded.offering()?;
            #[cfg(target_os = "android")]
            if args.private_sockets.is_none()
                || (file.engine.id == origami_qemu::ENGINE && args.admission.is_none())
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
            if file.engine.id == origami_iris::ENGINE {
                let shared = matches!(launch.display.resolve(false)?, runtime::Display::Shm { .. });
                return serve_iris(
                    &dir,
                    None,
                    &args.started_by,
                    ServeOptions {
                        foreground: false,
                        hold: args.hold,
                        display: shared,
                        no_audio: args.no_audio,
                        runner: args.runner_options(),
                    },
                );
            }
            let display = launch.display.resolve(!file.pipe.is_empty())?;
            let exit = origami_host::serve(origami_host::ServeArgs {
                rt: &rt,
                machines,
                dir: &dir,
                file,
                offering: offer,
                display,
                once: &launch.qemu_args,
                started_by: &args.started_by,
                foreground: false,
                interrupt: Some(origami_qemu::interrupt::Interrupt::catch()),
                options: runtime::LaunchOptions {
                    hold: args.hold,
                    no_audio: args.no_audio,
                    ephemeral: args.ephemeral,
                    ephemeral_dir: args.ephemeral_dir.clone(),
                    prom_only: args.prom_only,
                    foreground: false,
                    runner: args.runner_options(),
                },
            })?;
            if !exit.success() {
                return Err(format!("QEMU exited with {exit}").into());
            }
        }
        Action::Status(args) => {
            let dir = origami_core::directory(&args.dir)?;
            if let Some(record) = origami_host::client::running(&dir)? {
                if origami_host::client::runner_gone(&dir, &record)? {
                    emit(&Report::one(format!(
                        "runner gone, QEMU pid {} still running",
                        record.qemu_pid
                    )));
                } else {
                    emit(&Status::Running { pid: record.pid }.report());
                }
            } else if control::is_locked(&dir)? {
                emit(&Status::Starting.report());
            } else {
                emit(&Status::Stopped(control::read_exit(&dir)).report());
            }
        }
        Action::Console(args) => {
            origami_host::client::console(&origami_core::directory(&args.dir)?)?
        }
        Action::Stop(args) => {
            let dir = origami_core::directory(&args.dir)?;
            // A machine that never ran, or has ended, has no run record. One
            // whose lock is held is starting, with no one left to cancel it.
            let no_record = control::read(&dir).is_err_and(|e| {
                e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            });
            let cancelled = if no_record && control::is_locked(&dir)? {
                Some(runtime::cancel_start(&dir)?)
            } else {
                None
            };
            if no_record && cancelled.is_none() {
                emit(&Report::one("not running"));
            } else if cancelled == Some(runtime::StartCancel::Edited) {
                return Err("the machine is being changed; try again when that is done".into());
            } else if cancelled == Some(runtime::StartCancel::Cancelled) {
                emit(&Report::one("stopped"));
            } else {
                if args.force {
                    origami_host::client::force_stop(&dir)?;
                } else {
                    origami_host::client::stop(&dir)?;
                }
                emit(&Report::one("stopped"));
            }
        }
        Action::Reset(args) => {
            origami_host::client::reset(&origami_core::directory(&args.dir)?)?;
            emit(&Report::one("reset"));
        }
        Action::GraphicsSet { dir, graphics } => {
            change(&engines, &dir, Change::SetGraphics(graphics.request()?))?
        }
        Action::DriveCreate { dir, size } => {
            change(&engines, &dir, Change::CreateDisk { size_mib: size })?
        }
        Action::DriveAttach {
            dir,
            file,
            kind,
            target,
            overlay,
        } => change(
            &engines,
            &dir,
            Change::AttachDrive(DriveRequest {
                file,
                kind: kind.into(),
                target,
                overlay,
            }),
        )?,
        Action::DriveDetach { dir, name } => change(&engines, &dir, Change::DetachDrive(name))?,
        Action::MachineSet {
            dir,
            processor,
            cpus_per_node,
            memory_per_node,
            settings,
        } => {
            let dir = origami_core::directory(&dir)?;
            let mut changes = vec![];
            if processor.is_some() || cpus_per_node.is_some() {
                changes.push(Change::SetProcessor {
                    module: processor,
                    cpus_per_node,
                });
            }
            changes.extend(memory_per_node.map(Change::SetMemory));
            if !settings.is_empty() {
                let mut named = BTreeMap::new();
                for (name, value) in settings {
                    if named.insert(name.clone(), value).is_some() {
                        return Err(format!("--set {name} given twice").into());
                    }
                }
                changes.push(Change::SetSettings(named));
            }
            emit(&origami_core::apply_changes(
                engines.of(&dir),
                &dir,
                &changes,
            )?);
        }
        Action::ConsoleSet { dir, port } => change(&engines, &dir, Change::SetConsole(port))?,
        Action::Nvram(args) => {
            let dir = origami_core::directory(&args.dir)?;
            match args.action {
                None => emit(&origami_core::nvram_read(engines.of(&dir), &dir, None)?),
                Some(NvramAction::Get { name }) => emit(&origami_core::nvram_read(
                    engines.of(&dir),
                    &dir,
                    Some(&name),
                )?),
                Some(NvramAction::Set { settings }) => emit(&origami_core::apply_change(
                    engines.of(&dir),
                    &dir,
                    &Change::SetNvram(settings),
                )?),
            }
        }
        Action::NetworkSet {
            dir,
            mode,
            endpoint,
            interface,
            share_address,
            subnet,
            mac,
        } => change(
            &engines,
            &dir,
            Change::SetNetwork(cli::network_change(
                mode,
                endpoint,
                interface,
                share_address,
                subnet,
                mac,
            )?),
        )?,
        Action::Share {
            dir,
            name,
            host_dir,
            remove,
        } => {
            let dir = origami_core::directory(&dir)?;
            let edit = if remove {
                Change::RemoveShare(name)
            } else {
                Change::AddShare {
                    name,
                    host_dir: host_dir.ok_or("share needs a host folder")?,
                }
            };
            emit(&origami_core::apply_change(engines.of(&dir), &dir, &edit)?);
        }
        Action::NetworkForwardAdd {
            dir,
            name,
            protocol,
            host_port,
            guest_port,
        } => change(
            &engines,
            &dir,
            Change::AddForward(origami_machine::PortForward {
                name,
                protocol: protocol.as_str().into(),
                host_port,
                guest_port,
            }),
        )?,
        Action::NetworkForwardRemove { dir, name } => {
            change(&engines, &dir, Change::RemoveForward(name))?
        }
        Action::InstallInit {
            dir,
            media_root,
            mac,
            profile,
            release,
        } => {
            if let Some(old) = profile.old_name() {
                return Err(
                    format!("--profile {old} is now --profile {}", profile.as_str()).into(),
                );
            }
            let dir = origami_core::directory(&dir)?;
            let init = InstallInit {
                media_root,
                mac,
                release: release.as_str().into(),
                profile: profile.as_str().into(),
            };
            emit(&origami_core::install_init(engines.of(&dir), &dir, &init)?);
        }
        Action::InstallAddon {
            dir,
            name,
            source,
            install: selections,
            base,
            dist,
            media_root,
        } => {
            let dir = origami_core::directory(&dir)?;
            let addon = InstallAddon {
                name,
                source,
                install: selections,
                base,
                dist,
                media_root,
            };
            emit(&origami_core::install_addon(
                engines.of(&dir),
                &dir,
                &addon,
            )?);
        }
        Action::InstallApply { dir } => {
            let dir = origami_core::directory(&dir)?;
            let loaded = origami_core::open(engines.of(&dir), &dir)?;
            // The lease turns other viewers read-only until this ends.
            install::apply(
                &dir,
                &loaded.file,
                &|dir| {
                    let attached = InstallStart::Attached;
                    connect_install_console(dir, attached, Arc::new(|| false))
                },
                &mut std::io::stdout(),
                false,
            )?;
        }
        Action::InstallCheck { machine, full } => {
            let dir = origami_core::directory(&machine.dir)?;
            emit(&origami_core::install_check(
                engines.of(&dir),
                &dir,
                full,
                || rt.instigator().map(Path::to_path_buf),
            )?);
        }
        Action::InstallServe(args) => {
            let dir = origami_core::directory(&args.dir)?;
            let loaded = origami_core::open(engines.of(&dir), &dir)?;
            let status = install::serve(|| Ok(rt.instigator()?.to_path_buf()), &dir, &loaded.file)?;
            if !status.success() {
                return Err(format!("Instigator exited with {status}").into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{cli, serve_runtime};
    use clap::Parser;

    fn serve_args(extra: &[&str]) -> cli::ServeArgs {
        let mut argv = vec!["origami", "serve", "/machines/octane"];
        argv.extend(extra);
        match cli::Cli::try_parse_from(argv).unwrap().command {
            Some(cli::Action::Serve(args)) => args,
            _ => panic!("expected the Serve action"),
        }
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
}
