//! What QEMU says it can build, from `query-sgi-machines`, and the `-M` value
//! that has it build one of those machines.

use crate::ENGINE;
use origami_machine::describe::{Ask, MachineType, Problem, Request};
use origami_machine::model::Machine;
use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
use origami_machine::{settings, vocabulary, Build, Cable, Description, Module, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout};
use std::time::Duration;

/// Default QEMU target architecture when a configuration omits `target-arch`.
pub const DEFAULT_ARCH: &str = "mips64";

const BOOT_PROM: &str = "boot-prom";

/// The form of the machine list this Origami asks QEMU for.
const SCHEMA: u32 = 5;

/// Platform executable filename for `qemu-system-<arch>`.
pub fn qemu_binary_name(arch: &str) -> String {
    let arch = if arch.is_empty() { DEFAULT_ARCH } else { arch };
    if cfg!(windows) {
        format!("qemu-system-{arch}.exe")
    } else {
        format!("qemu-system-{arch}")
    }
}

/// What a launch gives QEMU to have it build a machine.
pub struct LaunchData {
    /// The start of the `-M` value: the machine type and what it is made of.
    pub machine_options: String,
    /// The init tool's arguments that name the machine.
    pub init_arguments: Vec<String>,
    /// Machine options that follow the machine's own settings.
    pub fixed_options: String,
    /// What follows an image given as a machine property.
    pub image_geometry: String,
    /// Whether QEMU has to be told the CPU, which a processor module brings.
    pub names_cpu: bool,
}

pub fn launch_data(build: &Build) -> Result<LaunchData> {
    if let Some(data) = crate::describe_v3::launch_data(build)? {
        return Ok(data);
    }
    let options = machine_options(build);
    let smp = build.cpus.to_string();
    Ok(LaunchData {
        init_arguments: vec!["--machine".into(), options.clone(), "--smp".into(), smp],
        machine_options: options,
        fixed_options: String::new(),
        image_geometry: String::new(),
        names_cpu: false,
    })
}

fn machine_options(build: &Build) -> String {
    let mut options = format!("{},processor={}", build.product, build.processor.id);
    if !build.listed {
        let population = build.population();
        write!(options, ",nodes={},population={population}", build.nodes).unwrap();
        return options;
    }
    for (index, module) in build.modules.iter().enumerate() {
        let key = format!("modules.{index}");
        write!(
            options,
            ",{key}.type={},{key}.at={}",
            module.kind, module.at
        )
        .unwrap();
        for (board, node) in module.nodes.iter().enumerate() {
            write!(options, ",{key}.nodes.{board}={}", node).unwrap();
        }
        if let Some(partition) = module.partition {
            write!(options, ",{key}.partition={partition}").unwrap();
        }
    }
    for (index, Cable { ends: [one, other] }) in build.request().cables.iter().enumerate() {
        let key = format!("cables.{index}.ends");
        write!(options, ",{key}.0={one},{key}.1={other}").unwrap();
    }
    options
}

/// Whether a runner whose sockets are private gives the machine user
/// networking, IPv6 off. Only the Octanes have been run so.
pub fn private_user_network(build: &Build) -> bool {
    matches!(build.product.as_str(), "octane" | "octane2")
}

type Qmp = qapi::Qmp<qapi::Stream<BufReader<ChildStdout>, ChildStdin>>;

/// Everything the QEMU programs beside `qemu` can build. Each program
/// describes the machines of one CPU architecture.
pub fn load(qemu: &Path) -> Result<Description> {
    let limit = cfg!(target_os = "android").then_some(crate::runtime::PROBE_TIMEOUT);
    let cannot = |error: String| {
        format!(
            "cannot read the machine list from {}: {error}",
            qemu.display()
        )
    };
    let reply = ask(qemu, limit).map_err(cannot)?;
    let mut machines = read(&reply).map_err(|error| cannot(error.to_string()))?;
    if crate::describe_v3::is_v3(&reply) {
        // This version lists every program's machines, installed or not.
        let absent = |target: &str| !has_program(qemu, target);
        for machine in machines.machines.iter().filter(|m| absent(&m.target)) {
            let program = qemu_binary_name(&machine.target);
            if !machines.absent_programs.contains(&program) {
                machines.absent_programs.push(program);
            }
        }
        machines.machines.retain(|machine| !absent(&machine.target));
        machines.builds.retain(|build| !absent(&build.target));
        return Ok(machines);
    }
    for arch in ["ia64", "mips64el", "x86_64"] {
        let other = program_for(qemu, arch);
        if !has_program(qemu, arch) {
            machines.absent_programs.push(qemu_binary_name(arch));
            continue;
        }
        if other == qemu {
            continue;
        }
        // Another program may be absent, or built without these machines.
        match ask(&other, limit) {
            Ok(reply) if !crate::describe_v3::is_v3(&reply) => {
                if let Ok(more) = read(&reply) {
                    machines.merge(more);
                }
            }
            _ => (),
        }
    }
    let qemu = qemu.to_path_buf();
    machines.ask = Some(Ask::new(move |machine, request| {
        configuration(&qemu, machine, request)
    }));
    Ok(machines)
}

