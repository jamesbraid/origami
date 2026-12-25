use crate::Result;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io;
use std::net::TcpListener;
use std::path::Path;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Record {
    /// The runner's process id.
    pub pid: u32,
    /// QEMU's own QMP endpoint on loopback, in a record an older origami
    /// wrote; zero when `qmp_socket` names it. The runner never holds it open.
    pub qmp_port: u16,
    /// QEMU's QMP socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qmp_socket: Option<std::path::PathBuf>,
    /// The runner's raw console port. An older origami's record has QEMU's
    /// own console here.
    pub console_port: u16,
    pub name: String,
    /// QEMU's own process id. Zero in a record an older origami wrote.
    #[serde(default)]
    pub qemu_pid: u32,
    /// The runner's control socket, loopback TCP. Zero when absent.
    #[serde(default)]
    pub control_port: u16,
    /// Private runner control endpoint, when the runner does not use TCP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_socket: Option<std::path::PathBuf>,
    /// QEMU's console chardev, which only the runner connects to. Zero
    /// when absent.
    #[serde(default)]
    pub engine_console: u16,
    /// The same chardev when it is a Unix socket, which is every QEMU run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_socket: Option<std::path::PathBuf>,
    /// `cli` or `app`; empty in a record an older origami wrote.
    #[serde(default)]
    pub started_by: String,
    /// The shared-memory display protocol the machine speaks, 3 or 4; zero
    /// when it has none or an older origami wrote the record.
    #[serde(default)]
    pub display_protocol: u32,
    /// How long `logs/serial.log` was when this run began, so a console that
    /// connects later replays only this run's output. Zero when absent.
    #[serde(default)]
    pub serial_from: u64,
    #[serde(default)]
    pub resets: u32,
    /// When the runner started the engine, in seconds since the Unix epoch;
    /// zero in a record an older origami wrote.
    #[serde(default)]
    pub started: u64,
    /// The engine's own version, as it prints it, when it says one.
    #[serde(default)]
    pub engine_version: Option<String>,
    /// The engine's program and arguments, empty when it runs inside the
    /// runner or an older origami wrote the record.
    #[serde(default)]
    pub command_line: Vec<String>,
}

/// How a runner's machine ended, left in `state/exit.json` for a viewer; the
/// next run removes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub last_error: Option<String>,
    /// `stop` or `force` when something asked for the end, from any process.
    #[serde(default)]
    pub requested: Option<String>,
}

fn stop_note_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state/stop-request")
}

/// Record that a process is about to stop the machine, `stop` or `force`, so
/// the runner can say so when it leaves its exit note.
pub fn note_stop(dir: &Path, how: &str) {
    if let Err(error) = fs::write(stop_note_path(dir), how) {
        eprintln!("origami: cannot note the stop request: {error}");
    }
}

/// The stop a process asked for during this run, if any.
pub fn read_stop_note(dir: &Path) -> Option<String> {
    fs::read_to_string(stop_note_path(dir)).ok()
}

fn exit_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state/exit.json")
}

pub fn write_exit(dir: &Path, exit: &Exit) -> Result<()> {
    Ok(fs::write(exit_path(dir), serde_json::to_vec(exit)?)?)
}

pub fn read_exit(dir: &Path) -> Option<Exit> {
    serde_json::from_slice(&fs::read(exit_path(dir)).ok()?).ok()
}

pub fn clear_exit(dir: &Path) {
    let _ = fs::remove_file(exit_path(dir));
    let _ = fs::remove_file(stop_note_path(dir));
}

/// A loopback port nothing held a moment ago. Another process can take it
/// before the caller binds it, so use it only for an engine that must bind a
/// TCP port itself.
pub fn free_port() -> Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

pub fn path(dir: &Path) -> std::path::PathBuf {
    dir.join("state/run.json")
}

/// Exists once the runner has connected to the engine's console and replayed
/// the run's serial log to its first client; absent before, and at each start.
pub fn console_attached_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state/console-attached")
}

pub fn read(dir: &Path) -> Result<Record> {
    let text = fs::read(path(dir)).map_err(|e| match e.kind() {
        // Only a run writes it. `stop` still tells this case by its kind.
        io::ErrorKind::NotFound => io::Error::new(e.kind(), "the machine is not running"),
        _ => e,
    })?;
    Ok(serde_json::from_slice(&text)?)
}

pub fn write(dir: &Path, record: &Record) -> Result<()> {
    let target = path(dir);
    let temporary = dir.join("state/run.json.tmp");
    fs::write(&temporary, serde_json::to_vec_pretty(record)?)?;
    fs::rename(temporary, target)?;
    Ok(())
}

pub fn clear_if_current(dir: &Path, record: &Record) {
    if read(dir).is_ok_and(|current| current.name == record.name) {
        let _ = fs::remove_file(path(dir));
    }
}

/// A lock on a machine or the serial minting, released when dropped.
pub struct EditLock(pub(crate) fs::File, pub(crate) Option<std::path::PathBuf>);

