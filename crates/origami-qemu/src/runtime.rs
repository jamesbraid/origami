use crate::describe::launch_data;
use crate::{control, qemu_path_option, ready};
use origami_engine::{DriveCache, Lifetime, RunnerOptions};
use origami_machine::addressing::{dhcp_hostname, Addresses};
use origami_machine::describe::Store;
use origami_machine::stores::state_path;
use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
use origami_machine::{
    control as run_record, resolve, tcp_endpoint, Build, Description, Drive, MachineFile, Result,
};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Local,
    Vnc {
        port: u16,
    },
    /// No window and no VNC: the machine publishes its graphic heads through
    /// shared memory and a local socket named by [`shm_name`], for a GUI that
    /// draws them.
    Shm {
        /// The Vulkan `deviceUUID` of the viewer's adapter, so QEMU exports
        /// scanout memory a viewer on it imports without a copy. None asks
        /// for plain shared memory.
        gpu: Option<GpuUuid>,
    },
    /// [`Display::Shm`] on a QEMU with the version 4 `display-shm` device;
    /// `fd` is the runner's listening socket, else QEMU binds [`display_socket`].
    ShmV4 {
        fd: Option<i32>,
    },
    None,
}

/// Which display protocol a QEMU's shared-memory display speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShmProtocol {
    /// The machine's `display-shm` property.
    V3,
    /// The `display-shm` device.
    V4,
}

/// The version in `qemu --version` output. A release prints
/// `QEMU emulator version 11.1.90 (sgi-origami 11.1.90-5)` and is named by
/// its package, `(sgi-origami 11.1.90-5)`; any other build is given as
/// printed, such as `11.1.90-gd9ed43f` or `9.2.0 (Debian 1:9.2+ds)`.
pub fn parse_version(text: &str) -> Option<String> {
    let line = text
        .lines()
        .next()?
        .strip_prefix("QEMU emulator version ")?
        .trim();
    match line.split_once(" (sgi-origami ") {
        Some((_, package)) if package.ends_with(')') => Some(format!("(sgi-origami {package}")),
        _ => Some(line).filter(|l| !l.is_empty()).map(str::to_owned),
    }
}

/// How long `qemu --version` gets before the QEMU is taken as not answering.
const VERSION_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(5)
};

/// What the QEMU at `qemu` says its version is, or `None` when it will not
/// run or does not answer in [`VERSION_TIMEOUT`].
pub fn version(qemu: &Path) -> Option<String> {
    let mut command = packaged_command(qemu);
    command.arg("--version");
    let io = ChildIo::new(Io::Null, Io::Pipe, Io::Null);
    let mut child = ManagedChild::spawn(command, io, false).ok()?;
    let end = Instant::now() + VERSION_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut text = String::new();
    child.take_pipes().1?.read_to_string(&mut text).ok()?;
    status.success().then(|| parse_version(&text))?
}

/// How long a QEMU gets to answer the probe.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// How the target QEMU accepts vendor-specific SCSI INQUIRY bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VendorSpecificProp {
    None,
    /// Legacy `vendor-specific=<str>` directly on `scsi-hd`.
    ScsiHd,
    /// `inquiry-vendor-specific=<str>` on the `scsi-hd-inquiry` device type.
    ScsiHdInquiry,
}

/// Probe `qemu` once for its vendor-specific SCSI INQUIRY device support.
pub fn vendor_specific_prop(qemu: &Path) -> VendorSpecificProp {
    static KNOWN: std::sync::Mutex<Vec<(PathBuf, VendorSpecificProp)>> =
        std::sync::Mutex::new(Vec::new());
    if let Some((_, found)) = KNOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(path, _)| path == qemu)
    {
        return *found;
    }
    let found = crate::describe::ask_machineless(qemu, Some(PROBE_TIMEOUT), |qmp| {
        let types = qmp
            .execute(&QomListTypes {
                implements: "device",
                abstract_: false,
            })
            .map_err(|error| error.to_string())?;
        let has_inquiry = types.as_array().is_some_and(|arr| {
            arr.iter()
                .any(|ty| ty.get("name").and_then(|n| n.as_str()) == Some("scsi-hd-inquiry"))
        });
        if has_inquiry
            && qmp
                .execute(&qapi::qmp::device_list_properties {
                    typename: "scsi-hd-inquiry".into(),
                })
                .is_ok_and(|props| props.iter().any(|p| p.name == "inquiry-vendor-specific"))
        {
            return Ok(VendorSpecificProp::ScsiHdInquiry);
        }
        if qmp
            .execute(&qapi::qmp::device_list_properties {
                typename: "scsi-hd".into(),
            })
            .is_ok_and(|props| props.iter().any(|p| p.name == "vendor-specific"))
        {
            return Ok(VendorSpecificProp::ScsiHd);
        }
        Ok(VendorSpecificProp::None)
    })
    .unwrap_or(VendorSpecificProp::None);
    KNOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((qemu.to_path_buf(), found));
    found
}

/// Ask `qemu` whether it has the `display-shm` device type. Version 3 only for
/// one that lacks it; one that cannot be asked gets 4, as the bundled QEMU has
/// no version 3 (not remembered).
pub fn shm_protocol(qemu: &Path) -> ShmProtocol {
    shm_protocol_within(qemu, PROBE_TIMEOUT)
}

fn shm_protocol_within(qemu: &Path, limit: Duration) -> ShmProtocol {
    static KNOWN: std::sync::Mutex<Vec<(PathBuf, ShmProtocol)>> = std::sync::Mutex::new(Vec::new());
    let known = |qemu: &Path| {
        let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        known.iter().find(|(path, _)| path == qemu).map(|k| k.1)
    };
    if let Some(found) = known(qemu) {
        return found;
    }
    let Some((found, _)) = probe_display_within(qemu, false, limit) else {
        return ShmProtocol::V4;
    };
    KNOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((qemu.to_path_buf(), found));
    found
}

#[derive(serde::Serialize)]
struct QomListTypes {
    implements: &'static str,
    #[serde(rename = "abstract")]
    abstract_: bool,
}

impl qapi::Command for QomListTypes {
    type Ok = serde_json::Value;
    const NAME: &'static str = "qom-list-types";
    const ALLOW_OOB: bool = false;
}

fn released_android_display(qemu: &Path, qualified: bool) -> Result<ShmProtocol> {
    if qualified
        || probe_display(qemu, false).is_some_and(|(version, _)| version == ShmProtocol::V4)
    {
        return Ok(ShmProtocol::V4);
    }
    Err("The packaged QEMU release did not advertise the protocol 4 display device.".into())
}

fn probe_display(qemu: &Path, android_ahb: bool) -> Option<(ShmProtocol, bool)> {
    probe_display_within(qemu, android_ahb, PROBE_TIMEOUT)
}

fn probe_display_within(
    qemu: &Path,
    android_ahb: bool,
    limit: Duration,
) -> Option<(ShmProtocol, bool)> {
    crate::describe::ask_machineless(qemu, Some(limit), |qmp| {
        let types = qmp
            .execute(&QomListTypes {
                implements: "device",
                abstract_: false,
            })
            .map_err(|error| error.to_string())?;
        let types = types
            .as_array()
            .ok_or("QEMU device list was not an array")?;
        if !types
            .iter()
            .any(|ty| ty.get("name").and_then(|n| n.as_str()) == Some("display-shm"))
        {
            return Ok((ShmProtocol::V3, false));
        }
        let has_ahb = android_ahb
            && qmp
                .execute(&qapi::qmp::device_list_properties {
                    typename: "display-shm".into(),
                })
                .is_ok_and(|properties| {
                    properties
                        .iter()
                        .any(|prop| prop.name == "android-ahb" && prop.type_ == "bool")
                });
        Ok((ShmProtocol::V4, has_ahb))
    })
    .ok()
}

/// The socket the runner listens on for a version 4 display, removed when
/// the machine ends.
#[cfg(unix)]
struct DisplayListener {
    listener: std::os::unix::net::UnixListener,
    path: PathBuf,
}

#[cfg(unix)]
impl DisplayListener {
    fn bind(path: PathBuf) -> std::io::Result<DisplayListener> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        // Bound in a directory only we can enter, then moved into place, so
        // the socket never exists for others at the umask's mode. The
        // temporary path is shorter than `display.sock`, so it fits too.
        let parent = path.parent().unwrap_or(Path::new("."));
        let private = parent.join(format!(".d{}", std::process::id()));
        let _ = fs::remove_dir_all(&private);
        fs::DirBuilder::new().mode(0o700).create(&private)?;
        let bound = (|| -> std::io::Result<_> {
            let temporary = private.join("s");
            let listener = std::os::unix::net::UnixListener::bind(&temporary)?;
            fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
            // The machine lock keeps a second runner out; a file here is left from a killed one.
            let _ = fs::remove_file(&path);
            fs::rename(&temporary, &path)?;
            Ok(listener)
        })();
        let _ = fs::remove_dir_all(&private);
        Ok(DisplayListener {
            listener: bound?,
            path,
        })
    }
}

#[cfg(unix)]
impl Drop for DisplayListener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A Vulkan `deviceUUID`: 16 bytes, written as 32 hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuUuid(pub [u8; 16]);

impl GpuUuid {
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl std::str::FromStr for GpuUuid {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, String> {
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{s:?} is not 32 hex digits"));
        }
        let mut uuid = [0u8; 16];
        for (i, byte) in uuid.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
        }
        Ok(GpuUuid(uuid))
    }
}

/// `dir` without Windows' verbatim prefix (`\\?\` or `\\?\UNC\`), so the core and
/// the runner derive display names and socket paths from one spelling.
pub fn plain_path(dir: &Path) -> PathBuf {
    let Some(text) = dir.to_str() else {
        return dir.to_path_buf();
    };
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else {
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
    }
}

/// The name a machine run with [`Display::Shm`] gives its display
/// (`display-shm=NAME`). It comes from the machine directory, so two
/// directories never share a name. Windows' verbatim spelling (`\\?\C:\...`)
/// hashes like the plain one, because the core and the runner spell a path
/// differently and must agree.
pub fn shm_name(dir: &Path) -> String {
    let plain = plain_path(dir);
    let digest = Sha256::digest(plain.as_os_str().as_encoded_bytes());
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("origami-{hex}")
}

/// The longest socket path the hosts take: a `sockaddr_un` holds 104 bytes on
/// macOS and 108 on Linux and Windows, one of them the terminator.
const SOCKET_PATH_MAX: usize = 100;

/// Where a machine run with [`Display::Shm`] listens for its viewer, passed to
/// QEMU as `display-shm-socket`, so a viewer finds it from the machine
/// directory alone and not from anyone's environment. It is
/// `state/display.sock` in the machine directory when that path is short
/// enough for a socket, else a short name in the system's temporary directory.
pub fn display_socket(dir: &Path) -> PathBuf {
    let dir = &plain_path(dir);
    let own = dir.join("state").join("display.sock");
    if own.as_os_str().len() <= SOCKET_PATH_MAX {
        return own;
    }
    socket_tmp().join(format!("{}.sock", shm_name(dir)))
}

fn socket_tmp() -> PathBuf {
    if cfg!(windows) {
        std::env::temp_dir()
    } else {
        PathBuf::from("/tmp")
    }
}

/// The Unix sockets QEMU listens on for a run: its console chardev, QMP, and
/// a second QMP that only hears events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSockets {
    pub console: PathBuf,
    pub qmp: PathBuf,
    pub events: PathBuf,
}

impl RunSockets {
    /// `state/{console,qmp,events}.sock`, or a short name in the temporary
    /// directory when that path is too long for a socket. Errors when even
    /// that is too long.
    pub fn of(dir: &Path) -> Result<Self> {
        let dir = &plain_path(dir);
        let at = |name: &str| -> Result<PathBuf> {
            let own = dir.join("state").join(format!("{name}.sock"));
            if own.as_os_str().len() <= SOCKET_PATH_MAX {
                return Ok(own);
            }
            let short = socket_tmp().join(format!("{}-{name}.sock", shm_name(dir)));
            if short.as_os_str().len() > SOCKET_PATH_MAX {
                return Err(format!(
                    "the temporary directory is too deep for a socket: {}",
                    short.display()
                )
                .into());
            }
            Ok(short)
        };
        Ok(Self {
            console: at("console")?,
            qmp: at("qmp")?,
            events: at("events")?,
        })
    }

    /// Socket path for an additional node-0 serial line beside `console`.
    pub fn serial_socket(&self, index: usize) -> PathBuf {
        let parent = self.console.parent().unwrap_or_else(|| Path::new("."));
        let file = self
            .console
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("console.sock");
        let name = match file.strip_suffix("console.sock") {
            Some(prefix) => format!("{prefix}s{index}.sock"),
            None => format!("s{index}.sock"),
        };
        parent.join(name)
    }
}

#[cfg(unix)]
impl From<&run_record::PrivatePaths> for RunSockets {
    fn from(paths: &run_record::PrivatePaths) -> Self {
        Self {
            console: paths.console.clone(),
            qmp: paths.qmp.clone(),
            events: paths.events.clone(),
        }
    }
}

/// The display device id and head number of each graphic head, in head order.
pub fn head_devices(build: &Build, file: &MachineFile) -> Vec<(String, u32)> {
    origami_machine::graphics::heads(build, &file.pipe)
        .into_iter()
        .map(|h| (build.engine_slot(&h.slot).to_string(), h.head))
        .collect()
}

/// Where each head of the machine is served for `--display vnc` from
/// `port`: the head and its TCP port, in port order. A machine with one
/// head has the single server a VNC display always had.
pub fn vnc_ports(
    build: &Build,
    file: &MachineFile,
    port: u16,
) -> Result<Vec<(origami_machine::graphics::Head, u16)>> {
    let heads = origami_machine::graphics::heads(build, &file.pipe);
    let last = u32::from(port) + heads.len().saturating_sub(1) as u32;
    if last > u32::from(u16::MAX) {
        return Err(format!(
            "{} heads need VNC ports {port} to {last}, past the last port",
            heads.len()
        )
        .into());
    }
    Ok(heads.into_iter().zip(port..).collect())
}

/// Where the bundled programs are. Resolved once, from `ORIGAMI_RUNTIME_DIR`
/// when it is set (a directory holding QEMU and its tools, as the archive's
/// `libexec/origami` does) and otherwise relative to this executable.
#[derive(Clone, Debug)]
pub struct Runtime {
    qemu: PathBuf,
    qemu_img: PathBuf,
    machine_init: PathBuf,
    /// None for a build tree, whose QEMU finds its own data.
    data: Option<PathBuf>,
    instigator: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    release_digest: Option<String>,
}

impl Runtime {
    /// Use independently supplied executable and data directories.
    pub fn with_paths(
        dir: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
        instigator: Option<PathBuf>,
    ) -> Self {
        let dir = dir.into();
        Self::with_executables(
            dir.join(binary_name("qemu-system-mips64")),
            dir.join(binary_name("qemu-img")),
            dir.join(binary_name("qemu-sgi-machine-init")),
            data,
            instigator,
        )
    }

    pub fn with_executables(
        qemu: impl Into<PathBuf>,
        qemu_img: impl Into<PathBuf>,
        machine_init: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
        instigator: Option<PathBuf>,
    ) -> Self {
        Self {
            qemu: qemu.into(),
            qemu_img: qemu_img.into(),
            machine_init: machine_init.into(),
            data: Some(data.into()),
            instigator,
            cache_dir: None,
            release_digest: None,
        }
    }

    /// Leave QEMU to find its own data, as it does from the directory it was built in.
    pub fn without_data(mut self) -> Self {
        self.data = None;
        self
    }

    /// The digest of the release manifest the Android APK shipped.
    pub fn with_release_digest(mut self, digest: impl Into<String>) -> Self {
        self.release_digest = Some(digest.into());
        self
    }

    pub fn release_digest(&self) -> Option<&str> {
        self.release_digest.as_deref()
    }

    pub fn with_cache_dir(mut self, cache_dir: impl Into<PathBuf>) -> Self {
        self.cache_dir = Some(cache_dir.into());
        self
    }

    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    fn runner_arguments(&self) -> Vec<std::ffi::OsString> {
        let mut args = vec![
            "--qemu-executable".into(),
            self.qemu.as_os_str().into(),
            "--qemu-img-executable".into(),
            self.qemu_img.as_os_str().into(),
            "--machine-init-executable".into(),
            self.machine_init.as_os_str().into(),
        ];
        if let Some(path) = &self.data {
            args.push("--qemu-data".into());
            args.push(path.as_os_str().into());
        }
        if let Some(path) = &self.instigator {
            args.push("--instigator-executable".into());
            args.push(path.as_os_str().into());
        }
        if let Some(path) = &self.cache_dir {
            args.push("--cache-dir".into());
            args.push(path.as_os_str().into());
        }
        if let Some(digest) = &self.release_digest {
            args.push("--android-release-digest".into());
            args.push(digest.into());
        }
        args
    }

    pub fn locate() -> Result<Self> {
        Self::locate_with_qemu(None)
    }

    /// Locate the runtime, optionally overriding QEMU from a packaged runtime
    /// directory or raw Meson build directory (`--qemu` or `ORIGAMI_QEMU`).
    pub fn locate_with_qemu(qemu_dir: Option<&Path>) -> Result<Self> {
        let exe = std::env::current_exe()?;
        let env_runtime = std::env::var_os("ORIGAMI_RUNTIME_DIR").map(PathBuf::from);
        let env_instigator = origami_machine::instigator::env_override();
        let packaged = Self::resolve_with(env_runtime, &exe, env_instigator.as_deref())?;
        let env_qemu = std::env::var_os("ORIGAMI_QEMU")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let selected_qemu = qemu_dir.or(env_qemu.as_deref());
        match selected_qemu {
            Some(dir) => Ok(Self::resolve_qemu_dir(
                dir,
                None,
                &packaged,
                env_instigator.as_deref(),
                &exe,
            )),
            None => Ok(packaged),
        }
    }

    /// Build a runtime from either a packaged layout (`bin/` + `share/origami/qemu`
    /// or flat `libexec/origami`) or a raw Meson build directory, falling back to
    /// `packaged` for `qemu-img` when the build tree omitted it.
    pub fn from_qemu_dir(dir: &Path, packaged: &Self) -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let env_instigator = origami_machine::instigator::env_override();
        Self::resolve_qemu_dir(dir, None, packaged, env_instigator.as_deref(), &exe)
    }

    pub(crate) fn resolve_qemu_dir(
        dir: &Path,
        arch: Option<&str>,
        packaged: &Self,
        env_instigator: Option<&Path>,
        exe: &Path,
    ) -> Self {
        let instigator = Some(origami_machine::instigator::resolve(
            None,
            env_instigator,
            Some(dir),
            exe,
        ));
        let meson_init = dir
            .join("tools")
            .join("sgi")
            .join(binary_name("qemu-sgi-machine-init"));
        let is_meson = meson_init.is_file()
            || (dir.join("pc-bios").join("keymaps").is_dir() && !dir.join("bin").is_dir());
        if is_meson {
            let own_img = dir.join(binary_name("qemu-img"));
            let qemu_img = if own_img.is_file() {
                own_img
            } else {
                packaged.qemu_img()
            };
            let qemu = find_qemu_system(dir, arch);
            return Self::with_executables(qemu, qemu_img, meson_init, "", instigator)
                .without_data();
        }
        let prefix_bin = dir.join("bin");
        let (bin_dir, data) = if prefix_bin.is_dir()
            && (dir.join("share").join("origami").join("qemu").is_dir()
                || has_qemu_system(&prefix_bin))
        {
            (prefix_bin, dir.join("share").join("origami").join("qemu"))
        } else {
            (
                dir.to_path_buf(),
                dir.join("..")
                    .join("..")
                    .join("share")
                    .join("origami")
                    .join("qemu"),
            )
        };
        let qemu = find_qemu_system(&bin_dir, arch);
        let own_img = bin_dir.join(binary_name("qemu-img"));
        let qemu_img = if own_img.is_file() {
            own_img
        } else {
            packaged.qemu_img()
        };
        let machine_init = bin_dir.join(binary_name("qemu-sgi-machine-init"));
        Self::with_executables(qemu, qemu_img, machine_init, data, instigator)
    }

    /// The runtime for the executable `exe` and the runtime directory
    /// named by the environment, if any.
    #[cfg(test)]
    fn resolve(selected: Option<PathBuf>, exe: &Path) -> Result<Self> {
        let env_instigator = origami_machine::instigator::env_override();
        Self::resolve_with(selected, exe, env_instigator.as_deref())
    }

    fn resolve_with(
        selected: Option<PathBuf>,
        exe: &Path,
        env_instigator: Option<&Path>,
    ) -> Result<Self> {
        let beside = origami_machine::instigator::real_exe_dir(exe)?;
        let instigator =
            origami_machine::instigator::resolve(None, env_instigator, selected.as_deref(), exe);
        let dir = selected.unwrap_or_else(|| beside.join("..").join("libexec").join("origami"));
        let data = dir
            .join("..")
            .join("..")
            .join("share")
            .join("origami")
            .join("qemu");
        Ok(Self::with_paths(dir, data, Some(instigator)))
    }

    pub fn qemu(&self) -> PathBuf {
        self.qemu.clone()
    }

    /// Resolve `qemu-system-<arch>` beside [`Self::qemu`], falling back to the
    /// configured executable when it is not a `qemu-system-*` binary (e.g. Android).
    pub fn qemu_for_arch(&self, arch: &str) -> PathBuf {
        crate::describe::program_for(&self.qemu, arch)
    }

    /// The program that has `build`'s machine type.
    pub fn qemu_for_build(&self, build: &Build) -> PathBuf {
        self.qemu_for_arch(&build.target)
    }

    pub fn qemu_img(&self) -> PathBuf {
        self.qemu_img.clone()
    }

    pub fn machine_init(&self) -> PathBuf {
        self.machine_init.clone()
    }

    /// A packaged QEMU's data directory, which holds the keymaps.
    pub fn data(&self) -> Option<&Path> {
        self.data.as_deref()
    }

    /// The options that point a packaged QEMU at its data directory.
    pub fn data_arguments(&self) -> Vec<String> {
        self.data()
            .map(|data| vec!["-L".into(), data.display().to_string()])
            .unwrap_or_default()
    }

    /// The bundled Instigator, which must exist.
    pub fn instigator(&self) -> Result<&Path> {
        let path = self
            .instigator
            .as_deref()
            .ok_or("packaged Instigator missing")?;
        if !path.is_file() {
            return Err(format!("packaged Instigator missing: {}", path.display()).into());
        }
        Ok(path)
    }
}