/// `qemu-system-ARCH` beside `qemu`, or `qemu` itself where it is not named
/// so, as in an Android package.
pub fn program_for(qemu: &Path, arch: &str) -> PathBuf {
    let name = qemu.file_name().and_then(|n| n.to_str());
    if name.is_some_and(|name| name.starts_with("qemu-system-")) {
        qemu.with_file_name(qemu_binary_name(arch))
    } else {
        qemu.into()
    }
}

/// Whether `qemu` or a program beside it runs the machines of `arch`.
fn has_program(qemu: &Path, arch: &str) -> bool {
    let program = program_for(qemu, arch);
    let named = |name: &str| program.file_name().is_some_and(|file| file == name);
    program.is_file() && (named(&qemu_binary_name(arch)) || arch == DEFAULT_ARCH)
}

fn ask(qemu: &Path, limit: Option<Duration>) -> std::result::Result<Value, String> {
    ask_machineless(qemu, limit, |qmp| {
        let reply = qmp.execute(&QuerySgiMachines {});
        let mut reply = reply.map_err(|error| error.to_string())?;
        if is_schema_5(&reply) {
            reply["configurations"] = standard_machines(qmp, &reply)?.into();
        }
        Ok(reply)
    })
}

fn is_schema_5(reply: &Value) -> bool {
    reply["schema"]["major"] == SCHEMA
}

/// Every machine in `reply` in each of its sizes with each of its processors.
fn standard_machines(qmp: &mut Qmp, reply: &Value) -> std::result::Result<Vec<Value>, String> {
    let mut found = vec![];
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    for machine in list(&reply["machines"]) {
        let name = machine["name"].as_str().unwrap_or_default();
        for size in list(&machine["sizes"]) {
            let count = |key: &str| size[key].as_u64().map(|count| count as u32);
            for processor in list(&machine["processors"]) {
                let query = CheckSgiMachine {
                    machine: name.into(),
                    smp: count("smp"),
                    nodes: count("nodes"),
                    processor: processor["id"].as_str().map(str::to_string),
                    ..Default::default()
                };
                // Not every size takes every processor.
                found.extend(query.answer(qmp)?.configuration);
            }
        }
    }
    Ok(found)
}

/// The configuration of the machine `request` asks for, from the program that
/// has `machine`.
fn configuration(
    qemu: &Path,
    machine: &MachineType,
    request: &Request,
) -> std::result::Result<Value, Vec<Problem>> {
    let qemu = program_for(qemu, &machine.target);
    let reply = CheckSgiMachine::of(request).ask(&qemu);
    let reply = reply.map_err(|problem| vec![problem])?;
    match reply.configuration {
        Some(configuration) if reply.problems.is_empty() => Ok(configuration),
        _ => Err(reply.problems),
    }
}

/// Why `qemu` would not build the machine, in its own judgement.
pub fn check(qemu: &Path, machine: &Machine, build: &Build) -> Vec<Problem> {
    let names = &vocabulary::get().qemu;
    let pipes = machine.graphics.iter();
    let pipe = |pipe: &origami_machine::graphics::Pipe| json!({"slot": build.engine_slot(&pipe.slot), "family": pipe.family, "product": pipe.product});
    let boards = machine.boards.iter();
    let board = |board: &origami_machine::OptionBoard| json!({"slot": build.engine_slot(&board.slot), "product": names.board_name(&board.board)});
    let query = CheckSgiMachine {
        memory_per_node_mib: Some(machine.memory.per_node_mib),
        graphics: pipes.map(pipe).collect(),
        boards: boards.map(board).collect(),
        ..CheckSgiMachine::of(&build.request())
    };
    query
        .ask(qemu)
        .map_or_else(|problem| vec![problem], |reply| reply.problems)
}

const ANDROID_QEMU_PROGRAM: &str = "lib/arm64-v8a/libqemu-system-mips64.so";
const ANDROID_QEMU_IMG: &str = "lib/arm64-v8a/libqemu-img.so";
const ANDROID_QEMU_INIT: &str = "lib/arm64-v8a/libqemu-sgi-machine-init.so";
const ANDROID_QEMU_RECEIPT: &str = "assets/qemu/android-build-receipt.json";

