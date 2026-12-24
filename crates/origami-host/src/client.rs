//! The command line's side of the runner: `origami console` and `origami
//! stop` through the control socket, with the fallbacks for a runner that
//! is gone and for a record an older origami wrote.

use origami_machine::control::{is_locked, read, read_exit, Exit, Record};
use origami_machine::Result;
pub use origami_protocol::Patterns;
use origami_protocol::{Client, ClientError, ConsoleData, ErrorKind, Event, Request};
use origami_qemu::control as qemu;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const CONNECT: Duration = Duration::from_secs(2);
/// How long a command waits for its machine's runner, which a busy host can
/// hold back for seconds.
const REPLY: Duration = Duration::from_secs(30);
/// A runner on a busy host can be slow to answer, and one left out looks stopped.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Summary row for one active runner discovered by `origami ps`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub name: String,
    pub engine: String,
    pub preset: String,
    pub state: String,
    pub ports: Vec<String>,
    pub dir: String,
    pub pid: u32,
    pub ephemeral: bool,
    pub state_dir: Option<String>,
}

impl SessionInfo {
    fn unanswered(id: &str, dir: &Path) -> Self {
        let record = read(dir).unwrap_or_default();
        Self {
            id: id.into(),
            name: record.name,
            engine: String::new(),
            preset: String::new(),
            state: NOT_ANSWERING.into(),
            ports: vec![],
            dir: dir.display().to_string(),
            pid: record.pid,
            ephemeral: false,
            state_dir: None,
        }
    }