#[cfg(any(test, target_os = "android"))]
fn command_with_library_dir(program: &Path, directory: &Path) -> Command {
    let mut command = Command::new(program);
    command.env("LD_LIBRARY_PATH", directory);
    command
}

/// Launch an installed executable with its own native library directory.
pub fn packaged_command(program: &Path) -> Command {
    #[cfg(target_os = "android")]
    return command_with_library_dir(program, program.parent().unwrap_or(Path::new("")));
    #[cfg(not(target_os = "android"))]
    Command::new(program)
}

fn binary_name(stem: &str) -> String {
    origami_machine::instigator::binary_name(stem)
}

fn has_qemu_system(dir: &Path) -> bool {
    fs::read_dir(dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("qemu-system-"))
        })
    })
}

fn find_qemu_system(dir: &Path, arch: Option<&str>) -> PathBuf {
    if let Some(arch) = arch {
        return dir.join(crate::describe::qemu_binary_name(arch));
    }
    let default = dir.join(crate::describe::qemu_binary_name(
        crate::describe::DEFAULT_ARCH,
    ));
    if default.is_file() {
        return default;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let text = name.to_str()?;
                (text.starts_with("qemu-system-") && entry.path().is_file()).then(|| entry.path())
            })
            .collect();
        found.sort();
        if let Some(first) = found.into_iter().next() {
            return first;
        }
    }
    default
}

/// A product program in the sibling `bin` or beside the executable: an app
/// named `Origami` cannot share a directory with `origami` on macOS or Windows.
pub(crate) fn product_program(exe_dir: &Path, stem: &str) -> PathBuf {
    origami_machine::instigator::product_program(exe_dir, stem)
}

fn resolve_forwards(
    forwards: &[origami_machine::PortForward],
) -> Result<(Vec<origami_machine::PortForward>, Vec<ForwardProbe>)> {
    let mut resolved = Vec::with_capacity(forwards.len());
    let mut probes = Vec::with_capacity(forwards.len());
    let mut seen = std::collections::HashSet::new();
    for rule in forwards {
        if rule.host_port != 0 {
            resolved.push(rule.clone());
            continue;
        }
        let mut chosen = None;
        for _ in 0..64 {
            let probe = if rule.protocol == "udp" {
                let s = std::net::UdpSocket::bind("127.0.0.1:0")?;
                let p = s.local_addr()?.port();
                (p, ForwardProbe::Udp(s))
            } else {
                let l = std::net::TcpListener::bind("127.0.0.1:0")?;
                let p = l.local_addr()?.port();
                (p, ForwardProbe::Tcp(l))
            };
            if seen.insert((rule.protocol.clone(), probe.0)) {
                chosen = Some(probe);
                break;
            }
        }
        let (port, probe) = chosen
            .ok_or_else(|| format!("cannot allocate ephemeral host port for {}", rule.name))?;
        probes.push(probe);
        let mut r = rule.clone();
        r.host_port = port;
        resolved.push(r);
    }
    Ok((resolved, probes))
}

#[allow(dead_code)]
enum ForwardProbe {
    Tcp(std::net::TcpListener),
    Udp(std::net::UdpSocket),
}

#[cfg(test)]
fn replace_hostfwd_args(
    args: &mut [String],
    old: &[origami_machine::PortForward],
    new: &[origami_machine::PortForward],
) {
    for (o, n) in old.iter().zip(new.iter()) {
        if o.host_port == n.host_port {
            continue;
        }
        let old_tok = format!(
            ",hostfwd={}:127.0.0.1:{}-:{}",
            o.protocol, o.host_port, o.guest_port
        );
        let new_tok = format!(
            ",hostfwd={}:127.0.0.1:{}-:{}",
            n.protocol, n.host_port, n.guest_port
        );
        for arg in args.iter_mut() {
            if arg.contains(&old_tok) {
                *arg = arg.replace(&old_tok, &new_tok);
            }
        }
    }
}

fn user_network(dir: &Path, file: &MachineFile, ipv4_only: bool) -> Result<String> {
    let mut option = crate::user_netdev(&Addresses::of(file)?);
    if ipv4_only {
        option.push_str(",ipv6=off");
    }
    // DHCP offers the directory name as the guest's hostname when it is a
    // valid one; IRIX keeps its own name otherwise.
    if let Some(name) = dhcp_hostname(dir) {
        option.push_str(&format!(",hostname={name}"));
    }
    for rule in &file.network.forward {
        option.push_str(&format!(
            ",hostfwd={}:127.0.0.1:{}-:{}",
            rule.protocol, rule.host_port, rule.guest_port
        ));
    }
    Ok(option)
}

/// One fixed suggestion per host-backed mode, shown beside QEMU's own error.
pub fn network_hint(file: &MachineFile) -> Option<String> {
    let endpoint = file.network.endpoint.as_deref().unwrap_or("");
    let interface = file.network.interface.as_deref().unwrap_or("");
    match file.network.mode.as_str() {
        "tap" if cfg!(windows) => Some(format!(
            "hint: tap mode needs a TAP-Windows6 adapter named {interface} in Network \
             Connections; without administrator rights, set its Non-Admin Access"
        )),
        "tap" => Some(format!(
            "hint: tap mode needs a tap device you own; once, as root:\n      \
             ip tuntap add dev {interface} mode tap user $USER && \
             ip link set {interface} master br0 up"
        )),
        "vmnet" => Some(format!(
            "hint: no socket_vmnet daemon at {endpoint}; \
             brew install socket_vmnet && sudo brew services start socket_vmnet"
        )),
        _ => None,
    }
}

/// The `-M` piece that parks an idle guest CPU.
const IDLE_PARK: &str = ",idle-detect=on";

/// Products where the park is measured on IRIX 6.5.30 to cut idle host CPU by
/// 43 to 92% with the guest's clock unchanged: IP27, IP30 and IP35. The O2
/// never engages it. See the guest-idle design's Measurements in the Origami
/// repository.
const IDLE_PARK_PRODUCTS: &[&str] = &[
    "origin200",
    "origin2000-deskside",
    "origin2000-rack",
    "onyx2-deskside",
    "onyx2-rack",
    "octane",
    "origin350",
    "origin300",
    "octane2",
    "fuel",
    "tezro",
    "tezro-rack",
];

/// Whether a launch turns the park on unasked: a listed product whose QEMU
/// offers the setting, since an older QEMU would refuse the property.
fn idle_park_by_default(build: &Build) -> bool {
    IDLE_PARK_PRODUCTS.contains(&build.product.as_str()) && build.setting("idle-detect").is_some()
}

/// Append the unsupported QEMU options last, so they override what the CLI
/// generated: first those in machine.toml, then this run's `--engine-arg`s.
pub fn append_extra_args(
    args: &mut Vec<String>,
    file: &MachineFile,
    once: &[String],
) -> Result<()> {
    let extra_args = file.engine.extra_args();
    check_extra_args(&extra_args)?;
    check_extra_args(once)?;
    // QEMU refuses the park together with instruction counting or replay.
    if extra_args
        .iter()
        .chain(once)
        .any(|a| matches!(a.as_str(), "-icount" | "--icount"))
    {
        if let Some(machine) = args
            .iter()
            .position(|a| a == "-M")
            .and_then(|i| args.get_mut(i + 1))
        {
            *machine = machine.replace(IDLE_PARK, "");
        }
    }
    args.extend(extra_args);
    args.extend(once.iter().cloned());
    Ok(())
}

/// Options Origami itself relies on to find and drive the guest: its QMP
/// endpoint, QEMU name and console. Overriding them cuts off `status`, `stop`
/// and `console`, so they are refused.
pub fn check_extra_args(extra: &[String]) -> Result<()> {
    for (index, arg) in extra.iter().enumerate() {
        let owned = matches!(
            arg.as_str(),
            "-name" | "--name" | "-qmp" | "--qmp" | "-serial" | "--serial"
        ) || (matches!(arg.as_str(), "-chardev" | "--chardev")
            && extra.get(index + 1).is_some_and(|value| {
                value.contains("id=origami-console")
                    || value.contains("id=origami-serial-")
                    || value.contains("id=origami-port-")
            }));
        if owned {
            return Err(format!(
                "extra QEMU argument {arg} is refused: Origami uses it to control the machine"
            )
            .into());
        }
    }
    Ok(())
}

pub use origami_machine::shell_quote;

pub fn arguments(
    machines: &Description,
    dir: &Path,
    file: &MachineFile,
    build: &Build,
    display: Display,
) -> Result<Vec<String>> {
    arguments_with(machines, dir, file, build, display, None, None)
}

/// [`arguments`], with the machine's network behind the share switch when
/// `shares` names the ports it listens on.
pub fn arguments_with(
    machines: &Description,
    dir: &Path,
    file: &MachineFile,
    build: &Build,
    display: Display,
    shares: Option<&origami_machine::shares::Ports>,
    icount: Option<Icount>,
) -> Result<Vec<String>> {
    launch_arguments(
        machines,
        dir,
        dir,
        file,
        build,
        display,
        shares,
        DriveCache::default(),
        false,
        false,
        None,
        None,
        icount,
        VendorSpecificProp::ScsiHd,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_arguments(
    machines: &Description,
    dir: &Path,
    state_dir: &Path,
    file: &MachineFile,
    build: &Build,
    display: Display,
    shares: Option<&origami_machine::shares::Ports>,
    drive_cache: DriveCache,
    android_ahb: bool,
    ipv4_only: bool,
    display_path: Option<&Path>,
    rtc_override: Option<&str>,
    icount_override: Option<Icount>,
    vendor_specific_prop: VendorSpecificProp,
) -> Result<Vec<String>> {
    let data = launch_data(build)?;
    let mut machine = data.machine_options;
    let count_off = icount_override == Some(Icount::Off);
    let clock = build.clock.as_ref();
    if count_off && clock.is_some_and(|c| c.icount_off == Some(false)) {
        return Err(format!("{} cannot run without instruction counting", build.id).into());
    }
    if let (Some(Icount::Shift(shift)), Some(shifts)) = (
        icount_override,
        clock.and_then(|c| c.icount_shifts.as_deref()),
    ) {
        if !shifts.contains(&shift) {
            let allowed: Vec<String> = shifts.iter().map(u32::to_string).collect();
            let takes = if allowed.is_empty() {
                "takes no --icount shift".into()
            } else {
                format!(
                    "does not take --icount {shift}; it takes {} or off",
                    allowed.join(", ")
                )
            };
            return Err(format!("{} {takes}", build.id).into());
        }
    }
    // A run without counting turns on what the engine pairs with it,
    // unless the machine says otherwise.
    let off_setting = clock.and_then(|c| c.icount_off_setting.as_deref());
    let mut set = machines.inputs(build, file);
    if let Some(name) = off_setting.filter(|_| count_off) {
        set.entry(name.into()).or_insert_with(|| "on".into());
    }
    origami_machine::settings::validate(machines, build, &set)?;
    let inputs = crate::settings::render(machines, build, &set)?;
    machine.push_str(&inputs.machine);
    let cpu = (data.names_cpu || !inputs.cpu.is_empty())
        .then(|| format!("{}{}", build.processor.part, inputs.cpu));
    if let Some(identity) = &file.identity {
        if !nic_takes_mac(build) {
            machine.push_str(&format!(",{}={}", mac_property(build), identity.mac));
            if let Some(emu_id) = identity.emu_id {
                machine.push_str(&format!(",emu-id={emu_id}"));
            }
        }
    }
    machine.push_str(&data.fixed_options);
    if let Display::Shm { gpu } = display {
        machine.push_str(&format!(
            ",display-shm={},display-shm-socket={}",
            shm_name(state_dir),
            qemu_path_option(&display_socket(state_dir))
        ));
        if let Some(gpu) = gpu {
            machine.push_str(&format!(",display-shm-gpu={}", gpu.hex()));
        }
    }
    for property in crate::graphics::machine_properties(build, &file.pipe) {
        machine.push_str(&format!(",{}={}", property.name, property.value));
    }
    let boards = crate::boards::arguments(machines, build, file)?;
    machine.push_str(&boards.machine);
    // Each store is a block node bound through the machine property of the
    // same name, unless it says otherwise.
    let mut storage = Vec::new();
    for item in &build.stores {
        if let Some(bind) = &item.bind {
            storage.extend(bound_store(bind, item, &state_path(state_dir, item))?);
            continue;
        }
        machine.push_str(&format!(",{}={}", item.property(), item.name));
        storage.extend([
            "-blockdev".into(),
            format!(
                "driver=raw,node-name={},file.driver=file,file.filename={}{}",
                item.name,
                qemu_path_option(&state_path(state_dir, item)),
                if item.read_only { ",read-only=on" } else { "" }
            ),
        ]);
    }
    // An image given as a machine property is what the store made from it
    // holds, and the store is a regular file of the right size.
    for item in &build.firmware {
        let store = build.stores.iter().find(|store| store.initial == item.name);
        if let (Some(property), Some(store)) = (&item.property, store) {
            machine.push_str(&format!(
                ",{property}={}{}",
                qemu_path_option(&state_path(state_dir, store)),
                data.image_geometry
            ));
        }
    }
    let memory: u32 = file
        .machine
        .memory_per_node
        .trim_end_matches("MiB")
        .parse()?;
    // A machine that starts with instruction counting runs on virtual time:
    // counting needs one TCG thread, and the guest's clock follows the count.
    let shift = match icount_override {
        Some(Icount::Shift(shift)) => Some(shift),
        Some(Icount::Off) => None,
        None => clock.and_then(|clock| clock.default_icount_shift),
    };
    let counted_clock = shift.map(|shift| {
        let default_rtc = clock.and_then(|clock| clock.default_rtc.as_deref());
        (shift, default_rtc.unwrap_or("vm"))
    });
    if let Some(name) = off_setting.filter(|_| counted_clock.is_some()) {
        if set
            .get(name)
            .is_some_and(|value| matches!(value.as_str(), "on" | "true" | "yes"))
        {
            return Err(format!(
                "{name} is on, which needs instruction counting off: run with --icount off"
            )
            .into());
        }
    }
    if counted_clock.is_none()
        && idle_park_by_default(build)
        && file.engine.idle_detect_default()
        && !file.machine.inputs.contains_key("idle-detect")
    {
        machine.push_str(IDLE_PARK);
    }
    let mut args = vec![
        // Default devices create a second, empty SDL window beside RAD4.
        "-nodefaults".into(),
        "-accel".into(),
        if counted_clock.is_some() {
            "tcg,thread=single"
        } else if build.cpus > 1 {
            "tcg,thread=multi"
        } else {
            "tcg"
        }
        .into(),
        "-M".into(),
        machine,
    ];
    if let Some(cpu) = cpu {
        args.extend(["-cpu".into(), cpu]);
    }
    args.extend(["-smp".into(), build.cpus.to_string()]);
    args.extend(["-m".into(), (memory * build.nodes).to_string()]);
    let rtc_choice = rtc_override.or(file.machine.rtc.as_deref());
    let rtc_arg = rtc_choice
        .map(origami_machine::parse_rtc)
        .transpose()?
        .map(|spec| spec.qemu_rtc_arg());
    if let Some((shift, default_rtc)) = counted_clock {
        // Unpaced, guest time runs away from the host's.
        let pace = if clock.is_some_and(|c| c.default_icount_sleep) {
            "on"
        } else {
            "off"
        };
        args.extend([
            "-icount".into(),
            format!("shift={shift},align={pace},sleep={pace}"),
            "-rtc".into(),
            rtc_arg.unwrap_or_else(|| format!("clock={default_rtc}")),
        ]);
    } else if let Some(rtc) = rtc_arg {
        args.extend(["-rtc".into(), rtc]);
    }
    args.extend(storage);
    match display {
        Display::Local => args.extend(["-display".into(), "sdl,window-close=off".into()]),
        Display::Vnc { port } => {
            let ports = vnc_ports(build, file, port)?;
            if ports.len() > 1 {
                // One server per head, each showing its own console.
                for (head, port) in ports {
                    args.extend([
                        "-display".into(),
                        format!(
                            "vnc=127.0.0.1:{},display={},head={}",
                            port - 5900,
                            build.engine_slot(&head.slot),
                            head.head
                        ),
                    ]);
                }
            } else {
                args.extend(["-display".into(), format!("vnc=127.0.0.1:{}", port - 5900)])
            }
        }
        Display::Shm { .. } | Display::None => args.extend(["-display".into(), "none".into()]),
        Display::ShmV4 { fd } => {
            args.extend(["-display".into(), "none".into(), "-device".into()]);
            let mut device = match fd {
                Some(fd) => format!("display-shm,fd={fd}"),
                None => format!(
                    "display-shm,path={}",
                    qemu_path_option(
                        &display_path.map_or_else(|| display_socket(dir), Path::to_path_buf)
                    )
                ),
            };
            if android_ahb {
                device.push_str(",android-ahb=on");
            }
            args.push(device);
        }
    }
    for global in &inputs.globals {
        args.extend(["-global".into(), global.clone()]);
    }
    args.extend(crate::graphics::arguments(build, &file.pipe)?);
    args.extend(crate::graphics::host_gpu_arguments(
        build,
        &file.pipe,
        file.engine.host_gpu(),
    ));
    args.extend(boards.devices);
    // IRIX numbers a keyboard and mouse into /etc/ioconfig.conf at boot, and
    // one plugged in later keeps ID -1, which X never opens. So they are
    // present from power-on on every run. A relative mouse: IRIX reads a
    // tablet's absolute coordinates as signed relative motion.
    if build.usb_input {
        args.extend([
            "-device".into(),
            "usb-kbd,bus=usb-bus.0".into(),
            "-device".into(),
            "usb-mouse,bus=usb-bus.0".into(),
        ]);
    }
    for (index, drive) in file.drive.iter().enumerate() {
        add_drive(
            &mut args,
            dir,
            build,
            drive,
            index,
            drive_cache,
            vendor_specific_prop,
        )?;
    }
    // Lines before the console get no backend, so each device can tell it
    // has none. Later lines are left off.
    for _ in 0..origami_machine::serial::console_line(build, file.machine.console.as_deref())? {
        args.extend(["-serial".into(), "none".into()]);
    }
    args.extend(["-serial".into(), "stdio".into()]);
    if let Some(plp) = file.port.iter().find(|p| p.name == "plp0") {
        let chardev = bound_port_chardev("origami-port-plp0", &plp.socket)?;
        args.extend([
            "-chardev".into(),
            chardev,
            "-parallel".into(),
            "chardev:origami-port-plp0".into(),
        ]);
    }
    let backend = match file.network.mode.as_str() {
        "none" => None,
        "user" => Some(user_network(dir, file, ipv4_only)?),
        mode @ ("private" | "vmnet" | "tap") => Some(if mode == "tap" {
            let interface = file
                .network
                .interface
                .as_deref()
                .ok_or("tap network needs interface")?;
            // Origami runs no host scripts; the user sets up the device.
            let scripts = if cfg!(windows) {
                ""
            } else {
                ",script=,downscript="
            };
            format!(
                "tap,id=net0,ifname={}{scripts}",
                interface.replace(',', ",,")
            )
        } else {
            // A private network without an endpoint is one `run` hosts, on a
            // port it picks when it starts.
            let endpoint = match file.network.endpoint.as_deref() {
                Some(endpoint) => endpoint,
                None if mode == "private" => "tcp:127.0.0.1:<hosted-port>",
                None => return Err(format!("{mode} network needs endpoint").into()),
            };
            if endpoint.contains('<') {
                format!(
                    "stream,id=net0,server=off,addr.type=inet,addr.host=127.0.0.1,addr.port={},reconnect-ms=1000",
                    "<hosted-port>"
                )
            } else if let Some(address) = tcp_endpoint(endpoint)? {
                format!(
                    "stream,id=net0,server=off,addr.type=inet,addr.host={},addr.port={},reconnect-ms=1000",
                    address.ip(), address.port()
                )
            } else {
                // The server on the other end, socket_vmnet or Instigator, can
                // start after the guest or restart under it.
                format!(
                    "stream,id=net0,server=off,addr.type=unix,addr.path={},reconnect-ms=1000",
                    qemu_path_option(&resolve(dir, endpoint))
                )
            }
        }),
        _ => return Err("network mode must be user, none, private, tap or vmnet".into()),
    };
    match (backend, shares) {
        (Some(backend), Some(ports)) => {
            // The machine's network joins hub 1 beside the switch's second
            // connection; the NIC talks to the switch alone.
            args.extend(["-netdev".into(), backend]);
            args.extend(crate::shares::netdev_arguments(ports));
            args.extend(["-net".into(), nic_option(build, file, "share-guest")]);
        }
        (Some(backend), None) => args.extend([
            "-netdev".into(),
            backend,
            "-net".into(),
            nic_option(build, file, "net0"),
        ]),
        (None, _) => args.extend(["-nic".into(), "none".into()]),
    }
    Ok(args)
}

/// The options that give QEMU a store it does not take as a machine property.
fn bound_store(bind: &serde_json::Value, item: &Store, path: &Path) -> Result<[String; 2]> {
    #[derive(serde::Deserialize)]
    #[serde(tag = "kind", rename_all = "kebab-case")]
    enum Bind {
        /// The PROM image itself.
        Bios,
        Global {
            device: String,
            property: String,
        },
    }
    let path = path.display();
    match serde::Deserialize::deserialize(bind) {
        Ok(Bind::Bios) => Ok(["-bios".into(), path.to_string()]),
        Ok(Bind::Global { device, property }) => {
            Ok(["-global".into(), format!("{device}.{property}={path}")])
        }
        Err(error) => Err(format!("cannot attach the machine's {}: {error}", item.name).into()),
    }
}

/// Whether the machine's address goes to its onboard Ethernet, there being no
/// identity property on the machine itself.
fn nic_takes_mac(build: &Build) -> bool {
    let mac = build.default_network().and_then(|nic| nic.mac.as_ref());
    mac.is_some_and(|mac| mac.emu_id_prefix.is_some())
}

/// The `-M` property that sets the machine's identity address.
fn mac_property(build: &Build) -> &str {
    build
        .default_network()
        .and_then(|adapter| adapter.mac.as_ref()?.machine_property.as_deref())
        .unwrap_or("mac")
}

/// The `-net nic` binding net0 to the machine's default onboard Ethernet.
/// Its address is the machine's mac= unless the machine list says the
/// adapter takes its own. A model-less NIC binds the first onboard one, for
/// a QEMU whose machine list does not name the model.
fn nic_option(build: &Build, file: &MachineFile, netdev: &str) -> String {
    let adapter = build.default_network();
    let mut option = "nic".to_string();
    if let Some(model) = adapter.and_then(|adapter| adapter.nic_model.as_deref()) {
        option.push_str(&format!(",model={model}"));
    }
    option.push_str(&format!(",netdev={netdev}"));
    if let (Some(adapter), Some(identity)) = (adapter, &file.identity) {
        if let (Some(mac), Some(name)) = (&adapter.mac, &adapter.nic_mac_option) {
            if !mac.derived || nic_takes_mac(build) {
                option.push_str(&format!(",{name}={}", identity.mac));
            }
        }
    }
    option
}

/// qcow2 keeps new cluster mappings in memory until a flush, so a killed QEMU
/// would otherwise lose writes the guest saw complete.
const QCOW2_CACHE: &str = "writethrough";

/// The cache option of a drive, from the runner's drive cache choice.
fn drive_cache(format: &str, read_only: bool, cache: DriveCache) -> String {
    if cache.qcow2_write_through && format == "qcow2" && !read_only {
        format!(",cache={QCOW2_CACHE}")
    } else {
        String::new()
    }
}

fn add_drive(
    args: &mut Vec<String>,
    dir: &Path,
    build: &Build,
    drive: &Drive,
    index: usize,
    cache: DriveCache,
    vendor_specific_prop: VendorSpecificProp,
) -> Result<()> {
    let path = resolve(dir, &drive.image);
    let format = origami_machine::disk_format(&path);
    // A CHD disk takes guest writes into <image>.diff.chd and folds them
    // back at a clean exit; overlay=on keeps the diff instead. A CHD still
    // marked overlay here has such a diff, or cannot have a qcow2 overlay.
    let overlay = if drive.overlay && format == "chd" {
        ",overlay=on"
    } else {
        ""
    };
    let cache = drive_cache(format, drive.read_only, cache);
    let id = format!("drive{index}");
    args.extend([
        "-drive".into(),
        format!(
            "if=none,id={id},file={},format={format},readonly={}{overlay}{cache}",
            qemu_path_option(&path),
            if drive.read_only { "on" } else { "off" }
        ),
    ]);
    let mut device = match drive.kind.as_str() {
        "cdrom" => "scsi-cd",
        "tape" => "scsi-tape",
        _ => "scsi-hd",
    };
    // A port on a Fibre Channel private loop needs names of its own. These
    // are synthetic, NAA type 2 with no vendor part, and the loop ID keeps
    // every port's apart.
    let bus = build.scsi_bus_name(drive.bus);
    let loop_names = if build
        .scsi_bus(drive.bus)
        .is_some_and(|adapter| adapter.kind == "fc-loop")
    {
        format!(
            ",port_wwn=0x21000000000000{0:02x},wwn=0x20000000000000{0:02x}",
            drive.target
        )
    } else {
        String::new()
    };
    let block_size = build
        .scsi_bus(drive.bus)
        .and_then(|bus| bus.cdrom_block_size)
        .filter(|_| device == "scsi-cd");
    let block_size = block_size.map_or_else(String::new, |size| {
        format!(",logical_block_size={size},physical_block_size={size}")
    });
    let mut inquiry = String::new();
    let esc = |v: &str| v.replace(',', ",,");
    if let Some(vendor) = drive.vendor.as_deref().filter(|s| !s.is_empty()) {
        inquiry.push_str(&format!(",vendor={}", esc(vendor)));
    }
    if let Some(product) = drive.product.as_deref().filter(|s| !s.is_empty()) {
        inquiry.push_str(&format!(",product={}", esc(product)));
    }
    if let Some(serial) = drive.serial.as_deref().filter(|s| !s.is_empty()) {
        inquiry.push_str(&format!(",serial={}", esc(serial)));
    }
    if let Some(vs) = drive.vendor_specific.as_deref().filter(|s| !s.is_empty()) {
        match vendor_specific_prop {
            VendorSpecificProp::ScsiHdInquiry if device == "scsi-hd" => {
                device = "scsi-hd-inquiry";
                inquiry.push_str(&format!(",inquiry-vendor-specific={}", esc(vs)));
            }
            VendorSpecificProp::ScsiHd => {
                inquiry.push_str(&format!(",vendor-specific={}", esc(vs)));
            }
            _ => {
                return Err(format!(
                    "drive '{}' sets vendor-specific INQUIRY data, but this QEMU does not advertise a vendor-specific property on {device}",
                    drive.name
                )
                .into());
            }
        }
    }
    args.extend([
        "-device".into(),
        format!(
            "{device},bus={bus},scsi-id={},lun=0,drive={id}{loop_names}{block_size}{inquiry}",
            drive.target
        ),
    ]);
    Ok(())
}

/// A run's `--icount`: a TCG shift, or no instruction counting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icount {
    Off,
    Shift(u32),
}

impl std::str::FromStr for Icount {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value.parse() {
            _ if value == "off" => Ok(Self::Off),
            Ok(shift @ 0..=10) => Ok(Self::Shift(shift)),
            _ => Err("expected a shift from 0 to 10, or off"),
        }
    }
}

