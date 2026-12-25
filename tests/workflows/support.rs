//! Shared black-box CLI runner, isolated scratch root, RAII guards, and
//! lazy shared Tier A `--ephemeral` boot session.

use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

const DEFAULT_IP27_PROM: &str =
    ".cache/origami/proms/0dbd5d5f7027e380383ce81523e1f614d58343ca82e07ec48bb4740b287eba0e/ip27prom-6.156.img";
const CACHED_IP27_CHD: &str = "ip27-headless-3037f762.chd";

#[derive(Clone, Debug)]
pub struct WorkflowConfig {
    pub origami_bin: PathBuf,
    pub runtime_dir: Option<PathBuf>,
    pub disk: Option<PathBuf>,
    pub prom: Option<PathBuf>,
    pub gfx_disk: Option<PathBuf>,
    pub gfx_prom: Option<PathBuf>,
    pub iris_bin: Option<PathBuf>,
    pub qemu_build: Option<PathBuf>,
    /// Short root inside the worktree (`.cache/wf`) so Unix sockets stay <= 100 bytes.
    pub scratch_root: PathBuf,
}

impl WorkflowConfig {
    pub fn skip_tier_a(&self) -> Option<String> {
        if self.disk.is_none() {
            return Some(
                "ORIGAMI_WORKFLOW_DISK (or cached ORIGAMI_FUNCTIONAL_DISKS) is not set".into(),
            );
        }
        None
    }

    pub fn skip_qemu_build(&self) -> Option<String> {
        if self.disk.is_none() || self.qemu_build.is_none() {
            return Some(
                "ORIGAMI_WORKFLOW_DISK and ORIGAMI_WORKFLOW_QEMU_BUILD are not both set".into(),
            );
        }
        None
    }

    pub fn skip_gfx(&self) -> Option<String> {
        if self.gfx_disk.is_none() {
            return Some("ORIGAMI_WORKFLOW_GFX_DISK is not set".into());
        }
        None
    }

    pub fn skip_iris(&self) -> Option<String> {
        if self.disk.is_none() {
            return Some("ORIGAMI_WORKFLOW_DISK is not set".into());
        }
        if self.iris_bin.is_none() {
            return Some("ORIGAMI_IRIS is not set".into());
        }
        None
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

pub fn resolve_config() -> Option<WorkflowConfig> {
    let origami_bin = env_path("ORIGAMI_PRODUCT")
        .map(|p| {
            let exe = if cfg!(windows) {
                "origami.exe"
            } else {
                "origami"
            };
            p.join("bin").join(exe)
        })
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_origami")));

    let runtime_dir = env_path("ORIGAMI_RUNTIME_DIR");
    let disk = env_path("ORIGAMI_WORKFLOW_DISK").or_else(|| {
        env_path("ORIGAMI_FUNCTIONAL_DISKS")
            .map(|d| d.join(CACHED_IP27_CHD))
            .filter(|p| p.is_file())
    });
    let prom = env_path("ORIGAMI_WORKFLOW_PROM").or_else(|| {
        env_path("HOME")
            .map(|h| h.join(DEFAULT_IP27_PROM))
            .filter(|p| p.is_file())
    });
    let gfx_disk = env_path("ORIGAMI_WORKFLOW_GFX_DISK");
    let gfx_prom = env_path("ORIGAMI_WORKFLOW_GFX_PROM");
    let iris_bin = env_path("ORIGAMI_IRIS");
    let qemu_build = env_path("ORIGAMI_WORKFLOW_QEMU_BUILD");

    if disk.is_none() && gfx_disk.is_none() && iris_bin.is_none() {
        return None;
    }

    let scratch_root = repo_root().join(".cache/wf");
    Some(WorkflowConfig {
        origami_bin,
        runtime_dir,
        disk,
        prom,
        gfx_disk,
        gfx_prom,
        iris_bin,
        qemu_build,
        scratch_root,
    })
}

/// Isolated per-test or per-session workspace with private 0700 runtime dirs.
pub struct Sandbox {
    pub root: PathBuf,
    pub xdg: PathBuf,
    pub eph: PathBuf,
    pub cli: PathBuf,
    pub runtime_dir: Option<PathBuf>,
    restores: Vec<(PathBuf, u32)>,
}

impl Sandbox {
    pub fn new(cfg: &WorkflowConfig, label: &str) -> Result<Self, String> {
        let root = cfg.scratch_root.join(label);
        let _ = restore_tree_modes(&root);
        let _ = fs::remove_dir_all(&root);
        let xdg = root.join("x");
        let eph = root.join("e");
        create_private_dir(&xdg.join("origami"))?;
        create_private_dir(&eph)?;
        Ok(Self {
            root,
            xdg,
            eph,
            cli: cfg.origami_bin.clone(),
            runtime_dir: cfg.runtime_dir.clone(),
            restores: Vec::new(),
        })
    }

    pub fn cmd(&self) -> Command {
        let mut c = Command::new(&self.cli);
        c.current_dir(&self.root)
            .env("XDG_RUNTIME_DIR", &self.xdg)
            .env("ORIGAMI_EPHEMERAL_DIR", &self.eph);
        if let Some(rt) = &self.runtime_dir {
            c.env("ORIGAMI_RUNTIME_DIR", rt);
        }
        c
    }

    pub fn run<I, S>(&self, args: I) -> Result<Output, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.cmd()
            .args(args)
            .output()
            .map_err(|e| format!("failed to run {}: {e}", self.cli.display()))
    }

    pub fn ok<I, S>(&self, args: I) -> Result<String, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<_> = args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect();
        let out = self.run(&args)?;
        if !out.status.success() {
            let cmdline = args
                .iter()
                .map(|a| a.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            return Err(format!(
                "origami {cmdline} failed ({}):\nstdout: {}\nstderr: {}",
                out.status,
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn json<I, S>(&self, args: I) -> Result<Value, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<_> = args
            .into_iter()
            .map(|a| a.as_ref().to_os_string())
            .collect();
        let mut with_json = Vec::with_capacity(args.len() + 1);
        with_json.extend(args);
        with_json.push(OsStr::new("--json").to_os_string());
        let stdout = self.ok(&with_json)?;
        serde_json::from_str(stdout.trim())
            .map_err(|e| format!("invalid JSON from origami: {e}\nraw output:\n{stdout}"))
    }

    pub fn freeze_dir_ro(&mut self, base: &Path) -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::remove_file(base.join("state/machine.lock"));
            for sub in ["state", "drives", "logs", ""] {
                let dir = if sub.is_empty() {
                    base.to_path_buf()
                } else {
                    base.join(sub)
                };
                if dir.exists() {
                    let mode = fs::metadata(&dir)
                        .map_err(|e| e.to_string())?
                        .permissions()
                        .mode();
                    self.restores.push((dir.clone(), mode));
                    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        let _ = base;
        Ok(())
    }

    pub fn mcp_command(&self) -> Command {
        let mut c = self.cmd();
        c.arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for (path, mode) in self.restores.iter().rev() {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(*mode));
            }
        }
        let _ = restore_tree_modes(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .or_else(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(e)
            }
        })
        .map_err(|e| e.to_string())?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())
}

fn restore_tree_modes(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !dir.exists() {
            return Ok(());
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let _ = restore_tree_modes(&p);
                }
            }
        }
    }
    let _ = dir;
    Ok(())
}