    fn from_status(fallback_id: &str, v: serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        let id = v["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_id)
            .to_owned();
        let ports = v["ports"]["forwards"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            id,
            name: s("name"),
            engine: s("engine"),
            preset: s("preset"),
            state: s("state"),
            ports,
            dir: s("dir"),
            pid: v["pid"].as_u64().unwrap_or(0) as u32,
            ephemeral: v["ephemeral"].as_bool().unwrap_or(false),
            state_dir: v["state_dir"].as_str().map(str::to_owned),
        }
    }
}

/// What `ps` says of a runner that is alive but did not answer in time.
pub const NOT_ANSWERING: &str = "running, not answering";

/// Probe active runners registered in the user runtime directory, unlinking
/// stale entries left behind by killed processes and reaping orphaned ephemerals.
pub fn list_sessions() -> Result<Vec<SessionInfo>> {
    origami_machine::control::reap_orphaned_ephemerals();
    list_sessions_in(&origami_machine::control::runtime_dir()?)
}

/// Probe active runners registered in `runtime_dir` concurrently.
pub fn list_sessions_in(runtime_dir: &Path) -> Result<Vec<SessionInfo>> {
    origami_machine::control::reap_orphaned_ephemerals_in(&runtime_dir.join("ephemeral"));
    let entries = match std::fs::read_dir(runtime_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    #[cfg(unix)]
    let candidates: Vec<(String, std::path::PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("sock"))
        .map(|p| {
            let id = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            (id, p)
        })
        .collect();
    #[cfg(windows)]
    let candidates: Vec<(String, std::path::PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .map(|p| {
            let id = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            (id, p)
        })
        .collect();
    let mut found = at_once(candidates, |(id, path)| probe_entry(&id, &path));
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

/// What `probe` finds for each of `items`, all asked at the same time, so that
/// runners that hang cost one timeout together.
fn at_once<T: Send, R: Send>(items: Vec<T>, probe: impl Fn(T) -> Option<R> + Sync) -> Vec<R> {
    let probe = &probe;
    thread::scope(|scope| {
        let handles: Vec<_> = items
            .into_iter()
            .map(|item| scope.spawn(move || probe(item)))
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    })
}

#[cfg(unix)]
fn probe_entry(id: &str, path: &Path) -> Option<SessionInfo> {
    use origami_protocol::ClientError;
    use std::os::unix::fs::FileTypeExt;
    let link = origami_machine::control::runtime_link(path);
    let status = Client::connect_unix(path, PROBE_TIMEOUT)
        .and_then(|mut client| client.call_data(&Request::Status {}));
    match status {
        Ok(status) => Some(SessionInfo::from_status(id, status)),
        Err(ClientError::Timeout) => {
            let dir = std::fs::read_link(&link).unwrap_or_default();
            Some(SessionInfo::unanswered(id, &dir))
        }
        Err(ClientError::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) || e.raw_os_error() == Some(libc::ECONNREFUSED) =>
        {
            // Only unlink sockets so an unrelated file is never deleted.
            if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
                let _ = std::fs::remove_file(path);
                let _ = std::fs::remove_file(&link);
            }
            None
        }
        Err(_) => None,
    }
}

#[cfg(windows)]
fn probe_entry(id: &str, json_path: &Path) -> Option<SessionInfo> {
    let lock_path = json_path.with_extension("lock");
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(false)
        .open(&lock_path)
    {
        Ok(file) => match file.try_lock() {
            Ok(()) => {
                let _ = file.unlock();
                drop(file);
                let _ = std::fs::remove_file(json_path);
                let _ = std::fs::remove_file(&lock_path);
                return None;
            }
            Err(std::fs::TryLockError::WouldBlock) => (),
            Err(_) => return None,
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let _ = std::fs::remove_file(json_path);
            return None;
        }
        Err(_) => return None,
    }
    let bytes = std::fs::read(json_path).ok()?;
    let entry: origami_machine::control::RuntimeEntry = serde_json::from_slice(&bytes).ok()?;
    let status = Client::connect(entry.port, PROBE_TIMEOUT)
        .and_then(|mut client| client.call_data(&Request::Status {}));
    match status {
        Ok(status) => Some(SessionInfo::from_status(id, status)),
        Err(origami_protocol::ClientError::Timeout) => {
            Some(SessionInfo::unanswered(id, &entry.dir))
        }
        Err(_) => None,
    }
}

/// A control connection to the machine's runner, or None when the record
/// names none or nothing is there. A runner that is there but silent is an error.
fn connect(record: &Record) -> Result<Option<Client>> {
    if record.control_port == 0 && record.control_socket.is_none() {
        return Ok(None);
    }
    let Ok(mut client) = Client::connect_endpoint(
        record.control_port,
        record.control_socket.as_deref(),
        CONNECT,
    ) else {
        return Ok(None);
    };
    client.set_reply_timeout(REPLY);
    match client.ping() {
        Ok(_) => Ok(Some(client)),
        Err(error @ ClientError::Timeout) => Err(error.into()),
        Err(_) => Ok(None),
    }
}

/// The record of the machine in `dir` if it is running: QEMU answers QMP, or,
/// for an engine with no QMP port in its record, the runner answers.
pub fn running(dir: &Path) -> Result<Option<Record>> {
    match read(dir) {
        Ok(record) if record.qmp_port == 0 && record.qmp_socket.is_none() => {
            Ok(connect(&record)?.map(|_| record))
        }
        _ => qemu::running(dir),
    }
}

/// Reset the guest: through the runner for an engine with no QMP, else QMP.
pub fn reset(dir: &Path) -> Result<()> {
    let record = read(dir)?;
    if record.qmp_port != 0 || record.qmp_socket.is_some() {
        return qemu::reset(dir);
    }
    let mut client = connect(&record)?.ok_or("the machine's runner does not answer")?;
    client
        .call_data(&Request::Reset {})
        .map_err(|e| format!("reset: {e}"))?;
    Ok(())
}

/// Ask the runner to pause the guest.
pub fn pause(dir: &Path) -> Result<()> {
    call_unit(dir, "pause", &Request::Pause {})
}

/// Ask the runner to resume the guest.
pub fn resume(dir: &Path) -> Result<()> {
    call_unit(dir, "resume", &Request::Resume {})
}

/// Live runner status JSON, or `None` when no runner answers.
pub fn status_json(dir: &Path) -> Result<Option<serde_json::Value>> {
    let record = match read(dir) {
        Ok(record) => record,
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let Some(mut client) = connect(&record)? else {
        return Ok(None);
    };
    let data = client
        .call_data(&Request::Status {})
        .map_err(|e| format!("status: {e}"))?;
    Ok(Some(data))
}

/// Load media into a removable drive on a running guest.
pub fn drive_load(dir: &Path, path: &Path, drive: Option<&str>) -> Result<()> {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    call_unit(
        dir,
        "drive load",
        &Request::CdromLoad {
            path: abs.display().to_string(),
            drive: drive.map(str::to_owned),
        },
    )
}

/// Pack a host directory (or single file) into ISO9660 or SIMH `.tap` media on the
/// runner and hot-load it into a removable drive.
pub fn drive_load_from(
    dir: &Path,
    src: &Path,
    drive: Option<&str>,
    format: Option<&str>,
    volume_id: Option<&str>,
) -> Result<serde_json::Value> {
    let meta = std::fs::symlink_metadata(src)?;
    if !meta.file_type().is_dir() && !meta.file_type().is_file() {
        return Err(format!(
            "source must be a directory or regular file: {}",
            src.display()
        )
        .into());
    }
    let record = read(dir)?;
    let mut client = connect(&record)?.ok_or("the machine's runner does not answer")?;
    let (mut reader, mut writer) = io::pipe()?;
    let src_owned = src.to_path_buf();
    let is_dir = meta.file_type().is_dir();
    let packer = thread::spawn(move || -> io::Result<()> {
        if is_dir {
            origami_media::tap::pack_dir_to_tar(&src_owned, &mut writer)
        } else {
            pack_single_file_to_tar(&src_owned, &mut writer)
        }
    });
    let upload = client.drive_load_stream(drive, format, volume_id, &mut reader);
    drop(reader);
    let pack_res = packer
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("tar packer thread panicked")));
    let data = upload.map_err(|e| format!("drive load: {e}"))?;
    pack_res.map_err(|e| format!("pack {}: {e}", src.display()))?;
    Ok(data)
}

fn pack_single_file_to_tar(path: &Path, out: &mut impl Write) -> io::Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 file name"))?;
    if name.len() > 100 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "file name exceeds 100-byte ustar limit",
        ));
    }
    let meta = std::fs::metadata(path)?;
    let size = meta.len();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o7777
    };
    #[cfg(not(unix))]
    let mode = 0o644u32;

    let mut hdr = [0u8; 512];
    hdr[..name.len()].copy_from_slice(name.as_bytes());
    hdr[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
    hdr[108..116].copy_from_slice(b"0000000\0");
    hdr[116..124].copy_from_slice(b"0000000\0");
    hdr[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    hdr[136..148].copy_from_slice(b"00000000000\0");
    hdr[148..156].fill(b' ');
    hdr[156] = b'0';
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let sum: u32 = hdr.iter().map(|&b| b as u32).sum();
    hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.write_all(&hdr)?;

    let mut file = std::fs::File::open(path)?;
    let copied = io::copy(&mut file, out)?;
    let rem = (copied as usize) % 512;
    if rem != 0 {
        out.write_all(&[0u8; 512][..512 - rem])?;
    }
    out.write_all(&[0u8; 1024])?;
    out.flush()
}

/// Eject media from a removable drive on a running guest.
pub fn drive_eject(dir: &Path, drive: Option<&str>) -> Result<()> {
    call_unit(
        dir,
        "drive eject",
        &Request::CdromEject {
            drive: drive.map(str::to_owned),
        },
    )
}

/// Eject a tape drive and unpack the extracted `.tap` → `.tar` stream into `extract_dir`.
pub fn drive_eject_extract(dir: &Path, drive: Option<&str>, extract_dir: &Path) -> Result<()> {
    let record = read(dir)?;
    let mut client = connect(&record)?.ok_or("the machine's runner does not answer")?;
    client
        .drive_eject_extract_with(drive, |r| {
            origami_media::tap::unpack_tar_to_dir(r, extract_dir)
        })
        .map_err(|e| format!("drive eject --extract: {e}").into())
}

/// Transfer a local file to a running guest over a serial UART with POSIX `cksum` verification.
pub fn serial_put(
    dir: &Path,
    line: &str,
    local_path: &Path,
    remote_path: &str,
    encoding: crate::serial_xfer::SerialEncoding,
    gzip: bool,
) -> Result<crate::serial_xfer::XferResult> {
    let record = read(dir)?;
    let client = Client::connect_endpoint(
        record.control_port,
        record.control_socket.as_deref(),
        Duration::from_secs(120),
    )
    .map_err(|_| "the machine's runner does not answer")?;
    let mut ch = crate::serial_xfer::ClientSerialChannel::new(client, line);
    crate::serial_xfer::put_file(&mut ch, local_path, remote_path, encoding, gzip)
}

/// Transfer a remote file from a running guest over a serial UART with POSIX `cksum` verification.
pub fn serial_get(
    dir: &Path,
    line: &str,
    remote_path: &str,
    local_path: &Path,
    encoding: crate::serial_xfer::SerialEncoding,
    gzip: bool,
) -> Result<crate::serial_xfer::XferResult> {
    let record = read(dir)?;
    let client = Client::connect_endpoint(
        record.control_port,
        record.control_socket.as_deref(),
        Duration::from_secs(120),
    )
    .map_err(|_| "the machine's runner does not answer")?;
    let mut ch = crate::serial_xfer::ClientSerialChannel::new(client, line);
    crate::serial_xfer::get_file(&mut ch, remote_path, local_path, encoding, gzip)
}

fn guest_client(dir: &Path, timeout: Duration) -> Result<Client> {
    let record = read(dir)?;
    Client::connect_endpoint(
        record.control_port,
        record.control_socket.as_deref(),
        timeout,
    )
    .map_err(|_| "the machine's runner does not answer".into())
}

/// Classify the active guest console prompt (`GET /v1/guest/state`).
pub fn guest_state(dir: &Path, line: &str) -> Result<serde_json::Value> {
    let record = read(dir)?;
    let mut client = connect(&record)?.ok_or("the machine's runner does not answer")?;
    client
        .guest_state(line)
        .map_err(|e| format!("guest state: {e}").into())
}

/// Drive guest boot transitions (`POST /v1/guest/boot`).
#[allow(clippy::too_many_arguments)]
pub fn guest_boot(
    dir: &Path,
    to: &str,
    user: Option<&str>,
    password: Option<&str>,
    line: &str,
    timeout_ms: Option<u64>,
    take_lease: bool,
) -> Result<serde_json::Value> {
    let timeout = timeout_ms
        .map(|ms| Duration::from_millis(ms.saturating_add(5_000)))
        .unwrap_or(Duration::from_secs(60));
    let mut client = guest_client(dir, timeout)?;
    let body = serde_json::json!({
        "to": to,
        "user": user,
        "password": password,
        "line": line,
        "timeout_ms": timeout_ms,
        "take_lease": take_lease,
    });
    client
        .guest_boot(&body, timeout)
        .map_err(|e| format!("guest boot: {e}").into())
}

/// Run a command or script inside a normalized guest `/bin/sh` (`POST /v1/guest/exec`).
#[allow(clippy::too_many_arguments)]
pub fn guest_exec(
    dir: &Path,
    command: &str,
    user: Option<&str>,
    password: Option<&str>,
    line: &str,
    timeout_ms: Option<u64>,
    take_lease: bool,
) -> Result<serde_json::Value> {
    let timeout = timeout_ms
        .map(|ms| Duration::from_millis(ms.saturating_add(10_000)))
        .unwrap_or(Duration::from_secs(120));
    let mut client = guest_client(dir, timeout)?;
    let body = serde_json::json!({
        "command": command,
        "user": user,
        "password": password,
        "line": line,
        "timeout_ms": timeout_ms,
        "take_lease": take_lease,
    });
    client
        .guest_exec(&body, timeout)
        .map_err(|e| format!("guest exec: {e}").into())
}

/// Push a local file to a guest path via `PUT /v1/guest/files`.
pub fn guest_cp_put(
    dir: &Path,
    local_path: &Path,
    remote_path: &str,
    via: &str,
    line: &str,
    take_lease: bool,
) -> Result<serde_json::Value> {
    // Opening a directory succeeds; only its metadata tells.
    let mut file = std::fs::File::open(local_path)
        .and_then(|file| match file.metadata()?.is_dir() {
            true => Err(std::io::ErrorKind::IsADirectory.into()),
            false => Ok(file),
        })
        .map_err(|e| local_error("read", local_path, e))?;
    let mut client = guest_client(dir, Duration::from_secs(120))?;
    client
        .guest_put_file(remote_path, via, line, take_lease, None, None, &mut file)
        .map_err(|e| format!("guest cp: {e}").into())
}

fn local_error(verb: &str, path: &Path, error: std::io::Error) -> String {
    format!("cannot {verb} {}: {error}", path.display())
}

/// Creates its file at the first byte, so a refused copy leaves an old file alone.
struct CreateOnWrite<'a>(&'a Path, Option<std::fs::File>);