impl std::fmt::Display for Icount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Off => f.write_str("off"),
            Self::Shift(shift) => shift.fmt(f),
        }
    }
}

/// Who started a runner, and how.
#[derive(Clone, Debug, Default)]
pub struct Start {
    /// Start QEMU paused, until a client sends `cont`.
    pub hold: bool,
    /// Give the guest no sound.
    pub no_audio: bool,
    /// Boot with temporary overlays and state outside the base directory.
    pub ephemeral: bool,
    /// Boot with drives detached (diskless to firmware).
    pub prom_only: bool,
    /// Optional `--rtc` override (`host`, `vm`, or ISO-8601 timestamp).
    pub rtc: Option<String>,
    /// Optional `--icount` override.
    pub icount: Option<Icount>,
    /// Optional path to write classic libpcap packet captures.
    pub pcap_file: Option<PathBuf>,
    /// Optional GDB stub TCP port (`0` selects an ephemeral loopback port).
    pub gdb_port: Option<u16>,
    /// Optional runtime engine override (`qemu` or `iris`).
    pub engine: Option<String>,
    /// Optional external `iris` binary path (`--iris`).
    pub iris: Option<PathBuf>,
    /// `cli` or `app`, as `run.json` records it.
    pub started_by: &'static str,
    pub runtime: Option<Runtime>,
    pub options: RunnerOptions,
}

/// Start an app runner with explicit runtime paths, until `cancelled`.
pub fn start_background_configured(
    exe: &Path,
    dir: &Path,
    display: Display,
    once: &[String],
    runtime: &Runtime,
    options: &RunnerOptions,
    cancelled: &dyn Fn() -> bool,
) -> Result<u32> {
    let start = Start {
        started_by: "app",
        runtime: Some(runtime.clone()),
        options: options.clone(),
        ..Start::default()
    };
    start_background_with(exe, dir, display, once, &start, cancelled)
}

/// Whether no runner holds the machine lock, waiting up to `patience` for one
/// that is exiting: a lock with no run record is an exit in progress.
fn runner_released(dir: &Path, patience: Duration) -> Result<bool> {
    let deadline = Instant::now() + patience;
    while run_record::is_locked(dir)? {
        if run_record::read(dir).is_ok() || Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(true)
}

fn runner_command(exe: &Path, runner: Option<&std::ffi::OsStr>) -> Command {
    let Some(runner) = runner.filter(|r| !r.is_empty()) else {
        return packaged_command(exe);
    };
    let path = Path::new(runner);
    let mut cmd = if path.exists() {
        Command::new(path)
    } else {
        let text = runner.to_string_lossy();
        let mut parts = text.split_whitespace();
        let mut cmd = Command::new(parts.next().unwrap_or(""));
        cmd.args(parts);
        cmd
    };
    cmd.arg(exe);
    cmd
}

/// Start the machine in a background runner and return the runner's pid. It
/// waits until the runner is up or gone, or `cancelled` ends it.
pub fn start_background_with(
    exe: &Path,
    dir: &Path,
    display: Display,
    once: &[String],
    start: &Start,
    cancelled: &dyn Fn() -> bool,
) -> Result<u32> {
    start_background_inner(exe, dir, display, once, start, cancelled).map(|(pid, _)| pid)
}

/// Like [`start_background_with`], also returning the allocated ephemeral state
/// directory when `start.ephemeral` is set.
pub fn start_background_ephemeral(
    exe: &Path,
    dir: &Path,
    display: Display,
    once: &[String],
    start: &Start,
    cancelled: &dyn Fn() -> bool,
) -> Result<(u32, Option<PathBuf>)> {
    start_background_inner(exe, dir, display, once, start, cancelled)
}

fn start_background_inner(
    exe: &Path,
    dir: &Path,
    display: Display,
    once: &[String],
    start: &Start,
    cancelled: &dyn Fn() -> bool,
) -> Result<(u32, Option<PathBuf>)> {
    let mut ephemeral = if start.ephemeral {
        run_record::reap_orphaned_ephemerals();
        Some(run_record::EphemeralDir::create()?)
    } else {
        None
    };
    let state_dir = ephemeral.as_ref().map_or(dir, |e| e.path.as_path());
    if !start.ephemeral && !runner_released(dir, Duration::from_secs(5))? {
        return Err(origami_machine::error::Kinded::new(
            origami_machine::error::Kind::Busy,
            "machine is already running",
        )
        .into());
    }
    fs::create_dir_all(state_dir.join("logs"))?;
    let cancel_file = start_cancel_file(state_dir);
    let _ = fs::remove_file(&cancel_file);
    let log_path = state_dir.join("logs/runner.log");
    crate::quiet::rotate(&log_path);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let log_start = log.metadata()?.len();
    // Held open: an ephemeral runner that fails deletes its directory.
    let log_reader = fs::File::open(&log_path)?;
    let display_name = match display {
        Display::Local => "local",
        Display::Vnc { .. } => "vnc",
        Display::Shm { .. } | Display::ShmV4 { .. } => "shm",
        Display::None => "none",
    };
    let detached = start.options.lifetime == Lifetime::Detached;
    let wrapper = detached
        .then(|| std::env::var_os("ORIGAMI_RUNNER"))
        .flatten()
        .filter(|r| !r.is_empty());
    let using_runner = wrapper.is_some();
    let mut child = runner_command(exe, wrapper.as_deref());
    if using_runner {
        let file = origami_machine::read_machine(dir)?;
        let (cpus, memory_mib) = run_record::machine_resources(&file)?;
        child
            .env("ORIGAMI_MACHINE_DIR", dir)
            .env("ORIGAMI_MACHINE_CPUS", cpus.to_string())
            .env("ORIGAMI_MACHINE_MEMORY_MIB", memory_mib.to_string());
    }
    child
        .arg("serve")
        .arg(dir)
        .arg("--display")
        .arg(display_name);
    if let Some(eph) = &ephemeral {
        child
            .arg("--ephemeral")
            .arg("--ephemeral-dir")
            .arg(&eph.path);
    }
    if start.prom_only {
        child.arg("--prom-only");
    }
    if let Some(rtc) = &start.rtc {
        child.arg("--rtc").arg(rtc);
    }
    if let Some(icount) = start.icount {
        child.arg("--icount").arg(icount.to_string());
    }
    if let Some(pcap) = &start.pcap_file {
        child.arg("--pcap").arg(pcap);
    }
    if let Some(port) = start.gdb_port {
        child.arg("--gdb").arg(port.to_string());
    }
    if let Some(engine) = &start.engine {
        child.arg("--engine").arg(engine);
    }
    if let Some(iris) = &start.iris {
        child.arg("--iris").arg(iris);
    }
    if let Some(runtime) = &start.runtime {
        child.args(runtime.runner_arguments());
    }
    child.args(start.options.arguments());
    if let Display::Vnc { port } = display {
        child.arg("--vnc-port").arg(port.to_string());
    }
    if let Display::Shm { gpu: Some(gpu) } = display {
        child.arg("--display-gpu").arg(gpu.hex());
    }
    if start.hold {
        child.arg("--hold");
    }
    if start.no_audio {
        child.arg("--no-audio");
    }
    if !start.started_by.is_empty() {
        child.arg("--started-by").arg(start.started_by);
    }
    for arg in once {
        child.arg(format!("--engine-arg={arg}"));
    }
    // Windows passes every inheritable handle to a child, including this
    // process's own standard streams, so a caller reading them would wait
    // until QEMU exits. Keep them out of the background process.
    #[cfg(windows)]
    for handle in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        // SAFETY: the standard handles stay open for the life of the process.
        unsafe {
            windows_sys::Win32::Foundation::SetHandleInformation(
                handle,
                windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT,
                0,
            )
        };
    }
    let tied = start.options.lifetime == Lifetime::TiedToHost;
    let prev_name = run_record::read(state_dir).ok().map(|r| r.name);
    let io = ChildIo::new(Io::Null, Io::File(log.try_clone()?), Io::File(log));
    let mut child = ManagedChild::spawn(child, io, tied)?;
    let pid = child.id();
    let wait = ready::wait_for_qmp(
        || {
            run_record::read(state_dir).is_ok_and(|record| {
                // Wrappers that do not exec leave `record.pid` != wrapper pid.
                let fresh = if using_runner {
                    record.pid != 0 && Some(record.name.as_str()) != prev_name.as_deref()
                } else {
                    record.pid == pid
                };
                // An engine with no QMP is up once its runner has written the record.
                fresh
                    && (record.qmp_port == 0 && record.qmp_socket.is_none()
                        || control::verified_qmp_starting(&record).is_ok())
            })
        },
        || child.try_wait().map_err(Into::into),
        cancelled,
    )?;
    match wait {
        ready::Wait::Ready if !cancelled() => {
            let _ = fs::remove_file(&cancel_file);
            let runner_pid = if using_runner {
                run_record::read(state_dir).map_or(pid, |r| r.pid)
            } else {
                pid
            };
            if tied {
                std::thread::Builder::new()
                    .name("runner-reaper".into())
                    .spawn(move || {
                        let _ = child.wait();
                    })?;
            }
            let eph_path = ephemeral.as_mut().map(|eph| {
                eph.disarm_cleanup();
                eph.path.clone()
            });
            Ok((runner_pid, eph_path))
        }
        ready::Wait::Exited(status) => {
            let tail = log_tail(log_reader, log_start);
            if let Some(refused) = origami_machine::error::Kinded::refusal(&status, &tail) {
                return Err(refused.into());
            }
            let mut error = format!("machine failed to start ({status}):\n{tail}");
            if let Some(mac) = held_station_address(&tail) {
                error.push_str(&format!(
                    "\nTo use the station address its NVRAM holds: `origami net set -m '{}' --mac {mac}`",
                    dir.display()
                ));
            }
            if log_path.is_file() {
                error.push_str(&format!("\nfull log: {}", log_path.display()));
            }
            Err(error.into())
        }
        ready::Wait::Ready | ready::Wait::Cancelled => {
            // The runner stops its QEMU and exits when it finds the file. One that
            // greeted first has no wait left to end, so stop its machine here.
            let runner_pid = if using_runner {
                run_record::read(state_dir).map_or(pid, |r| r.pid)
            } else {
                pid
            };
            end_cancelled_runner(
                &mut child,
                state_dir,
                runner_pid,
                &cancel_file,
                CANCEL_GRACE,
            )?;
            let _ = fs::remove_file(&cancel_file);
            Err("the start was cancelled".into())
        }
    }
}

/// How long a runner has to act on a user's cancel before it is killed.
const CANCEL_GRACE: Duration = Duration::from_secs(10);