impl Drop for EditLock {
    // Closing alone is not enough: a child forked meanwhile holds the
    // descriptor, and with it the lock, until it execs.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// A file lock already taken, released when dropped, even while a child
/// forked meanwhile still holds the descriptor.
pub struct HeldLock(fs::File);

impl HeldLock {
    pub fn new(locked: fs::File) -> Self {
        Self(locked)
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Hold the returned lock for the edit. A running machine holds the same lock
/// for its whole life, so no separate liveness probe is needed.
pub fn lock_for_edit(dir: &Path, action: &str) -> Result<EditLock> {
    try_lock_for_edit(dir)?.ok_or_else(|| {
        crate::error::Kinded::new(
            crate::error::Kind::Busy,
            format!("stop the machine before {action}"),
        )
        .into()
    })
}

/// Take the lock in `state_dir` to start the machine in `dir`, which was read as
/// `file` before. An edit since then would be missing from the run.
pub fn lock_to_start(dir: &Path, state_dir: &Path, file: &crate::MachineFile) -> Result<EditLock> {
    let lock = lock_for_edit(state_dir, "starting it again")?;
    // As text: a file that was written once has the vocabulary's name for a
    // processor, where one written by hand may have an engine's.
    let text = crate::files::Texts::of;
    if text(&crate::read_machine(dir)?)? != text(file)? {
        return Err(crate::error::Kinded::new(
            crate::error::Kind::Busy,
            "the machine changed while it was starting; start it again",
        )
        .into());
    }
    Ok(lock)
}

/// Take a machine lock if it is free, or return None when another holder owns it.
pub fn try_lock_for_edit(dir: &Path) -> Result<Option<EditLock>> {
    fs::create_dir_all(dir.join("state"))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("state/machine.lock"))?;
    if !lock_past_askers(&file)? {
        return Ok(None);
    }
    // Holding the lock proves any runner that named itself here is gone.
    let _ = fs::remove_file(dir.join("state/runner.pid"));
    // Before anything is read: a change cut short may have the wrong names.
    crate::files::settle(dir)?;
    Ok(Some(EditLock(file, Some(dunce::canonicalize(dir)?))))
}

/// Lock `file` exclusively unless a runner or an edit holds it. [`is_locked`]
/// shares it for a moment: not every platform can ask about a lock without it.
fn lock_past_askers(file: &fs::File) -> io::Result<bool> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(true),
            Err(fs::TryLockError::Error(error)) => return Err(error),
            Err(fs::TryLockError::WouldBlock) => {}
        }
        // An owner holds it exclusively, so sharing it fails too.
        match file.try_lock_shared() {
            Ok(()) => file.unlock()?,
            Err(fs::TryLockError::Error(error)) => return Err(error),
            Err(fs::TryLockError::WouldBlock) => return Ok(false),
        }
        if std::time::Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Summary of private runs that ended without an exit record.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Interruption {
    pub detail: String,
    pub count: u64,
    pub last_run: String,
    last_pid: u32,
    last_qemu_pid: u32,
}

/// Preserve an interrupted private run before a new runner replaces its record.
pub fn recover_interrupted(dir: &Path, lock: &EditLock) -> Result<()> {
    if lock.1.as_deref() != Some(dunce::canonicalize(dir)?.as_path()) {
        return Err("interrupted run recovery requires this machine's lock".into());
    }
    let old = match read(dir) {
        Ok(record) if record.control_socket.is_some() => record,
        Ok(_) => return Ok(()),
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(())
        }
        Err(error) => return Err(error),
    };
    #[cfg(unix)]
    for pid in [old.pid, old.qemu_pid].into_iter().filter(|pid| *pid != 0) {
        let pid = i32::try_from(pid).map_err(|_| "invalid recorded process id")?;
        // SAFETY: signal zero checks process existence without sending a signal.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return Err("a process from the previous run is still alive".into());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error.into());
        }
    }
    #[cfg(unix)]
    for path in [old.control_socket.as_deref(), old.qmp_socket.as_deref()]
        .into_iter()
        .flatten()
    {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                use std::os::unix::fs::FileTypeExt;
                if !meta.file_type().is_socket() || !socket_is_stale(path)? {
                    return Err("the previous private endpoint is still in use or invalid".into());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    let target = dir.join("state/interrupted.json");
    let existing = read_interruption(dir)?;
    let same = existing.as_ref().is_some_and(|note| {
        note.last_run == old.name && note.last_pid == old.pid && note.last_qemu_pid == old.qemu_pid
    });
    if !same {
        let count = existing
            .map_or(Some(1), |note| note.count.checked_add(1))
            .ok_or("interruption count overflow")?;
        let note = Interruption {
            detail: "The previous run was interrupted before it could report an exit.".into(),
            count,
            last_run: old.name.clone(),
            last_pid: old.pid,
            last_qemu_pid: old.qemu_pid,
        };
        let state = dir.join("state");
        let mut file = tempfile::NamedTempFile::new_in(&state)?;
        use std::io::Write;
        file.write_all(&serde_json::to_vec(&note)?)?;
        file.as_file().sync_all()?;
        file.persist(&target).map_err(|e| e.error)?;
        // Windows cannot open a folder as a file to sync it.
        #[cfg(unix)]
        fs::File::open(&state)?.sync_all()?;
    }
    clear_if_current(dir, &old);
    Ok(())
}

/// The most recent interrupted private run, retained across the next start.
pub fn read_interruption(dir: &Path) -> Result<Option<Interruption>> {
    use std::io::Read;
    match fs::File::open(dir.join("state/interrupted.json")) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            if bytes.len() > 4096 {
                return Err("interruption receipt is too large".into());
            }
            Ok(Some(serde_json::from_slice(&bytes)?))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn is_locked(dir: &Path) -> Result<bool> {
    let file = match OpenOptions::new()
        .read(true)
        .open(dir.join("state/machine.lock"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    // Shared, so commands asking at once do not take each other for a runner.
    if file.try_lock_shared().is_err() {
        return Ok(true);
    }
    file.unlock()?;
    Ok(false)
}

/// Clear a dead socket from `path` before listening there. A live one belongs
/// to a peripheral that is itself listening, and binding would cut it off.
#[cfg(unix)]
pub fn clear_listen_path(path: &Path) -> io::Result<()> {
    remove_if_stale_socket(path)?;
    if fs::symlink_metadata(path).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "{} already has a listener; Origami listens there and the peripheral connects",
                path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub fn remove_if_stale_socket(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::FileTypeExt;
    match fs::symlink_metadata(path) {
        Ok(md) if !md.file_type().is_socket() => Err(io::Error::other(format!(
            "not a socket: {}",
            path.display()
        ))),
        Ok(_) if socket_is_stale(path)? => match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(e),
        },
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Canonical machine path and its stable short session identifier.
pub fn session_identity(dir: &Path) -> io::Result<(String, std::path::PathBuf)> {
    let canonical = dunce::canonicalize(dir)?;
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        canonical.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = canonical.to_string_lossy().into_owned().into_bytes();
    Ok((crate::sha256_hex(&bytes)[..12].to_owned(), canonical))
}

/// Stable short session identifier derived from the canonical machine path.
pub fn session_id(dir: &Path) -> io::Result<String> {
    session_identity(dir).map(|(id, _)| id)
}

/// User-scoped runtime directory where active runners register for `ps`.
pub fn runtime_dir() -> Result<std::path::PathBuf> {
    #[cfg(unix)]
    {
        #[cfg(not(target_os = "macos"))]
        if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir())
        {
            return Ok(xdg.join("origami"));
        }
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        Ok(std::env::temp_dir().join(format!("origami-{uid}")))
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .or_else(dirs::data_local_dir)
            .ok_or("LOCALAPPDATA is not set")?;
        Ok(base.join("Origami").join("running"))
    }
}

/// Create or validate the user-scoped runtime directory (mode 0700 on Unix).
pub fn prepare_runtime_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
        {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        let md = fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no preconditions.
        if !md.is_dir() || md.uid() != unsafe { libc::geteuid() } || md.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "runtime directory must be private and owned by this user",
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Socket path `<runtime_dir>/<id>.sock`, rejecting paths longer than 100 bytes.
#[cfg(unix)]
pub fn runtime_socket(runtime_dir: &Path, machine_dir: &Path) -> io::Result<std::path::PathBuf> {
    runtime_socket_for_id(runtime_dir, &session_id(machine_dir)?)
}

/// Socket path `<runtime_dir>/<id>.sock` for an explicit session id.
#[cfg(unix)]
pub fn runtime_socket_for_id(runtime_dir: &Path, id: &str) -> io::Result<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let path = runtime_dir.join(format!("{id}.sock"));
    if path.as_os_str().as_bytes().len() > 100 {
        return Err(io::Error::other("runtime socket path is too long"));
    }
    Ok(path)
}

/// The link beside a runner's `socket` to the directory that has its record.
#[cfg(unix)]
pub fn runtime_link(socket: &Path) -> std::path::PathBuf {
    socket.with_extension("dir")
}

/// Root directory holding per-run ephemeral scratch directories.
pub fn ephemeral_root() -> Result<std::path::PathBuf> {
    if let Some(custom) = std::env::var_os("ORIGAMI_EPHEMERAL_DIR")
        .map(std::path::PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
    {
        if !custom.is_absolute() {
            return Err("ORIGAMI_EPHEMERAL_DIR must be an absolute path".into());
        }
        return Ok(custom);
    }
    // The Linux runtime directory is in memory, and a guest's writes can fill it.
    #[cfg(target_os = "linux")]
    return Ok(crate::assets::cache_dir()?.join("ephemeral"));
    #[cfg(not(target_os = "linux"))]
    Ok(runtime_dir()?.join("ephemeral"))
}

const EPHEMERAL_LOCK: &str = "ephemeral.lock";

/// Per-run scratch dir guarded by a shared lock on `ephemeral.lock`;
/// reaping tests an exclusive `try_lock()` so live runs stay intact.
pub struct EphemeralDir {
    pub path: std::path::PathBuf,
    pub id: String,
    lock: Option<fs::File>,
    cleanup: bool,
}

impl EphemeralDir {
    pub fn create() -> Result<Self> {
        Self::create_in(&ephemeral_root()?)
    }

    pub fn create_in(root: &Path) -> Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        prepare_runtime_dir(root)?;
        let path = loop {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = root.join(format!("eph-{}-{nanos}-{seq}", std::process::id()));
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&candidate)
            };
            #[cfg(not(unix))]
            let created = fs::create_dir(&candidate);
            match created {
                Ok(()) => break candidate,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let setup = (|| -> Result<Self> {
            for sub in ["state", "logs"] {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new().mode(0o700).create(path.join(sub))?;
                }
                #[cfg(not(unix))]
                fs::create_dir(path.join(sub))?;
            }
            let mut lock = open_ephemeral_lock(&path.join(EPHEMERAL_LOCK), true)?;
            lock.lock_shared()?;
            io::Write::write_all(&mut lock, this_host().as_bytes())?;
            // NFS may otherwise keep the name back until the file is closed.
            lock.sync_all()?;
            let id = session_id(&path)?;
            Ok(Self {
                path: dunce::canonicalize(&path)?,
                id,
                lock: Some(lock),
                cleanup: true,
            })
        })();
        if setup.is_err() {
            let _ = fs::remove_dir_all(&path);
        }
        setup
    }

    /// Join an existing ephemeral directory created by a background starter.
    pub fn attach(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_dir() {
            return Err("ephemeral directory must be a real directory".into());
        }
        let canonical = dunce::canonicalize(path)?;
        let lock = open_ephemeral_lock(&canonical.join(EPHEMERAL_LOCK), false)?;
        lock.lock_shared()?;
        for sub in ["state", "logs"] {
            let sub_path = canonical.join(sub);
            if !sub_path.exists() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new().mode(0o700).create(&sub_path)?;
                }
                #[cfg(not(unix))]
                fs::create_dir(&sub_path)?;
            }
        }
        let id = session_id(&canonical)?;
        Ok(Self {
            path: canonical,
            id,
            lock: Some(lock),
            cleanup: true,
        })
    }

    /// Leave deletion to the runner process once it has started.
    pub fn disarm_cleanup(&mut self) {
        self.cleanup = false;
    }

    pub fn remove_now(mut self) {
        self.cleanup = true;
        drop(self);
    }
}

/// Remove all entries under `path`, continuing past entries that fail (e.g. `.nfs*`).
fn remove_tree_best_effort(path: &Path) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let Ok(meta) = fs::symlink_metadata(&child) else {
            continue;
        };
        if meta.is_dir() {
            remove_tree_best_effort(&child);
            let _ = fs::remove_dir(&child);
        } else {
            let _ = fs::remove_file(&child);
        }
    }
}