#[derive(Deserialize)]
pub(crate) struct AndroidQemuArchive {
    archive_sha256: String,
    files: BTreeMap<String, String>,
    capabilities: Option<AndroidQemuCapabilities>,
}

#[derive(Deserialize)]
struct AndroidQemuCapabilities {
    direct_chd: bool,
    display_protocol: u8,
    android_ahb: bool,
}

impl AndroidQemuArchive {
    fn digest(&self, member: &str) -> Result<&str> {
        self.files
            .get(member)
            .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(String::as_str)
            .ok_or_else(|| {
                format!("The packaged QEMU release manifest has no checksum for {member}.").into()
            })
    }

    pub(crate) fn qualified(&self) -> bool {
        self.capabilities.is_some()
    }

    pub(crate) fn check_executable(&self, path: &Path) -> Result<()> {
        self.check_file(ANDROID_QEMU_PROGRAM, path)
    }

    pub(crate) fn check_helpers(&self, runtime: &crate::Runtime) -> Result<()> {
        self.check_file(ANDROID_QEMU_IMG, &runtime.qemu_img())?;
        self.check_file(ANDROID_QEMU_INIT, &runtime.machine_init())
    }

    pub(crate) fn check_chd(&self, qemu: &Path, qemu_img: &Path) -> Result<()> {
        if !self.qualified() {
            probe_chd_format(qemu_img)?;
            let supported = ask_machineless(qemu, Some(crate::runtime::PROBE_TIMEOUT), |qmp| {
                qmp.execute(&QueryQmpSchema {})
                    .map(|schema| qmp_has_chd(&schema))
                    .map_err(|error| error.to_string())
            })?;
            if !supported {
                return Err(
                    "The packaged QEMU system emulator did not advertise the CHD driver.".into(),
                );
            }
        }
        Ok(())
    }

    fn check_file(&self, member: &str, path: &Path) -> Result<()> {
        if origami_machine::sha256_file(path)? != self.digest(member)? {
            return Err(
                format!("The packaged QEMU file {member} failed its release checksum.").into(),
            );
        }
        Ok(())
    }
}

/// `signed_digest` is the SHA-256 of the release manifest the APK shipped, given by the app.
pub(crate) fn load_android_archive(
    data: &Path,
    signed_digest: Option<&str>,
) -> Result<Option<AndroidQemuArchive>> {
    read_android_archive(include_str!("../../../runtime.lock"), data, signed_digest)
}

