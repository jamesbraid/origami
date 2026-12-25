//! The machine list QEMU reports in `query-sgi-machines`, translated into
//! the neutral catalogue. What only QEMU's launch reads stays in the
//! offering's engine data, which [`offering_data`] decodes.

use crate::settings::Target;
use crate::ENGINE;
use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
use origami_machine::{Machines, Offering, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout};
use std::time::Duration;

/// The machine list version this Origami reads. Version 3 names every
/// topology uniquely and gives every offering an id and its settings.
pub const MACHINES_VERSION: u32 = 3;

/// A firmware image that creating a machine's storage reads. Its name is
/// also the init tool's option for that image.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InitInput {
    pub name: String,
    pub kind: String,
    pub required: bool,
}

/// Default QEMU target architecture when an offering omits `target-arch`.
pub const DEFAULT_ARCH: &str = "mips64";

/// Platform executable filename for `qemu-system-<arch>`.
pub fn qemu_binary_name(arch: &str) -> String {
    let arch = if arch.is_empty() { DEFAULT_ARCH } else { arch };
    if cfg!(windows) {
        format!("qemu-system-{arch}.exe")
    } else {
        format!("qemu-system-{arch}")
    }
}

/// What QEMU's launch reads of an offering, beyond the neutral fields.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OfferingData {
    /// The `-M` value selecting this product, topology and node count.
    #[serde(rename = "machine-options")]
    pub machine_options: String,
    /// The default `-cpu` model.
    #[serde(rename = "default-cpu-model")]
    pub cpu: String,
    /// Target QEMU architecture for `qemu-system-<arch>` (defaults to `mips64`).
    #[serde(rename = "target-arch", default)]
    pub target_arch: Option<String>,
    #[serde(rename = "init-inputs")]
    pub init_inputs: Vec<InitInput>,
    #[serde(rename = "needs-debug-leds-off", default)]
    pub needs_debug_leds_off: bool,
    /// Launch preparation the machine needs beyond its options, such as
    /// `ip32`; absent from a machine with none.
    #[serde(rename = "launch-recipe", default)]
    pub launch_recipe: Option<String>,
    /// How QEMU binds each of the offering's onboard Ethernets, in the
    /// order of its `networks`.
    #[serde(default)]
    pub nics: Vec<Nic>,
    /// Whether a private runner starts the machine with user networking, IPv6
    /// off. Absent from a machine list that does not say, which means no.
    #[serde(rename = "private-user-network", default)]
    pub private_user_network: bool,
}

/// How QEMU binds one onboard Ethernet.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Nic {
    /// The `-net nic` model that binds it.
    #[serde(rename = "nic-model", default)]
    pub model: Option<String>,
    /// The `-net nic` option naming its address.
    #[serde(rename = "nic-mac-option", default)]
    pub mac_option: Option<String>,
    /// The `-M` property that sets the identity address.
    #[serde(rename = "machine-property", default)]
    pub machine_property: Option<String>,
}

impl OfferingData {
    /// The NIC of the offering's default onboard Ethernet.
    pub fn default_nic(&self, offering: &Offering) -> Option<&Nic> {
        self.nics.get(offering.default_network_index()?)
    }

    /// The `-M` property that sets the machine's identity address.
    pub fn mac_property(&self, offering: &Offering) -> &str {
        self.default_nic(offering)
            .and_then(|nic| nic.machine_property.as_deref())
            .unwrap_or("mac")
    }

    /// Target architecture stem for `qemu-system-<arch>`.
    pub fn arch(&self) -> &str {
        self.target_arch
            .as_deref()
            .filter(|a| !a.is_empty())
            .unwrap_or(DEFAULT_ARCH)
    }
}

/// QEMU's data for `offering`.
pub fn offering_data(offering: &Offering) -> Result<OfferingData> {
    let value = offering
        .engine
        .get(ENGINE)
        .ok_or_else(|| format!("{} has no QEMU data", offering.id))?;
    Ok(OfferingData::deserialize(value)?)
}

type Qmp = qapi::Qmp<qapi::Stream<BufReader<ChildStdout>, ChildStdin>>;

/// Ask a short-lived QEMU with no machine for the machine list compiled into it.
pub fn load(qemu: &Path) -> Result<Machines> {
    let limit = cfg!(target_os = "android").then_some(crate::runtime::PROBE_TIMEOUT);
    load_with_limit(qemu, limit)
}