/// Ask the cancelled start's runner to stop until it exits.
fn end_cancelled_runner(
    child: &mut ManagedChild,
    dir: &Path,
    pid: u32,
    cancel_file: &Path,
    grace: Duration,
) -> Result<()> {
    let deadline = Instant::now() + grace;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            // Only a user's cancel gets here, never a slow start. A tied QEMU dies with
            // the runner; a detached one is found first, as no one can after the kill.
            let started = runner_started(dir, pid);
            let _ = child.kill();
            child.wait()?;
            for qemu in started {
                let _ = control::kill(qemu);
            }
            if let Ok(record) = run_record::read(dir) {
                if record.pid == pid {
                    run_record::clear_if_current(dir, &record);
                }
            }
            break;
        }
        // Another command that finds the machine busy may clear the file; ask again.
        if !cancel_file.exists() {
            let _ = fs::write(cancel_file, "");
        }
        if run_record::read(dir).is_ok_and(|record| record.pid == pid) {
            let _ = control::force_stop(dir);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// The QEMU of the runner `pid`: the one its run record names, which exists only
/// once QEMU has greeted, and its children, which are all there is before that.
fn runner_started(dir: &Path, pid: u32) -> Vec<u32> {
    let mut started = Vec::new();
    if let Ok(record) = run_record::read(dir) {
        if record.pid == pid && record.qemu_pid != 0 {
            started.push(record.qemu_pid);
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(child) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        // The fields after the parenthesised name are the state, then the parent.
        let parent = fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| {
                let after = stat.rsplit_once(')')?.1;
                after.split_whitespace().nth(1)?.parse::<u32>().ok()
            });
        if parent == Some(pid) && !started.contains(&child) {
            started.push(child);
        }
    }
    started
}

/// The file that cancels a start whose runner is still waiting for QEMU: the
/// runner stops QEMU and exits when it finds it.
pub(crate) fn start_cancel_file(dir: &Path) -> PathBuf {
    dir.join("state").join("start-cancelled")
}

/// What stopping a machine whose lock is held but has no run record found.
#[derive(Debug, PartialEq)]
pub enum StartCancel {
    /// A runner was starting it, and has stopped.
    Cancelled,
    /// The machine came up first, so it needs an ordinary stop.
    Started,
    /// An edit holds the lock: there is no start to cancel.
    Edited,
}

/// The process that took the machine's lock to run it, kept while it runs, so
/// that stop can tell a runner that is starting from an edit.
fn runner_marker(dir: &Path) -> PathBuf {
    dir.join("state").join("runner.pid")
}

pub struct RunnerMarker(PathBuf);

impl RunnerMarker {
    /// Name this process as the machine's runner until the guard drops.
    pub fn write(dir: &Path) -> Result<Self> {
        let path = runner_marker(dir);
        fs::write(&path, std::process::id().to_string())?;
        Ok(Self(path))
    }
}

impl Drop for RunnerMarker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Whether a stop has asked the runner of the machine in `dir` to give up its start.
pub fn start_cancelled(dir: &Path) -> bool {
    start_cancel_file(dir).exists()
}

/// Remove a cancel an earlier stop left, before a start that nothing else clears it for.
pub fn clear_start_cancel(dir: &Path) {
    let _ = fs::remove_file(start_cancel_file(dir));
}

/// Cancel a start whose starter is gone. Only a runner that has named itself in
/// `state/runner.pid` is asked; for an edit no cancel is written.
pub fn cancel_start(dir: &Path) -> Result<StartCancel> {
    let runner = fs::read_to_string(runner_marker(dir))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .filter(|&pid| control::process_alive(pid));
    let Some(runner) = runner else {
        return Ok(StartCancel::Edited);
    };
    let file = start_cancel_file(dir);
    let result = loop {
        if run_record::read(dir).is_ok() {
            break StartCancel::Started;
        }
        if !control::process_alive(runner) || !run_record::is_locked(dir)? {
            break StartCancel::Cancelled;
        }
        // The file can be cleared under us; ask again until the runner has gone.
        if !file.exists() {
            let _ = fs::write(&file, "");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = fs::remove_file(&file);
    Ok(result)
}

/// What the runner asks of a launch beyond the machine itself.
#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    /// Start QEMU paused (`-S`), until the runner is told to continue.
    pub hold: bool,
    /// Give the guest no sound. Audio is on unless this is set.
    pub no_audio: bool,
    /// Boot with temporary overlays and state outside the base directory.
    pub ephemeral: bool,
    /// Isolated scratch directory allocated for an ephemeral run.
    pub ephemeral_dir: Option<PathBuf>,
    /// Boot with drives detached (diskless to firmware).
    pub prom_only: bool,
    /// Optional `--rtc` override (`host`, `vm`, or ISO-8601 timestamp).
    pub rtc: Option<String>,
    /// Optional `--icount` override.
    pub icount: Option<Icount>,
    /// Optional path to write classic libpcap packet captures.
    pub pcap_file: Option<PathBuf>,
    /// Optional GDB stub TCP port (`0` selects an ephemeral loopback port).
    pub gdb_port: Option<u16>,
    /// The command line runs it on the terminal: no starter is waiting, so a
    /// cancel found once the lock is held is left over from an earlier stop.
    pub foreground: bool,
    pub runner: RunnerOptions,
}

/// A QEMU the runner has started and found answering QMP. Dropping it
/// releases the machine lock and the share switch, so the owner keeps it
/// for as long as the guest lives.
pub struct Launched {
    child: Option<ManagedChild>,
    pid: u32,
    /// QEMU's console chardev, QMP and event stream.
    pub sockets: RunSockets,
    /// Discovered loopback TCP port for QEMU's `-gdb` stub, when enabled.
    pub gdb_port: Option<u16>,
    /// Name of the primary node-0 console line (`l1`, `ioc3_a`, ...).
    pub primary_console: String,
    /// Non-primary node-0 serial lines: `(name, tcp_port, unix_socket)`.
    pub extra_consoles: Vec<(String, u16, Option<PathBuf>)>,
    #[cfg(unix)]
    pub private: Option<run_record::PrivatePaths>,
    pub name: String,
    /// Removable drives: guest name and QEMU block device id.
    pub removable: Vec<(String, String)>,
    /// Each graphic head's display device id and its head number there.
    pub heads: Vec<(String, u32)>,
    pub display: Option<PathBuf>,
    /// The display protocol the machine speaks, 0 for none: 3 or 4.
    pub display_protocol: u32,
    /// The program and the arguments it was started with.
    pub command_line: Vec<String>,
    /// Resolved loopback port forwards (with ephemeral ports bound).
    pub forwards: Vec<origami_machine::PortForward>,
    /// Optional live pcap stream factory when the userspace switch is active.
    pub pcap: Option<origami_protocol::PcapSource>,
    pub(crate) host_audio: crate::audio::HostAudio,
    #[cfg(unix)]
    display_listener: Option<DisplayListener>,
    _marker: RunnerMarker,
    _lock: run_record::EditLock,
    _share_net: Option<origami_machine::shares::Running>,
}

impl Launched {
    /// QEMU's process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The listening socket of a version 4 display, to drop when QEMU exits.
    pub(crate) fn take_display_guard(&mut self) -> Option<Box<dyn std::any::Any + Send>> {
        #[cfg(unix)]
        {
            self.display_listener
                .take()
                .map(|l| Box::new(l) as Box<dyn std::any::Any + Send>)
        }
        #[cfg(not(unix))]
        None
    }

    /// Hand the process to whoever watches it; once.
    pub(crate) fn take_child(&mut self) -> ManagedChild {
        self.child.take().expect("the QEMU process is taken once")
    }
}

/// Start QEMU for the machine in `dir`, with its console and QMP on Unix
/// sockets, and return once QMP answers. The caller serves the
/// machine's console and control sockets and writes the run record. A cancel
/// file or a signal `interrupt` caught ends the start; it is dropped once QEMU answers.
#[allow(clippy::too_many_arguments)]
pub fn launch(
    rt: &Runtime,
    machines: &Description,
    dir: &Path,
    file: &MachineFile,
    build: &Build,
    display: Display,
    once: &[String],
    options: &LaunchOptions,
    mut interrupt: Option<crate::interrupt::Interrupt>,
) -> Result<Launched> {
    origami_machine::peripherals::refuse(file)?;
    let state_dir = options.ephemeral_dir.as_deref().unwrap_or(dir);
    let ephemeral = options.ephemeral || options.ephemeral_dir.is_some();
    let cancel_file = start_cancel_file(state_dir);
    let held = interrupt.is_some();
    // A foreground run has no starter whose cancel it could be before it holds
    // the lock, so a file it finds then is left over.
    let file_counts = std::cell::Cell::new(!options.foreground);
    let cancelled =
        || (file_counts.get() && cancel_file.exists()) || (held && crate::interrupt::raised());
    // Looked at between the steps of the start, so a cancel never waits long.
    let check = || -> Result<()> {
        if cancelled() {
            return Err("the start was cancelled".into());
        }
        Ok(())
    };
    let qemu = rt.qemu_for_build(build);
    if !qemu.is_file() {
        return Err(format!("packaged QEMU missing: {}", qemu.display()).into());
    }
    check()?;
    // Android's runners always carry these; refuse a start that lost them.
    #[cfg(target_os = "android")]
    if rt.release_digest().is_none() || options.runner.sockets.private_dir().is_none() {
        return Err("Android requires a release digest and a private socket root".into());
    }
    // A runtime given the signed release digest is checked against it.
    let android_release = if rt.release_digest().is_some() {
        let data = rt.data().ok_or("Android requires a packaged QEMU")?;
        crate::describe::load_android_archive(data, rt.release_digest())?
    } else {
        None
    };
    if let Some(release) = &android_release {
        release.check_executable(&qemu)?;
        release.check_helpers(rt)?;
        release.check_chd(&qemu, &rt.qemu_img())?;
    } else if let Some(data) = rt.data() {
        let keymap = data.join("keymaps/en-us");
        if !keymap.is_file() {
            return Err(format!("packaged QEMU keymap missing: {}", keymap.display()).into());
        }
    }
    check()?;
    // Asked before the machine lock and the share switch are taken: a QEMU
    // that hangs must not hold them while the probe times out.
    let want_android_ahb = cfg!(target_os = "android")
        && options.runner.sockets.private_dir().is_some()
        && matches!(display, Display::Shm { .. } | Display::ShmV4 { .. });
    let (protocol, android_ahb) =
        if let Some(release) = android_release.as_ref().filter(|_| want_android_ahb) {
            (released_android_display(&qemu, release.qualified())?, false)
        } else if want_android_ahb {
            probe_display(&qemu, true).unwrap_or((ShmProtocol::V4, false))
        } else {
            let protocol = match display {
                Display::Shm { .. } => shm_protocol(&qemu),
                _ => ShmProtocol::V3,
            };
            (protocol, false)
        };
    check()?;
    // A machine without its storage is not started, and gains nothing.
    origami_machine::stores::check_state(dir, build)?;
    if ephemeral {
        run_record::copy_stores_for_ephemeral(dir, state_dir, &build.stores)?;
    }
    let lock = run_record::lock_to_start(dir, state_dir, file)?;
    control::refuse_orphan(state_dir)?;
    if let Some(rtc_choice) = options.rtc.as_deref().or(file.machine.rtc.as_deref()) {
        let rtc = origami_machine::parse_rtc(rtc_choice)?;
        origami_machine::nvram::sync_ip27_rtc(state_dir, build, &rtc)?;
    }
    if options.foreground {
        let _ = fs::remove_file(&cancel_file);
        file_counts.set(true);
    }
    let marker = RunnerMarker::write(state_dir)?;
    #[cfg(unix)]
    let private = options
        .runner
        .sockets
        .private_dir()
        .map(|root| run_record::PrivatePaths::new(root, state_dir))
        .transpose()?;
    let user_network = options.runner.sockets.private_dir().is_some()
        && crate::describe::private_user_network(build);
    #[cfg(unix)]
    if let Some(paths) = &private {
        check_private_launch(file, once, user_network)?;
        if matches!(display, Display::Local | Display::Vnc { .. }) {
            return Err("private runner requires shared-memory display or no display".into());
        }
        if matches!(display, Display::Shm { .. }) && protocol != ShmProtocol::V4 {
            return Err("private runner requires display protocol 4".into());
        }
        paths.prepare()?;
        paths.clear_stale(&lock)?;
    }
    #[cfg(not(unix))]
    if options.runner.sockets.private_dir().is_some() {
        return Err("private runner requires Unix sockets".into());
    }
    for warning in origami_machine::emu_id::running_twin_warnings(dir, file) {
        eprintln!("warning: {warning}");
    }
    // The switch runs in the runner, which also waits on QEMU, so it
    // lives exactly as long as the guest.
    #[cfg(unix)]
    let share_net = match options.runner.sockets.private_dir() {
        Some(root) => origami_machine::shares::start_private_with_pcap(
            state_dir,
            dir,
            file,
            root,
            options.pcap_file.as_deref(),
        )?,
        None => origami_machine::shares::start_with_pcap(
            state_dir,
            dir,
            file,
            options.pcap_file.as_deref(),
        )?,
    };
    #[cfg(not(unix))]
    let share_net = origami_machine::shares::start_with_pcap(
        state_dir,
        dir,
        file,
        options.pcap_file.as_deref(),
    )?;
    check()?;
    let pcap = share_net.as_ref().map(|net| net.pcap_subscriber());
    // A hosted private network is the NIC's own peer; any other switch sits
    // beside the machine's network.
    let hosted = share_net.as_ref().and_then(|net| net.hosted_endpoint());
    let ports = share_net
        .as_ref()
        .filter(|_| hosted.is_none())
        .map(|net| net.ports());
    let mut hosted_file;
    let file = match &hosted {
        Some(endpoint) => {
            hosted_file = file.clone();
            hosted_file.network.endpoint = Some(endpoint.clone());
            eprintln!(
                "hosting the private network at {}",
                Addresses::of(file)?.host()
            );
            &hosted_file
        }
        None => file,
    };
    let original_forwards = file.network.forward.clone();
    let (resolved_forwards, mut forward_probes) = resolve_forwards(&original_forwards)?;
    let mut forwarded_file;
    let file = if file.network.forward != resolved_forwards {
        forwarded_file = file.clone();
        forwarded_file.network.forward = resolved_forwards.clone();
        &forwarded_file
    } else {
        file
    };
    let mut prom_file;
    let file = if options.prom_only {
        prom_file = file.clone();
        prom_file.drive.clear();
        &prom_file
    } else {
        file
    };
    #[cfg(unix)]
    let overlay_file = if ephemeral {
        Some(crate::overlay::prepare_ephemeral(
            &rt.qemu_img(),
            state_dir,
            dir,
            file,
            &cancelled,
        )?)
    } else if private.is_some() {
        Some(crate::overlay::prepare(
            &rt.qemu_img(),
            dir,
            file,
            true,
            &cancelled,
        )?)
    } else if file.drive.iter().any(|d| d.overlay && !d.read_only) {
        Some(crate::overlay::prepare(
            &rt.qemu_img(),
            dir,
            file,
            false,
            &cancelled,
        )?)
    } else {
        None
    };
    #[cfg(unix)]
    let file = overlay_file.as_ref().unwrap_or(file);
    #[cfg(unix)]
    let (display, display_listener) = match display {
        // A child that inherits no descriptor binds the socket itself.
        Display::Shm { .. }
            if protocol == ShmProtocol::V4
                && !origami_machine::spawn_backend::children_inherit_descriptors() =>
        {
            (Display::ShmV4 { fd: None }, None)
        }
        Display::Shm { .. } if protocol == ShmProtocol::V4 => {
            let path = private
                .as_ref()
                .map_or_else(|| display_socket(state_dir), |p| p.display.clone());
            let listener = DisplayListener::bind(path)?;
            use std::os::fd::AsRawFd;
            (
                Display::ShmV4 {
                    fd: Some(listener.listener.as_raw_fd()),
                },
                Some(listener),
            )
        }
        other => (other, None),
    };
    // Without an inherited socket QEMU binds the display socket itself.
    #[cfg(not(unix))]
    let display = match display {
        Display::Shm { .. } if protocol == ShmProtocol::V4 => Display::ShmV4 { fd: None },
        other => other,
    };
    #[cfg(unix)]
    let display_path = private.as_ref().map(|paths| paths.display.as_path());
    #[cfg(not(unix))]
    let display_path = None;
    let needs_vs = file
        .drive
        .iter()
        .any(|d| d.vendor_specific.as_deref().is_some_and(|s| !s.is_empty()));
    let vs_prop = if needs_vs {
        vendor_specific_prop(&qemu)
    } else {
        VendorSpecificProp::None
    };
    let mut args = launch_arguments(
        machines,
        dir,
        state_dir,
        file,
        build,
        display,
        ports.as_ref(),
        options.runner.drive_cache,
        android_ahb,
        user_network,
        display_path,
        options.rtc.as_deref(),
        options.icount,
        vs_prop,
    )?;
    args.splice(0..0, rt.data_arguments());
    let mode = file.network.mode.as_str();
    if matches!(mode, "private" | "vmnet") {
        let endpoint = file
            .network
            .endpoint
            .as_deref()
            .ok_or_else(|| format!("{mode} network needs endpoint"))?;
        if tcp_endpoint(endpoint)?.is_none() {
            let path = resolve(dir, endpoint);
            let hint = network_hint(file).map_or(String::new(), |hint| format!("\n{hint}"));
            // Instigator's endpoint may come up after the guest, which keeps
            // trying; socket_vmnet has to be running already.
            let metadata = match fs::metadata(&path) {
                Err(error) if mode == "private" && error.kind() == std::io::ErrorKind::NotFound => {
                    None
                }
                other => Some(other.map_err(|error| {
                    format!("{mode} network socket {}: {error}{hint}", path.display())
                })?),
            };
            #[cfg(unix)]
            if metadata.is_some_and(|m| !m.file_type().is_socket()) {
                return Err(format!(
                    "{mode} network endpoint is not a socket: {}",
                    path.display()
                )
                .into());
            }
            #[cfg(not(unix))]
            let _ = metadata;
            // A stream client that cannot connect leaves the guest running
            // with a dead link and says nothing.
            #[cfg(unix)]
            if mode == "vmnet" {
                std::os::unix::net::UnixStream::connect(&path)
                    .map_err(|error| format!("vmnet socket {}: {error}{hint}", path.display()))?;
            }
        }
    }
    let (audio, note) =
        crate::audio::arguments(&qemu, !options.no_audio, options.runner.start_muted);
    if let Some(note) = note {
        eprintln!("origami: {note}");
    }
    args.extend(audio);
    let host_audio = crate::audio::HostAudio::of(&args);
    let paused = options.hold;
    let name = format!(
        "sgi-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let primary_console = origami_machine::serial::default_console(build)?;
    let primary_name = file
        .machine
        .console
        .as_deref()
        .unwrap_or(primary_console)
        .to_owned();
    #[cfg(unix)]
    let sockets = private
        .as_ref()
        .map_or_else(|| RunSockets::of(state_dir), |p| Ok(RunSockets::from(p)))?;
    #[cfg(not(unix))]
    let sockets = RunSockets::of(state_dir)?;
    let extra_consoles =
        background_arguments(&mut args, file, build, once, &sockets, true, &name, paused)?;
    if let Some(port) = options.gdb_port {
        args.extend([
            "-chardev".into(),
            format!("socket,id=origami-gdb,host=127.0.0.1,port={port},server=on,wait=off"),
            "-gdb".into(),
            "chardev:origami-gdb".into(),
        ]);
    }
    // QEMU scsi-tape is not a removable tray device (`blockdev-change-medium` returns ENOTSUP).
    let removable = file
        .drive
        .iter()
        .enumerate()
        .filter(|(_, drive)| drive.kind.as_str() == "cdrom")
        .map(|(index, drive)| (drive.name.clone(), format!("drive{index}")))
        .collect();
    let heads = head_devices(build, file);
    check()?;
    #[cfg(unix)]
    for port in &file.port {
        if let PortAddress::Unix(path) = port_address(&port.socket)? {
            origami_machine::control::clear_listen_path(path)
                .map_err(|error| format!("port {}: {error}", port.name))?;
        }
    }
    // Whatever is at these paths is a dead run's leftover, which the probe must not dial.
    #[cfg(unix)]
    let ours = private.is_none();
    #[cfg(not(unix))]
    let ours = true;
    if ours {
        for path in [&sockets.console, &sockets.qmp, &sockets.events] {
            let _ = fs::remove_file(path);
        }
        for (_, _, sock) in &extra_consoles {
            if let Some(path) = sock {
                let _ = fs::remove_file(path);
            }
        }
    }
    let mut command = packaged_command(&qemu);
    // QEMU's error output goes through `quiet::relay`, which collapses repeats.
    command.args(&args).current_dir(state_dir);
    // The listening socket is made close-on-exec; QEMU is told its number.
    #[cfg(unix)]
    if let Display::ShmV4 { fd: Some(fd) } = display {
        use std::os::unix::process::CommandExt;
        // SAFETY: only async-signal-safe fcntl runs between fork and exec.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    // Release ephemeral forward probes right before QEMU binds them.
    forward_probes.clear();
    let mut child = ManagedChild::spawn_guest(
        command,
        ChildIo::new(Io::Null, Io::Inherit, Io::Pipe),
        options.runner.lifetime == Lifetime::TiedToHost,
    )?;
    if let Some(stderr) = child.take_stderr() {
        std::thread::spawn(move || crate::quiet::relay(stderr));
    }
    let probe = run_record::Record {
        pid: std::process::id(),
        qmp_socket: Some(sockets.qmp.clone()),
        name: name.clone(),
        qemu_pid: child.id(),
        ..Default::default()
    };
    let wait = ready::wait_for_qmp(
        || control::verified_qmp_starting(&probe).is_ok(),
        || child.try_wait().map_err(Into::into),
        cancelled,
    )?;
    // Signals act as usual again once QEMU has answered, and one that came
    // with the greeting still counts.
    if matches!(wait, ready::Wait::Ready) {
        drop(interrupt.take());
    }
    match wait {
        ready::Wait::Ready if !cancelled() => {
            let gdb_port = options.gdb_port.and_then(|requested| {
                control::discover_gdb_port(&probe).or_else(|| (requested != 0).then_some(requested))
            });
            Ok(Launched {
                pid: child.id(),
                child: Some(child),
                sockets,
                gdb_port,
                primary_console: primary_name,
                extra_consoles,
                #[cfg(unix)]
                private: private.clone(),
                name,
                removable,
                heads,
                display: matches!(display, Display::Shm { .. } | Display::ShmV4 { .. }).then(
                    || {
                        #[cfg(unix)]
                        if let Some(paths) = &private {
                            return paths.display.clone();
                        }
                        display_socket(state_dir)
                    },
                ),
                display_protocol: match display {
                    Display::Shm { .. } => 3,
                    Display::ShmV4 { .. } => 4,
                    _ => 0,
                },
                command_line: std::iter::once(qemu.display().to_string())
                    .chain(args.iter().cloned())
                    .collect(),
                forwards: resolved_forwards,
                pcap,
                host_audio,
                #[cfg(unix)]
                display_listener,
                _lock: lock,
                _marker: marker,
                _share_net: share_net,
            })
        }
        ready::Wait::Exited(status) => {
            let hint = network_hint(file).map_or(String::new(), |hint| format!("\n{hint}"));
            Err(format!("QEMU exited before QMP was ready ({status}){hint}").into())
        }
        ready::Wait::Ready | ready::Wait::Cancelled => {
            // A cancelled start ends QEMU outright, greeted or not.
            child.kill()?;
            child.wait()?;
            Err("the start was cancelled".into())
        }
    }
}

/// The options a background run adds to [`arguments_with`]: brokered
/// chardevs for every serial line a console can use on Unix sockets, QMP endpoints
/// (plus an events-only QMP when `events` is given), the process name, `-S`
/// for a start paused, and the unsupported options last.
#[allow(clippy::too_many_arguments)]
pub(crate) fn background_arguments(
    args: &mut Vec<String>,
    file: &MachineFile,
    build: &Build,
    once: &[String],
    sockets: &RunSockets,
    events: bool,
    name: &str,
    paused: bool,
) -> Result<Vec<(String, u16, Option<PathBuf>)>> {
    strip_serial_args(args);
    let primary_default = origami_machine::serial::default_console(build)?;
    let primary = file.machine.console.as_deref().unwrap_or(primary_default);
    let mut extras = Vec::new();
    let mut idx = 0usize;
    let mut next = 0;
    for line in origami_machine::serial::console_choices(build) {
        // `-serial` is positional, so skipped indexes are filled.
        for _ in next..line.index {
            args.extend(["-serial".into(), "none".into()]);
        }
        next = line.index + 1;
        let log = format!("logs/{}", origami_machine::serial::log_name(&line.name));
        // QEMU takes no slash in an identifier, and a module's line has one.
        let id = format!("origami-serial-{}", line.name.replace('/', "-"));
        if line.name == primary {
            let serial = format!(
                "socket,id=origami-console,path={},server=on,wait=off,logfile={log},logappend=on",
                qemu_path_option(&sockets.console)
            );
            args.extend([
                "-chardev".into(),
                serial,
                "-serial".into(),
                "chardev:origami-console".into(),
            ]);
        } else if let Some(binding) = file.port.iter().find(|p| p.name == line.name) {
            // Wire bound secondary UARTs directly into QEMU so guest ioctls reach the peer.
            if binding.protocol == "rfc2217" {
                let raw_id = format!("{id}-raw");
                let raw_chardev = bound_port_chardev(&raw_id, &binding.socket)?;
                args.extend([
                    "-chardev".into(),
                    raw_chardev,
                    "-chardev".into(),
                    format!("rfc2217,id={id},chardev={raw_id},logfile={log},logappend=on"),
                    "-serial".into(),
                    format!("chardev:{id}"),
                ]);
            } else {
                let raw_chardev = bound_port_chardev(&id, &binding.socket)?;
                args.extend([
                    "-chardev".into(),
                    format!("{raw_chardev},logfile={log},logappend=on"),
                    "-serial".into(),
                    format!("chardev:{id}"),
                ]);
            }
        } else {
            idx += 1;
            let sock = sockets.serial_socket(idx);
            let chardev = format!(
                "socket,id={id},path={},server=on,wait=off,logfile={log},logappend=on",
                qemu_path_option(&sock)
            );
            args.extend([
                "-chardev".into(),
                chardev,
                "-serial".into(),
                format!("chardev:{id}"),
            ]);
            extras.push((line.name, 0, Some(sock)));
        }
    }
    let monitors = [Some(&sockets.qmp), events.then_some(&sockets.events)];
    for path in monitors.into_iter().flatten() {
        args.extend([
            "-qmp".into(),
            format!("unix:{},server=on,wait=off", qemu_path_option(path)),
        ]);
    }
    args.extend([
        "-name".into(),
        // Names the vCPU threads ("CPU 0/TCG"); macOS reports no usable ids.
        format!("{name},debug-threads=on"),
    ]);
    if paused {
        args.push("-S".into());
    }
    append_extra_args(args, file, once)?;
    Ok(extras)
}

fn strip_serial_args(args: &mut Vec<String>) {
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == "-serial" {
            args.drain(i..i + 2);
        } else {
            i += 1;
        }
    }
}

enum PortAddress<'a> {
    Tcp(std::net::SocketAddr),
    Unix(&'a Path),
}

fn port_address(socket: &str) -> Result<PortAddress<'_>> {
    if let Some(addr) = socket.strip_prefix("tcp:").or_else(|| {
        (!socket.starts_with('/') && !socket.starts_with("unix:") && socket.contains(':'))
            .then_some(socket)
    }) {
        Ok(PortAddress::Tcp(addr.parse().map_err(|_| {
            format!("invalid TCP port binding address '{socket}'")
        })?))
    } else {
        Ok(PortAddress::Unix(Path::new(
            socket.strip_prefix("unix:").unwrap_or(socket),
        )))
    }
}

fn bound_port_chardev(id: &str, socket: &str) -> Result<String> {
    Ok(match port_address(socket)? {
        PortAddress::Tcp(addr) => format!(
            "socket,id={id},host={},port={},server=on,wait=off",
            addr.ip(),
            addr.port()
        ),
        PortAddress::Unix(path) => format!(
            "socket,id={id},path={},server=on,wait=off",
            qemu_path_option(path)
        ),
    })
}

#[cfg(unix)]
fn check_private_launch(
    file: &MachineFile,
    once: &[String],
    allow_user_network: bool,
) -> Result<()> {
    if !once.is_empty() || !file.engine.extra_args().is_empty() {
        return Err("private runner does not allow extra QEMU options".into());
    }
    if !file.share.is_empty()
        && !(allow_user_network && matches!(file.network.mode.as_str(), "user" | "private"))
    {
        return Err("private runner shares require user or hosted private networking".into());
    }
    if !file.network.forward.is_empty() {
        return Err("private runner does not allow port forwards".into());
    }
    match file.network.mode.as_str() {
        "none" => Ok(()),
        "user" if allow_user_network => Ok(()),
        "private" if allow_user_network && file.network.endpoint.is_none() => Ok(()),
        _ => Err("private runner requires offline, user, or hosted private networking".into()),
    }
}

/// The last few lines written to the runner log since `start`, which hold
/// QEMU's own error and the launcher's reply to it.
/// The address in QEMU's `mac=A conflicts with the station address B that ... holds`.
fn held_station_address(log: &str) -> Option<&str> {
    let (_, rest) = log.split_once("conflicts with the station address ")?;
    rest.split_whitespace()
        .next()
        .filter(|mac| origami_machine::valid_mac(mac))
}

fn log_tail(mut log: fs::File, start: u64) -> String {
    let mut text = Vec::new();
    let _ = std::io::Read::read_to_end(&mut log, &mut text);
    let text = String::from_utf8_lossy(text.get(start as usize..).unwrap_or_default());
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

#[cfg(test)]
fn log_primary_serial(args: &mut Vec<String>, chardev: String) -> Result<()> {
    let serial = args
        .windows(2)
        .position(|pair| pair == ["-serial", "stdio"])
        .ok_or("primary serial argument missing")?;
    // QEMU labels the chardev it makes for each other -serial line serialN,
    // so a console chardev with one of those ids would collide.
    args[serial + 1] = "chardev:origami-console".into();
    args.extend(["-chardev".into(), chardev]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_machines;
    use origami_machine::{preset, Network, PortForward};

    fn runtime_in(dir: &Path) -> Runtime {
        Runtime::resolve(Some(dir.to_path_buf()), Path::new("/nowhere/bin/origami")).unwrap()
    }

    #[test]
    fn a_release_is_named_by_its_package_and_any_other_build_as_reported() {
        let said =
            |v: &str| parse_version(&format!("QEMU emulator version {v}\nCopyright (c) 2026\n"));
        assert_eq!(
            said("11.1.90 (sgi-origami 11.1.90-5)").as_deref(),
            Some("(sgi-origami 11.1.90-5)")
        );
        for as_printed in [
            "11.1.90-gd9ed43f",
            "9.2.0",
            "9.2.0 (Debian 1:9.2+ds)",
            "11.1.90 (v11.2.0-rc0-6704-g18e754ffd255)",
        ] {
            assert_eq!(said(as_printed).as_deref(), Some(as_printed));
        }
        assert_eq!(parse_version("usage: qemu"), None);
        assert_eq!(parse_version("QEMU emulator version \n"), None);
    }

    /// A runner stuck in a step with no cancel check must not hold a cancel for ever.
    #[cfg(unix)]
    #[test]
    fn a_cancel_kills_a_runner_that_ignores_it_after_the_grace_period() {
        let dir = tempfile::tempdir().unwrap();
        let mut command = Command::new("sleep");
        command.arg("600");
        let io = ChildIo::new(Io::Null, Io::Null, Io::Null);
        let mut child = ManagedChild::spawn(command, io, false).unwrap();
        let pid = child.id();
        let (done, finished) = std::sync::mpsc::channel();
        let cancel_file = dir.path().join("start-cancelled");
        let path = dir.path().to_path_buf();
        std::thread::spawn(move || {
            let result = end_cancelled_runner(
                &mut child,
                &path,
                pid,
                &cancel_file,
                Duration::from_millis(300),
            );
            let _ = done.send(result.is_ok());
        });
        let ended = finished.recv_timeout(Duration::from_secs(10));
        // SAFETY: pid is the sleep this test started.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        assert_eq!(ended, Ok(true), "the cancel never ended");
    }

    /// A detached runner's QEMU outlives it, so the cancel must end both.
    #[cfg(unix)]
    #[test]
    fn a_killed_runner_takes_its_recorded_qemu_and_leaves_the_machine_free() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("state")).unwrap();
        let sleeper = || {
            let mut command = Command::new("sleep");
            command.arg("600");
            let io = ChildIo::new(Io::Null, Io::Null, Io::Null);
            ManagedChild::spawn(command, io, false).unwrap()
        };
        let (mut runner, mut qemu) = (sleeper(), sleeper());
        let record = run_record::Record {
            pid: runner.id(),
            qemu_pid: qemu.id(),
            name: "machine".into(),
            ..Default::default()
        };
        run_record::write(dir.path(), &record).unwrap();
        let cancel_file = dir.path().join("state/start-cancelled");
        end_cancelled_runner(
            &mut runner,
            dir.path(),
            record.pid,
            &cancel_file,
            Duration::from_millis(300),
        )
        .unwrap();
        // The signal is asynchronous; reap the stand-in to see whether it was sent.
        let deadline = Instant::now() + Duration::from_secs(2);
        while qemu.try_wait().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let alive = qemu.try_wait().unwrap().is_none();
        let _ = qemu.kill();
        let _ = qemu.wait();
        assert!(!alive, "the recorded QEMU outlived its runner");
        assert!(run_record::read(dir.path()).is_err());
        assert!(runner_released(dir.path(), Duration::ZERO).unwrap());
    }

    /// The run record names QEMU only after it has greeted, so a runner killed
    /// while QEMU starts is found by its children.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_killed_runner_takes_a_qemu_no_record_names_yet() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("qemu.pid");
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(r#"sleep 600 & echo $! > "$0"; wait"#)
            .arg(&pidfile);
        let io = ChildIo::new(Io::Null, Io::Null, Io::Null);
        let mut runner = ManagedChild::spawn(command, io, false).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let qemu = loop {
            if let Some(pid) = fs::read_to_string(&pidfile)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "the runner never started QEMU");
            std::thread::sleep(Duration::from_millis(20));
        };
        let pid = runner.id();
        end_cancelled_runner(
            &mut runner,
            dir.path(),
            pid,
            &dir.path().join("start-cancelled"),
            Duration::from_millis(300),
        )
        .unwrap();
        // Init reaps the orphan; wait for that rather than for the signal alone.
        let deadline = Instant::now() + Duration::from_secs(5);
        while control::process_alive(qemu) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let alive = control::process_alive(qemu);
        // SAFETY: qemu is the sleep this test's runner started.
        unsafe { libc::kill(qemu as i32, libc::SIGKILL) };
        assert!(!alive, "QEMU outlived its runner");
    }

    #[cfg(unix)]
    #[test]
    fn the_runtimes_qemu_is_asked_for_its_version() {
        use origami_engine::Engine;
        let root = tempfile::tempdir().unwrap();
        let rt = runtime_in(&crate::test_support::fake_runtime(root.path()));
        assert_eq!(
            version(&rt.qemu()).as_deref(),
            Some("(sgi-origami 11.1.90-5)")
        );
        let engine = crate::QemuEngine::new(rt);
        assert_eq!(
            engine.program_version().as_deref(),
            Some("(sgi-origami 11.1.90-5)")
        );
        // Telling the engine apart must not run QEMU.
        assert_eq!(engine.info().version, None);
    }

    #[test]
    fn a_missing_qemu_has_no_version() {
        use origami_engine::Engine;
        let empty = tempfile::tempdir().unwrap();
        let missing = runtime_in(empty.path());
        assert_eq!(version(&missing.qemu()), None);
        assert_eq!(crate::QemuEngine::new(missing).program_version(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_qemu_that_does_not_answer_gives_no_version_and_is_asked_again() {
        use origami_engine::Engine;
        let root = tempfile::tempdir().unwrap();
        let rt = runtime_in(root.path());
        crate::test_support::script(&rt.qemu(), "exec sleep 30");
        let engine = crate::QemuEngine::new(rt.clone());
        let started = Instant::now();
        assert_eq!(engine.program_version(), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        // A failed ask is not kept: the next one sees a QEMU that answers.
        crate::test_support::script(&rt.qemu(), "echo 'QEMU emulator version 9.2.0'");
        assert_eq!(engine.program_version().as_deref(), Some("9.2.0"));
    }

    #[test]
    fn a_runner_that_is_exiting_is_waited_for_and_a_running_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let lock = run_record::lock_for_edit(dir.path(), "t").unwrap();
        let held = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(lock);
        });
        assert!(runner_released(dir.path(), Duration::from_secs(5)).unwrap());
        held.join().unwrap();
        let _lock = run_record::lock_for_edit(dir.path(), "t").unwrap();
        assert!(!runner_released(dir.path(), Duration::from_millis(100)).unwrap());
        let started = Instant::now();
        run_record::write(dir.path(), &run_record::Record::default()).unwrap();
        assert!(!runner_released(dir.path(), Duration::from_secs(5)).unwrap());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    fn machine(build: &Build) -> MachineFile {
        origami_machine::model::Machine::from_build(build, None, None, vec![], Default::default())
            .to_file()
    }

    #[cfg(unix)]
    #[test]
    fn the_runtime_is_found_beside_the_real_executable_behind_a_link() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("pkg");
        std::fs::create_dir_all(real.join("bin")).unwrap();
        std::fs::create_dir_all(real.join("libexec/origami")).unwrap();
        std::fs::write(real.join("bin/origami"), "").unwrap();
        let links = root.path().join("links");
        std::fs::create_dir(&links).unwrap();
        std::os::unix::fs::symlink(real.join("bin/origami"), links.join("origami")).unwrap();
        let runtime = Runtime::resolve(None, &links.join("origami")).unwrap();
        assert!(runtime
            .qemu()
            .starts_with(real.canonicalize().unwrap().join("bin/../libexec/origami")));
    }

    #[test]
    fn the_runtime_is_found_beside_the_executable_unless_one_is_selected() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("bin").join(binary_name("origami"));
        let runtime = Runtime::resolve(None, &exe).unwrap();
        let libexec = root
            .path()
            .join("bin")
            .join("..")
            .join("libexec")
            .join("origami");
        assert_eq!(
            runtime.qemu(),
            libexec.join(binary_name("qemu-system-mips64"))
        );
        assert_eq!(runtime.qemu_img(), libexec.join(binary_name("qemu-img")));
        assert_eq!(
            runtime.machine_init(),
            libexec.join(binary_name("qemu-sgi-machine-init"))
        );
        assert_eq!(
            runtime.data_arguments(),
            [
                "-L".to_string(),
                libexec
                    .join("..")
                    .join("..")
                    .join("share")
                    .join("origami")
                    .join("qemu")
                    .display()
                    .to_string()
            ]
        );
        // Instigator sits with the executable, and is missing here.
        assert!(runtime
            .instigator()
            .unwrap_err()
            .to_string()
            .contains("missing"));

        let selected = root.path().join("selected");
        let runtime = Runtime::resolve(Some(selected.clone()), &exe).unwrap();
        assert_eq!(
            runtime.qemu(),
            selected.join(binary_name("qemu-system-mips64"))
        );
    }

    #[test]
    fn explicitly_selected_runtime_keeps_data_and_executables_separate() {
        let runtime = Runtime::with_paths("/installed/lib", "/private/data", None);
        assert_eq!(
            runtime.qemu(),
            Path::new("/installed/lib").join(binary_name("qemu-system-mips64"))
        );
        assert_eq!(runtime.data(), Some(Path::new("/private/data")));
        assert!(runtime.instigator().is_err());
    }

    #[test]
    fn installed_runtime_uses_the_explicit_package_manager_paths() {
        let runtime = Runtime::with_executables(
            "/lib/libqemu.so",
            "/lib/libimg.so",
            "/lib/libinit.so",
            "/data/qemu",
            None,
        );
        assert_eq!(runtime.qemu(), Path::new("/lib/libqemu.so"));
        assert_eq!(runtime.qemu_img(), Path::new("/lib/libimg.so"));
        assert_eq!(runtime.machine_init(), Path::new("/lib/libinit.so"));
        assert_eq!(runtime.data(), Some(Path::new("/data/qemu")));
    }

    #[cfg(unix)]
    #[test]
    fn private_runner_arguments_use_only_unix_control_channels() {
        let machine_dir = tempfile::tempdir().unwrap();
        let paths =
            run_record::PrivatePaths::new(Path::new("/private"), machine_dir.path()).unwrap();
        let machines = test_machines();
        let build = &preset(&machines, "origin200-1").unwrap();
        let file = machine(build);
        let mut args = vec!["-serial".into(), "stdio".into()];
        let sockets = RunSockets::from(&paths);
        background_arguments(&mut args, &file, build, &[], &sockets, true, "test", false).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("path=/private/"), "{joined}");
        assert!(joined.contains("unix:/private/"), "{joined}");
        assert!(!joined.contains("127.0.0.1"), "{joined}");
        assert!(!joined.contains("tcp:"), "{joined}");
    }

    #[cfg(unix)]
    #[test]
    fn private_runner_starts_paused_only_when_told_to() {
        let machine_dir = tempfile::tempdir().unwrap();
        let paths =
            run_record::PrivatePaths::new(Path::new("/private"), machine_dir.path()).unwrap();
        let machines = test_machines();
        let build = &preset(&machines, "origin200-1").unwrap();
        let file = machine(build);
        for paused in [false, true] {
            let mut args = vec!["-serial".into(), "stdio".into()];
            let sockets = RunSockets::from(&paths);
            background_arguments(&mut args, &file, build, &[], &sockets, true, "test", paused)
                .unwrap();
            assert_eq!(args.iter().any(|arg| arg == "-S"), paused);
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_runner_rejects_network_and_host_listener_options() {
        let machines = test_machines();
        let build = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(build);
        assert!(check_private_launch(&file, &[], false).is_err());
        file.network.mode = "none".into();
        assert!(check_private_launch(&file, &[], false).is_ok());
        file.network.forward.push(PortForward {
            name: "test".into(),
            protocol: "tcp".into(),
            host_port: 1234,
            guest_port: 23,
        });
        assert!(check_private_launch(&file, &[], false).is_err());
        file.network.forward.clear();
        assert!(check_private_launch(&file, &["-vnc".into(), ":0".into()], false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_runner_user_network_is_opt_in_and_ipv4_only() {
        let machines = test_machines();
        let build = &preset(&machines, "octane2-vpro").unwrap();
        let mut file = machine(build);
        file.network.mode = "user".into();
        assert!(check_private_launch(&file, &[], false).is_err());
        assert!(check_private_launch(&file, &[], true).is_ok());
        let args = launch_arguments(
            &machines,
            Path::new("octane"),
            Path::new("octane"),
            &file,
            build,
            Display::None,
            None,
            DriveCache::default(),
            false,
            true,
            None,
            None,
            None,
            VendorSpecificProp::ScsiHd,
        )
        .unwrap();
        let network = args.windows(2).find(|arg| arg[0] == "-netdev").unwrap();
        assert!(network[1].split(',').any(|item| item == "ipv6=off"));
        assert!(!network[1].contains("hostfwd"));
        assert!(!network[1].contains("guestfwd"));
        file.share.push(origami_machine::Share {
            name: "shared".into(),
            path: "/private/shared".into(),
        });
        assert!(check_private_launch(&file, &[], true).is_ok());
        assert!(check_private_launch(&file, &[], false).is_err());
        let ports = origami_machine::shares::Ports {
            guest: origami_machine::shares::Listen::Unix("/private/switch/guest".into()),
            network: origami_machine::shares::Listen::Unix("/private/switch/net".into()),
        };
        let args = launch_arguments(
            &machines,
            Path::new("octane"),
            Path::new("octane"),
            &file,
            build,
            Display::None,
            Some(&ports),
            DriveCache::default(),
            false,
            true,
            None,
            None,
            None,
            VendorSpecificProp::ScsiHd,
        )
        .unwrap();
        assert!(args
            .iter()
            .any(|arg| arg.contains("addr.type=unix,addr.path=/private/switch/guest")));
        assert!(args
            .iter()
            .any(|arg| arg.contains("addr.type=unix,addr.path=/private/switch/net")));
        assert!(args.iter().any(|arg| arg.contains("ipv6=off")));
        assert!(!args
            .iter()
            .any(|arg| arg.contains("hostfwd") || arg.contains("guestfwd")));
        file.share.clear();
        file.network.forward.push(PortForward {
            name: "test".into(),
            protocol: "tcp".into(),
            host_port: 1234,
            guest_port: 23,
        });
        assert!(check_private_launch(&file, &[], true).is_err());
        file.network.forward.clear();
        file.network.mode = "none".into();
        assert!(check_private_launch(&file, &[], true).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn private_runner_hosts_private_network_without_external_endpoints() {
        let machines = test_machines();
        let build = &preset(&machines, "octane2-vpro").unwrap();
        let mut file = machine(build);
        file.network.mode = "private".into();
        file.network.endpoint = None;
        file.share.push(origami_machine::Share {
            name: "shared".into(),
            path: "/private/shared".into(),
        });
        assert!(check_private_launch(&file, &[], true).is_ok());
        assert!(check_private_launch(&file, &[], false).is_err());
        file.network.endpoint = Some("tcp:127.0.0.1:1234".into());
        assert!(check_private_launch(&file, &[], true).is_err());
        file.network.endpoint = Some("/private/switch/guest".into());
        let args = launch_arguments(
            &machines,
            Path::new("octane"),
            Path::new("octane"),
            &file,
            build,
            Display::None,
            None,
            DriveCache::default(),
            false,
            true,
            None,
            None,
            None,
            VendorSpecificProp::ScsiHd,
        )
        .unwrap();
        assert!(args
            .iter()
            .any(|arg| arg.contains("addr.type=unix,addr.path=/private/switch/guest")));
        assert!(!args.iter().any(|arg| arg.contains("hostfwd")
            || arg.contains("guestfwd")
            || arg.starts_with("user,id=")));
    }

    #[cfg(unix)]
    #[test]
    fn child_library_path_is_set_only_for_that_command() {
        let before = std::env::var_os("LD_LIBRARY_PATH");
        let mut command =
            command_with_library_dir(Path::new("/bin/sh"), Path::new("/app/native lib"));
        let out = command
            .args(["-c", "printf %s \"$LD_LIBRARY_PATH\""])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"/app/native lib");
        assert_eq!(std::env::var_os("LD_LIBRARY_PATH"), before);
    }

    #[test]
    fn installed_paths_are_forwarded_to_the_runner() {
        let runtime = Runtime::with_executables(
            "/lib/qemu.so",
            "/lib/img.so",
            "/lib/init.so",
            "/data/qemu",
            None,
        )
        .with_cache_dir("/private/cache");
        let args = runtime.runner_arguments();
        assert_eq!(
            args,
            [
                "--qemu-executable",
                "/lib/qemu.so",
                "--qemu-img-executable",
                "/lib/img.so",
                "--machine-init-executable",
                "/lib/init.so",
                "--qemu-data",
                "/data/qemu",
                "--cache-dir",
                "/private/cache"
            ]
        );
    }

    #[test]
    fn the_release_digest_is_forwarded_to_the_runner() {
        let digest = "ab".repeat(32);
        let runtime = Runtime::with_executables("/q", "/i", "/m", "/d", None)
            .with_release_digest(digest.clone());
        assert_eq!(runtime.release_digest(), Some(digest.as_str()));
        let args = runtime.runner_arguments();
        assert_eq!(args[args.len() - 2], "--android-release-digest");
        assert_eq!(args[args.len() - 1], digest.as_str());
    }

    #[test]
    fn an_app_outside_bin_finds_the_programs_in_the_sibling_bin() {
        let root = tempfile::tempdir().unwrap();
        let (app, bin) = (root.path().join("app"), root.path().join("bin"));
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(binary_name("origami")), "").unwrap();
        // The app's own executable would answer for `origami` on a
        // case-insensitive filesystem.
        fs::write(app.join(binary_name("Origami")), "").unwrap();
        assert_eq!(
            product_program(&app, "origami"),
            app.join("..").join("bin").join(binary_name("origami"))
        );
        assert_eq!(
            product_program(&app, "instigator"),
            app.join(binary_name("instigator"))
        );
    }

    #[test]
    fn a_selected_runtime_directory_may_carry_its_own_instigator() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let selected = root.path().join("selected");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&selected).unwrap();
        let exe = bin.join(binary_name("origami"));
        let beside = bin.join(binary_name("instigator"));
        fs::write(&beside, "").unwrap();
        let runtime = Runtime::resolve(Some(selected.clone()), &exe).unwrap();
        assert_eq!(runtime.instigator().unwrap(), beside);
        let own = selected.join(binary_name("instigator"));
        fs::write(&own, "").unwrap();
        let runtime = Runtime::resolve(Some(selected), &exe).unwrap();
        assert_eq!(runtime.instigator().unwrap(), own);
    }

    #[test]
    fn packaged_prefix_and_meson_build_dir_layouts_resolve_expected_paths() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("pkg/bin").join(binary_name("origami"));
        let packaged = Runtime::resolve_with(None, &exe, None).unwrap();

        let prefix = root.path().join("prefix");
        fs::create_dir_all(prefix.join("bin")).unwrap();
        fs::create_dir_all(prefix.join("share/origami/qemu/keymaps")).unwrap();
        let p_qemu = prefix.join("bin").join(binary_name("qemu-system-mips64"));
        let p_img = prefix.join("bin").join(binary_name("qemu-img"));
        let p_init = prefix
            .join("bin")
            .join(binary_name("qemu-sgi-machine-init"));
        fs::write(&p_qemu, "").unwrap();
        fs::write(&p_img, "").unwrap();
        fs::write(&p_init, "").unwrap();
        let rt = Runtime::resolve_qemu_dir(&prefix, None, &packaged, None, &exe);
        assert_eq!(rt.qemu(), p_qemu);
        assert_eq!(rt.qemu_img(), p_img);
        assert_eq!(rt.machine_init(), p_init);
        assert_eq!(rt.data(), Some(&*prefix.join("share/origami/qemu")));

        let meson = root.path().join("build");
        fs::create_dir_all(meson.join("tools/sgi")).unwrap();
        fs::create_dir_all(meson.join("pc-bios/keymaps")).unwrap();
        let m_qemu = meson.join(binary_name("qemu-system-mips64"));
        let m_init = meson
            .join("tools/sgi")
            .join(binary_name("qemu-sgi-machine-init"));
        fs::write(&m_qemu, "").unwrap();
        fs::write(&m_init, "").unwrap();
        let env_inst = root.path().join("custom-instigator");
        fs::write(&env_inst, "").unwrap();

        let rt = Runtime::resolve_qemu_dir(&meson, None, &packaged, Some(&env_inst), &exe);
        assert_eq!(rt.qemu(), m_qemu);
        assert_eq!(rt.qemu_img(), packaged.qemu_img());
        assert_eq!(rt.machine_init(), m_init);
        assert!(rt.data_arguments().is_empty());
        assert!(!rt.runner_arguments().contains(&"--qemu-data".into()));
        assert_eq!(rt.instigator().unwrap(), env_inst);

        let m_img = meson.join(binary_name("qemu-img"));
        fs::write(&m_img, "").unwrap();
        let rt = Runtime::resolve_qemu_dir(&meson, None, &packaged, None, &exe);
        assert_eq!(rt.qemu_img(), m_img);
    }

    #[test]
    fn qemu_for_arch_selects_target_architecture_binary() {
        let root = tempfile::tempdir().unwrap();
        let mips = root.path().join(binary_name("qemu-system-mips64"));
        let x86 = root.path().join(binary_name("qemu-system-x86_64"));
        let arm = root.path().join(binary_name("qemu-system-aarch64"));
        fs::write(&mips, "").unwrap();
        fs::write(&x86, "").unwrap();
        let rt = Runtime::with_paths(root.path(), root.path(), None);
        assert_eq!(rt.qemu_for_arch("mips64"), mips);
        assert_eq!(rt.qemu_for_arch("x86_64"), x86);
        assert_eq!(rt.qemu_for_arch("aarch64"), arm);

        let android_lib = root.path().join("libqemu-system-mips64.so");
        let rt = Runtime::with_executables(&android_lib, "/i", "/m", "/d", None);
        assert_eq!(rt.qemu_for_arch("aarch64"), android_lib);

        let machines = test_machines();
        let mut offer = preset(&machines, "origin200-1").unwrap().clone();
        assert_eq!(rt.qemu_for_build(&offer), android_lib);
        let rt = Runtime::with_paths(root.path(), root.path(), None);
        assert_eq!(rt.qemu_for_build(&offer), mips);
        offer.target = "x86_64".into();
        assert_eq!(rt.qemu_for_build(&offer), x86);
    }

    #[test]
    fn local_graphics_uses_sdl_and_rad4() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(offer);
        file.pipe = origami_machine::graphics::select(
            offer,
            &origami_machine::graphics::Request {
                product: Some("rad4"),
                ..Default::default()
            },
        )
        .unwrap();
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            offer,
            Display::Local,
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-display", "sdl,window-close=off"]));
        assert!(args.windows(2).any(|pair| pair
            == [
                "-device",
                "psitech-rad4,bus=pci,addr=5,product=rad4,id=pci-5"
            ]));
        assert!(args.windows(2).any(|pair| pair == ["-serial", "stdio"]));
    }

    #[test]
    fn a_machine_draws_on_the_host_gpu_only_when_its_file_says_so() {
        let machines = test_machines();
        let offer = &preset(&machines, "fuel-1").unwrap();
        let mut file = machine(offer);
        file.pipe = origami_machine::graphics::select(offer, &Default::default()).unwrap();
        let globals = |file: &MachineFile| {
            let args =
                arguments(&machines, Path::new("/machine"), file, offer, Display::None).unwrap();
            args.windows(2)
                .filter(|pair| pair[0] == "-global" && pair[1].contains("x-gpu"))
                .map(|pair| pair[1].clone())
                .collect::<Vec<_>>()
        };
        assert!(globals(&file).is_empty());
        file.engine.set_host_gpu(true);
        assert_eq!(globals(&file), ["sgi-odyssey.x-gpu=on"]);
        // A machine with no pipe has no board to draw with.
        file.pipe.clear();
        assert!(globals(&file).is_empty());
    }

    #[test]
    fn the_o2_launch_counts_instructions_and_names_its_flash_image() {
        let machines = test_machines();
        let launch = |name: &str| {
            let offer = &preset(&machines, name).unwrap();
            let mut file = machine(offer);
            if name == "o2" {
                let inputs = &mut file.machine.inputs;
                inputs.insert("password-clear-input".into(), "1".into());
            }
            file.drive.push(Drive {
                name: "disk1".into(),
                kind: "disk".into(),
                bus: 0,
                target: 1,
                image: "disk.qcow2".into(),
                read_only: false,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            });
            let args = arguments(
                &machines,
                Path::new("/machine"),
                &file,
                offer,
                Display::None,
            )
            .unwrap();
            let option = args[args.iter().position(|a| a == "-M").unwrap() + 1].clone();
            (args, option)
        };
        let (args, option) = launch("o2");
        let has = |pair: [&str; 2]| args.windows(2).any(|w| w == pair);
        assert!(has(["-accel", "tcg,thread=single"]));
        assert!(has(["-icount", "shift=3,align=on,sleep=on"]));
        assert!(has(["-rtc", "clock=vm"]));
        // The flash store stands for the image.
        let flash = Path::new("/machine").join("state").join("node0-flash.raw");
        let image = format!(",rom-image={}", flash.display());
        assert!(option.ends_with(&image), "{option}");
        assert!(option.contains(",password-clear-input=1,"), "{option}");
        // The disk goes on the first onboard controller, which QEMU calls aic0.0.
        assert!(args
            .iter()
            .any(|a| a.starts_with("scsi-hd,bus=aic0.0,scsi-id=1,")));
        // Other machines keep QEMU's own clock and need no image.
        let (args, option) = launch("origin200-1");
        assert!(!args.iter().any(|a| a == "-icount" || a == "-rtc"));
        assert!(!option.contains("rom-image"), "{option}");
    }

    #[test]
    fn a_description_that_paces_the_count_launches_with_align_and_sleep_on() {
        let machines = test_machines();
        let mut offer = preset(&machines, "o2").unwrap().clone();
        offer.clock.as_mut().unwrap().default_icount_sleep = true;
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &machine(&offer),
            &offer,
            Display::None,
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|p| p == ["-icount", "shift=3,align=on,sleep=on"]));
    }

    #[test]
    fn counting_off_turns_on_the_engines_setting_and_counting_on_refuses_it() {
        let machines = test_machines();
        let offer = preset(&machines, "o2").unwrap().clone();
        let launch = |offer: &Build, file: &MachineFile, icount| {
            launch_arguments(
                &machines,
                Path::new("/machine"),
                Path::new("/machine"),
                file,
                offer,
                Display::None,
                None,
                DriveCache::default(),
                false,
                false,
                None,
                None,
                icount,
                VendorSpecificProp::ScsiHd,
            )
            .map_err(|error| error.to_string())
        };
        let mut file = machine(&offer);
        let args = launch(&offer, &file, Some(Icount::Off)).unwrap();
        assert!(!args.iter().any(|a| a == "-icount" || a == "-rtc"));
        assert!(args.iter().any(|a| a == "tcg"), "{args:?}");
        assert!(args.iter().any(|a| a.contains(",timer-cpu-time=on")));
        // The user's own value stands.
        file.machine
            .inputs
            .insert("timer-cpu-time".into(), "off".into());
        let args = launch(&offer, &file, Some(Icount::Off)).unwrap();
        assert!(args.iter().any(|a| a.contains(",timer-cpu-time=off")));
        file.machine
            .inputs
            .insert("timer-cpu-time".into(), "on".into());
        for icount in [None, Some(Icount::Shift(3))] {
            let error = launch(&offer, &file, icount).unwrap_err();
            assert!(error.contains("--icount off"), "{error}");
        }
        let mut counts = offer.clone();
        counts.clock.as_mut().unwrap().icount_off = Some(false);
        let error = launch(&counts, &file, Some(Icount::Off)).unwrap_err();
        assert!(error.contains("cannot run without"), "{error}");
    }

    #[test]
    fn a_shift_the_engine_does_not_list_is_refused() {
        let machines = test_machines();
        let launch = |preset_name: &str, shifts: Option<Vec<u32>>, icount| {
            let mut offer = preset(&machines, preset_name).unwrap().clone();
            offer.clock.as_mut().unwrap().icount_shifts = shifts;
            let file = machine(&offer);
            launch_arguments(
                &machines,
                Path::new("/machine"),
                Path::new("/machine"),
                &file,
                &offer,
                Display::None,
                None,
                DriveCache::default(),
                false,
                false,
                None,
                None,
                Some(icount),
                VendorSpecificProp::ScsiHd,
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
        };
        let error = launch("o2", Some(vec![3]), Icount::Shift(5)).unwrap_err();
        assert!(error.contains("--icount 5; it takes 3 or off"), "{error}");
        let error = launch("o2", Some(vec![]), Icount::Shift(3)).unwrap_err();
        assert!(error.contains("takes no --icount shift"), "{error}");
        launch("o2", Some(vec![3]), Icount::Shift(3)).unwrap();
        launch("o2", Some(vec![]), Icount::Off).unwrap();
        launch("o2", None, Icount::Shift(5)).unwrap();
    }

    #[test]
    fn a_pipe_adds_the_machine_properties_it_needs() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin2000-8").unwrap();
        let machine_option = |file: &MachineFile| {
            let args =
                arguments(&machines, Path::new("/machine"), file, offer, Display::None).unwrap();
            args[args.iter().position(|a| a == "-M").unwrap() + 1].clone()
        };
        let mut file = machine(offer);
        assert!(!machine_option(&file).contains("baseio-preset"));
        file.pipe = origami_machine::graphics::select(
            offer,
            &origami_machine::graphics::Request {
                product: Some("si"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(machine_option(&file).contains(",baseio-preset=io6g"));
    }

    #[test]
    fn option_boards_become_devices_and_machine_properties() {
        let machines = test_machines();
        let build = &crate::test_build(&machines, "origin2000-deskside.2");
        let mut file = machine(build);
        file.board = [("io1", "io6g"), ("io5", "menet")]
            .map(|(slot, board)| origami_machine::OptionBoard {
                slot: slot.into(),
                board: board.into(),
            })
            .into();
        let launch = |file: &MachineFile| {
            arguments(&machines, Path::new("/machine"), file, build, Display::None)
        };
        let args = launch(&file).unwrap();
        let option = &args[args.iter().position(|a| a == "-M").unwrap() + 1];
        assert!(option.contains(",baseio-preset=io6g"), "{option}");
        let device = ["-device", "sgi-xio-baseio,slot=io5,preset=menet"];
        assert!(args.windows(2).any(|pair| pair == device), "{args:?}");

        // A pipe asks for the same base I/O board, which is given once.
        file.pipe = origami_machine::graphics::select(
            build,
            &origami_machine::graphics::Request {
                product: Some("si"),
                ..Default::default()
            },
        )
        .unwrap();
        let args = launch(&file).unwrap().join(" ");
        assert_eq!(args.matches("baseio-preset").count(), 1, "{args}");
    }

    #[test]
    fn a_start_names_the_station_address_the_nvram_holds() {
        let log = "qemu-system-mips64: indigo: mac=08:00:69:e1:00:20 conflicts with the station \
                   address 08:00:69:e1:00:00 that nvram0 holds; drop mac= or use a new store\n";
        assert_eq!(held_station_address(log), Some("08:00:69:e1:00:00"));
        assert_eq!(held_station_address("QEMU exited"), None);
    }

    #[test]
    fn only_usb_input_machines_get_a_usb_keyboard_and_mouse() {
        let machines = test_machines();
        let devices = |name: &str| {
            let offer = &preset(&machines, name).unwrap();
            let args = arguments(
                &machines,
                Path::new("/machine"),
                &machine(offer),
                offer,
                Display::None,
            )
            .unwrap();
            args.windows(2)
                .filter(|pair| pair[0] == "-device" && pair[1].starts_with("usb-"))
                .map(|pair| pair[1].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            devices("origin3200"),
            ["usb-kbd,bus=usb-bus.0", "usb-mouse,bus=usb-bus.0"]
        );
        // Fuel, Octane and Origin 200 keep their PS/2 ports.
        for name in ["fuel-1", "octane-impact", "origin200-1"] {
            assert!(devices(name).is_empty(), "{name}");
        }
        // Nor does a machine whose own modules have no USB.
        let list = include_str!("../../../tests/fixtures/describe-mips64.json");
        let mut list: serde_json::Value = serde_json::from_str(list).unwrap();
        for build in list["configurations"].as_array_mut().unwrap() {
            build["usb-input"] = false.into();
        }
        let machines = crate::describe::read(&list).unwrap();
        assert!(!preset(&machines, "origin3200").unwrap().usb_input);
    }

    /// The test machine list as an older QEMU, which has no `idle-detect`, reports it.
    fn machines_without_idle_detect() -> Description {
        let mut wire = crate::test_list_v3();
        for build in wire["offerings"].as_array_mut().unwrap() {
            let settings = build["settings"].as_array_mut().unwrap();
            settings.retain(|setting| setting["name"] != "idle-detect");
        }
        crate::describe::read(&wire).unwrap()
    }

    fn machine_option(
        machines: &Description,
        id: &str,
        edit: impl FnOnce(&mut MachineFile),
    ) -> String {
        let build = &crate::test_build(machines, id);
        let mut file = machine(build);
        edit(&mut file);
        let args = arguments(machines, Path::new("/machine"), &file, build, Display::None).unwrap();
        args[args.iter().position(|a| a == "-M").unwrap() + 1].clone()
    }

    #[test]
    fn a_recorded_serial_is_the_machines_unless_a_setting_gives_another() {
        let serial = |inputs: &[(&str, &str)]| {
            let option = machine_option(&test_machines(), "origin200.1.r10000-180mhz-1mb", |f| {
                f.part.push(origami_machine::Part {
                    at: "system".into(),
                    serial: Some("K0012345".into()),
                    ..Default::default()
                });
                let inputs = inputs.iter().map(|(k, v)| (k.to_string(), v.to_string()));
                f.machine.inputs.extend(inputs);
            });
            let serial = option.split(',').find(|item| item.starts_with("serial="));
            serial.unwrap().to_owned()
        };
        assert_eq!(serial(&[]), "serial=K0012345");
        assert_eq!(serial(&[("serial", "K0099999")]), "serial=K0099999");
    }

    #[test]
    fn the_idle_park_is_on_for_the_measured_products_only() {
        let machines = test_machines();
        for id in [
            "origin200.1.r10000-180mhz-1mb",
            "origin200.2.r10000-180mhz-1mb",
            "origin2000-rack.2-2-2-2",
            "onyx2-deskside.2-2",
            "octane.1",
            "origin350.4",
            "origin350.4.r16000-1000mhz-16mb",
            "origin300.2",
            "origin300.4",
            "octane2.1",
            "fuel.1",
            "tezro.4",
            "tezro-rack.4",
        ] {
            assert!(
                machine_option(&machines, id, |_| {}).contains(",idle-detect=on"),
                "{id}"
            );
        }
        for id in ["o2.1", "onyx350.4"] {
            assert!(
                !machine_option(&machines, id, |_| {}).contains("idle-detect"),
                "{id}"
            );
        }
    }

    #[test]
    fn the_idle_park_needs_a_qemu_that_offers_it() {
        let option = machine_option(&machines_without_idle_detect(), "octane.1", |_| {});
        assert!(!option.contains("idle-detect"), "{option}");
    }

    #[test]
    fn the_idle_park_can_be_turned_off_per_machine() {
        let machines = test_machines();
        let id = "origin200.1.r10000-180mhz-1mb";
        let private = |toml: &str| origami_machine::model::EngineChoice {
            id: "qemu".into(),
            private: toml.parse().unwrap(),
            ..Default::default()
        };
        let option = machine_option(&machines, id, |f| f.engine = private("idle-detect = false"));
        assert!(!option.contains("idle-detect"), "{option}");
        let option = machine_option(&machines, id, |f| f.engine = private("idle-detect = true"));
        assert!(option.contains(",idle-detect=on"), "{option}");
        // A setting the user chose is rendered once, as chosen.
        let option = machine_option(&machines, id, |f| {
            f.machine.inputs.insert("idle-detect".into(), "off".into());
        });
        assert_eq!(option.matches("idle-detect").count(), 1, "{option}");
        assert!(option.contains(",idle-detect=off"), "{option}");
    }

    #[test]
    fn instruction_counting_drops_the_idle_park() {
        let machines = test_machines();
        let build = &crate::test_build(&machines, "octane.1");
        let file = machine(build);
        let launch = |file: &MachineFile, once: &[String]| {
            let mut args =
                arguments(&machines, Path::new("/machine"), file, build, Display::None).unwrap();
            append_extra_args(&mut args, file, once).unwrap();
            args
        };
        let counted = ["-icount".to_string(), "shift=3".to_string()];
        let has_park = |args: &[String]| args.iter().any(|a| a.contains("idle-detect"));
        assert!(has_park(&launch(&file, &[])));
        assert!(!has_park(&launch(&file, &counted)));
        let mut file = file;
        file.engine = origami_machine::model::EngineChoice::qemu(&counted);
        assert!(!has_park(&launch(&file, &[])));
        // A machine that starts with counting never gets the park.
        let o2 = crate::test_build(&machines, "o2.1");
        let file = machine(&o2);
        let args = arguments(&machines, Path::new("/machine"), &file, &o2, Display::None).unwrap();
        assert!(args.iter().any(|a| a == "-icount") && !has_park(&args));
    }

    #[test]
    fn extra_args_come_last_machine_toml_before_command_line() {
        let machines = test_machines();
        let build = &preset(&machines, "fuel-1").unwrap();
        let mut file = machine(build);
        file.engine = origami_machine::model::EngineChoice::qemu(&[
            "-global".into(),
            "bcm570x.mac=08:00:69:12:34:56".into(),
        ]);
        let mut args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            build,
            Display::None,
        )
        .unwrap();
        let generated = args.len();
        append_extra_args(&mut args, &file, &["-d".into(), "guest_errors".into()]).unwrap();
        assert_eq!(
            args[generated..],
            [
                "-global",
                "bcm570x.mac=08:00:69:12:34:56",
                "-d",
                "guest_errors"
            ]
        );
    }

    #[test]
    fn a_fibre_channel_loop_disk_gets_port_names() {
        let machines = test_machines();
        let device_for = |name: &str, target: u32| {
            let build = &preset(&machines, name).unwrap();
            let mut file = machine(build);
            file.drive.push(origami_machine::Drive {
                name: "system".into(),
                kind: "disk".into(),
                bus: 0,
                target,
                image: "system.qcow2".into(),
                read_only: false,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            });
            let args = arguments(
                &machines,
                Path::new("/machine"),
                &file,
                build,
                Display::None,
            )
            .unwrap();
            args[args.iter().position(|a| a.starts_with("scsi-hd")).unwrap()].clone()
        };
        // Loop IDs make the names, so no two ports share one.
        assert_eq!(
            device_for("origin3200", 1),
            "scsi-hd,bus=scsi.0,scsi-id=1,lun=0,drive=drive0,\
             port_wwn=0x2100000000000001,wwn=0x2000000000000001"
        );
        assert!(device_for("origin3200", 125)
            .ends_with("port_wwn=0x210000000000007d,wwn=0x200000000000007d"));
        // A parallel SCSI bus has no such names.
        assert_eq!(
            device_for("fuel-1", 1),
            "scsi-hd,bus=scsi.0,scsi-id=1,lun=0,drive=drive0"
        );
    }

    #[test]
    fn a_chd_disk_is_opened_with_the_chd_driver() {
        let machines = test_machines();
        let build = &preset(&machines, "fuel-1").unwrap();
        let drive_option = |overlay: bool| {
            let mut file = machine(build);
            file.drive.push(origami_machine::Drive {
                name: "disk1".into(),
                kind: "disk".into(),
                bus: 0,
                target: 1,
                image: "/images/irix.chd".into(),
                read_only: false,
                overlay,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            });
            let args = arguments(
                &machines,
                Path::new("/machine"),
                &file,
                build,
                Display::None,
            )
            .unwrap();
            args[args.iter().position(|a| a == "-drive").unwrap() + 1].clone()
        };
        assert_eq!(
            drive_option(false),
            "if=none,id=drive0,file=/images/irix.chd,format=chd,readonly=off"
        );
        assert_eq!(
            drive_option(true),
            "if=none,id=drive0,file=/images/irix.chd,format=chd,readonly=off,overlay=on"
        );
    }

    #[test]
    fn only_a_writable_qcow2_disk_writes_through_when_asked() {
        let through = DriveCache {
            qcow2_write_through: true,
        };
        assert_eq!(drive_cache("qcow2", false, through), ",cache=writethrough");
        assert_eq!(drive_cache("qcow2", true, through), "");
        assert_eq!(drive_cache("chd", false, through), "");
        assert_eq!(drive_cache("qcow2", false, DriveCache::default()), "");
    }

    #[test]
    fn a_runtime_given_a_release_digest_is_checked_before_launch() {
        let dir = tempfile::tempdir().unwrap();
        let digest = "ab".repeat(32);
        let rt = Runtime::with_paths(dir.path(), dir.path().join("data"), None)
            .with_release_digest(digest);
        fs::write(rt.qemu(), "").unwrap();
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let error = launch(
            &rt,
            &machines,
            dir.path(),
            &machine(offer),
            offer,
            Display::None,
            &[],
            &LaunchOptions::default(),
            None,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("release manifest"), "{error}");
    }

    #[test]
    fn a_start_refuses_a_machine_that_changed_since_it_was_read() {
        let root = tempfile::tempdir().unwrap();
        let rt = Runtime::with_paths(root.path(), root.path().join("data"), None);
        fs::write(rt.qemu(), "").unwrap();
        let machines = test_machines();
        let build = &preset(&machines, "origin200-1").unwrap();
        let dir = root.path().join("machine");
        for store in &build.stores {
            let path = origami_machine::stores::state_path(&dir, store);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        fs::create_dir_all(root.path().join("data/keymaps")).unwrap();
        fs::write(root.path().join("data/keymaps/en-us"), "").unwrap();
        let mut file = machine(build);
        let start = |file: &MachineFile| {
            let options = LaunchOptions::default();
            let once = &[][..];
            let ended = launch(
                &rt,
                &machines,
                &dir,
                file,
                build,
                Display::None,
                once,
                &options,
                None,
            );
            ended.err().unwrap().to_string()
        };
        origami_machine::write_machine(&dir, &file).unwrap();
        assert!(!start(&file).contains("changed"));
        file.machine.rtc = Some("2026-01-01T00:00:00".into());
        let error = start(&file);
        assert!(error.contains("changed while it was starting"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_runner_that_refuses_a_busy_machine_is_quoted_and_nothing_else() {
        use origami_machine::error::{Kind, Kinded, BUSY_EXIT};
        let start = |status: u8| {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("runner");
            let said = "echo a warning; echo 'origami: start it again'";
            crate::test_support::script(&exe, &format!("({said}) >&2\nexit {status}"));
            let machine = dir.path().join("m");
            fs::create_dir(&machine).unwrap();
            let rt = Runtime::with_paths(dir.path(), dir.path(), None);
            let options = RunnerOptions::default();
            start_background_configured(&exe, &machine, Display::None, &[], &rt, &options, &|| {
                false
            })
            .unwrap_err()
        };
        let busy = start(BUSY_EXIT);
        assert_eq!(busy.to_string(), "start it again");
        assert_eq!(Kinded::kind_of(busy.as_ref()), Some(Kind::Busy));
        assert!(start(1).to_string().contains("a warning"));
    }

    #[cfg(unix)]
    #[test]
    fn a_runner_is_started_with_the_options_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("runner");
        crate::test_support::script(&exe, "printf '%s\\n' \"$@\" > \"$0.args\"\nexit 1");
        let machine_dir = dir.path().join("m");
        fs::create_dir(&machine_dir).unwrap();
        let rt = Runtime::with_paths(dir.path(), dir.path(), None);
        // Only Linux and Android can tie a child to its parent; elsewhere the start refuses.
        let tied = cfg!(any(target_os = "linux", target_os = "android"));
        let options = RunnerOptions {
            lifetime: if tied {
                Lifetime::TiedToHost
            } else {
                Lifetime::Detached
            },
            sockets: origami_engine::Sockets::PrivateDir("/run/s".into()),
            admission: Some("{}".into()),
            drive_cache: DriveCache {
                qcow2_write_through: true,
            },
            start_muted: true,
            start_mute_is_host_silence: false,
            disk_full_detection: true,
        };
        let result = start_background_configured(
            &exe,
            &machine_dir,
            Display::None,
            &[],
            &rt,
            &options,
            &|| false,
        );
        assert!(result.is_err());
        let args = fs::read_to_string(dir.path().join("runner.args")).unwrap();
        let args: Vec<_> = args.lines().collect();
        for expected in [
            "--private-sockets",
            "/run/s",
            "--admission",
            "--qcow2-write-through",
            "--start-muted",
            "--detect-disk-full",
        ] {
            assert!(args.contains(&expected), "{expected} missing from {args:?}");
        }
        assert_eq!(args.contains(&"--tied-to-host"), tied, "{args:?}");
    }

    #[test]
    fn the_drive_cache_choice_reaches_the_drive_options() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(offer);
        let drive = |name: &str, image: &str, read_only| origami_machine::Drive {
            name: name.into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: image.into(),
            read_only,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        };
        file.drive = vec![
            drive("a", "a.qcow2", false),
            drive("b", "b.qcow2", true),
            drive("c", "c.chd", false),
        ];
        let options = |cache| {
            let args = launch_arguments(
                &machines,
                Path::new("/m"),
                Path::new("/m"),
                &file,
                offer,
                Display::None,
                None,
                cache,
                false,
                false,
                None,
                None,
                None,
                VendorSpecificProp::ScsiHd,
            )
            .unwrap();
            args.into_iter()
                .filter(|a| a.starts_with("if=none,id=drive"))
                .collect::<Vec<_>>()
        };
        let through = options(DriveCache {
            qcow2_write_through: true,
        });
        assert!(through[0].ends_with(",cache=writethrough"), "{through:?}");
        assert!(!through[1].contains("cache="), "{through:?}");
        assert!(!through[2].contains("cache="), "{through:?}");
        assert!(options(DriveCache::default())
            .iter()
            .all(|o| !o.contains("cache=")));
    }

    #[test]
    #[ignore = "requires QEMU's qemu-io and qemu-img"]
    fn a_killed_qemu_keeps_the_writes_it_acknowledged() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let tool = |name| std::env::var_os(name).unwrap();
        let root = tempfile::tempdir().unwrap();
        let (base, overlay) = (root.path().join("base.raw"), root.path().join("disk.qcow2"));
        std::fs::File::create(&base)
            .unwrap()
            .set_len(64 << 20)
            .unwrap();
        let created = Command::new(tool("ORIGAMI_TEST_QEMU_IMG"))
            .args(["create", "-q", "-f", "qcow2", "-F", "raw", "-b"])
            .args([&base, &overlay])
            .status()
            .unwrap();
        assert!(created.success());
        let mut io = Command::new(tool("ORIGAMI_TEST_QEMU_IO"))
            .args(["-t", QCOW2_CACHE, "-f", "qcow2"])
            .arg(&overlay)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = io.stdin.take().unwrap();
        input.write_all(b"write -P 0xaa 0 1M\n").unwrap();
        let mut acked = std::io::BufReader::new(io.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("wrote") {
            line.clear();
            assert_ne!(
                std::io::BufRead::read_line(&mut acked, &mut line).unwrap(),
                0
            );
        }
        io.kill().unwrap();
        io.wait().unwrap();
        let read = Command::new(tool("ORIGAMI_TEST_QEMU_IO"))
            .args(["-f", "qcow2", "-c", "read -P 0xaa 0 1M"])
            .arg(&overlay)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&read.stdout);
        assert!(!text.contains("verification failed"), "{text}");
    }

    #[test]
    fn extra_args_cannot_take_over_control_options() {
        let bad = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            check_extra_args(&args).is_err()
        };
        assert!(bad(&["-name", "x"]));
        assert!(bad(&["-qmp", "tcp:127.0.0.1:1"]));
        assert!(bad(&["-serial", "stdio"]));
        assert!(bad(&["-chardev", "socket,id=origami-console,host=h"]));
        assert!(!bad(&["-chardev", "null,id=mine", "-msg", "timestamp=on"]));
    }

    #[test]
    fn shell_quote_survives_spaces_and_quotes() {
        assert_eq!(shell_quote("-nodefaults"), "-nodefaults");
        assert_eq!(shell_quote("a=b,c/d"), "a=b,c/d");
        if cfg!(windows) {
            assert_eq!(shell_quote(""), "\"\"");
            assert_eq!(shell_quote("my dir\"x"), "\"my dir\\\"x\"");
        } else {
            assert_eq!(shell_quote(""), "''");
            assert_eq!(shell_quote("/my dir/it's"), "'/my dir/it'\\''s'");
        }
    }

    #[test]
    fn console_line_follows_the_machine_list_and_choice() {
        let machines = test_machines();
        let serial = |args: &[String]| -> Vec<String> {
            args.windows(2)
                .filter(|p| p[0] == "-serial")
                .map(|p| p[1].clone())
                .collect()
        };
        // Fuel's machine list entry gives l1 (its console), then IOC3 ports A and B.
        let fuel = &preset(&machines, "fuel-1").unwrap();
        let mut file = machine(fuel);
        let args = arguments(&machines, Path::new("/machine"), &file, fuel, Display::None).unwrap();
        assert_eq!(serial(&args), ["stdio"]);
        file.machine.console = Some("ioc3_a".into());
        let args = arguments(&machines, Path::new("/machine"), &file, fuel, Display::None).unwrap();
        assert_eq!(serial(&args), ["none", "stdio"]);
        for chardev in [
            "stdio,id=origami-console,logfile=logs/serial.log,logappend=on",
            "socket,id=origami-console,host=127.0.0.1,port=12345,server=on,wait=off,\
             logfile=logs/serial.log,logappend=on",
        ] {
            let mut routed = args.clone();
            log_primary_serial(&mut routed, chardev.into()).unwrap();
            assert_eq!(serial(&routed), ["none", "chardev:origami-console"]);
            assert!(routed.windows(2).any(|p| p == ["-chardev", chardev]));
        }

        // Only node 0 lines of console kinds are offered.
        let mut origin2000 = preset(&machines, "origin2000-8").unwrap().clone();
        origin2000
            .consoles
            .push(origami_machine::describe::SerialLine {
                kind: "second-port".into(),
                node: 1,
                chardev: Some("node1_ioc3_a".into()),
                serial: Some(4),
                start_input: vec![],
                at: None,
            });
        let origin2000 = &origin2000;
        let mut file = machine(origin2000);
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            origin2000,
            Display::None,
        )
        .unwrap();
        assert_eq!(serial(&args), ["stdio"]);
        file.machine.console = Some("elsc".into());
        let error = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            origin2000,
            Display::None,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("ioc3_a or ioc3_b"), "{error}");
    }

    #[test]
    fn a_background_run_wires_each_line_at_its_serial_index() {
        let machines = test_machines();
        let mut build = preset(&machines, "origin300-2").unwrap().clone();
        let serial = |build: &Build| -> Vec<String> {
            let mut file = machine(build);
            file.machine.console = Some("ioc3_a".into());
            let mut args = Vec::new();
            let sockets = RunSockets::of(Path::new("/state")).unwrap();
            background_arguments(&mut args, &file, build, &[], &sockets, false, "vm", false)
                .unwrap();
            args.windows(2)
                .filter(|p| p[0] == "-serial")
                .map(|p| p[1].clone())
                .collect()
        };
        let [l1, a, b] = [
            "chardev:origami-serial-l1",
            "chardev:origami-console",
            "chardev:origami-serial-ioc3_b",
        ];
        assert_eq!(serial(&build), [l1, a, b]);
        build.consoles[2].serial = Some(3);
        assert_eq!(serial(&build), [l1, a, "none", b]);
    }

    #[test]
    fn foreground_serial_keeps_console_and_logs_output() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let mut args = arguments(
            &machines,
            Path::new("/machine"),
            &machine(offer),
            offer,
            Display::None,
        )
        .unwrap();
        log_primary_serial(
            &mut args,
            "stdio,id=origami-console,logfile=logs/serial.log,logappend=on".into(),
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-serial", "chardev:origami-console"]));
        assert!(args.windows(2).any(|pair| pair
            == [
                "-chardev",
                "stdio,id=origami-console,logfile=logs/serial.log,logappend=on"
            ]));
    }

    #[test]
    fn a_line_named_by_its_module_makes_an_identifier_and_a_file_name() {
        let machines = test_machines();
        let giga = machines.builds.iter().find(|build| {
            let console = origami_machine::serial::default_console(build);
            console.is_ok_and(|name| name.contains('/'))
        });
        let giga = giga.unwrap();
        let file = machine(giga);
        let mut args =
            arguments(&machines, Path::new("/machine"), &file, giga, Display::None).unwrap();
        let sockets = RunSockets::of(Path::new("/machine")).unwrap();
        background_arguments(&mut args, &file, giga, &[], &sockets, true, "test", false).unwrap();
        let serial: Vec<_> = args.iter().filter(|a| a.contains("logs/serial-")).collect();
        assert!(serial.len() > 1);
        for arg in serial {
            let id = arg.split_once("id=").unwrap().1.split(',').next().unwrap();
            let log = arg.split_once("logfile=logs/").unwrap().1.split(',').next();
            assert!(!id.contains('/') && !log.unwrap().contains('/'), "{arg}");
        }
    }

    #[test]
    fn background_arguments_broker_every_node0_uart_without_serial_none() {
        let machines = test_machines();
        let fuel = &preset(&machines, "fuel-1").unwrap();
        let file = machine(fuel);
        let mut args =
            arguments(&machines, Path::new("/machine"), &file, fuel, Display::None).unwrap();
        let sockets = RunSockets::of(Path::new("/machine")).unwrap();
        let extras =
            background_arguments(&mut args, &file, fuel, &[], &sockets, true, "test", false)
                .unwrap();
        assert_eq!(extras.len(), 2);
        assert_eq!(extras[0].0, "ioc3_a");
        assert_eq!(extras[1].0, "ioc3_b");
        let serials: Vec<&str> = args
            .windows(2)
            .filter(|p| p[0] == "-serial")
            .map(|p| p[1].as_str())
            .collect();
        assert_eq!(
            serials,
            [
                "chardev:origami-console",
                "chardev:origami-serial-ioc3_a",
                "chardev:origami-serial-ioc3_b"
            ]
        );
        assert!(!serials.contains(&"none"));
        assert!(args
            .iter()
            .any(|a| a.contains("logfile=logs/serial-l1.log")));
        assert!(args
            .iter()
            .any(|a| a.contains("logfile=logs/serial-ioc3_a.log")));
        assert!(args
            .iter()
            .any(|a| a.contains("logfile=logs/serial-ioc3_b.log")));

        // A line that has no use here keeps its place.
        let mut gap = fuel.clone();
        gap.consoles[1].serial = Some(2);
        gap.consoles[2].serial = Some(4);
        let mut args = vec![];
        background_arguments(&mut args, &file, &gap, &[], &sockets, true, "test", false).unwrap();
        let serials = args.windows(2).filter(|p| p[0] == "-serial");
        let unused = serials.map(|p| p[1] == "none").collect::<Vec<_>>();
        assert_eq!(unused, [false, true, false, true, false]);

        // Bound secondary UART bypasses the broker socket and uses QEMU's native rfc2217 chardev.
        let mut bound = file.clone();
        bound.port.push(origami_machine::PortBinding {
            name: "ioc3_b".into(),
            socket: "/run/dongle.sock".into(),
            protocol: "rfc2217".into(),
        });
        let mut bargs = arguments(
            &machines,
            Path::new("/machine"),
            &bound,
            fuel,
            Display::None,
        )
        .unwrap();
        let bextras =
            background_arguments(&mut bargs, &bound, fuel, &[], &sockets, true, "test", false)
                .unwrap();
        assert_eq!(bextras.len(), 1);
        assert_eq!(bextras[0].0, "ioc3_a");
        assert!(bargs
            .iter()
            .any(|a| a.starts_with("socket,id=origami-serial-ioc3_b-raw,path=/run/dongle.sock")));
        assert!(bargs.iter().any(|a| {
            a == "rfc2217,id=origami-serial-ioc3_b,chardev=origami-serial-ioc3_b-raw,logfile=logs/serial-ioc3_b.log,logappend=on"
        }));
    }

    #[test]
    fn drive_inquiry_properties_and_rtc_and_parallel_port_emit_qemu_flags() {
        let machines = test_machines();
        let fuel = &preset(&machines, "fuel-1").unwrap();
        let mut file = machine(fuel);
        file.machine.rtc = Some("2001-09-09T01:46:40Z".into());
        file.drive.push(origami_machine::Drive {
            name: "disk1".into(),
            kind: "disk".into(),
            bus: 0,
            target: 1,
            image: "stone.raw".into(),
            read_only: false,
            overlay: false,
            vendor: Some("SGI".into()),
            product: Some("ST373453FC".into()),
            serial: Some("SW-0001".into()),
            vendor_specific: Some("REV,A".into()),
        });
        file.port.push(origami_machine::PortBinding {
            name: "plp0".into(),
            socket: "/run/dongle.sock".into(),
            protocol: "raw".into(),
        });
        let args = arguments(&machines, Path::new("/machine"), &file, fuel, Display::None).unwrap();
        assert!(args
            .windows(2)
            .any(|p| p == ["-rtc", "base=2001-09-09T01:46:40"]));
        let dev = args
            .iter()
            .find(|a| a.starts_with("scsi-hd,"))
            .expect("scsi-hd");
        assert!(dev.contains(",vendor=SGI"), "{dev}");
        assert!(dev.contains(",product=ST373453FC"), "{dev}");
        assert!(dev.contains(",serial=SW-0001"), "{dev}");
        assert!(dev.contains(",vendor-specific=REV,,A"), "{dev}");
        assert!(args
            .windows(2)
            .any(|p| p == ["-parallel", "chardev:origami-port-plp0"]));
        assert!(args
            .iter()
            .any(|a| a.starts_with("socket,id=origami-port-plp0,path=/run/dongle.sock")));

        // Explicit --rtc override beats machine.toml.
        let args = launch_arguments(
            &machines,
            Path::new("/machine"),
            Path::new("/machine"),
            &file,
            fuel,
            Display::None,
            None,
            DriveCache::default(),
            false,
            false,
            None,
            Some("host"),
            Some(Icount::Shift(3)),
            VendorSpecificProp::ScsiHdInquiry,
        )
        .unwrap();
        assert!(args.windows(2).any(|p| p == ["-rtc", "base=localtime"]));
        assert!(args
            .windows(2)
            .any(|p| p == ["-icount", "shift=3,align=off,sleep=off"]));
        assert!(args
            .windows(2)
            .any(|p| p == ["-accel", "tcg,thread=single"]));
        assert!(!args.iter().any(|a| a.contains("idle-detect")));
        let inq_dev = args
            .iter()
            .find(|a| a.starts_with("scsi-hd-inquiry,"))
            .expect("scsi-hd-inquiry");
        assert!(
            inq_dev.contains(",inquiry-vendor-specific=REV,,A"),
            "{inq_dev}"
        );

        // Unsupported QEMU returns a clear error instead of emitting a bad flag.
        let err = launch_arguments(
            &machines,
            Path::new("/machine"),
            Path::new("/machine"),
            &file,
            fuel,
            Display::None,
            None,
            DriveCache::default(),
            false,
            false,
            None,
            None,
            None,
            VendorSpecificProp::None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("vendor-specific"), "{err}");
    }

    #[test]
    fn vnc_port_maps_to_qemu_display_offset() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let display = Display::Vnc { port: 5991 };
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &machine(offer),
            offer,
            display,
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-display", "vnc=127.0.0.1:91"]));
    }

    #[test]
    fn the_shm_name_ignores_the_windows_verbatim_prefix() {
        assert_eq!(
            shm_name(Path::new(r"\\?\C:\Users\a\machines\one")),
            shm_name(Path::new(r"C:\Users\a\machines\one"))
        );
        assert_eq!(
            shm_name(Path::new(r"\\?\UNC\host\share\one")),
            shm_name(Path::new(r"\\host\share\one"))
        );
        assert_ne!(
            shm_name(Path::new(r"C:\one")),
            shm_name(Path::new(r"C:\two"))
        );
    }

    #[test]
    fn the_display_socket_ignores_the_verbatim_prefix_at_the_length_limit() {
        // 4 bytes shorter plain than verbatim: straddles the short-path limit.
        let plain = format!(
            r"C:\{}",
            "d".repeat(100 - r"C:\".len() - "/state/display.sock".len())
        );
        let verbatim = format!(r"\\?\{plain}");
        assert_eq!(
            display_socket(Path::new(&plain)),
            display_socket(Path::new(&verbatim))
        );
    }

    #[test]
    fn the_shm_display_names_the_segment_after_the_machine_directory() {
        let machines = test_machines();
        let offer = &preset(&machines, "octane2-vpro").unwrap();
        let dir = Path::new("/machines/one");
        let shm = Display::Shm { gpu: None };
        let args = arguments(&machines, dir, &machine(offer), offer, shm).unwrap();
        let option = args[args.iter().position(|a| a == "-M").unwrap() + 1].clone();
        let name = shm_name(dir);
        assert!(
            option.contains(&format!(",display-shm={name},")),
            "{option}"
        );
        let socket = display_socket(dir).display().to_string();
        assert!(
            option.contains(&format!(",display-shm-socket={socket}")),
            "{option}"
        );
        assert!(args.windows(2).any(|pair| pair == ["-display", "none"]));
        assert!(name.starts_with("origami-") && name.len() == "origami-".len() + 12);
        assert_ne!(name, shm_name(Path::new("/machines/two")));
        assert!(!option.contains("display-shm-gpu"), "{option}");
        // Any other display leaves the property off.
        let args = arguments(&machines, dir, &machine(offer), offer, Display::None).unwrap();
        assert!(!args.iter().any(|a| a.contains("display-shm")));
    }

    #[test]
    fn a_version_4_display_is_a_device_on_the_runners_socket() {
        let machines = test_machines();
        let offer = &preset(&machines, "octane2-vpro").unwrap();
        let dir = Path::new("/machines/one");
        let build = |display| arguments(&machines, dir, &machine(offer), offer, display).unwrap();
        let args = build(Display::ShmV4 { fd: Some(7) });
        assert!(args
            .windows(2)
            .any(|p| p == ["-device", "display-shm,fd=7"]));
        assert!(!args.iter().any(|a| a.contains("display-shm=")));
        assert!(args.windows(2).any(|p| p == ["-display", "none"]));
        let args = build(Display::ShmV4 { fd: None });
        let device = format!("display-shm,path={}", display_socket(dir).display());
        assert!(args.windows(2).any(|p| p == ["-device", device.as_str()]));

        let args = launch_arguments(
            &machines,
            dir,
            dir,
            &machine(offer),
            offer,
            Display::ShmV4 { fd: Some(7) },
            None,
            DriveCache::default(),
            true,
            false,
            None,
            None,
            None,
            VendorSpecificProp::ScsiHd,
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|p| p == ["-device", "display-shm,fd=7,android-ahb=on"]));
    }

    #[test]
    fn a_display_qemu_binds_itself_goes_where_the_viewer_looks() {
        let machines = test_machines();
        let offer = &preset(&machines, "octane2-vpro").unwrap();
        let private = Path::new("/data/s/abc/d");
        let args = launch_arguments(
            &machines,
            Path::new("/machines/one"),
            Path::new("/machines/one"),
            &machine(offer),
            offer,
            Display::ShmV4 { fd: None },
            None,
            DriveCache::default(),
            false,
            false,
            Some(private),
            None,
            None,
            VendorSpecificProp::ScsiHd,
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|p| p == ["-device", "display-shm,path=/data/s/abc/d"]));
    }

    #[cfg(unix)]
    fn fake_qemu(dir: &Path, types: &str) -> PathBuf {
        fake_qemu_after(dir, types, "")
    }

    /// A fake QEMU whose script ends with `extra`, for answers beyond the two probe commands.
    #[cfg(unix)]
    fn fake_qemu_after(dir: &Path, types: &str, extra: &str) -> PathBuf {
        let path = dir.join("qemu");
        // Greets, then answers the two commands the probe sends, in order.
        crate::test_support::script(
            &path,
            &format!(
                "echo '{{\"QMP\": {{\"version\": {{\"qemu\": {{\"micro\": 0, \"minor\": 0, \"major\": 0}}, \"package\": \"\"}}, \"capabilities\": []}}}}'\n\
                 read line; echo '{{\"return\": {{}}}}'\n\
                 read line; echo '{{\"return\": {types}}}'\n{extra}"
            ),
        );
        path
    }

    #[cfg(unix)]
    fn fake_qemu_with_display_property(dir: &Path, property: &str) -> PathBuf {
        fake_qemu_after(
            dir,
            r#"[{"name": "display-shm"}]"#,
            &format!(
                r#"read line; case "$line" in *device-list-properties*) echo '{{"return":[{{"name":"{property}","type":"bool"}}]}}';; esac"#
            ),
        )
    }

    #[cfg(unix)]
    #[test]
    fn the_protocol_and_android_display_property_are_probed_in_one_qemu() {
        let dir = tempfile::tempdir().unwrap();
        let types = r#"[{"name": "display-shm"}]"#;
        for (property, supported) in [("x-android-ahb", false), ("android-ahb", true)] {
            assert_eq!(
                probe_display(&fake_qemu_with_display_property(dir.path(), property), true),
                Some((ShmProtocol::V4, supported))
            );
        }
        assert_eq!(
            probe_display(&fake_qemu(dir.path(), types), true),
            Some((ShmProtocol::V4, false))
        );
        assert_eq!(probe_display(&dir.path().join("missing"), true), None);
    }

    #[cfg(unix)]
    #[test]
    fn released_android_display_uses_the_normal_device_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let qemu = fake_qemu(dir.path(), r#"[{"name": "display-shm"}]"#);
        let machines = test_machines();
        let offer = &preset(&machines, "octane2-vpro").unwrap();
        for (qemu, qualified) in [(&dir.path().join("not-needed"), true), (&qemu, false)] {
            assert_eq!(
                released_android_display(qemu, qualified).unwrap(),
                ShmProtocol::V4
            );
            let args = launch_arguments(
                &machines,
                dir.path(),
                dir.path(),
                &machine(offer),
                offer,
                Display::ShmV4 { fd: Some(7) },
                None,
                DriveCache::default(),
                false,
                false,
                None,
                None,
                None,
                VendorSpecificProp::ScsiHd,
            )
            .unwrap();
            assert!(args
                .windows(2)
                .any(|pair| pair == ["-device", "display-shm,fd=7"]));
        }
    }

    #[cfg(unix)]
    #[test]
    fn released_android_display_requires_protocol_4_if_unqualified() {
        let dir = tempfile::tempdir().unwrap();
        assert!(released_android_display(&fake_qemu(dir.path(), "[]"), false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_display_device_type_selects_protocol_4() {
        let dir = tempfile::tempdir().unwrap();
        let v4 = fake_qemu(
            dir.path(),
            r#"[{"name": "e1000", "parent": "pci-device"}, {"name": "display-shm", "parent": "device"}]"#,
        );
        assert_eq!(shm_protocol(&v4), ShmProtocol::V4);
        let other = tempfile::tempdir().unwrap();
        let v3 = fake_qemu(
            other.path(),
            r#"[{"name": "e1000", "parent": "pci-device"}]"#,
        );
        assert_eq!(shm_protocol(&v3), ShmProtocol::V3);
        // A QEMU that cannot be run, or does not answer, is version 4.
        assert_eq!(shm_protocol(&dir.path().join("missing")), ShmProtocol::V4);
    }

    #[cfg(unix)]
    #[test]
    fn a_qemu_that_does_not_answer_is_version_4_for_now_and_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qemu");
        crate::test_support::script(&path, "exec sleep 30");
        let started = Instant::now();
        assert_eq!(
            shm_protocol_within(&path, Duration::from_millis(200)),
            ShmProtocol::V4
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        let answering = fake_qemu(dir.path(), r#"[{"name": "e1000"}]"#);
        assert_eq!(shm_protocol(&answering), ShmProtocol::V3);
    }

    #[cfg(unix)]
    #[test]
    fn the_runners_display_socket_replaces_a_stale_one_and_goes_with_the_machine() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("display.sock");
        fs::write(&path, b"left by a killed runner").unwrap();
        let listener = DisplayListener::bind(path.clone()).unwrap();
        assert!(fs::metadata(&path).unwrap().file_type().is_socket());
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        std::os::unix::net::UnixStream::connect(&path).unwrap();
        drop(listener);
        assert!(!path.exists());
    }

    #[test]
    fn the_shm_display_names_the_viewers_gpu_when_it_has_one() {
        let machines = test_machines();
        let offer = &preset(&machines, "octane2-vpro").unwrap();
        let uuid: GpuUuid = "00112233445566778899aabbccddeeff".parse().unwrap();
        assert_eq!(uuid.0[0], 0x00);
        assert_eq!(uuid.0[15], 0xff);
        assert_eq!(uuid.hex(), "00112233445566778899aabbccddeeff");
        let shm = Display::Shm { gpu: Some(uuid) };
        let args = arguments(
            &machines,
            Path::new("/machines/one"),
            &machine(offer),
            offer,
            shm,
        )
        .unwrap();
        let option = args[args.iter().position(|a| a == "-M").unwrap() + 1].clone();
        assert!(
            option.ends_with(",display-shm-gpu=00112233445566778899aabbccddeeff")
                || option.contains(",display-shm-gpu=00112233445566778899aabbccddeeff,"),
            "{option}"
        );
        for bad in [
            "",
            "00112233",
            "zz112233445566778899aabbccddeeff0",
            "00112233445566778899aabbccddeefg",
        ] {
            assert!(bad.parse::<GpuUuid>().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_display_socket_is_in_the_machine_directory_unless_that_is_too_long() {
        let short = Path::new("/machines/one");
        assert_eq!(
            display_socket(short),
            Path::new("/machines/one/state/display.sock")
        );
        let long = PathBuf::from(format!("/machines/{}", "x".repeat(120)));
        let fallback = display_socket(&long);
        assert!(
            fallback.as_os_str().len() <= SOCKET_PATH_MAX,
            "{fallback:?}"
        );
        assert!(fallback.to_string_lossy().contains(&shm_name(&long)));
        assert_ne!(
            fallback,
            display_socket(&PathBuf::from(format!("/machines/{}", "y".repeat(120))))
        );
        // A path of exactly the limit still stays in the directory.
        let edge = PathBuf::from(format!(
            "/{}",
            "e".repeat(SOCKET_PATH_MAX - "/state/display.sock".len() - 1)
        ));
        assert_eq!(display_socket(&edge).as_os_str().len(), SOCKET_PATH_MAX);
        assert!(display_socket(&edge).starts_with(&edge));
    }

    #[test]
    fn a_run_listens_on_sockets_in_its_directory_and_no_port() {
        let dir = Path::new("/machines/o2");
        let sockets = RunSockets::of(dir).unwrap();
        assert_eq!(sockets.qmp, dir.join("state/qmp.sock"));
        assert_eq!(sockets.console, dir.join("state/console.sock"));
        assert_eq!(sockets.events, dir.join("state/events.sock"));
        let machines = test_machines();
        let build = &preset(&machines, "origin200-1").unwrap();
        let file = machine(build);
        let mut args = vec!["-serial".into(), "stdio".into()];
        background_arguments(&mut args, &file, build, &[], &sockets, true, "test", false).unwrap();
        let joined = args.join(" ");
        let qmp = format!("unix:{},server=on", sockets.qmp.display());
        assert!(joined.contains(&qmp), "{joined}");
        let console = format!("path={},server=on", sockets.console.display());
        assert!(joined.contains(&console), "{joined}");
        assert!(
            !joined.contains("127.0.0.1") && !joined.contains("tcp:"),
            "{joined}"
        );
    }

    #[test]
    fn run_sockets_of_a_deep_directory_get_short_distinct_names() {
        let long = PathBuf::from(format!("/machines/{}", "x".repeat(120)));
        let other = PathBuf::from(format!("/machines/{}", "y".repeat(120)));
        let sockets = RunSockets::of(&long).unwrap();
        let all = [&sockets.console, &sockets.qmp, &sockets.events];
        assert!(all.iter().all(|p| p.as_os_str().len() <= SOCKET_PATH_MAX));
        let names: std::collections::HashSet<_> =
            all.iter().map(|p| p.file_name().unwrap()).collect();
        assert_eq!(names.len(), 3);
        assert_ne!(sockets, RunSockets::of(&other).unwrap());
    }

    #[test]
    fn vnc_serves_each_head_of_each_pipe_on_its_own_port() {
        let machines = test_machines();
        let offer = &preset(&machines, "onyx3400-infinite-reality").unwrap();
        let mut file = machine(offer);
        file.pipe = origami_machine::graphics::select(
            offer,
            &origami_machine::graphics::Request {
                pipes: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            offer,
            Display::Vnc { port: 5900 },
        )
        .unwrap();
        let displays: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "-display")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(
            displays,
            [
                "vnc=127.0.0.1:0,display=gbrick0-pipe0-pipe,head=0",
                "vnc=127.0.0.1:1,display=gbrick0-pipe0-pipe,head=1",
                "vnc=127.0.0.1:2,display=gbrick0-pipe1-pipe,head=0",
                "vnc=127.0.0.1:3,display=gbrick0-pipe1-pipe,head=1",
            ]
        );
        // The ids those displays name are on the pipes.
        for slot in ["gbrick0-pipe0-pipe", "gbrick0-pipe1-pipe"] {
            assert!(
                args.iter()
                    .any(|a| a.starts_with("sgi-kona,") && a.ends_with(&format!(",id={slot}"))),
                "{args:?}"
            );
        }
        let ports = vnc_ports(offer, &file, 5900).unwrap();
        let ports: Vec<_> = ports
            .iter()
            .map(|(h, p)| (h.slot.as_str(), h.head, *p))
            .collect();
        assert_eq!(
            ports,
            [
                ("gbrick0-pipe0-pipe", 0, 5900),
                ("gbrick0-pipe0-pipe", 1, 5901),
                ("gbrick0-pipe1-pipe", 0, 5902),
                ("gbrick0-pipe1-pipe", 1, 5903),
            ]
        );
        let error = vnc_ports(offer, &file, 65534).unwrap_err();
        assert!(error.to_string().contains("past the last port"), "{error}");

        // One pipe of one head keeps the single server and its plain device.
        let octane = &preset(&machines, "octane-impact").unwrap();
        let mut file = machine(octane);
        file.pipe = origami_machine::graphics::select(octane, &Default::default()).unwrap();
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            octane,
            Display::Vnc { port: 5900 },
        )
        .unwrap();
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-display", "vnc=127.0.0.1:0"]));
        assert!(args
            .iter()
            .filter(|a| a.starts_with("sgi-mgras,"))
            .all(|a| a.contains(",id=")));
    }

    #[test]
    fn user_network_forwards_bind_only_to_loopback() {
        let machines = test_machines();
        let rules = vec![
            PortForward {
                name: "ssh".into(),
                protocol: "tcp".into(),
                host_port: 2222,
                guest_port: 22,
            },
            PortForward {
                name: "dns".into(),
                protocol: "udp".into(),
                host_port: 5353,
                guest_port: 53,
            },
        ];
        let expected = "user,id=net0,net=10.98.0.0/24,host=10.98.0.2,dhcpstart=10.98.0.65,hostname=machine,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=udp:127.0.0.1:5353-:53";
        let origin200 = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(origin200);
        file.network.forward = rules.clone();
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            origin200,
            Display::None,
        )
        .unwrap();
        assert!(args.windows(2).any(|pair| pair == ["-netdev", expected]));

        let origin2000 = &preset(&machines, "origin2000-8").unwrap();
        let mut file = machine(origin2000);
        file.network.forward = rules;
        file.identity = Some(origami_machine::Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            origin2000,
            Display::None,
        )
        .unwrap();
        assert!(args.windows(2).any(|pair| pair == ["-netdev", expected]));
    }

    #[test]
    fn concurrent_ephemeral_forwards_bind_distinct_ports() {
        let forward = PortForward {
            name: "ssh".into(),
            protocol: "tcp".into(),
            host_port: 0,
            guest_port: 22,
        };
        let (a_res, b_res) = std::thread::scope(|scope| {
            let f1 = forward.clone();
            let f2 = forward.clone();
            let h1 = scope.spawn(move || resolve_forwards(&[f1]).unwrap());
            let h2 = scope.spawn(move || resolve_forwards(&[f2]).unwrap());
            (h1.join().unwrap(), h2.join().unwrap())
        });
        let (pa, _probes_a) = a_res;
        let (pb, _probes_b) = b_res;
        assert_ne!(pa[0].host_port, 0);
        assert_ne!(pb[0].host_port, 0);
        assert_ne!(pa[0].host_port, pb[0].host_port);

        let mut args = vec![
            "-netdev".into(),
            format!("user,id=net0,hostfwd=tcp:127.0.0.1:{}-:22", pa[0].host_port),
        ];
        replace_hostfwd_args(&mut args, &pa, &pb);
        assert_eq!(
            args[1],
            format!("user,id=net0,hostfwd=tcp:127.0.0.1:{}-:22", pb[0].host_port)
        );
    }

    #[test]
    fn every_network_mode_binds_the_machine_lists_default_nic() {
        let machines = test_machines();
        let nic = |name: &str, mode: &str| {
            let mut offer = preset(&machines, name).unwrap().clone();
            // A machine list naming no model: bind the first onboard NIC.
            if name == "origin2000-8" {
                offer.networks.iter_mut().for_each(|n| n.nic_model = None);
            }
            let offer = &offer;
            let mut file = machine(offer);
            file.identity = Some(origami_machine::Identity {
                mac: "08:00:69:12:34:56".into(),
                emu_id: None,
                serial: None,
            });
            file.network = Network {
                mode: mode.into(),
                endpoint: Some("tcp:127.0.0.1:49173".into()),
                interface: None,
                forward: vec![],
                share_address: None,
                subnet: None,
            };
            let args = arguments(
                &machines,
                Path::new("/machine"),
                &file,
                offer,
                Display::None,
            )
            .unwrap();
            let netdev = args.windows(2).find(|pair| pair[0] == "-netdev").unwrap()[1].clone();
            assert!(netdev.contains(",id=net0"), "{netdev}");
            args.windows(2).find(|pair| pair[0] == "-net").unwrap()[1].clone()
        };
        for mode in ["user", "private"] {
            assert_eq!(nic("onyx350", mode), "nic,model=bcm570x,netdev=net0");
            assert_eq!(
                nic("origin200-1", mode),
                "nic,model=sgi-ioc3-eth,netdev=net0"
            );
            assert_eq!(
                nic("octane-impact", mode),
                "nic,model=sgi-ioc3-eth,netdev=net0"
            );
            assert_eq!(nic("origin2000-8", mode), "nic,netdev=net0");
        }
    }

    #[test]
    fn identity_mac_is_a_machine_property() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin2000-8").unwrap();
        let mut file = machine(offer);
        file.identity = Some(origami_machine::Identity {
            mac: "02:00:5d:aa:bb:cc".into(),
            emu_id: None,
            serial: None,
        });
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            offer,
            Display::None,
        )
        .unwrap();
        let machine = &args.windows(2).find(|pair| pair[0] == "-M").unwrap()[1];
        assert!(machine.contains(",mac=02:00:5d:aa:bb:cc"), "{machine}");
        assert!(!args.iter().any(|arg| arg.contains("eeprom")));
        assert!(!args.iter().any(|arg| arg.contains("macaddr")));
    }

    #[cfg(unix)]
    #[test]
    fn private_network_uses_qemu_stream_client() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(offer);
        file.network = Network {
            mode: "private".into(),
            endpoint: Some("install,one.sock".into()),
            interface: None,
            forward: vec![],
            share_address: None,
            subnet: None,
        };
        file.identity = Some(origami_machine::Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            offer,
            Display::None,
        )
        .unwrap();
        assert!(args.windows(2).any(|pair| pair
            == [
                "-netdev",
                "stream,id=net0,server=off,addr.type=unix,addr.path=/machine/install,,one.sock,reconnect-ms=1000"
            ]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-net", "nic,model=sgi-ioc3-eth,netdev=net0"]));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "-M" && pair[1].contains(",mac=08:00:69:12:34:56")));
    }

    #[test]
    fn private_tcp_network_uses_loopback_stream_client() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(offer);
        file.network = Network {
            mode: "private".into(),
            endpoint: Some("tcp:127.0.0.1:49173".into()),
            interface: None,
            forward: vec![],
            share_address: None,
            subnet: None,
        };
        file.identity = Some(origami_machine::Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let args = arguments(
            &machines,
            Path::new("/machine"),
            &file,
            offer,
            Display::None,
        )
        .unwrap();
        assert!(args.windows(2).any(|pair| pair
            == [
                "-netdev",
                "stream,id=net0,server=off,addr.type=inet,addr.host=127.0.0.1,addr.port=49173,reconnect-ms=1000"
            ]));
    }

    #[test]
    fn shares_put_the_machines_network_and_the_nic_on_either_side_of_the_switch() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let file = machine(offer);
        let dir = Path::new("/machine");
        let args = |ports: Option<&origami_machine::shares::Ports>| {
            arguments_with(&machines, dir, &file, offer, Display::None, ports, None).unwrap()
        };
        let plain = args(None);
        let ports = origami_machine::shares::Ports {
            guest: origami_machine::shares::Listen::Tcp("40001".into()),
            network: origami_machine::shares::Listen::Unix("/run/user/1/a,b/net.sock".into()),
        };
        let wired = args(Some(&ports));
        // The user network stays as it was, now behind a hub port.
        let user = plain.windows(2).find(|p| p[0] == "-netdev").unwrap()[1].clone();
        assert!(wired.windows(2).any(|p| p == ["-netdev", user.as_str()]));
        let netdevs: Vec<&str> = wired
            .windows(2)
            .filter(|p| p[0] == "-netdev")
            .map(|p| p[1].as_str())
            .collect();
        assert_eq!(
            netdevs[1..],
            [
                "hubport,id=share-hub-net,hubid=1,netdev=net0",
                "stream,id=share-net,addr.type=unix,addr.path=/run/user/1/a,,b/net.sock,server=off,reconnect-ms=1000",
                "hubport,id=share-hub-link,hubid=1,netdev=share-net",
                "stream,id=share-guest,addr.type=inet,addr.host=127.0.0.1,addr.port=40001,server=off,reconnect-ms=1000",
            ]
        );
        let nic = wired.windows(2).find(|p| p[0] == "-net").unwrap()[1].clone();
        assert_eq!(nic, "nic,model=sgi-ioc3-eth,netdev=share-guest");
        // Without shares the arguments are what they always were.
        assert!(!plain
            .iter()
            .any(|a| a.contains("share-hub") || a.contains("share-guest")));
    }

    #[test]
    fn host_networks_attach_the_ioc3_to_a_tap_or_socket_vmnet() {
        let machines = test_machines();
        let offer = &preset(&machines, "origin200-1").unwrap();
        let mut file = machine(offer);
        file.identity = Some(origami_machine::Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let netdev = |file: &MachineFile| {
            let args =
                arguments(&machines, Path::new("/machine"), file, offer, Display::None).unwrap();
            assert!(args
                .windows(2)
                .any(|pair| pair == ["-net", "nic,model=sgi-ioc3-eth,netdev=net0"]));
            args.windows(2).find(|pair| pair[0] == "-netdev").unwrap()[1].clone()
        };
        file.network = Network {
            mode: "tap".into(),
            endpoint: None,
            interface: Some("TAP,lab".into()),
            forward: vec![],
            share_address: None,
            subnet: None,
        };
        let expected = if cfg!(windows) {
            "tap,id=net0,ifname=TAP,,lab"
        } else {
            "tap,id=net0,ifname=TAP,,lab,script=,downscript="
        };
        assert_eq!(netdev(&file), expected);
        assert_eq!(
            origami_machine::validate_network(&file).is_ok(),
            !cfg!(target_os = "macos")
        );
        assert!(network_hint(&file).unwrap().contains("TAP,lab"));

        file.network = Network {
            mode: "vmnet".into(),
            endpoint: Some("/opt/homebrew/var/run/socket_vmnet".into()),
            interface: None,
            forward: vec![],
            share_address: None,
            subnet: None,
        };
        assert_eq!(
            netdev(&file),
            "stream,id=net0,server=off,addr.type=unix,\
             addr.path=/opt/homebrew/var/run/socket_vmnet,reconnect-ms=1000"
        );
        assert_eq!(
            origami_machine::validate_network(&file).is_ok(),
            cfg!(target_os = "macos")
        );
        assert!(network_hint(&file).unwrap().contains("socket_vmnet"));

        file.identity = None;
        for mode in ["tap", "vmnet"] {
            file.network.mode = mode.into();
            let error = origami_machine::validate_network(&file)
                .unwrap_err()
                .to_string();
            assert!(error.contains(mode), "{error}");
        }
        file.network.interface = None;
        file.network.mode = "tap".into();
        if !cfg!(target_os = "macos") {
            let error = origami_machine::validate_network(&file)
                .unwrap_err()
                .to_string();
            assert!(error.contains("--interface"), "{error}");
        }
    }
}