fn read_android_archive(
    lock: &str,
    data: &Path,
    signed_digest: Option<&str>,
) -> Result<Option<AndroidQemuArchive>> {
    let lock: toml::Table = lock.parse()?;
    let Some(platform) = lock
        .get("qemu")
        .and_then(|qemu| qemu.get("platforms"))
        .and_then(|platforms| platforms.get("android-arm64"))
    else {
        return Ok(None);
    };
    let expected = platform
        .get("sha256")
        .and_then(toml::Value::as_str)
        .filter(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("The Android QEMU release pin needs an archive SHA-256.")?;
    let manifest = std::fs::read(data.join("release.json"))
        .map_err(|error| format!("Could not read the packaged QEMU release manifest: {error}"))?;
    if signed_digest != Some(origami_machine::sha256_hex(&manifest).as_str()) {
        return Err("The packaged QEMU release manifest differs from the signed APK.".into());
    }
    let manifest: AndroidQemuArchive = serde_json::from_slice(&manifest)?;
    if manifest.archive_sha256 != expected {
        return Err("The packaged QEMU release manifest differs from runtime.lock.".into());
    }
    if manifest.capabilities.as_ref().is_some_and(|verified| {
        !verified.direct_chd || verified.display_protocol != 4 || !verified.android_ahb
    }) {
        return Err("The packaged QEMU release has invalid capability evidence.".into());
    }
    for member in [
        ANDROID_QEMU_PROGRAM,
        ANDROID_QEMU_IMG,
        ANDROID_QEMU_INIT,
        ANDROID_QEMU_RECEIPT,
    ] {
        manifest.digest(member)?;
    }
    Ok(Some(manifest))
}

#[derive(Serialize)]
struct QueryQmpSchema {}

impl qapi::Command for QueryQmpSchema {
    type Ok = Value;
    const NAME: &'static str = "query-qmp-schema";
    const ALLOW_OOB: bool = false;
}

fn qmp_has_chd(schema: &Value) -> bool {
    let Some(entries) = schema.as_array() else {
        return false;
    };
    let Some(arguments) = entries
        .iter()
        .find(|entry| entry["name"] == "blockdev-add" && entry["meta-type"] == "command")
        .and_then(|entry| entry["arg-type"].as_str())
    else {
        return false;
    };
    entries
        .iter()
        .find(|entry| entry["name"] == arguments && entry["tag"] == "driver")
        .and_then(|entry| entry["variants"].as_array())
        .is_some_and(|variants| variants.iter().any(|variant| variant["case"] == "chd"))
}

fn probe_chd_format(qemu_img: &Path) -> Result<()> {
    let limit = crate::runtime::PROBE_TIMEOUT;
    let deadline = std::time::Instant::now() + limit;
    let mut command = crate::runtime::packaged_command(qemu_img);
    command.arg("--help");
    let mut child = ManagedChild::spawn(command, ChildIo::new(Io::Null, Io::Pipe, Io::Null), true)?;
    let Some(stdout) = child.take_pipes().1 else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not capture the packaged qemu-img formats.".into());
    };
    let mut output = Vec::new();
    let (read, timed_out) = with_probe_deadline(&mut child, Some(limit), || {
        stdout.take(64 * 1024).read_to_end(&mut output)
    });
    if !timed_out && read.is_ok() {
        while std::time::Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(status)) if status.success() && qemu_img_lists_chd(&output) => {
                    return Ok(())
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("Could not verify CHD support in the packaged qemu-img.".into())
}

fn qemu_img_lists_chd(output: &[u8]) -> bool {
    String::from_utf8_lossy(output)
        .split_once("Supported image formats:\n")
        .is_some_and(|(_, formats)| formats.split_whitespace().any(|name| name == "chd"))
}

/// Run `ask` against a short-lived QEMU with no machine, then stop it. A QEMU
/// still silent after `limit` is killed, so `ask` fails instead of hanging.
pub(crate) fn ask_machineless<T>(
    qemu: &Path,
    limit: Option<Duration>,
    ask: impl FnOnce(&mut Qmp) -> std::result::Result<T, String>,
) -> std::result::Result<T, String> {
    let mut command = crate::runtime::packaged_command(qemu);
    command.args([
        "-M",
        "none",
        "-qmp",
        "stdio",
        "-nodefaults",
        "-display",
        "none",
    ]);
    // QEMU does not exit when its input closes. On Android its parent is the spawn service.
    #[cfg(all(unix, not(target_os = "android")))]
    command.args(["-run-with", "exit-with-parent=on"]);
    let io = ChildIo::new(Io::Pipe, Io::Pipe, Io::Pipe);
    // QEMU does not notice an Origami killed before it read its options, so tie it where we can.
    let mut child = ManagedChild::spawn(command, io, cfg!(target_os = "linux"))
        .map_err(|error| format!("cannot start {}: {error}", qemu.display()))?;
    // Held until QEMU is gone. Without a job QEMU still answers.
    #[cfg(windows)]
    let _job = match &child {
        ManagedChild::Ordinary(child) => origami_machine::job::Job::of(child).ok(),
        ManagedChild::Remote(_) => None,
    };
    let (Some(stdin), Some(stdout)) = child.take_pipes() else {
        return Err("QEMU's standard streams are not piped".into());
    };
    let (reply, timed_out) = with_probe_deadline(&mut child, limit, || {
        without_sigpipe(|| {
            let mut qmp = qapi::Qmp::new(qapi::Stream::new(BufReader::new(stdout), stdin));
            qmp.handshake()
                .map_err(|e| e.to_string())
                .and_then(|_| ask(&mut qmp))
        })
    });
    let _ = child.kill();
    let _ = child.wait();
    let reply = match limit.filter(|_| timed_out) {
        Some(limit) => Err(format!("QEMU's QMP probe timed out after {limit:?}")),
        None => reply,
    };
    reply.map_err(|error| {
        let mut stderr = Vec::new();
        if let Some(pipe) = child.take_stderr() {
            let _ = pipe.take(64 * 1024).read_to_end(&mut stderr);
        }
        format!("{error} {}", String::from_utf8_lossy(&stderr).trim())
    })
}

fn with_probe_deadline<T>(
    child: &mut ManagedChild,
    limit: Option<Duration>,
    ask: impl FnOnce() -> T,
) -> (T, bool) {
    #[cfg(unix)]
    if let Some(limit) = limit {
        return std::thread::scope(|scope| {
            let (done, stop) = std::sync::mpsc::channel::<()>();
            let worker = scope.spawn(move || {
                if stop.recv_timeout(limit) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    return false;
                }
                let _ = child.kill();
                true
            });
            let reply = ask();
            drop(done);
            (reply, worker.join().unwrap_or(false))
        });
    }
    #[cfg(not(unix))]
    let _ = (child, limit);
    (ask(), false)
}