/// Stops and reaps a running VM (graceful stop, then forced kill if still alive).
pub struct VmGuard<'a> {
    pub sandbox: &'a Sandbox,
    pub target: String,
    pub eph_dir: PathBuf,
    active: bool,
}

impl<'a> VmGuard<'a> {
    pub fn new(sandbox: &'a Sandbox, target: String, eph_dir: PathBuf) -> Self {
        Self {
            sandbox,
            target,
            eph_dir,
            active: true,
        }
    }

    pub fn disarm(&mut self) {
        self.active = false;
    }

    pub fn stop_now(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let _ = self.sandbox.run(["stop", "-m", &self.target]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && self.eph_dir.exists() {
            if self
                .sandbox
                .run(["info", "-m", &self.target, "--json"])
                .ok()
                .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
                .and_then(|v| {
                    v["status"]["summary"]
                        .as_str()
                        .map(|s| s.starts_with("stopped"))
                })
                .unwrap_or(true)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if self.eph_dir.exists() {
            let _ = self.sandbox.run(["stop", "-f", "-m", &self.target]);
        }
    }
}

impl Drop for VmGuard<'_> {
    fn drop(&mut self) {
        self.stop_now();
    }
}

/// Shared `--ephemeral` stock IRIX VM booted once for Tier A trials.
pub struct SharedTierA {
    pub sandbox: Sandbox,
    pub session_id: String,
    pub eph_dir: PathBuf,
    pub share_dir: PathBuf,
    pub pcap_path: PathBuf,
    pub disk_path: PathBuf,
}

impl Drop for SharedTierA {
    fn drop(&mut self) {
        let mut g = VmGuard::new(&self.sandbox, self.session_id.clone(), self.eph_dir.clone());
        g.stop_now();
    }
}

/// Look up the running session ID in `origami ps --json` matching `eph_dir`.
pub fn resolve_session_id(sandbox: &Sandbox, eph_dir: &Path) -> Result<String, String> {
    let want = eph_dir.to_string_lossy();
    let mut last = String::new();
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        match sandbox.json(["ps"]) {
            Ok(val) => {
                if let Some(id) = val.as_array().and_then(|rows| {
                    rows.iter()
                        .find(|r| r["state_dir"].as_str() == Some(want.as_ref()))
                        .and_then(|r| r["id"].as_str())
                        .map(str::to_owned)
                }) {
                    return Ok(id);
                }
                last = val.to_string();
            }
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!(
        "could not resolve session id for {}: last ps={last}",
        eph_dir.display()
    ))
}

/// Ensure the shared Tier A VM is booted to a root shell and return a lock guard.
pub fn ensure_shared<'a>(
    cfg: &WorkflowConfig,
    slot: &'a Mutex<Option<SharedTierA>>,
) -> Result<std::sync::MutexGuard<'a, Option<SharedTierA>>, String> {
    let mut guard = slot.lock().map_err(|_| "shared session mutex poisoned")?;
    if guard.is_some() {
        return Ok(guard);
    }
    let disk = cfg.disk.clone().ok_or("ORIGAMI_WORKFLOW_DISK is not set")?;
    let mut sandbox = Sandbox::new(cfg, "ta")?;
    let base_dir = sandbox.root.join("base");
    let share_dir = sandbox.root.join("share");
    let pcap_path = sandbox.root.join("net.pcap");
    fs::create_dir_all(&share_dir).map_err(|e| e.to_string())?;

    create_origin200(&sandbox, &base_dir, cfg.prom.as_deref(), &disk, "user", &[])?;
    sandbox.ok([
        OsStr::new("share"),
        OsStr::new("add"),
        OsStr::new("-m"),
        base_dir.as_os_str(),
        OsStr::new("wfshare"),
        share_dir.as_os_str(),
    ])?;
    sandbox.ok([
        OsStr::new("net"),
        OsStr::new("forward"),
        OsStr::new("add"),
        OsStr::new("-m"),
        base_dir.as_os_str(),
        OsStr::new("ssh"),
        OsStr::new("0:22/tcp"),
    ])?;
    sandbox.freeze_dir_ro(&base_dir)?;

    let run_out = sandbox.ok([
        OsStr::new("run"),
        OsStr::new("-m"),
        base_dir.as_os_str(),
        OsStr::new("--ephemeral"),
        OsStr::new("--display"),
        OsStr::new("none"),
        OsStr::new("--gdb"),
        OsStr::new("0"),
        OsStr::new("--pcap"),
        pcap_path.as_os_str(),
        OsStr::new("-d"),
    ])?;
    let eph_dir = parse_ephemeral_dir(&run_out)?;
    let session_id = resolve_session_id(&sandbox, &eph_dir)?;
    eprintln!(
        "shared Tier A VM started: id={session_id} eph={}",
        eph_dir.display()
    );

    // Keep guard active if boot fails so QEMU is always stopped on error.
    let mut stop_guard = VmGuard::new(&sandbox, session_id.clone(), eph_dir.clone());
    let boot_res = sandbox.json([
        "guest",
        "boot",
        "-m",
        &session_id,
        "--to",
        "shell",
        "--timeout-ms",
        "240000",
    ]);
    if let Err(e) = boot_res {
        eprintln!(
            "shared Tier A guest boot failed (continuing to expose downstream failures): {e}"
        );
    } else {
        eprintln!("shared Tier A VM reached guest shell");
    }
    stop_guard.disarm();
    drop(stop_guard);

    *guard = Some(SharedTierA {
        sandbox,
        session_id,
        eph_dir,
        share_dir,
        pcap_path,
        disk_path: disk,
    });
    Ok(guard)
}