/// Remove all entries in `dir` except `EPHEMERAL_LOCK` while holding the lock.
fn remove_ephemeral_contents(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name() == EPHEMERAL_LOCK {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            remove_tree_best_effort(&path);
            let _ = fs::remove_dir(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Delete `ephemeral.lock` and the empty dir after closing the lock fd so NFS never silly-renames it.
fn finish_ephemeral_removal(dir: &Path) -> bool {
    if let Ok(entries) = fs::read_dir(dir) {
        if entries.flatten().any(|e| e.file_name() != EPHEMERAL_LOCK) {
            return false;
        }
    }
    match fs::remove_file(dir.join(EPHEMERAL_LOCK)) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return false,
    }
    fs::remove_dir(dir).is_ok()
}

impl Drop for EphemeralDir {
    fn drop(&mut self) {
        if self.cleanup {
            remove_ephemeral_contents(&self.path);
            if let Some(lock) = self.lock.take() {
                let _ = lock.unlock();
                drop(lock);
            }
            let _ = finish_ephemeral_removal(&self.path);
        } else if let Some(lock) = self.lock.take() {
            let _ = lock.unlock();
        }
    }
}

/// The name of this computer, or nothing where the ephemeral root is never shared.
/// Computers that share a home folder need different names.
fn this_host() -> String {
    #[cfg(target_os = "linux")]
    return fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_owned())
        .unwrap_or_default();
    #[cfg(not(target_os = "linux"))]
    String::new()
}

fn open_ephemeral_lock(path: &Path, create_new: bool) -> io::Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true);
    if create_new {
        opts.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
        if create_new {
            opts.mode(0o600);
        }
    }
    let meta = if create_new {
        None
    } else {
        let md = fs::symlink_metadata(path)?;
        if !md.is_file() {
            return Err(io::Error::other("ephemeral lock must be a regular file"));
        }
        Some(md)
    };
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("ephemeral lock must be a regular file"));
    }
    let _ = meta;
    Ok(file)
}