/// Run `f` with `SIGPIPE` blocked on this thread. A write to a QEMU that has
/// already exited would otherwise kill a host process that never ignored it,
/// as a cdylib's host does not.
fn without_sigpipe<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(unix)]
    // SAFETY: signal-set calls on this thread's own mask.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut old);
        let mut pending: libc::sigset_t = std::mem::zeroed();
        libc::sigpending(&mut pending);
        let theirs = libc::sigismember(&pending, libc::SIGPIPE) == 1;
        let out = f();
        // Take a SIGPIPE raised meanwhile, or unblocking would deliver it. One
        // already pending on entry is the caller's own: leave it.
        libc::sigpending(&mut pending);
        if !theirs && libc::sigismember(&pending, libc::SIGPIPE) == 1 {
            let mut sig = 0;
            libc::sigwait(&set, &mut sig);
        }
        libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        out
    }
    #[cfg(not(unix))]
    f()
}

#[derive(Default, Serialize)]
#[serde(rename_all = "kebab-case")]
struct CheckSgiMachine {
    machine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    smp: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nodes: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    population: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    processor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_per_node_mib: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    modules: Vec<Module>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cables: Vec<Cable>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graphics: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    boards: Vec<Value>,
}

#[derive(Deserialize)]
struct Checked {
    problems: Vec<Problem>,
    configuration: Option<Value>,
}

impl CheckSgiMachine {
    fn of(request: &Request) -> Self {
        Self {
            machine: request.product.clone(),
            population: request.population.clone(),
            processor: request.processor.clone(),
            modules: request.modules.clone(),
            cables: request.cables.clone(),
            ..Self::default()
        }
    }

    fn answer(&self, qmp: &mut Qmp) -> std::result::Result<Checked, String> {
        let reply = qmp.execute(self).map_err(|error| error.to_string())?;
        let mut reply: Checked = serde_json::from_value(reply).map_err(|e| e.to_string())?;
        if let Some(configuration) = &mut reply.configuration {
            configuration["machine"] = self.machine.as_str().into();
        }
        Ok(reply)
    }

    /// The answer of the program `qemu`, or that there was none.
    fn ask(&self, qemu: &Path) -> std::result::Result<Checked, Problem> {
        let limit = Some(crate::runtime::PROBE_TIMEOUT);
        let mut reply = ask_machineless(qemu, limit, |qmp| self.answer(qmp)).map_err(|error| {
            let message = format!("cannot ask {} about the machine: {error}", qemu.display());
            Problem::new("engine", "system", message)
        })?;
        reply.configuration.iter_mut().for_each(keep_prom);
        Ok(reply)
    }
}

impl qapi::Command for CheckSgiMachine {
    type Ok = Value;
    const NAME: &'static str = "check-sgi-machine";
    const ALLOW_OOB: bool = false;
}

#[derive(serde::Serialize)]
struct QuerySgiMachines {}

impl qapi::Command for QuerySgiMachines {
    type Ok = Value;
    const NAME: &'static str = "query-sgi-machines";
    const ALLOW_OOB: bool = false;
}

/// The description in QEMU's `reply`, of either version this Origami reads.
pub fn read(reply: &Value) -> Result<Description> {
    use crate::describe_v3;
    let mut reply = if describe_v3::is_v3(reply) {
        describe_v3::convert(reply)?
    } else if is_schema_5(reply) {
        reply.clone()
    } else {
        let version = [&reply["version"], &reply["schema"]["major"]];
        let version = version.into_iter().find(|version| !version.is_null());
        return Err(format!(
            "it reports machine list version {}, but this Origami reads versions {} and \
             {SCHEMA}; use the QEMU it was built with",
            version.unwrap_or(&Value::Null),
            describe_v3::VERSION,
        )
        .into());
    };
    let list = |value: &mut Value| value.as_array_mut().map(std::mem::take).unwrap_or_default();
    let mut machines = list(&mut reply["machines"]);
    for machine in &mut machines {
        // QEMU says which machines have USB ports; most have PS/2 ports too.
        let usb_only = machine["name"].as_str();
        let usb_only = usb_only.is_some_and(|name| vocabulary::get().usb_input_only(name));
        machine["usb-input"] = (usb_only && machine["usb-input"] == true).into();
    }
    reply["machines"] = machines.into();
    let mut configurations = list(&mut reply["configurations"]);
    configurations.iter_mut().for_each(keep_prom);
    reply["configurations"] = configurations.into();
    let mut machines = Description::read(ENGINE, reply)?;
    machines.identity = settings::IDENTITY.map(String::from).to_vec();
    for property in &mut machines.properties {
        property.refused = crate::settings::refusal(property);
    }
    drop_pipe_settings(&mut machines);
    Ok(machines)
}