impl CreateOnWrite<'_> {
    fn open(&mut self) -> std::io::Result<&mut std::fs::File> {
        if self.1.is_none() {
            let file = std::fs::File::create(self.0)
                .map_err(|e| std::io::Error::new(e.kind(), local_error("write", self.0, e)))?;
            self.1 = Some(file);
        }
        Ok(self.1.as_mut().expect("just opened"))
    }
}

impl Write for CreateOnWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.open()?.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.1.as_mut().map_or(Ok(()), Write::flush)
    }
}

/// Pull a guest file to a local path via `GET /v1/guest/files`.
pub fn guest_cp_get(
    dir: &Path,
    remote_path: &str,
    local_path: &Path,
    via: &str,
    line: &str,
    take_lease: bool,
) -> Result<serde_json::Value> {
    if let Some(parent) = local_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| local_error("create", parent, e))?;
    }
    let mut file = CreateOnWrite(local_path, None);
    let mut client = guest_client(dir, Duration::from_secs(120))?;
    let (bytes, transport, crc) = client
        .guest_get_file(remote_path, via, line, take_lease, None, None, &mut file)
        .map_err(|e| format!("guest cp: {e}"))?;
    file.open()?;
    Ok(serde_json::json!({
        "path": remote_path,
        "local": local_path.display().to_string(),
        "transport": transport,
        "bytes": bytes,
        "crc": crc,
    }))
}