/// Reap orphaned ephemeral directories under `ephemeral_root()`.
pub fn reap_orphaned_ephemerals() -> usize {
    ephemeral_root()
        .map(|root| reap_orphaned_ephemerals_in(&root))
        .unwrap_or(0)
}

/// Reap subdirectories in `root` whose `ephemeral.lock` accepts an exclusive `try_lock()`.
pub fn reap_orphaned_ephemerals_in(root: &Path) -> usize {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return 0;
    };
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut reaped = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(entry_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !entry_meta.is_dir() {
            continue;
        }
        let lock_path = path.join(EPHEMERAL_LOCK);
        let Ok(lock_meta) = fs::symlink_metadata(&lock_path) else {
            continue;
        };
        if !lock_meta.is_file() {
            continue;
        }
        // In a home shared over NFS, a lock held on another computer looks free.
        let Ok(host) = fs::read_to_string(&lock_path) else {
            continue;
        };
        if host != this_host() {
            continue;
        }
        let Ok(file) = open_ephemeral_lock(&lock_path, false) else {
            continue;
        };
        if file.try_lock().is_ok() {
            remove_ephemeral_contents(&path);
            let _ = file.unlock();
            drop(file);
            if finish_ephemeral_removal(&path) {
                reaped += 1;
            }
        }
    }
    reaped
}

/// Copy a machine's flash/NVRAM stores into an ephemeral scratch directory as writable files.
pub fn copy_stores_for_ephemeral(
    base_dir: &Path,
    ephemeral_dir: &Path,
    storage: &[crate::describe::Store],
) -> Result<()> {
    let state = ephemeral_dir.join("state");
    fs::create_dir_all(&state)?;
    for item in storage {
        let src = crate::stores::state_path(base_dir, item);
        let dst = crate::stores::state_path(ephemeral_dir, item);
        let mut input = fs::File::open(&src)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut output = opts.open(&dst)?;
        io::copy(&mut input, &mut output)?;
        io::Write::flush(&mut output)?;
    }
    Ok(())
}

/// Metadata written alongside `<id>.lock` in the Windows runtime directory.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RuntimeEntry {
    pub id: String,
    pub pid: u32,
    pub port: u16,
    pub dir: std::path::PathBuf,
}

/// Exclusive lock and metadata entry for a running Windows runner.
#[cfg(windows)]
pub struct WindowsRegistration {
    lock: Option<fs::File>,
    lock_path: std::path::PathBuf,
    json_path: std::path::PathBuf,
}

#[cfg(windows)]
impl Drop for WindowsRegistration {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.json_path);
        if let Some(file) = self.lock.take() {
            let _ = file.unlock();
        }
        let _ = fs::remove_file(&self.lock_path);
    }
}

#[cfg(windows)]
pub fn register_windows(
    runtime_dir: &Path,
    machine_dir: &Path,
    port: u16,
) -> Result<WindowsRegistration> {
    register_windows_for_id(runtime_dir, &session_id(machine_dir)?, machine_dir, port)
}

#[cfg(windows)]
pub fn register_windows_for_id(
    runtime_dir: &Path,
    id: &str,
    machine_dir: &Path,
    port: u16,
) -> Result<WindowsRegistration> {
    prepare_runtime_dir(runtime_dir)?;
    let lock_path = runtime_dir.join(format!("{id}.lock"));
    let json_path = runtime_dir.join(format!("{id}.json"));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => {
            io::Error::new(io::ErrorKind::AlreadyExists, "runner is already registered")
        }
        std::fs::TryLockError::Error(error) => error,
    })?;
    let entry = RuntimeEntry {
        id: id.to_owned(),
        pid: std::process::id(),
        port,
        dir: dunce::canonicalize(machine_dir)?,
    };
    let tmp = json_path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&entry)?)?;
    fs::rename(&tmp, &json_path)?;
    Ok(WindowsRegistration {
        lock: Some(file),
        lock_path,
        json_path,
    })
}