/// A `-global` cannot change what a pipe's own `-device` spells out, so a
/// setting for such a property would be taken and do nothing.
fn drop_pipe_settings(machines: &mut Description) {
    let pipes = machines.builds.iter().filter_map(|b| b.graphics.as_ref());
    let slots = pipes.flat_map(|graphics| &graphics.slots);
    let families: Vec<_> = slots.flat_map(|slot| &slot.families).collect();
    let properties = &mut machines.properties;
    properties.retain(|property| !crate::settings::spelled_by_pipe(property, &families));
    for build in &mut machines.builds {
        let settings = &mut build.settings;
        settings.retain(|used| properties.iter().any(|p| p.name == used.name));
    }
}

/// Give a machine whose PROM QEMU reads from a file at each start, rather than
/// from a flash store, a store that is that file.
fn keep_prom(configuration: &mut Value) {
    let list = |key: &str| configuration[key].as_array().cloned().unwrap_or_default();
    let image = list("firmware").into_iter().find(|image| {
        image["name"] == BOOT_PROM && image["required"] == true && image["property"].is_null()
    });
    let mut stores = list("stores");
    let Some(image) = image.filter(|_| !stores.iter().any(|s| s["initial"] == BOOT_PROM)) else {
        return;
    };
    stores.push(json!({
        "name": BOOT_PROM,
        "size": image["size"].as_u64().unwrap_or_default(),
        "read-only": true,
        "initial": BOOT_PROM,
        "bind": { "kind": "bios" },
    }));
    configuration["stores"] = stores.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QEMU takes a list of cables for all there are, even an empty one.
    #[test]
    fn standard_cables_are_not_sent() {
        let machines = crate::test_machines();
        let listed = machines.builds.into_iter().filter(|build| build.listed);
        for build in listed {
            let asked = serde_json::to_value(CheckSgiMachine::of(&build.request())).unwrap();
            assert!(
                asked.get("modules").is_some() && asked.get("cables").is_none(),
                "{asked}"
            );
            assert!(!machine_options(&build).contains("cables"), "{}", build.id);
        }
    }

    #[test]
    fn the_system_emulator_must_advertise_chd_as_a_blockdev_driver() {
        let mut schema = serde_json::json!([
            { "name": "blockdev-add", "meta-type": "command", "arg-type": "33" },
            { "name": "33", "tag": "driver", "variants": [{"case": "qcow2"}, {"case": "chd"}] },
        ]);
        assert!(qmp_has_chd(&schema));
        schema[1]["variants"][1]["case"] = "chd-test".into();
        assert!(!qmp_has_chd(&schema));
        schema[1]["variants"][1]["case"] = "chd".into();
        schema[0]["arg-type"] = "missing".into();
        assert!(!qmp_has_chd(&schema));
    }

    #[test]
    fn qemu_img_probe_requires_chd_in_the_supported_formats() {
        assert!(qemu_img_lists_chd(
            b"qemu-img --help\nSupported image formats:\nqcow2 chd raw\n"
        ));
        assert!(!qemu_img_lists_chd(
            b"Use chd\nSupported image formats:\nqcow2 raw\n"
        ));
        assert!(!qemu_img_lists_chd(
            b"Supported image formats:\nqcow2 chd-test raw\n"
        ));
    }

    #[test]
    fn android_archive_checks_the_pin_and_packaged_files() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let pin = "a".repeat(64);
        let lock = format!("[qemu.platforms.android-arm64]\nsha256 = '{pin}'\n");
        assert!(read_android_archive("[qemu]", data, None)
            .unwrap()
            .is_none());
        assert!(read_android_archive(&lock, data, None).is_err());

        let executable = data.join("qemu");
        std::fs::write(&executable, b"qemu").unwrap();
        let mut manifest = serde_json::json!({
            "archive_sha256": "b".repeat(64),
            "capabilities": { "direct_chd": true, "display_protocol": 4, "android_ahb": true },
            "files": {
                ANDROID_QEMU_PROGRAM: origami_machine::sha256_hex(b"qemu"),
                ANDROID_QEMU_IMG: origami_machine::sha256_hex(b"image tool"),
                ANDROID_QEMU_INIT: origami_machine::sha256_hex(b"machine init"),
                ANDROID_QEMU_RECEIPT: origami_machine::sha256_hex(b"build receipt"),
            },
        });
        let record = data.join("release.json");
        let write_record = |manifest: &Value| {
            let bytes = manifest.to_string();
            std::fs::write(&record, &bytes).unwrap();
            origami_machine::sha256_hex(bytes.as_bytes())
        };
        let signed_digest = write_record(&manifest);
        assert!(read_android_archive(&lock, data, Some(&signed_digest)).is_err());

        manifest["archive_sha256"] = pin.into();
        let signed_digest = write_record(&manifest);
        assert!(read_android_archive(&lock, data, None).is_err());
        manifest["capabilities"]["android_ahb"] = false.into();
        let incomplete_digest = write_record(&manifest);
        assert!(read_android_archive(&lock, data, Some(&incomplete_digest)).is_err());
        manifest["capabilities"]["android_ahb"] = true.into();
        assert_eq!(write_record(&manifest), signed_digest);
        let archive = read_android_archive(&lock, data, Some(&signed_digest))
            .unwrap()
            .unwrap();
        assert!(archive.qualified());
        archive.check_executable(&executable).unwrap();

        manifest["capabilities"] = Value::Null;
        let diagnostic_digest = write_record(&manifest);
        assert!(!read_android_archive(&lock, data, Some(&diagnostic_digest))
            .unwrap()
            .unwrap()
            .qualified());

        std::fs::write(&executable, b"different qemu").unwrap();
        assert!(archive.check_executable(&executable).is_err());

        manifest["files"][ANDROID_QEMU_IMG] =
            origami_machine::sha256_hex(b"different image tool").into();
        write_record(&manifest);
        assert!(read_android_archive(&lock, data, Some(&signed_digest)).is_err());
    }

    #[test]
    fn the_release_digest_comes_from_the_caller_not_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("release.json"), b"{}").unwrap();
        let digest = origami_machine::sha256_hex(b"{}");
        // The pinned manifest is not this one, so the digest check is what separates the errors.
        let unsigned = load_android_archive(dir.path(), None)
            .err()
            .unwrap()
            .to_string();
        assert!(unsigned.contains("signed APK"), "{unsigned}");
        let signed = load_android_archive(dir.path(), Some(&digest))
            .err()
            .unwrap()
            .to_string();
        assert!(!signed.contains("signed APK"), "{signed}");
    }

    #[test]
    fn a_setting_this_origami_cannot_give_is_refused_alone() {
        for (target, reason) in [
            (
                serde_json::json!({ "kind": "serial-lines" }),
                "backs serial lines",
            ),
            (
                serde_json::json!({ "kind": "board-property", "form": "plain" }),
                "does not know",
            ),
        ] {
            let properties =
                serde_json::json!([{ "name": "x", "kind": "boolean", "target": target }]);
            for reply in [
                serde_json::json!({
                    "version": 3, "offerings": [], "setting-definitions": properties
                }),
                serde_json::json!({
                    "schema": { "major": 5, "minor": 1 }, "machines": [], "configurations": [],
                    "properties": properties
                }),
            ] {
                let machines = read(&reply).unwrap();
                let refused = machines.properties[0].refused.as_deref().unwrap();
                assert!(refused.contains(reason), "{refused}");
            }
        }
    }

    #[test]
    fn a_setting_the_pipe_already_spells_out_is_left_out() {
        let v3 = include_str!("../../../tests/fixtures/sgi-machines.json");
        let v3 = read(&serde_json::from_str(v3).unwrap()).unwrap();
        for machines in [crate::test_machines(), v3] {
            let build = crate::test_build(&machines, "onyx2-rack.2-1");
            let names: Vec<_> = build.settings.iter().map(|s| s.name.as_str()).collect();
            assert!(names.contains(&"pixel-depth"), "{names:?}");
            assert!(!names.contains(&"display"), "{names:?}");
        }
    }

    #[test]
    fn a_reply_of_another_version_is_refused_by_name() {
        for reply in [
            serde_json::json!({ "version": 2 }),
            serde_json::json!({ "schema": { "major": 4, "minor": 0 } }),
        ] {
            let error = read(&reply).unwrap_err().to_string();
            assert!(error.contains("reads versions 3 and 5"), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_qemu_is_a_timeout() {
        let root = tempfile::tempdir().unwrap();
        let qemu = root.path().join("qemu");
        crate::test_support::script(&qemu, "exec sleep 10");
        let started = std::time::Instant::now();
        let error = ask(&qemu, Some(Duration::from_millis(100))).unwrap_err();
        assert!(error.contains("QMP probe timed out"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "probe ran until it exited naturally"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_version_3_qemu_is_read_over_qmp_and_asked_alone() {
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path();
        let list = crate::test_list_v3().to_string();
        crate::test_support::answering(&runtime.join("qemu-system-mips64"), &list);
        crate::test_support::script(&runtime.join("qemu-system-ia64"), "touch \"$0.asked\"");
        let machines = load(&runtime.join("qemu-system-mips64")).unwrap();
        assert!(!runtime.join("qemu-system-ia64.asked").exists());
        assert_eq!(machines.machine("altix350").unwrap().target, "ia64");
        // It lists the Altix whether or not the program that runs it is there.
        std::fs::remove_file(runtime.join("qemu-system-ia64")).unwrap();
        let machines = load(&runtime.join("qemu-system-mips64")).unwrap();
        assert!(machines.machine("altix350").is_none() && machines.machine("fuel").is_some());
        let absent = &machines.absent_programs;
        assert!(absent.contains(&"qemu-system-ia64".into()), "{absent:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_programs_beside_a_qemu_add_their_machines() {
        use crate::test_support::{answering, script};
        let root = tempfile::tempdir().unwrap();
        let program = |arch| root.path().join(format!("qemu-system-{arch}"));
        let reply = |machine: &str| {
            serde_json::json!({
                "schema": { "major": 5, "minor": 0 },
                "target": machine,
                "machines": [{ "name": machine, "sizes": [{ "smp": 1, "nodes": 1 }], "processors": [
                    { "id": "p", "default": true, "cpu-type": "P", "clock-hz": 1, "cache-mib": 1,
                      "memory": { "accepted-mib": [64], "default-mib": 64 } }] }],
                "configurations": [
                    { "machine": machine, "population": [1], "processor": "p" }],
            })
            .to_string()
        };
        answering(&program("mips64"), &reply("octane"));
        answering(&program("ia64"), &reply("prism"));
        // One without the query, and one of the old form, add nothing.
        script(&program("mips64el"), "exit 1");
        answering(
            &program("x86_64"),
            r#"{"version": 3, "offerings": [], "topologies": []}"#,
        );
        let machines = load(&program("mips64")).unwrap();
        let found: Vec<_> = machines.builds.iter().map(|b| b.id.to_string()).collect();
        assert_eq!(found, ["octane.1", "prism.1"]);
        assert!(machines.absent_programs.is_empty());

        std::fs::remove_file(program("mips64el")).unwrap();
        let machines = load(&program("mips64")).unwrap();
        let magnum = origami_machine::Machine {
            product: "magnum".into(),
            ..Default::default()
        };
        let error = machines.build(&magnum).unwrap_err();
        assert_eq!(
            error.to_string(),
            "QEMU (Origami) has no magnum. Some machines need qemu-system-mips64el, which this \
             QEMU (Origami) does not come with"
        );
    }
}

// macOS drops a blocked SIGPIPE raised at the thread: sigpending never shows it.
#[cfg(all(test, target_os = "linux"))]
mod sigpipe_tests {
    use super::without_sigpipe;

    /// Whether SIGPIPE is pending on this thread.
    fn pending() -> bool {
        // SAFETY: reads this thread's pending set.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigpending(&mut set);
            libc::sigismember(&set, libc::SIGPIPE) == 1
        }
    }

    fn block() {
        // SAFETY: blocks SIGPIPE on this thread only.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGPIPE);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        }
    }

    fn raise() {
        // SAFETY: a signal to this thread, blocked by the caller.
        unsafe { libc::raise(libc::SIGPIPE) };
    }

    #[test]
    fn a_sigpipe_from_inside_is_taken_and_one_the_caller_had_pending_is_left() {
        // A thread of its own: the signal mask is per thread, and a SIGPIPE
        // delivered here would end the test process.
        std::thread::spawn(|| {
            without_sigpipe(raise);
            assert!(!pending(), "our own SIGPIPE was left to kill the host");
            // The caller blocked it and one is already waiting.
            block();
            raise();
            without_sigpipe(raise);
            assert!(pending(), "the caller's SIGPIPE was taken");
            // The caller blocked it with none waiting.
            let mut sig = 0;
            // SAFETY: consumes the pending signal blocked above.
            unsafe {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGPIPE);
                libc::sigwait(&set, &mut sig);
            }
            without_sigpipe(raise);
            assert!(!pending(), "our own SIGPIPE stayed pending for the caller");
        })
        .join()
        .unwrap();
    }
}