pub fn create_origin200(
    sandbox: &Sandbox,
    machine_dir: &Path,
    prom: Option<&Path>,
    disk: &Path,
    net_mode: &str,
    extra_disk_flags: &[&str],
) -> Result<(), String> {
    let mut create = vec![
        "create".to_owned(),
        machine_dir.display().to_string(),
        "--preset".to_owned(),
        "origin200-1".to_owned(),
    ];
    if let Some(p) = prom {
        create.push("--prom".to_owned());
        create.push(p.display().to_string());
    }
    sandbox.ok(&create)?;
    sandbox.ok([
        OsStr::new("net"),
        OsStr::new("set"),
        OsStr::new("-m"),
        machine_dir.as_os_str(),
        OsStr::new("--mode"),
        OsStr::new(net_mode),
    ])?;
    let mut attach = vec![
        "drive".to_owned(),
        "attach".to_owned(),
        "-m".to_owned(),
        machine_dir.display().to_string(),
        disk.display().to_string(),
        "--type".to_owned(),
        "disk".to_owned(),
        "--target".to_owned(),
        "1".to_owned(),
        "--overlay".to_owned(),
    ];
    for flag in extra_disk_flags {
        attach.push((*flag).to_owned());
    }
    sandbox.ok(&attach)?;
    Ok(())
}

pub fn parse_ephemeral_dir(stdout: &str) -> Result<PathBuf, String> {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("ephemeral: "))
        .map(PathBuf::from)
        .ok_or_else(|| format!("missing `ephemeral:` line in run output:\n{stdout}"))
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub fn deterministic_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((state >> 33) as u8);
    }
    out
}

pub fn finish_checks(failures: Vec<String>) -> Result<(), String> {
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n---\n"))
    }
}

pub fn wait_until(
    desc: &str,
    timeout: Duration,
    mut pred: impl FnMut() -> bool,
) -> Result<(), String> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if pred() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("timed out waiting for {desc} after {timeout:?}"))
}

#[cfg(unix)]
pub fn kill_pid(pid: u32) {
    if pid != 0 {
        // SAFETY: sends SIGKILL to a runner/child pid owned by this test.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
pub fn kill_pid(_pid: u32) {}