/// List active brokered UARTs from a running machine.
pub fn serial_list(dir: &Path) -> Result<serde_json::Value> {
    call_json(dir, "serial list", &Request::SerialList {})
}

/// Read buffered serial output starting at `since` (default: tail).
pub fn serial_read(
    dir: &Path,
    since: Option<u64>,
    max: Option<usize>,
) -> Result<serde_json::Value> {
    serial_read_line(dir, "", since, max)
}

/// Read buffered output from a named serial line starting at `since`.
pub fn serial_read_line(
    dir: &Path,
    line: &str,
    since: Option<u64>,
    max: Option<usize>,
) -> Result<serde_json::Value> {
    call_json(
        dir,
        "serial read",
        &Request::SerialRead {
            line: line.to_owned(),
            since,
            max,
        },
    )
}

/// Write bytes to the running guest's console.
pub fn serial_send(dir: &Path, data: &str) -> Result<()> {
    serial_send_line(dir, "", data)
}

/// Write bytes to a named serial line on the running guest.
pub fn serial_send_line(dir: &Path, line: &str, data: &str) -> Result<()> {
    call_unit(
        dir,
        "serial send",
        &Request::SerialSend {
            line: line.to_owned(),
            data: data.to_owned(),
        },
    )
}

/// The ways a serial wait ends without a match that a script must tell apart.
#[derive(Debug)]
pub enum WaitFailure {
    TimedOut,
    /// With the runner's note of how it ended, when it left one.
    Ended(Option<Exit>),
}

impl std::fmt::Display for WaitFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            WaitFailure::TimedOut => "serial wait: the pattern did not appear",
            WaitFailure::Ended(_) => "serial wait: the machine ended",
        })
    }
}

impl std::error::Error for WaitFailure {}

/// Wait until `pattern` appears on the guest console or `timeout_ms` elapses.
pub fn serial_wait(
    dir: &Path,
    pattern: impl Into<Patterns>,
    timeout_ms: u64,
    since: Option<u64>,
) -> Result<serde_json::Value> {
    serial_wait_line(dir, "", pattern, timeout_ms, since)
}

/// Wait until one of the patterns appears on a named serial line, `timeout_ms`
/// elapses or the machine ends. The reply names the pattern that matched.
pub fn serial_wait_line(
    dir: &Path,
    line: &str,
    pattern: impl Into<Patterns>,
    timeout_ms: u64,
    since: Option<u64>,
) -> Result<serde_json::Value> {
    let pattern = pattern.into();
    // With no runner to ask, a locked machine may be the next run starting and
    // one with no note has not run.
    let ended = || -> Option<origami_machine::Error> {
        let exit = (!is_locked(dir).unwrap_or(true)).then(|| read_exit(dir))??;
        Some(WaitFailure::Ended(Some(exit)).into())
    };
    let record = match read(dir) {
        Ok(record) => record,
        Err(error) => return Err(ended().unwrap_or(error)),
    };
    // A busy host can hold the reply back for seconds; a runner that died closes the connection.
    let timeout = Duration::from_millis(timeout_ms.saturating_add(30_000));
    let mut client = Client::connect_endpoint(
        record.control_port,
        record.control_socket.as_deref(),
        timeout,
    )
    .map_err(|_| ended().unwrap_or_else(|| "the machine's runner does not answer".into()))?;
    let reply = client.call(&Request::WaitSerial {
        line: line.to_owned(),
        pattern: pattern.clone(),
        timeout_ms,
        since,
    });
    let error = match reply {
        Ok(reply) if reply.ok => {
            let mut data = reply.data.unwrap_or_default();
            // A runner from an earlier version does not name the match.
            if let Patterns::One(pattern) = pattern {
                data["pattern"] = pattern.into();
            }
            return Ok(data);
        }
        Ok(reply) => {
            let kind = reply.kind.unwrap_or(ErrorKind::Other);
            if kind == ErrorKind::NotRunning {
                let note = reply
                    .data
                    .and_then(|note| serde_json::from_value(note).ok());
                return Err(WaitFailure::Ended(note.or_else(|| late_exit_note(dir))).into());
            }
            ClientError::Remote {
                kind,
                message: reply.error.unwrap_or_else(|| "request failed".into()),
            }
        }
        Err(error) => error,
    };
    match &error {
        ClientError::Remote {
            kind: ErrorKind::Timeout,
            ..
        } => return Err(WaitFailure::TimedOut.into()),
        ClientError::Remote {
            kind: ErrorKind::BadRequest,
            message,
        } if message.contains("expected a string") => {
            return Err(
                "serial wait: this machine was started by an earlier origami, \
                        which waits for one pattern only; restart it to wait for several"
                    .into(),
            )
        }
        ClientError::Remote {
            kind: ErrorKind::Io,
            ..
        }
        | ClientError::Io(_)
        | ClientError::Closed
            if !is_locked(dir).unwrap_or(true) =>
        {
            return Err(WaitFailure::Ended(read_exit(dir)).into())
        }
        _ => {}
    }
    Err(format!("serial wait: {error}").into())
}