fn load_with_limit(qemu: &Path, limit: Option<Duration>) -> Result<Machines> {
    let machines = ask_machineless(qemu, limit, |qmp| {
        let wire = qmp
            .execute(&QuerySgiMachines {})
            .map_err(|e| e.to_string())?;
        translate(wire).map_err(|e| e.to_string())
    })
    .map_err(|error| {
        format!(
            "cannot read the machine list from {}: {error}",
            qemu.display()
        )
    })?;
    check_version(machines, qemu)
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
    let io = ChildIo::new(Io::Pipe, Io::Pipe, Io::Pipe);
    let mut child = ManagedChild::spawn(command, io, cfg!(target_os = "android"))
        .map_err(|error| format!("cannot start {}: {error}", qemu.display()))?;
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

/// Refuse a machine list of another version: this Origami reads only the
/// version it was built with.
pub fn check_version(machines: Machines, qemu: &Path) -> Result<Machines> {
    if machines.version == MACHINES_VERSION {
        return Ok(machines);
    }
    Err(format!(
        "{} reports machine list version {}, but this Origami reads version {MACHINES_VERSION}; \
         use the QEMU it was built with",
        qemu.display(),
        machines.version
    )
    .into())
}

#[derive(serde::Serialize)]
struct QuerySgiMachines {}

impl qapi::Command for QuerySgiMachines {
    type Ok = Value;
    const NAME: &'static str = "query-sgi-machines";
    const ALLOW_OOB: bool = false;
}

/// The neutral catalogue for the machine list `wire` as QEMU reports it.
/// The neutral types read what they share with QEMU's list directly; this
/// adds the console names, the processor choice and QEMU's own data.
pub fn translate(wire: Value) -> Result<Machines> {
    let mut machines: Machines = serde_json::from_value(wire.clone())?;
    let records = |key: &str| -> Vec<Value> {
        wire.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for (offering, record) in machines.offerings.iter_mut().zip(records("offerings")) {
        let mut data: OfferingData = serde_json::from_value(record.clone())?;
        data.nics = record["networks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|network| Nic {
                model: network["nic-model"].as_str().map(str::to_string),
                mac_option: network["nic-mac-option"].as_str().map(str::to_string),
                machine_property: network["mac"]["machine-property"]
                    .as_str()
                    .map(str::to_string),
            })
            .collect();
        offering.selects_processor = data
            .machine_options
            .split(',')
            .any(|option| option.starts_with("processor="));
        for (console, line) in offering
            .consoles
            .iter_mut()
            .zip(record["consoles"].as_array().into_iter().flatten())
        {
            console.name = line["argument"]
                .as_str()
                .and_then(|argument| argument.strip_prefix("-serial chardev:"))
                .map(str::to_string);
        }
        offering.engines = vec![ENGINE.into()];
        offering
            .engine
            .insert(ENGINE.into(), serde_json::to_value(data)?);
    }
    for (definition, record) in machines
        .setting_definitions
        .iter_mut()
        .zip(records("setting-definitions"))
    {
        let target = record
            .get("target")
            .ok_or("missing field `target` in a setting definition")?;
        let decoded = Target::deserialize(target)?;
        definition.refused = crate::settings::property_and_form(&definition.name, &decoded)
            .err()
            .map(|error| error.to_string());
        definition
            .engine
            .insert(ENGINE.into(), serde_json::json!({ "target": target }));
    }
    drop_pipe_settings(&mut machines)?;
    Ok(machines)
}

/// A `-global` cannot change what a pipe's own `-device` spells out, so a
/// setting for such a property would be taken and do nothing.
fn drop_pipe_settings(machines: &mut Machines) -> Result<()> {
    let mut globals = vec![];
    for definition in &machines.setting_definitions {
        let target = crate::settings::target(definition)?;
        if let (Some(device), Some(property)) = (target.device, target.property) {
            globals.push((definition.name.clone(), device, property));
        }
    }
    for offering in &mut machines.offerings {
        let families: Vec<_> = machines
            .topologies
            .iter()
            .filter(|t| t.name == offering.topology)
            .filter_map(|t| t.graphics.as_ref())
            .flat_map(|g| g.slots.iter().flat_map(|slot| &slot.families))
            .collect();
        offering.settings.retain(|setting| {
            !globals.iter().any(|(name, device, property)| {
                *name == setting.name
                    && families.iter().any(|family| {
                        family.device == *device
                            && family
                                .products
                                .iter()
                                .any(|product| product.settings.iter().any(|s| s.name == *property))
                    })
            })
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_machines;
    use origami_machine::preset;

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
    fn the_machine_list_gives_the_mac_property() {
        let machines = test_machines();
        let offer = preset(&machines, "onyx350").unwrap();
        let mut data = offering_data(offer).unwrap();
        assert_eq!(data.mac_property(offer), "mac");
        data.nics[0].machine_property = Some("identity-mac".into());
        assert_eq!(data.mac_property(offer), "identity-mac");
    }

    #[test]
    fn translation_keeps_qemus_launch_data_and_names_the_neutral_parts() {
        let machines = test_machines();
        let fuel = preset(&machines, "fuel-1").unwrap();
        assert_eq!(fuel.engines, [ENGINE]);
        let data = offering_data(fuel).unwrap();
        assert_eq!(data.machine_options, "fuel,topology=fuel,nodes=1");
        assert_eq!(data.nics[0].model.as_deref(), Some("sgi-ioc3-eth"));
        assert_eq!(fuel.consoles[0].name.as_deref(), Some("l1"));
        assert!(!fuel.selects_processor);
        let selected = machines
            .offerings
            .iter()
            .find(|o| o.id == "origin200.2.r12000-270mhz-4mb")
            .unwrap();
        assert!(selected.selects_processor);
        // A setting no engine serves is refused in the neutral catalogue.
        let wire = serde_json::json!({
            "version": MACHINES_VERSION,
            "offerings": [],
            "setting-definitions": [{
                "name": "lines",
                "kind": "boolean",
                "target": { "kind": "serial-lines" }
            }]
        });
        let machines = translate(wire).unwrap();
        let refused = machines.setting_definitions[0].refused.as_deref().unwrap();
        assert!(refused.contains("backs serial lines"), "{refused}");
    }

    #[test]
    fn a_setting_the_pipe_already_spells_out_is_left_out() {
        let machines = test_machines();
        let offering = machines
            .offerings
            .iter()
            .find(|o| o.topology == "onyx2-rack")
            .unwrap();
        let names: Vec<_> = offering.settings.iter().map(|s| &s.name).collect();
        assert!(names.iter().any(|n| *n == "pixel-depth"), "{names:?}");
        assert!(!names.iter().any(|n| *n == "display"), "{names:?}");
    }

    #[test]
    fn a_setting_of_a_target_kind_this_origami_does_not_know_is_refused_alone() {
        let wire = serde_json::json!({
            "version": MACHINES_VERSION,
            "offerings": [],
            "setting-definitions": [{
                "name": "gpu",
                "kind": "boolean",
                "target": { "kind": "board-property", "field": "gpu-property", "form": "plain" }
            }]
        });
        let machines = translate(wire).unwrap();
        let refused = machines.setting_definitions[0].refused.as_deref().unwrap();
        assert!(refused.contains("gpu"), "{refused}");
    }

    #[cfg(unix)]
    #[test]
    fn catalogue_probe_reports_a_qmp_timeout() {
        let root = tempfile::tempdir().unwrap();
        let qemu = root.path().join("qemu");
        crate::test_support::script(&qemu, "exec sleep 10");
        let started = std::time::Instant::now();
        let error = load_with_limit(&qemu, Some(Duration::from_millis(100)))
            .unwrap_err()
            .to_string();
        assert!(error.contains("QMP probe timed out"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "probe ran until it exited naturally"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_catalogue_is_read_from_qemu_over_qmp() {
        let root = tempfile::tempdir().unwrap();
        let runtime = crate::test_support::fake_runtime(root.path());
        let machines = load(&runtime.join("qemu-system-mips64")).unwrap();
        assert_eq!(machines.version, MACHINES_VERSION);
        assert_eq!(machines.offerings.len(), test_machines().offerings.len());
        let other = Machines {
            version: MACHINES_VERSION + 1,
            ..machines
        };
        let error = check_version(other, Path::new("qemu"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("reads version 3"), "{error}");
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