/// Total vCPU count and memory in MiB declared in `machine.toml`.
pub fn machine_resources(file: &crate::MachineFile) -> Result<(u32, u64)> {
    let memory = file.machine.memory_per_node.strip_suffix("MiB");
    let memory: u64 = memory.ok_or("memory must use MiB")?.parse()?;
    let mut boards = file.machine.boards();
    let cpus = boards.try_fold(0u32, |sum, cpus| sum.checked_add(cpus));
    let memory_mib = memory.checked_mul(file.machine.boards().count() as u64);
    let cpus = cpus.ok_or("CPU count overflow")?;
    let memory_mib = memory_mib.ok_or("memory size overflow")?;
    Ok((cpus, memory_mib))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Commands run side by side each ask; none may see another as a runner.
    #[test]
    fn asking_about_a_free_lock_together_does_not_find_it_held() {
        let dir = tempfile::tempdir().unwrap();
        drop(lock_for_edit(dir.path(), "testing").unwrap());
        let held = std::thread::scope(|scope| {
            let askers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| (0..2000).filter(|_| is_locked(dir.path()).unwrap()).count())
                })
                .collect();
            askers.into_iter().map(|a| a.join().unwrap()).sum::<usize>()
        });
        assert_eq!(held, 0);
        let _runner = lock_for_edit(dir.path(), "testing").unwrap();
        assert!(is_locked(dir.path()).unwrap());
    }

    #[test]
    fn asking_about_a_lock_does_not_make_an_edit_find_it_held() {
        let dir = tempfile::tempdir().unwrap();
        drop(lock_for_edit(dir.path(), "testing").unwrap());
        let done = std::sync::atomic::AtomicBool::new(false);
        let refused = std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        is_locked(dir.path()).unwrap();
                    }
                });
            }
            let refused = (0..500)
                .filter(|_| try_lock_for_edit(dir.path()).unwrap().is_none())
                .count();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            refused
        });
        assert_eq!(refused, 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn disposable_runs_are_kept_out_of_the_runtime_directory() {
        if std::env::var_os("ORIGAMI_EPHEMERAL_DIR").is_none() {
            assert_eq!(
                ephemeral_root().unwrap(),
                crate::assets::cache_dir().unwrap().join("ephemeral")
            );
        }
    }

    #[test]
    fn taking_the_lock_clears_the_name_of_a_runner_that_is_gone() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("state")).unwrap();
        std::fs::write(root.path().join("state/runner.pid"), "1").unwrap();
        let _held = lock_for_edit(root.path(), "test").unwrap();
        assert!(!root.path().join("state/runner.pid").exists());
    }

    #[test]
    fn a_machine_file_written_by_hand_has_not_changed() {
        use crate::files::Texts;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let ours = |name: &str| {
            crate::vocabulary::get()
                .processor_id(name, "octane2")
                .to_owned()
        };
        let named = "r10000-195mhz";
        assert_ne!(ours(named), named);
        assert_eq!(ours(&ours(named)), ours(named));
        // An engine's own name for the processor, and a disk without an image,
        // whose other host settings are not kept.
        let machine = format!(
            "format = 6\nproduct = \"octane2\"\nprocessors = 1\nprocessor = \"{named}\"\n\
             memory_per_node = \"256MiB\"\n\n[settings]\nrecord = \"/captures/a.bin\"\n\n\
             [[drive]]\nname = \"system\"\ntype = \"disk\"\nbus = 0\ntarget = 1\n"
        );
        let host = "format = 1\n\n[[drive]]\nname = \"system\"\nimage = \"\"\nread_only = true\n";
        std::fs::write(dir.join("machine.toml"), &machine).unwrap();
        std::fs::write(dir.join("host.toml"), host).unwrap();
        let read = crate::read_machine(dir).unwrap();
        let planned = Texts::of(&read).unwrap().parse().unwrap();
        assert!(read != planned);
        drop(lock_to_start(dir, dir, &planned).unwrap());

        let changed = machine.replace("256MiB", "512MiB");
        std::fs::write(dir.join("machine.toml"), changed).unwrap();
        assert!(lock_to_start(dir, dir, &planned).is_err());
    }

    #[test]
    fn editing_a_held_machine_is_busy_by_kind() {
        let root = tempfile::tempdir().unwrap();
        let _held = lock_for_edit(root.path(), "test").unwrap();
        let error = lock_for_edit(root.path(), "changing it").err().unwrap();
        assert_eq!(
            crate::error::Kinded::kind_of(error.as_ref()),
            Some(crate::error::Kind::Busy)
        );
    }

    #[test]
    fn interrupted_private_run_is_recorded_and_cleared_under_its_lock() {
        let root = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(root.path(), "test").unwrap();
        let record = Record {
            pid: 0,
            name: "old".into(),
            control_socket: Some(root.path().join("control")),
            ..Default::default()
        };
        write(root.path(), &record).unwrap();
        recover_interrupted(root.path(), &lock).unwrap();
        assert!(read(root.path()).is_err());
        assert_eq!(read_interruption(root.path()).unwrap().unwrap().count, 1);
    }

    #[test]
    fn repeated_interruption_is_counted_once_and_retains_history() {
        let root = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(root.path(), "test").unwrap();
        let mut record = Record {
            pid: 0,
            name: "first".into(),
            control_socket: Some(root.path().join("control")),
            ..Default::default()
        };
        write(root.path(), &record).unwrap();
        recover_interrupted(root.path(), &lock).unwrap();
        write(root.path(), &record).unwrap();
        recover_interrupted(root.path(), &lock).unwrap();
        assert_eq!(read_interruption(root.path()).unwrap().unwrap().count, 1);
        record.name = "second".into();
        write(root.path(), &record).unwrap();
        recover_interrupted(root.path(), &lock).unwrap();
        let receipt = read_interruption(root.path()).unwrap().unwrap();
        assert_eq!(receipt.count, 2);
        assert_eq!(receipt.last_run, "second");
        assert!(read(root.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_live_recorded_process_is_not_an_interruption() {
        let root = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(root.path(), "test").unwrap();
        let record = Record {
            pid: std::process::id(),
            name: "live".into(),
            control_socket: Some(root.path().join("absent")),
            ..Default::default()
        };
        write(root.path(), &record).unwrap();
        assert!(recover_interrupted(root.path(), &lock).is_err());
        assert!(read(root.path()).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_live_private_control_socket_is_not_an_interruption() {
        let root = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(root.path(), "test").unwrap();
        let path = root.path().join("live.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let record = Record {
            pid: std::process::id(),
            name: "live".into(),
            control_socket: Some(path),
            ..Default::default()
        };
        write(root.path(), &record).unwrap();
        assert!(recover_interrupted(root.path(), &lock).is_err());
        assert!(read(root.path()).is_ok());
        assert!(read_interruption(root.path()).unwrap().is_none());
    }

    #[test]
    fn interruption_receipts_are_bounded() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        std::fs::write(root.path().join("state/interrupted.json"), vec![b'x'; 4097]).unwrap();
        assert!(read_interruption(root.path()).is_err());
    }

    #[test]
    fn an_exit_note_is_read_back_and_cleared() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("state")).unwrap();
        assert_eq!(read_exit(root.path()), None);
        let exit = Exit {
            code: None,
            signal: Some(9),
            last_error: Some("killed".into()),
            requested: Some("force".into()),
        };
        write_exit(root.path(), &exit).unwrap();
        assert_eq!(read_exit(root.path()), Some(exit));
        clear_exit(root.path());
        assert_eq!(read_exit(root.path()), None);
    }

    #[test]
    fn machine_resources_add_up_the_node_boards() {
        let mut file = crate::MachineFile::parse(
            "format = 5\n[machine]\nmodel = \"origin200\"\nnodes = 2\ncpus_per_node = 4\nmemory_per_node = \"512MiB\"\n[engine]\nid = \"qemu\"\n",
        )
        .unwrap();
        assert_eq!(machine_resources(&file).unwrap(), (8, 1024));
        file.machine.nodes[1] = 2;
        assert_eq!(machine_resources(&file).unwrap(), (6, 1024));
        file.machine.memory_per_node = "512".into();
        assert!(machine_resources(&file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn runtime_dir_is_private_and_evicts_only_dead_sockets() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let rt = root.path().join("origami");
        prepare_runtime_dir(&rt).unwrap();
        assert_eq!(
            fs::metadata(&rt).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let sock = runtime_socket(&rt, root.path()).unwrap();
        assert!(sock.as_os_str().len() <= 100);
        assert_eq!(sock.extension().and_then(|e| e.to_str()), Some("sock"));
        let live = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert!(!remove_if_stale_socket(&sock).unwrap());
        assert!(clear_listen_path(&sock).is_err());
        assert!(sock.exists());
        drop(live);
        // A child another test is forking holds the listener open until it execs.
        for _ in 0..500 {
            if clear_listen_path(&sock).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!sock.exists());
        let plain = rt.join("keep.sock");
        fs::write(&plain, b"not a socket").unwrap();
        assert!(remove_if_stale_socket(&plain).is_err());
        assert_eq!(fs::read(&plain).unwrap(), b"not a socket");
    }

    #[cfg(unix)]
    #[test]
    fn runtime_dir_refuses_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        let link = root.path().join("origami");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(prepare_runtime_dir(&link).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn runtime_socket_rejects_overlong_directory() {
        let root = std::path::PathBuf::from(format!("/{}", "x".repeat(90)));
        let machine = tempfile::tempdir().unwrap();
        assert!(runtime_socket(&root, machine.path()).is_err());
    }

    /// A child forked by another thread shares the lock until it execs.
    #[cfg(unix)]
    #[test]
    fn a_child_forked_during_an_edit_does_not_keep_its_lock() {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        let root = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(root.path(), "t").unwrap();
        let (mut forked, forked_tx) = io::pipe().unwrap();
        let (go_rx, mut go) = io::pipe().unwrap();
        let mut command = std::process::Command::new("true");
        // SAFETY: the hook only reads and writes pipes.
        unsafe {
            command.pre_exec(move || {
                (&forked_tx).write_all(b"x")?;
                (&go_rx).read_exact(&mut [0])
            });
        }
        let child = std::thread::spawn(move || command.status());
        forked.read_exact(&mut [0]).unwrap();
        drop(lock);
        let again = lock_for_edit(root.path(), "t");
        go.write_all(b"x").unwrap();
        assert!(child.join().unwrap().unwrap().success());
        again.unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ephemeral_dir_cleans_on_drop_and_reaps_only_unlocked_orphans() {
        let root = tempfile::tempdir().unwrap();
        let eph_root = root.path().join("ephemeral");

        let live = EphemeralDir::create_in(&eph_root).unwrap();
        let live_path = live.path.clone();
        assert!(live_path.join("state").is_dir());
        assert!(live_path.join("logs").is_dir());
        assert!(live_path.join("ephemeral.lock").is_file());

        // Orphaned dir whose lock is free.
        let orphan = eph_root.join("orphan");
        fs::create_dir_all(orphan.join("state")).unwrap();
        fs::write(orphan.join("ephemeral.lock"), this_host()).unwrap();

        // Directory without ephemeral.lock must be untouched.
        let unmanaged = eph_root.join("unmanaged");
        fs::create_dir_all(&unmanaged).unwrap();

        // Symlink to an external dir must be untouched.
        let external = root.path().join("external");
        fs::create_dir_all(&external).unwrap();
        fs::write(external.join("ephemeral.lock"), this_host()).unwrap();
        let link = eph_root.join("link");
        std::os::unix::fs::symlink(&external, &link).unwrap();

        assert_eq!(reap_orphaned_ephemerals_in(&eph_root), 1);
        assert!(live_path.exists(), "live ephemeral dir must survive reap");
        assert!(!orphan.exists(), "unlocked orphan must be reaped");
        assert!(
            !orphan.join("ephemeral.lock").exists(),
            "orphan lock must be removed"
        );
        assert!(unmanaged.exists(), "dir without lock must survive reap");
        assert!(external.exists(), "symlink target must survive reap");
        assert!(link.symlink_metadata().is_ok(), "symlink must survive reap");

        drop(live);
        assert!(!live_path.exists(), "clean drop removes ephemeral dir");
        assert!(
            !live_path.join("ephemeral.lock").exists(),
            "clean drop removes lock file"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_this_computers_orphans_are_reaped() {
        let home = tempfile::tempdir().unwrap();
        let root = &home.path().join("ephemeral");
        let live = EphemeralDir::create_in(root).unwrap();
        let ours = fs::read(live.path.join(EPHEMERAL_LOCK)).unwrap();
        assert!(!ours.is_empty());
        // A lock without a name may belong to a run that is just starting.
        for (name, host) in [
            ("ours", ours),
            ("theirs", b"another-computer".to_vec()),
            ("starting", vec![]),
        ] {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join(EPHEMERAL_LOCK), host).unwrap();
        }
        assert_eq!(reap_orphaned_ephemerals_in(root), 1);
        assert!(!root.join("ours").exists());
        assert!(root.join("theirs").exists());
        assert!(root.join("starting").exists());
    }

    #[cfg(unix)]
    #[test]
    fn ephemeral_drop_and_reap_remove_lock_file_and_nested_contents() {
        let root = tempfile::tempdir().unwrap();
        let eph_root = root.path().join("ephemeral");
        let eph = EphemeralDir::create_in(&eph_root).unwrap();
        let p = eph.path.clone();
        fs::write(p.join("state/nvram.raw"), b"abc").unwrap();
        fs::write(p.join("logs/serial.log"), b"log").unwrap();
        fs::write(p.join("extra"), b"x").unwrap();
        eph.remove_now();
        assert!(!p.exists());
        assert!(!p.join("ephemeral.lock").exists());

        let orphan = eph_root.join("eph-orphan");
        fs::create_dir_all(orphan.join("state")).unwrap();
        fs::write(orphan.join("state/run.json"), b"{}").unwrap();
        fs::write(orphan.join("ephemeral.lock"), this_host()).unwrap();
        assert_eq!(reap_orphaned_ephemerals_in(&eph_root), 1);
        assert!(!orphan.exists());
        assert!(!orphan.join("ephemeral.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn ephemeral_store_copy_makes_read_only_stores_writable() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("base");
        let eph = root.path().join("eph");
        fs::create_dir_all(base.join("state")).unwrap();
        let store_path = base.join("state/nvram.raw");
        fs::write(&store_path, b"nvram-bytes").unwrap();
        fs::set_permissions(&store_path, fs::Permissions::from_mode(0o444)).unwrap();
        let storage = [crate::describe::Store::new("nvram", 11, "nvram")];
        copy_stores_for_ephemeral(&base, &eph, &storage).unwrap();
        let copied = eph.join("state/nvram.raw");
        assert_eq!(fs::read(&copied).unwrap(), b"nvram-bytes");
        assert_ne!(
            fs::metadata(&copied).unwrap().permissions().mode() & 0o200,
            0
        );
        fs::set_permissions(&store_path, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

/// Socket names for a machine under an app-owned private directory.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivatePaths {
    pub control: std::path::PathBuf,
    pub console: std::path::PathBuf,
    pub display: std::path::PathBuf,
    pub qmp: std::path::PathBuf,
    pub events: std::path::PathBuf,
    machine: std::path::PathBuf,
}

#[cfg(unix)]
impl PrivatePaths {
    /// Create or reuse the machine's private socket directory.
    pub fn prepare(&self) -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        fn check(path: &Path) -> io::Result<()> {
            let md = fs::symlink_metadata(path)?;
            // SAFETY: geteuid has no preconditions.
            if !md.is_dir() || md.uid() != unsafe { libc::geteuid() } || md.mode() & 0o077 != 0 {
                return Err(io::Error::other(
                    "socket directory must be private and owned by this user",
                ));
            }
            Ok(())
        }
        let dir = self
            .control
            .parent()
            .ok_or_else(|| io::Error::other("socket has no directory"))?;
        let root = dir
            .parent()
            .ok_or_else(|| io::Error::other("socket has no root"))?;
        check(root)?;
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        check(dir)
    }

    /// Remove sockets left by a previous runner while the machine lock is held.
    pub fn clear_stale(&self, lock: &EditLock) -> io::Result<()> {
        if lock.1.as_deref() != Some(self.machine.as_path()) {
            return Err(io::Error::other(
                "socket cleanup requires this machine's lock",
            ));
        }
        recover_interrupted(&self.machine, lock).map_err(io::Error::other)?;
        use std::os::unix::fs::FileTypeExt;
        let paths = [
            &self.control,
            &self.console,
            &self.display,
            &self.qmp,
            &self.events,
        ];
        for path in paths {
            match fs::symlink_metadata(path) {
                Ok(md) if !md.file_type().is_socket() => {
                    return Err(io::Error::other(format!(
                        "not a socket: {}",
                        path.display()
                    )))
                }
                Ok(_) if socket_is_stale(path)? => (),
                Ok(_) => {
                    return Err(io::Error::other(format!(
                        "socket is in use: {}",
                        path.display()
                    )))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        for path in paths {
            match fs::remove_file(path) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub fn new(root: &Path, machine: &Path) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        if !root.is_absolute() || !machine.is_absolute() {
            return Err(io::Error::other(
                "socket root and machine path must be absolute",
            ));
        }
        let machine = dunce::canonicalize(machine)?;
        let digest = crate::sha256_hex(machine.as_os_str().as_bytes());
        let base = root.join(&digest[..32]);
        let paths = Self {
            control: base.join("c"),
            console: base.join("s"),
            display: base.join("d"),
            qmp: base.join("q"),
            events: base.join("e"),
            machine,
        };
        if [
            &paths.control,
            &paths.console,
            &paths.display,
            &paths.qmp,
            &paths.events,
        ]
        .iter()
        .any(|p| p.as_os_str().as_bytes().len() > 100)
        {
            return Err(io::Error::other("socket root path is too long"));
        }
        Ok(paths)
    }
}

#[cfg(unix)]
fn socket_is_stale(path: &Path) -> io::Result<bool> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    let name = path.as_os_str().as_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if name.contains(&0) || name.len() >= address.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid socket path",
        ));
    }
    address.sun_family = libc::AF_UNIX as _;
    #[cfg(target_os = "macos")]
    {
        address.sun_len =
            (std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len() + 1) as u8;
    }
    for (out, byte) in address.sun_path.iter_mut().zip(name) {
        *out = *byte as _;
    }
    // Where the kernel has the flags, set them in socket() so no fork sees a window without them.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let kind = libc::SOCK_STREAM;
    // SAFETY: socket returns an owned descriptor on success.
    let fd = unsafe { libc::socket(libc::AF_UNIX, kind, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    // SAFETY: fcntl receives a valid descriptor.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + name.len() + 1) as libc::socklen_t;
    let result = unsafe {
        libc::connect(
            fd.as_raw_fd(),
            (&address as *const libc::sockaddr_un).cast(),
            len,
        )
    };
    if result == 0 {
        return Ok(false);
    }
    match io::Error::last_os_error().raw_os_error() {
        Some(libc::ECONNREFUSED) | Some(libc::ENOENT) => Ok(true),
        Some(libc::EINPROGRESS) | Some(libc::EAGAIN) => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(all(test, unix))]
mod private_socket_tests {
    use super::*;

    /// A socket file nobody listens on. Binding and dropping a listener is not
    /// enough: a child another test forks meanwhile keeps it listening until
    /// it execs.
    fn dead_socket(path: &Path) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use std::os::unix::ffi::OsStrExt;
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: path is NUL-terminated.
            assert_eq!(
                unsafe { libc::mknod(path.as_ptr(), libc::S_IFSOCK | 0o600, 0) },
                0
            );
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        drop(std::os::unix::net::UnixListener::bind(path).unwrap());
    }

    #[test]
    fn private_paths_are_short_stable_and_distinct_for_machines() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a-very-long-machine-name".repeat(8));
        let b = root.path().join("other");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let paths = PrivatePaths::new(root.path(), &a).unwrap();
        assert_eq!(paths, PrivatePaths::new(root.path(), &a).unwrap());
        assert_ne!(paths, PrivatePaths::new(root.path(), &b).unwrap());
        assert!(paths.control.as_os_str().len() <= 100);
        assert!(paths.console.as_os_str().len() <= 100);
        assert!(paths.display.as_os_str().len() <= 100);
        assert!(paths.qmp.as_os_str().len() <= 100);
        assert!(paths.events.as_os_str().len() <= 100);
        assert_ne!(paths.qmp, paths.events);
        assert_ne!(paths.control, paths.console);
    }

    #[test]
    fn old_run_records_have_no_private_control_socket() {
        let record: Record =
            serde_json::from_str(r#"{"pid":1,"qmp_port":0,"console_port":0,"name":"old"}"#)
                .unwrap();
        assert!(record.control_socket.is_none());
        assert!(record.qmp_socket.is_none());
    }

    #[test]
    fn socket_directory_is_private_and_can_be_reused() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = PrivatePaths::new(root.path(), root.path()).unwrap();
        paths.prepare().unwrap();
        paths.prepare().unwrap();
        assert_eq!(
            std::fs::metadata(paths.control.parent().unwrap())
                .unwrap()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[test]
    fn socket_directory_refuses_a_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = PrivatePaths::new(root.path(), root.path()).unwrap();
        std::os::unix::fs::symlink(root.path(), paths.control.parent().unwrap()).unwrap();
        assert!(paths.prepare().is_err());
    }

    #[test]
    fn stale_cleanup_preserves_socket_when_recorded_process_is_alive() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = PrivatePaths::new(root.path(), root.path()).unwrap();
        paths.prepare().unwrap();
        let lock = lock_for_edit(root.path(), "test").unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&paths.control).unwrap();
        drop(listener);
        write(
            root.path(),
            &Record {
                pid: std::process::id(),
                control_socket: Some(paths.control.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(paths.clear_stale(&lock).is_err());
        assert!(paths.control.exists());
        assert!(read(root.path()).is_ok());
    }

    #[test]
    fn stale_socket_cleanup_keeps_unexpected_files() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = PrivatePaths::new(root.path(), root.path()).unwrap();
        paths.prepare().unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        let lock = lock_for_edit(root.path(), "testing").unwrap();
        dead_socket(&paths.control);
        std::fs::write(&paths.console, b"preserve").unwrap();
        assert!(paths.clear_stale(&lock).is_err());
        assert_eq!(std::fs::read(&paths.console).unwrap(), b"preserve");
        std::fs::remove_file(&paths.console).unwrap();
        paths.clear_stale(&lock).unwrap();
        assert!(!paths.control.exists());
    }

    #[test]
    fn symlinked_machine_paths_share_the_same_socket_identity() {
        let root = tempfile::tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let real = root.path().join("real");
        let alias = root.path().join("alias");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let actual = PrivatePaths::new(root.path(), &real).unwrap();
        let through_link = PrivatePaths::new(root.path(), &alias).unwrap();
        assert_eq!(actual, through_link);
        let lock = lock_for_edit(&alias, "testing").unwrap();
        actual.prepare().unwrap();
        actual.clear_stale(&lock).unwrap();
    }

    #[test]
    fn stale_socket_cleanup_refuses_a_live_endpoint() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let paths = PrivatePaths::new(root.path(), root.path()).unwrap();
        paths.prepare().unwrap();
        let lock = lock_for_edit(root.path(), "testing").unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&paths.qmp).unwrap();
        assert!(paths.clear_stale(&lock).is_err());
        assert!(paths.qmp.exists());
        std::fs::remove_file(&paths.qmp).unwrap();
        dead_socket(&paths.qmp);
        paths.clear_stale(&lock).unwrap();
        assert!(!paths.qmp.exists());
        drop(listener);
    }

    #[test]
    fn stale_socket_cleanup_rejects_another_machines_lock() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        std::fs::create_dir(&a).unwrap();
        let paths = PrivatePaths::new(root.path(), &a).unwrap();
        paths.prepare().unwrap();
        let lock = lock_for_edit(&b, "testing").unwrap();
        assert!(paths.clear_stale(&lock).is_err());
    }

    #[test]
    fn private_paths_refuse_an_overlong_root() {
        let root = std::path::PathBuf::from(format!("/{}", "x".repeat(100)));
        let machine = tempfile::tempdir().unwrap();
        assert!(PrivatePaths::new(&root, machine.path()).is_err());
    }
}