/// A runner from an earlier version does not send its note, which it writes a
/// moment after the console closes and before it lets go of the lock.
fn late_exit_note(dir: &Path) -> Option<Exit> {
    for _ in 0..100 {
        if read_exit(dir).is_some() || !is_locked(dir).unwrap_or(true) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    read_exit(dir)
}

/// List live peripheral port bindings on a running machine.
pub fn port_list(dir: &Path) -> Result<serde_json::Value> {
    call_json(dir, "port list", &Request::PortList {})
}

/// Bind a secondary UART line on a running machine to a Unix or TCP socket.
pub fn port_bind(
    dir: &Path,
    name: &str,
    socket: &str,
    protocol: &str,
) -> Result<serde_json::Value> {
    call_json(
        dir,
        "port bind",
        &Request::PortBind {
            name: name.to_owned(),
            socket: socket.to_owned(),
            protocol: protocol.to_owned(),
        },
    )
}

/// Remove a peripheral port binding from a running machine.
pub fn port_unbind(dir: &Path, name: &str) -> Result<serde_json::Value> {
    call_json(
        dir,
        "port unbind",
        &Request::PortUnbind {
            name: name.to_owned(),
        },
    )
}

/// [`connect`], for logs that can be read from their files without the runner.
fn connect_for_logs(record: &Record) -> Option<Client> {
    connect(record).unwrap_or_else(|error| {
        eprintln!("origami: {error}; reading the log files instead");
        None
    })
}

/// Read logs via `GET /v1/logs` if a runner answers, or `Ok(None)` when stopped.
pub fn logs_read(
    dir: &Path,
    stream: &str,
    since: Option<u64>,
    lines: Option<usize>,
) -> Result<Option<serde_json::Value>> {
    let record = match read(dir) {
        Ok(record) => record,
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let Some(mut client) = connect_for_logs(&record) else {
        return Ok(None);
    };
    let data = client
        .call_data(&Request::Logs {
            stream: stream.to_owned(),
            since,
            lines,
        })
        .map_err(|e| format!("logs: {e}"))?;
    Ok(Some(data))
}

/// Follow logs via `GET /v1/logs?follow=true` SSE if a runner answers.
/// Returns `Ok(false)` when no runner is active.
pub fn logs_follow(
    dir: &Path,
    stream: &str,
    lines: Option<usize>,
    mut on_chunk: impl FnMut(&str),
) -> Result<bool> {
    let record = match read(dir) {
        Ok(record) => record,
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let Some(mut client) = connect_for_logs(&record) else {
        return Ok(false);
    };
    client
        .subscribe_logs(stream, None, lines)
        .map_err(|e| format!("logs follow: {e}"))?;
    loop {
        match client.next_sse_json(Duration::from_secs(30)) {
            Ok(Some(ev)) => {
                if let Some(content) = ev["content"].as_str() {
                    on_chunk(content);
                }
            }
            Ok(None) => continue,
            Err(origami_protocol::ClientError::Closed) => return Ok(true),
            Err(e) => return Err(format!("logs follow: {e}").into()),
        }
    }
}

/// Stream live classic libpcap frames (`GET /v1/net/pcap`) into `out`.
pub fn stream_pcap(dir: &Path, out: impl Write) -> Result<()> {
    let record = read(dir)?;
    let mut client = connect(&record)?.ok_or("the machine's runner does not answer")?;
    client
        .stream_pcap(out)
        .map_err(|e| format!("net pcap: {e}").into())
}

/// Capture display `head` as PNG bytes with optional `crop` (`x,y,w,h`) and `max_width`.
pub fn screen_shot(
    dir: &Path,
    head: u32,
    crop: Option<&str>,
    max_width: Option<u32>,
) -> Result<Vec<u8>> {
    let mut client = guest_client(dir, Duration::from_secs(30))?;
    client
        .screenshot_png_opts(head, crop, max_width)
        .map_err(|e| format!("screen shot: {e}").into())
}

/// Sample one RGB pixel and frame hash (`GET /v1/screen/pixel`).
pub fn screen_pixel(dir: &Path, head: u32, x: u32, y: u32) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(30))?;
    client
        .screen_pixel(head, x, y)
        .map_err(|e| format!("screen pixel: {e}").into())
}

/// Wait for frame-hash stability or golden PNG match (`POST /v1/screen/wait`).
pub fn screen_wait(
    dir: &Path,
    head: u32,
    quiet_ms: u64,
    timeout_ms: u64,
    golden_png_base64: Option<&str>,
    max_diff: Option<f64>,
) -> Result<serde_json::Value> {
    let timeout = Duration::from_millis(timeout_ms.saturating_add(10_000));
    let mut client = guest_client(dir, timeout)?;
    let mut body = serde_json::json!({
        "head": head,
        "quiet_ms": quiet_ms,
        "timeout_ms": timeout_ms,
    });
    if let Some(g) = golden_png_base64 {
        body["golden_png_base64"] = serde_json::json!(g);
    }
    if let Some(d) = max_diff {
        body["max_diff"] = serde_json::json!(d);
    }
    client
        .screen_wait(&body, timeout)
        .map_err(|e| format!("screen wait: {e}").into())
}

/// Execute a batched HID input sequence (`POST /v1/input`).
pub fn input(dir: &Path, head: u32, steps: &[serde_json::Value]) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(60))?;
    let body = serde_json::json!({
        "head": head,
        "steps": steps,
    });
    client
        .input(&body, Duration::from_secs(60))
        .map_err(|e| format!("input: {e}").into())
}

/// Fetch per-vCPU debug state and GDB stub port (`GET /v1/debug/status`).
pub fn debug_status(dir: &Path) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(10))?;
    client
        .debug_status()
        .map_err(|e| format!("debug status: {e}").into())
}

/// The loopback port of the machine's GDB stub. QEMU is asked directly, so
/// one whose runner predates this can be debugged without a restart.
pub fn debug_gdb(dir: &Path) -> Result<u16> {
    let record = read(dir)?;
    if record.qmp_port != 0 || record.qmp_socket.is_some() {
        return qemu::gdb_stub(&record);
    }
    debug_status(dir)
        .ok()
        .and_then(|status| status["gdb_port"].as_u64())
        .map(|port| port as u16)
        .ok_or_else(|| {
            "no GDB stub: iris cannot open one on a running machine; \
             a machine on the QEMU engine can be attached to at any time"
                .into()
        })
}

/// Halt guest execution for debugging (`POST /v1/debug/pause`).
pub fn debug_pause(dir: &Path) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(10))?;
    client
        .debug_pause()
        .map_err(|e| format!("debug pause: {e}").into())
}

/// Resume guest execution (`POST /v1/debug/resume`).
pub fn debug_resume(dir: &Path) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(10))?;
    client
        .debug_resume()
        .map_err(|e| format!("debug resume: {e}").into())
}

/// Read structured register groups for `cpu` (`GET /v1/debug/regs`).
pub fn debug_regs(dir: &Path, cpu: u32) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(10))?;
    client
        .debug_regs(cpu)
        .map_err(|e| format!("debug regs: {e}").into())
}

/// Read raw virtual or physical guest memory (`GET /v1/debug/mem`).
pub fn debug_mem(dir: &Path, cpu: u32, space: &str, addr: u64, len: usize) -> Result<Vec<u8>> {
    let mut client = guest_client(dir, Duration::from_secs(30))?;
    client
        .debug_mem(cpu, space, addr, len)
        .map_err(|e| format!("debug mem: {e}").into())
}

/// Translate a virtual address or dump TLB entries (`GET /v1/debug/translate`).
pub fn debug_translate(dir: &Path, cpu: u32, addr: u64) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(10))?;
    client
        .debug_translate(cpu, addr)
        .map_err(|e| format!("debug translate: {e}").into())
}

/// Read JIT translation health metrics (`GET /v1/debug/jit`).
pub fn debug_jit(dir: &Path) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(20))?;
    client
        .debug_jit()
        .map_err(|e| format!("debug jit: {e}").into())
}

/// Run a multi-sample hang/livelock probe (`POST /v1/debug/hang`).
pub fn debug_hang(dir: &Path, samples: u32, interval_ms: u64) -> Result<serde_json::Value> {
    let timeout_ms = (u64::from(samples) * interval_ms).saturating_add(15_000);
    let mut client = guest_client(dir, Duration::from_millis(timeout_ms))?;
    client
        .debug_hang(samples, interval_ms, Duration::from_millis(timeout_ms))
        .map_err(|e| format!("debug hang: {e}").into())
}

/// Execute a multiplexed raw QMP/HMP or monitor command (`POST /v1/debug/raw`).
pub fn debug_raw(dir: &Path, command: &str, hmp: bool) -> Result<serde_json::Value> {
    let mut client = guest_client(dir, Duration::from_secs(15))?;
    client
        .debug_raw(command, hmp)
        .map_err(|e| format!("debug raw: {e}").into())
}

fn call_json(dir: &Path, what: &str, req: &Request) -> Result<serde_json::Value> {
    let record = read(dir)?;
    let mut client = connect(&record)?.ok_or("the machine's runner does not answer")?;
    client
        .call_data(req)
        .map_err(|e| format!("{what}: {e}").into())
}

fn call_unit(dir: &Path, what: &str, req: &Request) -> Result<()> {
    let _ = call_json(dir, what, req)?;
    Ok(())
}

/// End the machine at once: QEMU's process, or the runner itself for an
/// engine that runs inside it.
pub fn force_stop(dir: &Path) -> Result<()> {
    let record = read(dir)?;
    if record.control_socket.is_some() || record.qmp_port != 0 || record.qmp_socket.is_some() {
        return qemu::force_stop(dir);
    }
    if !is_locked(dir)? {
        return Err("the machine is not running".into());
    }
    #[cfg(unix)]
    {
        // An edit command holds the lock too, and a dead runner's pid may be reused.
        // SAFETY: signal 0 only checks that the process exists.
        if unsafe { libc::kill(record.pid as libc::pid_t, 0) } != 0 {
            return Err("the machine is not running".into());
        }
        // SAFETY: kill(2) takes no pointers; the lock says the runner lives.
        if unsafe { libc::kill(record.pid as libc::pid_t, libc::SIGKILL) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error.into());
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while is_locked(dir)? {
            if std::time::Instant::now() >= deadline {
                return Err("the runner was killed but has not exited after 30 seconds".into());
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    Err("forcing a stop of this engine is not supported here".into())
}

/// Whether QEMU is up and its runner is not: the record names QEMU's
/// process and nothing holds the machine lock.
pub fn runner_gone(dir: &Path, record: &Record) -> Result<bool> {
    Ok(record.qemu_pid != 0 && !is_locked(dir)?)
}

/// A QEMU that no longer answers and is still writing its disks out.
pub fn saving(dir: &Path) -> Option<Record> {
    qemu::saving(dir)
}

/// Stop the machine and wait for it to exit: the runner is asked when there
/// is one, else QEMU is quit over QMP.
pub fn stop(dir: &Path) -> Result<()> {
    // A stop that fails leaves the machine running; a later exit is not ours.
    qemu::stop(dir).inspect_err(|_| origami_machine::control::clear_exit(dir))
}

/// Run `halt -p` in IRIX and wait for the machine to power off. It never
/// stops the engine itself: on an error the machine is left as it is.
pub fn halt(dir: &Path, timeout: Duration) -> Result<()> {
    let left_running = |why: String| {
        format!(
            "{why}; the machine is still running. Halt the guest on its console, \
             or `origami stop` ends it at once without halting it"
        )
    };
    let deadline = Instant::now() + timeout;
    let ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    // Logs in as root and proves there is an IRIX shell before anything is halted.
    let os = guest_exec(dir, "uname -s", None, None, "", Some(ms), false)
        .map_err(|e| left_running(format!("cannot halt the guest: {e}")))?;
    if !os["stdout"].as_str().unwrap_or("").starts_with("IRIX") {
        return Err(left_running("cannot halt the guest: it is not IRIX".into()).into());
    }
    // A disposable run deletes its exit note with its directory, so the runner is
    // asked to hand it over. The pattern never matches: the wait ends with the machine.
    let waiter = {
        let dir = dir.to_owned();
        let patience = ms.saturating_add(600_000);
        thread::spawn(move || serial_wait_line(&dir, "", "\0halt\0", patience, None))
    };
    // Typed, not run: a `guest exec` that times out sends Ctrl-C into the shutdown.
    serial_send(dir, "halt -p\r").map_err(|e| left_running(e.to_string()))?;
    while is_locked(dir)? {
        // A QEMU that stopped answering is writing its disks out: it has powered off.
        if Instant::now() >= deadline
            && (saving(dir).is_none() || matches!(running(dir), Ok(Some(_))))
        {
            let why = format!("the guest did not power off within {ms} ms");
            return Err(left_running(why).into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let exit = read_exit(dir).or_else(|| match waiter.join().ok()?.err()?.downcast() {
        Ok(failure) => match *failure {
            WaitFailure::Ended(exit) => exit,
            WaitFailure::TimedOut => None,
        },
        Err(_) => None,
    });
    match exit {
        Some(exit) if exit.code == Some(0) && exit.requested.is_none() => Ok(()),
        _ => Err("the machine ended, but not by the guest powering off; see `origami logs`".into()),
    }
}

/// Connect this terminal to the machine's console. A lease notice from the
/// broker goes to standard error.
pub fn console(dir: &Path) -> Result<()> {
    console_line(dir, "")
}

/// Connect this terminal to a named console line (empty for the default).
pub fn console_line(dir: &Path, line: &str) -> Result<()> {
    let record = read(dir)?;
    if record.qmp_port != 0 || record.qmp_socket.is_some() {
        if let Err(error) = qemu::verified_qmp(&record) {
            // A killed runner leaves its record behind.
            if !is_locked(dir)? && running(dir)?.is_none() {
                return Err("the machine is not running".into());
            }
            return Err(error);
        }
    }
    if record.control_port == 0 && record.control_socket.is_none() {
        // A record from an older origami: QEMU's own console is the one.
        return qemu::console_direct(&record);
    }
    let Some(client) = connect(&record)? else {
        if record.control_socket.is_some() {
            return Err("the machine's private control socket does not answer".into());
        }
        eprintln!(
            "origami: the runner for this machine is gone; connecting to QEMU's console directly, which nothing else can share"
        );
        return qemu::console_direct(&record);
    };
    let (data, stream) = client
        .console(line, false, None)
        .map_err(|e| format!("console: {e}"))?;
    let data: ConsoleData = serde_json::from_value(data)?;
    watch_notices(&record, data.conn);
    let mut output = stream.try_clone_writer()?;
    let mut input = stream.try_clone_writer()?;
    thread::spawn(move || {
        let mut buf = [0u8; 1024];
        let mut stdin = io::stdin();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || input.write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    let mut stream = stream;
    let result = copy_flushing(&mut stream, &mut io::stdout());
    let _ = output.flush();
    let _ = output.shutdown(Shutdown::Both);
    result?;
    Ok(())
}

// A WebSocket console carries bytes only, so a second HTTP connection listens
// for SSE notices about this one and prints them.
fn watch_notices(record: &Record, conn: u64) {
    let Ok(Some(mut client)) = connect(record) else {
        return;
    };
    if client.subscribe_events().is_err() {
        return;
    }
    thread::spawn(move || {
        while let Ok(ev) = client.next_event(Duration::from_secs(3600)) {
            match ev {
                Some(Event::Notice { text, conn: c, .. }) if c == conn => {
                    eprintln!("origami: {text}");
                }
                Some(Event::LeaseLost {
                    reason, conn: c, ..
                }) if c == conn => eprintln!("origami: console lease ended: {reason}"),
                _ => {}
            }
        }
    });
}

/// Standard output holds a partial line until a newline, so a prompt such
/// as `login: ` would never show; flush after every read.
fn copy_flushing(from: &mut impl Read, to: &mut impl Write) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                to.write_all(&buf[..n])?;
                to.flush()?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[test]
    fn a_copy_that_sends_nothing_leaves_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kept");
        std::fs::write(&path, "old").unwrap();
        drop(CreateOnWrite(&path, None));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        CreateOnWrite(&path, None).write_all(b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }
}

#[cfg(all(test, unix))]
mod private_stop_tests {
    use super::*;
    use origami_machine::control::{lock_for_edit, write};
    use std::process::Command;

    #[test]
    fn private_non_qmp_stop_does_not_signal_a_stale_runner_pid() {
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(dir.path(), "test").unwrap();
        let mut unrelated = Command::new("sleep").arg("30").spawn().unwrap();
        write(
            dir.path(),
            &Record {
                pid: unrelated.id(),
                control_socket: Some(dir.path().join("missing-control")),
                ..Default::default()
            },
        )
        .unwrap();
        let path = dir.path().to_owned();
        let worker = std::thread::spawn(move || force_stop(&path));
        std::thread::sleep(Duration::from_millis(300));
        drop(lock);
        let result = worker.join().unwrap();
        let survived = unrelated.try_wait().unwrap().is_none();
        if survived {
            unrelated.kill().unwrap();
            unrelated.wait().unwrap();
        }
        assert!(
            result.is_err(),
            "an unavailable private runner must fail closed"
        );
        assert!(survived, "an unrelated process was killed");
    }
}

#[cfg(test)]
mod gdb_tests {
    use super::*;

    #[test]
    fn iris_without_a_gdb_stub_says_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        origami_machine::control::write(dir.path(), &Record::default()).unwrap();
        let error = debug_gdb(dir.path()).unwrap_err().to_string();
        assert!(error.contains("iris") && error.contains("QEMU"), "{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_file_error_in_guest_cp_names_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        for local in [missing.as_path(), dir.path()] {
            let error = guest_cp_put(dir.path(), local, "/tmp/x", "serial", "", false)
                .unwrap_err()
                .to_string();
            assert!(error.contains(local.to_str().unwrap()), "{error}");
        }
        let error = CreateOnWrite(dir.path(), None).write(b"x").unwrap_err();
        assert!(error.to_string().contains(dir.path().to_str().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn a_runner_that_does_not_answer_is_still_listed() {
        let root = tempfile::tempdir().unwrap();
        let machine = root.path().join("fuel");
        std::fs::create_dir_all(machine.join("state")).unwrap();
        let record = origami_machine::control::Record {
            name: "fuel".into(),
            pid: 7,
            ..Default::default()
        };
        origami_machine::control::write(&machine, &record).unwrap();
        let socket = root.path().join("abc.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let link = origami_machine::control::runtime_link(&socket);
        std::os::unix::fs::symlink(&machine, link).unwrap();
        let found = list_sessions_in(root.path()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((&*found[0].name, found[0].pid), ("fuel", 7));
        assert_eq!(found[0].state, NOT_ANSWERING);
        assert_eq!(found[0].dir, machine.display().to_string());
    }

    /// Each probe waits for the others, which would never come one at a time.
    #[test]
    fn runners_are_probed_at_the_same_time() {
        let (started, all) = (std::sync::Mutex::new(0), std::sync::Condvar::new());
        let met = at_once(vec![(); 3], |()| {
            let mut count = started.lock().unwrap();
            *count += 1;
            all.notify_all();
            let limit = Duration::from_secs(60);
            let waited = all.wait_timeout_while(count, limit, |count| *count < 3);
            (!waited.unwrap().1.timed_out()).then_some(())
        });
        assert_eq!(met.len(), 3);
    }
}

#[cfg(test)]
mod slow_runner_tests {
    use super::*;
    use origami_machine::control::write;
    use origami_protocol::{Conn, Handler, Outcome, Reply, Server};
    use std::sync::Arc;

    /// A runner that takes its time over a request, as on a loaded PC.
    struct SlowRunner;

    impl Handler for SlowRunner {
        fn engine(&self) -> String {
            "test".into()
        }

        fn handle(&self, _: &Conn, _: Request) -> Outcome {
            thread::sleep(Duration::from_secs(3));
            Outcome::Reply(Reply::ok())
        }
    }

    fn machine(record: Record) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        write(dir.path(), &record).unwrap();
        dir
    }

    #[test]
    fn a_command_waits_for_a_slow_runner() {
        let server = Server::bind("127.0.0.1:0", Arc::new(SlowRunner)).unwrap();
        let dir = machine(Record {
            control_port: server.local_addr().port(),
            ..Default::default()
        });
        reset(dir.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_dead_runner_is_reported_at_once() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap()
            .port();
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        for record in [
            Record {
                control_port: port,
                ..Default::default()
            },
            Record {
                control_socket: Some(stale),
                ..Default::default()
            },
        ] {
            let started = Instant::now();
            assert!(running(machine(record).path()).unwrap().is_none());
            assert!(started.elapsed() < Duration::from_secs(1));
        }
    }
}
