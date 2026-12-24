//! QMP and the QEMU process of a running machine: liveness, stop, reset
//! and the console.

use origami_machine::console::Console;
use origami_machine::control::{clear_if_current, is_locked, read, Record};
use origami_machine::Result;
use origami_protocol::Stream;
use qapi::qmp;
use std::fs;
use std::io::{self, BufReader};
use std::net::{SocketAddrV4, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a command waits for QEMU's reply: QEMU greets only when its main
/// loop runs, which a busy host can delay by more than a few seconds.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a liveness probe waits. UIs probe on their own thread, so a hung
/// QEMU must not hold them for the command timeout.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a stop waits for a runner that is the only way to the machine.
const RUNNER_REPLY: Duration = Duration::from_secs(30);

/// The endpoint answers, but for another run of the machine: a stop must not
/// wait on that run or quit it.
#[derive(Debug)]
pub(crate) struct OtherRun(&'static str);

impl std::fmt::Display for OtherRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for OtherRun {}

/// A restarted machine reuses the QMP path: only the QEMU the record names
/// may listen there.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn listener_is(stream: &std::os::unix::net::UnixStream, pid: u32) -> Result<()> {
    use std::os::fd::AsRawFd;
    let mut peer = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: peer and len point to writable storage of the specified size.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            peer.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: getsockopt succeeded and filled the credentials.
    let peer = unsafe { peer.assume_init() };
    if u32::try_from(peer.pid).ok() != Some(pid) {
        return Err(OtherRun("QMP socket is listened on by another process").into());
    }
    Ok(())
}

fn connect(record: &Record, read_timeout: Duration) -> Result<Stream> {
    let stream = if let Some(path) = &record.qmp_socket {
        let stream = Stream::connect_unix(path, Duration::from_secs(2))?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let (Stream::Unix(socket), true) = (&stream, record.qemu_pid != 0) {
            listener_is(socket, record.qemu_pid)?;
        }
        stream
    } else {
        let address = SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, record.qmp_port);
        let stream = TcpStream::connect_timeout(&address.into(), Duration::from_secs(2))?;
        // The QMP client sends a command and its newline separately: with Nagle's
        // algorithm the newline waits for the peer's delayed ACK (40 ms on Linux, 200 ms on Windows).
        stream.set_nodelay(true)?;
        Stream::Tcp(stream)
    };
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    Ok(stream)
}

/// A raw stream to the machine's QMP endpoint, for a caller that speaks QMP
/// itself. It has not been checked to be the machine's QEMU, as `verified_qmp` does.
pub fn raw_qmp(record: &Record, read_timeout: Duration) -> Result<Stream> {
    connect(record, read_timeout)
}

/// A QMP connection to a running machine.
pub type Qmp = qapi::Qmp<qapi::Stream<BufReader<Stream>, Stream>>;

/// Connect to the QMP endpoint in `record` and check that it belongs to
/// that machine's QEMU, not another process that reused the port.
pub fn verified_qmp(record: &Record) -> Result<Qmp> {
    verified_qmp_within(record, COMMAND_TIMEOUT)
}

pub fn verified_qmp_within(record: &Record, read_timeout: Duration) -> Result<Qmp> {
    verified_qmp_in(record, read_timeout, read_timeout)
}

/// For a QEMU that may not have greeted: the greeting waits `PROBE_TIMEOUT`, so
/// a cancel is seen between probes, and the reply after it keeps `COMMAND_TIMEOUT`.
pub(crate) fn verified_qmp_starting(record: &Record) -> Result<Qmp> {
    verified_qmp_in(record, PROBE_TIMEOUT, COMMAND_TIMEOUT)
}

fn verified_qmp_in(record: &Record, greeting: Duration, reply: Duration) -> Result<Qmp> {
    let stream = connect(record, greeting)?;
    let mut qmp = Qmp::new(qapi::Stream::new(
        BufReader::new(stream.try_clone()?),
        stream,
    ));
    qmp.handshake()?;
    // On the handle the replies are read from: a cloned Windows socket keeps its own timeout.
    qmp.inner()
        .get_ref_read()
        .get_ref()
        .set_read_timeout(Some(reply))?;
    if qmp.execute(&qmp::query_name {})?.name.as_deref() != Some(&record.name) {
        return Err(OtherRun("QMP endpoint belongs to another machine process").into());
    }
    Ok(qmp)
}

/// Verified raw JSON QMP session for dynamic debug commands (`x-query-*`, HMP).
pub struct RawQmp {
    reader: BufReader<Stream>,
    writer: Stream,
}

impl RawQmp {
    pub fn connect(record: &Record, timeout: Duration) -> Result<Self> {
        use std::io::{BufRead, Write};
        let stream = connect(record, timeout)?;
        let mut raw = Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        };
        let mut line = String::new();
        raw.reader.read_line(&mut line)?;
        if !line.contains("\"QMP\"") {
            return Err("unexpected QMP greeting".into());
        }
        raw.writer
            .write_all(b"{\"execute\":\"qmp_capabilities\"}\n")?;
        raw.writer.flush()?;
        let _ = raw.read_reply()?;
        let name = raw.execute("query-name", None)?;
        if name.get("name").and_then(|v| v.as_str()) != Some(record.name.as_str()) {
            return Err(OtherRun("QMP endpoint belongs to another machine process").into());
        }
        Ok(raw)
    }

    pub fn execute(
        &mut self,
        command: &str,
        arguments: Option<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        use std::io::Write;
        let mut payload = serde_json::json!({ "execute": command });
        if let Some(args) = arguments {
            payload["arguments"] = args;
        }
        let encoded = serde_json::to_vec(&payload)?;
        self.writer.write_all(&encoded)?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()?;
        self.read_reply()
    }

    pub fn hmp(&mut self, command_line: &str) -> Result<String> {
        self.human_monitor(serde_json::json!({ "command-line": command_line }))
    }

    /// Run a monitor command on one CPU. A `cpu N` command would not do: QEMU
    /// forgets it before the next command.
    pub fn hmp_on_cpu(&mut self, cpu: u32, command_line: &str) -> Result<String> {
        self.human_monitor(serde_json::json!({ "command-line": command_line, "cpu-index": cpu }))
    }

    fn human_monitor(&mut self, arguments: serde_json::Value) -> Result<String> {
        let reply = self.execute("human-monitor-command", Some(arguments))?;
        match reply {
            serde_json::Value::String(s) => Ok(s),
            other => Ok(other.to_string()),
        }
    }

    fn read_reply(&mut self) -> Result<serde_json::Value> {
        use std::io::BufRead;
        let mut line = String::new();
        loop {
            line.clear();
            if self.reader.read_line(&mut line)? == 0 {
                return Err("QMP connection closed".into());
            }
            let val: serde_json::Value = serde_json::from_str(&line)?;
            if val.get("event").is_some() {
                continue;
            }
            if let Some(err) = val.get("error") {
                let desc = err
                    .get("desc")
                    .and_then(|v| v.as_str())
                    .unwrap_or("QMP error");
                return Err(desc.to_owned().into());
            }
            if let Some(ret) = val.get("return") {
                return Ok(ret.clone());
            }
        }
    }
}

/// Extract the bound loopback TCP port for QEMU's GDB stub from `query-chardev`.
pub fn parse_gdb_port(chardevs: &serde_json::Value) -> Option<u16> {
    let arr = chardevs.as_array()?;
    for entry in arr {
        let label = entry.get("label").and_then(|v| v.as_str()).unwrap_or("");
        let filename = entry.get("filename").and_then(|v| v.as_str()).unwrap_or("");
        if label.starts_with("compat_monitor") || !label.contains("gdb") {
            continue;
        }
        if let Some(port) = extract_tcp_port(filename) {
            return Some(port);
        }
    }
    None
}

fn extract_tcp_port(filename: &str) -> Option<u16> {
    let after = filename
        .strip_prefix("disconnected:")
        .unwrap_or(filename)
        .strip_prefix("tcp:")?;
    let host_port = after.split(',').next()?;
    let port_str = host_port.rsplit_once(':')?.1;
    port_str.parse::<u16>().ok().filter(|&p| p != 0)
}

/// Discover QEMU's bound GDB stub TCP port over QMP `query-chardev`.
pub fn discover_gdb_port(record: &Record) -> Option<u16> {
    let mut qmp = RawQmp::connect(record, PROBE_TIMEOUT).ok()?;
    let chardevs = qmp.execute("query-chardev", None).ok()?;
    parse_gdb_port(&chardevs)
}

/// The port of the machine's GDB stub, opening one on a free loopback port if
/// it has none. QEMU serves one QMP client at a time, so two callers cannot
/// both open it.
pub fn gdb_stub(record: &Record) -> Result<u16> {
    let mut qmp = RawQmp::connect(record, PROBE_TIMEOUT)?;
    if let Some(port) = parse_gdb_port(&qmp.execute("query-chardev", None)?) {
        return Ok(port);
    }
    let said = qmp.hmp("gdbserver tcp:127.0.0.1:0")?;
    parse_gdb_port(&qmp.execute("query-chardev", None)?)
        .ok_or_else(|| format!("QEMU could not open a GDB stub: {}", said.trim()).into())
}

#[derive(serde::Serialize)]
struct HostAudioMute {
    path: &'static str,
    property: &'static str,
    value: bool,
}

impl qapi::Command for HostAudioMute {
    type Ok = serde_json::Value;
    const NAME: &'static str = "qom-set";
    const ALLOW_OOB: bool = false;
}

pub(crate) fn set_host_audio_muted(qmp: &mut Qmp, muted: bool) -> Result<()> {
    qmp.execute(&HostAudioMute {
        path: "/audiodevs/hostaudio",
        property: "muted",
        value: muted,
    })?;
    Ok(())
}

/// The run record of the machine in `dir`, if its QEMU answers QMP. Use the
/// record this returns rather than reading it again: the runner removes it
/// the moment QEMU exits, so a second read can find nothing.
pub fn running(dir: &Path) -> Result<Option<Record>> {
    match read(dir) {
        Ok(record) => Ok(verified_qmp_within(&record, PROBE_TIMEOUT)
            .is_ok()
            .then_some(record)),
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// For a caller holding the machine lock: no runner does not mean no QEMU (macOS
/// and Windows have no parent-death signal), and a start would remove its sockets.
pub(crate) fn refuse_orphan(dir: &Path) -> Result<()> {
    if let Ok(Some(record)) = running(dir) {
        return Err(origami_machine::error::Kinded::new(
            origami_machine::error::Kind::Busy,
            format!(
                "QEMU (pid {}) is still running without its runner; stop the machine first",
                record.qemu_pid
            ),
        )
        .into());
    }
    if let Some(record) = saving(dir) {
        return Err(origami_machine::error::Kinded::new(
            origami_machine::error::Kind::Busy,
            format!(
                "QEMU (pid {}) is still saving the machine's disks; wait for it to exit",
                record.qemu_pid
            ),
        )
        .into());
    }
    Ok(())
}

/// The record's QEMU when it has not exited. Once it has stopped answering QMP
/// it is writing its disks out, which takes minutes for a CHD.
pub fn saving(dir: &Path) -> Option<Record> {
    read(dir).ok().filter(is_recorded_qemu)
}

/// A reused pid does not carry the run's unique `-name`. Only Linux can ask.
fn is_recorded_qemu(record: &Record) -> bool {
    cfg!(any(target_os = "linux", target_os = "android"))
        && record.qemu_pid != 0
        && fs::read(format!("/proc/{}/cmdline", record.qemu_pid)).is_ok_and(|line| {
            line.split(|&byte| byte == 0).any(|argument| {
                argument
                    .strip_prefix(record.name.as_bytes())
                    .is_some_and(|rest| rest.starts_with(b","))
            })
        })
}

/// Send `quit` and wait for QEMU's reply: it drops a command still queued
/// when its client hangs up, so a quit written and abandoned can be lost.
pub(crate) fn send_quit(qmp: &mut Qmp) -> Result<()> {
    match qmp.execute(&qmp::quit {}) {
        Ok(_) => Ok(()),
        // QEMU took the quit and is closing the connection as it exits, cleanly or reset.
        Err(qapi::ExecuteError::Io(error))
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// A control connection to the machine's runner, or None when the record
/// names none or nothing is there. An error is a runner silent for `reply`.
fn runner_client(
    record: &Record,
    reply: Duration,
) -> std::result::Result<Option<origami_protocol::Client>, origami_protocol::ClientError> {
    if record.control_port == 0 && record.control_socket.is_none() {
        return Ok(None);
    }
    let connected = match &record.control_socket {
        // Stop only the runner this record names, not whatever now owns the path.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        Some(path) => origami_protocol::Client::connect_unix_peer(path, record.pid, PROBE_TIMEOUT),
        _ => origami_protocol::Client::connect_endpoint(
            record.control_port,
            record.control_socket.as_deref(),
            PROBE_TIMEOUT,
        ),
    };
    let Ok(mut client) = connected else {
        return Ok(None);
    };
    client.set_reply_timeout(reply);
    match client.ping() {
        Ok(_) => Ok(Some(client)),
        Err(error @ origami_protocol::ClientError::Timeout) => Err(error),
        Err(_) => Ok(None),
    }
}

/// [`runner_client`] for a machine without QMP, saying so when the wait is long.
fn only_runner(
    record: &Record,
) -> std::result::Result<Option<origami_protocol::Client>, origami_protocol::ClientError> {
    let (done, waiting) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if waiting.recv_timeout(Duration::from_secs(2))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            eprintln!("waiting for the machine's runner to answer");
        }
    });
    let client = runner_client(record, RUNNER_REPLY);
    drop(done);
    client
}

/// Ask the machine to quit, then wait until its runner has exited.
///
/// QEMU's quit is a clean exit, and that is when a CHD disk folds its
/// `.diff.chd` back into the image. The fold recompresses the whole image,
/// which takes minutes for a multi-gigabyte one, and killing QEMU meanwhile
/// leaves the diff unfolded. So this never gives up and never kills: it
/// waits for the runner, which holds the machine lock for as long as QEMU
/// lives.
///
/// A live runner owns QMP, which takes one client, so it sends the one quit.
/// Only a machine whose runner is gone or does not answer is quit over QMP here.
pub fn stop(dir: &Path) -> Result<()> {
    stop_within(dir, COMMAND_TIMEOUT)
}

/// [`stop`], giving a runner `reply` to say its quit was sent.
fn stop_within(dir: &Path, reply: Duration) -> Result<()> {
    let record = read(dir)?;
    origami_machine::control::note_stop(dir, "stop");
    // No runner holds the lock: QEMU outlived it, so there is no runner to
    // wait for and no one to remove the record.
    let locked = is_locked(dir)?;
    let is_ephemeral = dir.join("ephemeral.lock").exists();
    let runner_gone = record.qemu_pid != 0 && !locked;
    // iris has no QMP: its runner is the only one that can be asked.
    let has_qmp = record.qmp_port != 0 || record.qmp_socket.is_some();
    if locked {
        let runner = if has_qmp {
            runner_client(&record, PROBE_TIMEOUT)
        } else {
            only_runner(&record)
        };
        if runner.is_err() && !has_qmp {
            return Err(
                "the machine's runner did not answer, so it was not asked to stop; \
                        `origami stop --force` ends it at once"
                    .into(),
            );
        }
        if let Ok(Some(mut client)) = runner {
            let request = origami_protocol::Request::Stop {
                clean: true,
                timeout: None,
            };
            // The runner replies once its quit is sent or has failed. After the
            // request is written a second quit from here could double it, and a
            // busy QEMU can make the reply slow, so a late one waits for the exit.
            return match client.call_data_timeout(&request, reply) {
                Ok(_) | Err(origami_protocol::ClientError::Timeout) => {
                    wait_until_stopped(dir, record.pid, is_ephemeral)
                }
                Err(error) => Err(format!("the runner did not stop the machine: {error}").into()),
            };
        }
        if !has_qmp {
            eprintln!("could not reach the machine's runner; waiting for it to exit");
            return wait_until_stopped(dir, record.pid, is_ephemeral);
        }
    }
    // QEMU may already have taken a quit and stopped answering QMP while it
    // folds, as when an earlier stop was interrupted. The runner's lock says
    // it is still alive, so keep waiting instead of reporting a dead machine.
    // The lock is read before the attempt: a refused connection takes 2 s to
    // fail on Windows, long enough for the runner to finish and let go.
    // So is the process: one that exits meanwhile resets the connection.
    let gone = !locked && !is_recorded_qemu(&record);
    let asked = verified_qmp(&record).and_then(|mut qmp| send_quit(&mut qmp));
    if let Err(error) = asked {
        if gone || error.downcast_ref::<OtherRun>().is_some() {
            return Err(error);
        }
        eprintln!("could not ask QEMU to quit ({error}); waiting for it to exit");
    }
    if runner_gone {
        while qemu_alive(&record) {
            std::thread::sleep(POLL_INTERVAL);
        }
        clear_if_current(dir, &record);
        return Ok(());
    }
    wait_until_stopped(dir, record.pid, is_ephemeral)
}

/// Wait for `machine.lock` release and, for ephemeral runs, for the runner to finish deleting its dir.
fn wait_until_stopped(dir: &Path, runner_pid: u32, is_ephemeral: bool) -> Result<()> {
    wait_until(dir)?;
    if is_ephemeral && runner_pid != 0 {
        let deadline = Instant::now() + Duration::from_secs(5);
        while dir.exists() && process_alive(runner_pid) && Instant::now() < deadline {
            std::thread::sleep(POLL_INTERVAL);
        }
    }
    Ok(())
}

fn qemu_alive(record: &Record) -> bool {
    if cfg!(any(target_os = "linux", target_os = "android")) && record.qemu_pid != 0 {
        is_recorded_qemu(record)
    } else if record.qemu_pid != 0 {
        process_alive(record.qemu_pid)
    } else {
        verified_qmp(record).is_ok()
    }
}

/// Wait until the machine's runner has exited, saying why the wait is long
/// when it is. Never gives up and never kills.
fn wait_until(dir: &Path) -> Result<()> {
    let started = Instant::now();
    let log = dir.join("logs/runner.log");
    let log_start = fs::metadata(&log).map_or(0, |meta| meta.len());
    let mut next_note = NOTE_INTERVAL;
    // A fold is slow, so say what the wait is for once it outlasts a plain exit.
    let mut announced = false;
    while is_locked(dir)? {
        std::thread::sleep(POLL_INTERVAL);
        let elapsed = started.elapsed();
        if !announced && elapsed >= Duration::from_secs(2) {
            announced = true;
            eprintln!(
                "waiting for QEMU to exit. A CHD disk folds its changes back into the image first, which can take minutes. Do not interrupt it."
            );
        }
        if elapsed >= next_note {
            next_note += NOTE_INTERVAL;
            let progress = last_line_since(&log, log_start);
            eprintln!(
                "still waiting for QEMU to exit ({}s){}",
                elapsed.as_secs(),
                if progress.is_empty() {
                    String::new()
                } else {
                    format!(": {progress}")
                }
            );
        }
    }
    Ok(())
}

/// End the machine's QEMU at once, without a clean exit. A CHD disk's
/// changes are not folded back into the image (they stay in its `.diff.chd`),
/// and the guest gets no chance to sync its disks. For a machine that does
/// not answer `stop`.
pub fn force_stop(dir: &Path) -> Result<()> {
    let record = read(dir)?;
    if record.control_socket.is_some() {
        return force_stop_private(dir, &record);
    }
    // The lock alone does not say QEMU is up: an edit command holds it too.
    // A live runner (the record's pid) does. The runner reaps QEMU just
    // before it exits, so a kill landing in that instant could reach a reused
    // pid; the window is the runner's last microseconds.
    if !is_locked(dir)? || !process_alive(record.pid) {
        return Err("the machine is not running".into());
    }
    if record.qemu_pid == 0 {
        return Err("this machine's run record does not name QEMU's process (an older origami started it); use stop".into());
    }
    origami_machine::control::note_stop(dir, "force");
    kill(record.qemu_pid)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while is_locked(dir)? {
        if Instant::now() >= deadline {
            return Err("QEMU was killed but its runner has not exited after 30 seconds".into());
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn force_stop_private(dir: &Path, record: &Record) -> Result<()> {
    if !is_locked(dir)? {
        return Err("the machine is not running".into());
    }
    let path = record
        .control_socket
        .as_deref()
        .ok_or("private control socket is missing")?;
    let mut client =
        origami_protocol::Client::connect_unix_peer(path, record.pid, COMMAND_TIMEOUT)?;
    origami_machine::control::note_stop(dir, "force");
    client.call_data(&origami_protocol::Request::Stop {
        clean: false,
        timeout: None,
    })?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while is_locked(dir)? {
        if Instant::now() >= deadline {
            return Err("the private runner has not exited after 30 seconds".into());
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn force_stop_private(_dir: &Path, _record: &Record) -> Result<()> {
    Err("private force stop is unavailable on this platform".into())
}

#[cfg(unix)]
pub(crate) fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
    (r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)) && !zombie(pid)
}

/// A process that has exited but whose parent has not reaped it, which a
/// container without an init leaves behind when the runner is killed.
#[cfg(unix)]
fn zombie(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            stat.rsplit_once(") ")
                .map(|(_, rest)| rest.starts_with('Z'))
        })
        .unwrap_or(false)
}

/// A pid reused by another process reads as alive; the record has no start time to tell them apart.
#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: the handle is checked, waited on without blocking and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        alive
    }
}

#[cfg(unix)]
pub(crate) fn kill(pid: u32) -> Result<()> {
    // SAFETY: kill(2) takes no pointers; the caller checked the runner lives.
    if unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) } != 0 {
        let error = io::Error::last_os_error();
        // Already gone: the stop has happened.
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error.into());
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn kill(pid: u32) -> Result<()> {
    // taskkill reports on stdout, which would land in `origami stop`'s own.
    let output = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .output()?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("taskkill exited with {}: {}", output.status, said.trim()).into());
    }
    Ok(())
}

/// Reset the guest as its reset button would, leaving QEMU running.
pub fn reset(dir: &Path) -> Result<()> {
    let record = read(dir)?;
    verified_qmp(&record)?.execute(&qmp::system_reset {})?;
    Ok(())
}

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const NOTE_INTERVAL: Duration = Duration::from_secs(30);

/// The last non-empty line the runner log gained after `start`: QEMU's
/// progress report from a fold, when one is running.
fn last_line_since(path: &Path, start: u64) -> String {
    let text = fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(text.get(start as usize..).unwrap_or_default());
    let last = text
        .split(['\n', '\r'])
        .rfind(|line| !line.trim().is_empty())
        .unwrap_or_default();
    last.trim().to_string()
}

/// Copy this process's standard streams to and from QEMU's own console
/// chardev, for a machine whose runner is gone. Nothing else shares it.
pub fn console_direct(record: &Record) -> Result<()> {
    let stream = if let Some(path) = &record.engine_socket {
        Stream::connect_unix(path, Duration::from_secs(2))?
    } else {
        let port = if record.engine_console != 0 {
            record.engine_console
        } else {
            record.console_port
        };
        let address = SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port);
        Stream::Tcp(TcpStream::connect(address)?)
    };
    let mut input = stream.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin(), &mut input);
    });
    show_console(stream, &mut io::stdout())?;
    Ok(())
}

/// Copy the console to `out` until it ends. QEMU drops what nobody reads, so a
/// stopped terminal misses output, which `logs/` still has, and holds up nothing.
fn show_console(
    mut from: impl io::Read + Send + 'static,
    out: &mut impl io::Write,
) -> io::Result<()> {
    let (send, chunks) = std::sync::mpsc::sync_channel(128);
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            let read = from.read(&mut buf).map(|n| buf[..n].to_vec());
            let last = read.as_ref().map_or(true, Vec::is_empty);
            if last {
                let _ = send.send(read);
                return;
            }
            let _ = send.try_send(read);
        }
    });
    for chunk in chunks {
        let chunk = chunk?;
        out.write_all(&chunk)?;
        out.flush()?;
    }
    Ok(())
}

/// Connect to the console of the machine running from `dir`.
pub fn connect_console(dir: &Path) -> Result<Console> {
    let record = read(dir).map_err(|error| {
        if error
            .downcast_ref::<io::Error>()
            .is_some_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            "install commands require a background run; start with origami run -m DIR -d".into()
        } else {
            error
        }
    })?;
    verified_qmp(&record)?;
    Console::open(&record)
}

#[cfg(all(test, unix))]
pub(crate) mod private_qmp_tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};

    #[test]
    fn a_stopped_terminal_does_not_hold_up_the_guest() {
        struct Stopped(std::sync::mpsc::Receiver<()>);
        impl Write for Stopped {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let _ = self.0.recv();
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (_stopped, wait) = std::sync::mpsc::channel();
        let (mut guest, console) = UnixStream::pair().unwrap();
        std::thread::spawn(move || show_console(console, &mut Stopped(wait)));
        guest
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        guest.write_all(&vec![b'x'; 4 << 20]).unwrap();
    }

    #[test]
    fn private_force_stop_does_not_signal_a_stale_recorded_child() {
        use origami_machine::control::{lock_for_edit, write};
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(dir.path(), "test").unwrap();
        let mut unrelated = Command::new("sleep").arg("30").spawn().unwrap();
        write(
            dir.path(),
            &Record {
                pid: std::process::id(),
                qemu_pid: unrelated.id(),
                qmp_socket: Some(dir.path().join("qmp")),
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

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn private_force_stop_uses_the_runner_control_socket() {
        use origami_machine::control::{lock_for_edit, write};
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_for_edit(dir.path(), "test").unwrap();
        let path = dir.path().join("control");
        let listener = UnixListener::bind(&path).unwrap();
        write(
            dir.path(),
            &Record {
                pid: std::process::id(),
                qemu_pid: u32::MAX,
                qmp_socket: Some(dir.path().join("qmp")),
                control_socket: Some(path),
                ..Default::default()
            },
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = origami_protocol::HttpReader::new(stream.try_clone().unwrap());
            let req = reader.read_request().unwrap().unwrap();
            assert_eq!(req.method, "POST");
            assert_eq!(req.path, "/v1/lifecycle/stop");
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["clean"], false);
            origami_protocol::write_response(
                &mut stream,
                200,
                "application/json",
                br#"{"ok":true}"#,
            )
            .unwrap();
            tx.send(()).unwrap();
        });
        let path = dir.path().to_owned();
        let worker = std::thread::spawn(move || force_stop(&path));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(lock);
        assert!(worker.join().unwrap().is_ok());
        server.join().unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn private_force_stop_rejects_an_unidentified_control_peer() {
        use origami_machine::control::{lock_for_edit, write};
        let dir = tempfile::tempdir().unwrap();
        let _lock = lock_for_edit(dir.path(), "test").unwrap();
        let path = dir.path().join("control");
        let _listener = UnixListener::bind(&path).unwrap();
        write(
            dir.path(),
            &Record {
                pid: std::process::id().wrapping_add(1),
                control_socket: Some(path),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(force_stop(dir.path()).is_err());
    }

    #[test]
    fn host_audio_mute_targets_the_named_backend_over_qmp() {
        use std::io::{BufRead, BufReader};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qmp");
        let listener = UnixListener::bind(&path).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11,\"minor\":1,\"micro\":90},\"package\":\"\"},\"capabilities\":[]}}\n").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            stream.write_all(b"{\"return\":{}}\n").unwrap();
            line.clear();
            reader.read_line(&mut line).unwrap();
            stream
                .write_all(b"{\"return\":{\"name\":\"test\"}}\n")
                .unwrap();
            for (muted, reply) in [
                (true, r#"{"return":{}}"#),
                (
                    false,
                    r#"{"error":{"class":"GenericError","desc":"mute failed"}}"#,
                ),
            ] {
                line.clear();
                reader.read_line(&mut line).unwrap();
                let command: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(command["execute"], "qom-set");
                assert_eq!(command["arguments"]["path"], "/audiodevs/hostaudio");
                assert_eq!(command["arguments"]["property"], "muted");
                assert_eq!(command["arguments"]["value"], muted);
                writeln!(stream, "{reply}").unwrap();
            }
        });
        let record = Record {
            name: "test".into(),
            qmp_socket: Some(path),
            ..Default::default()
        };
        let mut qmp = verified_qmp(&record).unwrap();
        set_host_audio_muted(&mut qmp, true).unwrap();
        assert!(set_host_audio_muted(&mut qmp, false).is_err());
        worker.join().unwrap();
    }

    /// With no runner to ask, one quit goes over QMP; a failed ask is not repeated.
    #[test]
    fn a_quit_that_fails_over_qmp_is_not_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let connections = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = connections.clone();
        let (server, quits) = quit_server(dir.path(), move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            false
        });
        let machine = dir.path().to_owned();
        let worker = std::thread::spawn(move || stop(&machine));
        // The wait outlasts the 200 ms poll several times over.
        std::thread::sleep(Duration::from_millis(1200));
        drop(lock);
        worker.join().unwrap().unwrap();
        server.join().unwrap();
        assert!(quits.try_recv().is_err());
        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn clean_stop_stays_connected_until_qemu_takes_the_quit() {
        let dir = tempfile::tempdir().unwrap();
        let lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let (server, quits) = quit_server_after(dir.path(), Duration::from_millis(150), || true);
        let machine = dir.path().to_owned();
        let worker = std::thread::spawn(move || stop(&machine));
        let delivered = quits.recv_timeout(Duration::from_secs(2)).is_ok();
        drop(lock);
        let result = worker.join().unwrap();
        server.join().unwrap();
        assert!(delivered, "QEMU dropped a quit its client hung up on");
        assert!(result.is_ok());
    }

    /// QEMU behind a QMP socket that takes one client: each connection is
    /// served to its end before the next is accepted. A quit frees the lock.
    struct OneClientQemu {
        connections: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        quits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        done: std::sync::Arc<std::sync::atomic::AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    }

    impl OneClientQemu {
        fn start(dir: &Path, lock: Option<origami_machine::control::EditLock>) -> Self {
            use std::io::{BufRead, BufReader};
            use std::sync::atomic::Ordering::SeqCst;
            use std::sync::atomic::{AtomicBool, AtomicUsize};
            use std::sync::Arc;
            let listener = UnixListener::bind(dir.join("qmp")).unwrap();
            listener.set_nonblocking(true).unwrap();
            let connections = Arc::new(AtomicUsize::new(0));
            let quits = Arc::new(AtomicUsize::new(0));
            let done = Arc::new(AtomicBool::new(false));
            let thread = {
                let (connections, quits, done) = (connections.clone(), quits.clone(), done.clone());
                let mut lock = lock;
                std::thread::spawn(move || {
                    while !done.load(SeqCst) {
                        let Ok((mut stream, _)) = listener.accept() else {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        };
                        connections.fetch_add(1, SeqCst);
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_millis(50)))
                            .unwrap();
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let greeting = b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11,\"minor\":1,\"micro\":0},\"package\":\"\"},\"capabilities\":[]}}\n";
                        if stream.write_all(greeting).is_err() {
                            continue;
                        }
                        let mut line = String::new();
                        while !done.load(SeqCst) {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) => break,
                                Ok(_) => {}
                                Err(_) => continue,
                            }
                            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                            let reply = match request["execute"].as_str().unwrap() {
                                "query-name" => r#"{"return":{"name":"expected"}}"#,
                                "quit" => {
                                    quits.fetch_add(1, SeqCst);
                                    drop(lock.take());
                                    r#"{"return":{}}"#
                                }
                                _ => r#"{"return":{}}"#,
                            };
                            if writeln!(stream, "{reply}").is_err() {
                                break;
                            }
                        }
                    }
                })
            };
            Self {
                connections,
                quits,
                done,
                thread,
            }
        }

        /// Stop serving; how many clients connected and how many quits came.
        fn finish(self) -> (usize, usize) {
            use std::sync::atomic::Ordering::SeqCst;
            self.done.store(true, SeqCst);
            self.thread.join().unwrap();
            (self.connections.load(SeqCst), self.quits.load(SeqCst))
        }
    }

    /// What a fake runner does with a stop.
    enum Stopping {
        /// Quit QEMU over the QMP connection it holds, and say so.
        Quit,
        /// Quit, let go of QMP, and reply only after the delay.
        QuitThenReplyAfter(Duration),
        /// Say the quit could not be sent.
        Fail(&'static str),
    }

    /// A runner's control socket that counts the stops it is told.
    struct FakeRunner {
        held: std::sync::Mutex<Option<Qmp>>,
        stops: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        how: Stopping,
    }

    impl FakeRunner {
        fn new(held: Option<Qmp>, how: Stopping) -> Self {
            Self {
                held: std::sync::Mutex::new(held),
                stops: Default::default(),
                how,
            }
        }
    }

    impl origami_protocol::Handler for FakeRunner {
        fn engine(&self) -> String {
            "fake".into()
        }

        fn handle(
            &self,
            _: &origami_protocol::Conn,
            request: origami_protocol::Request,
        ) -> origami_protocol::Outcome {
            use origami_protocol::{ErrorKind, Outcome, Reply};
            let origami_protocol::Request::Stop { clean: true, .. } = request else {
                panic!("unexpected request {request:?}");
            };
            self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut held = self.held.lock().unwrap();
            match &self.how {
                Stopping::Quit => {
                    send_quit(held.as_mut().unwrap()).unwrap();
                    Outcome::Reply(Reply::ok())
                }
                Stopping::QuitThenReplyAfter(delay) => {
                    send_quit(held.as_mut().unwrap()).unwrap();
                    drop(held.take());
                    std::thread::sleep(*delay);
                    Outcome::Reply(Reply::ok())
                }
                Stopping::Fail(message) => Outcome::Reply(Reply::err(ErrorKind::Engine, *message)),
            }
        }
    }

    /// A machine whose runner serves `how` on a control socket in `dir`, which
    /// is made private as a control socket's directory must be.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn runner_of(
        dir: &Path,
        record: &Record,
        held: Option<Qmp>,
        how: Stopping,
    ) -> (
        origami_protocol::Server,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let runner = std::sync::Arc::new(FakeRunner::new(held, how));
        let stops = runner.stops.clone();
        let server =
            origami_protocol::Server::bind_unix(record.control_socket.as_ref().unwrap(), runner)
                .unwrap();
        (server, stops)
    }

    /// The record of a machine "expected" whose QMP is `qmp` in `dir`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn private_record(dir: &Path) -> Record {
        let record = Record {
            pid: std::process::id(),
            qemu_pid: std::process::id(),
            name: "expected".into(),
            qmp_socket: Some(dir.join("qmp")),
            control_socket: Some(dir.join("control")),
            ..Default::default()
        };
        origami_machine::control::write(dir, &record).unwrap();
        record
    }

    /// Run `stop_within` on another thread; its result, or None if it is
    /// still stuck after `wait`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn stop_in_thread(dir: &Path, reply: Duration, wait: Duration) -> Option<Result<()>> {
        let machine = dir.to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || drop(tx.send(stop_within(&machine, reply))));
        rx.recv_timeout(wait).ok()
    }

    /// An iris machine's runner, slow to answer as on a loaded host. A stop
    /// lets go of the machine lock, as the runner's exit would.
    struct SlowRunner(std::sync::Mutex<Option<origami_machine::control::EditLock>>);

    impl origami_protocol::Handler for SlowRunner {
        fn engine(&self) -> String {
            std::thread::sleep(Duration::from_secs(3));
            "iris".into()
        }

        fn handle(
            &self,
            _: &origami_protocol::Conn,
            _: origami_protocol::Request,
        ) -> origami_protocol::Outcome {
            drop(self.0.lock().unwrap().take());
            origami_protocol::Outcome::Reply(origami_protocol::Reply::ok())
        }
    }

    #[test]
    fn a_slow_runner_without_qmp_is_still_sent_the_stop() {
        let dir = tempfile::tempdir().unwrap();
        let lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let runner = std::sync::Arc::new(SlowRunner(std::sync::Mutex::new(Some(lock))));
        let server = origami_protocol::Server::bind("127.0.0.1:0", runner).unwrap();
        let record = Record {
            control_port: server.local_addr().port(),
            ..Default::default()
        };
        origami_machine::control::write(dir.path(), &record).unwrap();
        let machine = dir.path().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || drop(tx.send(stop(&machine))));
        rx.recv_timeout(Duration::from_secs(15))
            .expect("the stop was never sent")
            .unwrap();
    }

    /// The runner's client holds the single-client QMP socket, so a second
    /// client never gets a greeting: the stop must go through the runner.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_stop_while_the_runner_holds_qmp_is_one_quit_through_the_runner() {
        let dir = tempfile::tempdir().unwrap();
        let lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let qemu = OneClientQemu::start(dir.path(), Some(lock));
        let record = private_record(dir.path());
        let held = verified_qmp(&record).unwrap();
        let (mut runner, _) = runner_of(dir.path(), &record, Some(held), Stopping::Quit);
        let stopped = stop_in_thread(dir.path(), COMMAND_TIMEOUT, Duration::from_secs(5));
        runner.shutdown();
        let (connections, quits) = qemu.finish();
        stopped
            .expect("stop could not reach QEMU")
            .expect("stop failed");
        assert_eq!((connections, quits), (1, 1));
    }

    /// A runner whose quit failed says so, and a stop reports that at once
    /// rather than waiting on a lock that nothing will release.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_quit_the_runner_could_not_send_is_returned_to_the_stop() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let record = private_record(dir.path());
        let (mut runner, stops) = runner_of(
            dir.path(),
            &record,
            None,
            Stopping::Fail("could not ask the machine to quit: boom"),
        );
        let stopped = stop_in_thread(dir.path(), COMMAND_TIMEOUT, Duration::from_secs(5));
        runner.shutdown();
        let error = stopped.expect("stop waited on the lock").unwrap_err();
        assert!(error.to_string().contains("boom"), "{error}");
        assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Once the runner has the stop, a late reply is not a reason to quit
    /// QEMU a second time, nor to say the stop failed while the machine stops.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_late_reply_from_the_runner_does_not_become_a_second_quit() {
        let dir = tempfile::tempdir().unwrap();
        let lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let qemu = OneClientQemu::start(dir.path(), Some(lock));
        let record = private_record(dir.path());
        let held = verified_qmp(&record).unwrap();
        let slow = Stopping::QuitThenReplyAfter(Duration::from_millis(2500));
        let (mut runner, _) = runner_of(dir.path(), &record, Some(held), slow);
        let stopped = stop_in_thread(
            dir.path(),
            Duration::from_millis(500),
            Duration::from_secs(10),
        );
        runner.shutdown();
        let (connections, quits) = qemu.finish();
        stopped
            .expect("stop never returned")
            .expect("stop failed though the machine stopped");
        assert_eq!((connections, quits), (1, 1));
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_start_is_refused_while_the_recorded_qemu_still_answers() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        private_record(dir.path());
        let qemu = OneClientQemu::start(dir.path(), None);
        let error = refuse_orphan(dir.path()).unwrap_err().to_string();
        assert!(error.contains("without its runner"), "{error}");
        qemu.finish();
        std::fs::remove_file(dir.path().join("qmp")).unwrap();
        refuse_orphan(dir.path()).unwrap();
    }

    /// QEMU that took the quit may close on it with a reset, not a clean end of stream.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_quit_whose_connection_is_reset_was_taken() {
        use std::io::{BufRead, BufReader};
        let dir = tempfile::tempdir().unwrap();
        let _lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let record = private_record(dir.path());
        let listener = UnixListener::bind(dir.path().join("qmp")).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11,\"minor\":1,\"micro\":0},\"package\":\"\"},\"capabilities\":[]}}\n").unwrap();
            let mut line = String::new();
            for reply in [r#"{"return":{}}"#, r#"{"return":{"name":"expected"}}"#] {
                line.clear();
                reader.read_line(&mut line).unwrap();
                writeln!(stream, "{reply}").unwrap();
            }
            // Closing with the quit unread resets the client's connection.
            std::thread::sleep(Duration::from_millis(300));
        });
        let mut qmp = verified_qmp(&record).unwrap();
        let result = send_quit(&mut qmp);
        server.join().unwrap();
        assert!(result.is_ok(), "{result:?}");
    }

    /// A control socket owned by another process is not the record's runner:
    /// it is sent no stop, and the machine is quit over QMP.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_control_socket_of_another_process_is_sent_no_stop() {
        let dir = tempfile::tempdir().unwrap();
        let lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let (server, quits) = quit_server(dir.path(), || true);
        let mut record = private_record(dir.path());
        record.pid = std::process::id().wrapping_add(1);
        origami_machine::control::write(dir.path(), &record).unwrap();
        let (mut runner, stops) = runner_of(dir.path(), &record, None, Stopping::Fail("unused"));
        let machine = dir.path().to_owned();
        let worker = std::thread::spawn(move || stop(&machine));
        let quit = quits.recv_timeout(Duration::from_secs(5)).is_ok();
        drop(lock);
        let result = worker.join().unwrap();
        server.join().unwrap();
        runner.shutdown();
        assert!(quit, "the machine was not quit over QMP");
        assert!(result.is_ok());
        assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// A restarted machine listens on the same private path under another
    /// process, and the machine's name can match: the old stop must not quit it.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_stop_does_not_quit_a_qemu_the_record_does_not_name() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = origami_machine::control::lock_for_edit(dir.path(), "test").unwrap();
        let qemu = OneClientQemu::start(dir.path(), None);
        let mut record = private_record(dir.path());
        record.control_socket = None;
        record.qemu_pid = std::process::id().wrapping_add(1);
        origami_machine::control::write(dir.path(), &record).unwrap();
        let stopped = stop_in_thread(dir.path(), COMMAND_TIMEOUT, Duration::from_secs(5));
        let (_, quits) = qemu.finish();
        assert!(stopped.expect("stop waited on the other run").is_err());
        assert_eq!(quits, 0);
    }

    /// A private QMP endpoint for the machine "expected" in `dir` that drops
    /// each connection until `serve` says otherwise, then reports a quit.
    fn quit_server(
        dir: &Path,
        serve: impl FnMut() -> bool + Send + 'static,
    ) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
        quit_server_after(dir, Duration::ZERO, serve)
    }

    /// As `quit_server`, but QEMU's main loop takes `busy` to reach the quit,
    /// and drops it if the client has hung up by then, as QEMU does.
    pub(crate) fn quit_server_after(
        dir: &Path,
        busy: Duration,
        mut serve: impl FnMut() -> bool + Send + 'static,
    ) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
        use std::io::{BufRead, BufReader};
        let path = dir.join("qmp");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        origami_machine::control::write(
            dir,
            &Record {
                pid: std::process::id(),
                qemu_pid: std::process::id(),
                name: "expected".into(),
                qmp_socket: Some(path),
                ..Default::default()
            },
        )
        .unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                if !serve() {
                    continue;
                }
                // macOS hands out accepted sockets non-blocking like the listener.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                stream.write_all(b"{\"QMP\":{\"version\":{\"qemu\":{\"major\":11,\"minor\":1,\"micro\":0},\"package\":\"\"},\"capabilities\":[]}}\n").unwrap();
                let mut line = String::new();
                for (command, reply) in [
                    ("qmp_capabilities", r#"{"return":{}}"#),
                    ("query-name", r#"{"return":{"name":"expected"}}"#),
                ] {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    assert_eq!(request["execute"], command);
                    writeln!(stream, "{reply}").unwrap();
                }
                line.clear();
                // A client that sees the machine restarted hangs up without quitting.
                if reader.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["execute"], "quit");
                if !busy.is_zero() {
                    std::thread::sleep(busy);
                    stream
                        .set_read_timeout(Some(Duration::from_millis(20)))
                        .unwrap();
                    if matches!(reader.read_line(&mut line), Ok(0)) {
                        return;
                    }
                    writeln!(stream, r#"{{"return":{{}}}}"#).unwrap();
                }
                ready_tx.send(()).unwrap();
                return;
            }
        });
        (server, ready_rx)
    }

    #[test]
    fn qmp_uses_the_explicit_unix_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qmp");
        let listener = UnixListener::bind(&path).unwrap();
        let record = Record {
            qmp_socket: Some(path),
            ..Default::default()
        };
        let mut stream = connect(&record, Duration::from_secs(1)).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        stream.write_all(b"qmp").unwrap();
        let mut got = [0; 3];
        std::io::Read::read_exact(&mut peer, &mut got).unwrap();
        assert_eq!(&got, b"qmp");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QMP endpoint that answers one connection from a script.
    #[cfg(unix)]
    fn scripted_qmp(
        dir: &Path,
        script: &'static [(&str, &str)],
    ) -> (Record, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, Write};
        let path = dir.join("qmp");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let record = Record {
            name: "m".into(),
            qmp_socket: Some(path),
            ..Default::default()
        };
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"{\"QMP\":{}}\n").unwrap();
            let mut seen = Vec::new();
            let handshake = [
                ("qmp_capabilities", r#"{"return":{}}"#),
                ("query-name", r#"{"return":{"name":"m"}}"#),
            ];
            let mut line = String::new();
            for (command, reply) in handshake.iter().chain(script) {
                line.clear();
                reader.read_line(&mut line).unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["execute"], *command);
                seen.push(line.trim().to_owned());
                writeln!(stream, "{reply}").unwrap();
            }
            line.clear();
            assert_eq!(reader.read_line(&mut line).unwrap(), 0, "also sent {line}");
            seen
        });
        (record, server)
    }

    #[cfg(unix)]
    const GDB_CHARDEV: &str =
        r#"{"return":[{"label":"gdb","filename":"disconnected:tcp:127.0.0.1:4321,server=on"}]}"#;

    #[cfg(unix)]
    #[test]
    fn a_running_machine_gets_a_loopback_gdb_stub() {
        let dir = tempfile::tempdir().unwrap();
        let (record, server) = scripted_qmp(
            dir.path(),
            &[
                ("query-chardev", r#"{"return":[]}"#),
                ("human-monitor-command", r#"{"return":""}"#),
                ("query-chardev", GDB_CHARDEV),
            ],
        );
        assert_eq!(gdb_stub(&record).unwrap(), 4321);
        let seen = server.join().unwrap();
        assert!(seen[3].contains("gdbserver tcp:127.0.0.1:0"), "{}", seen[3]);
    }

    /// Opening again would drop an attached gdb and move the port.
    #[cfg(unix)]
    #[test]
    fn an_open_gdb_stub_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let (record, server) = scripted_qmp(dir.path(), &[("query-chardev", GDB_CHARDEV)]);
        assert_eq!(gdb_stub(&record).unwrap(), 4321);
        server.join().unwrap();
    }

    #[test]
    fn a_qmp_connection_sends_each_write_at_once() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let record = Record {
            qmp_port: listener.local_addr().unwrap().port(),
            ..Default::default()
        };
        match connect(&record, Duration::from_secs(1)).unwrap() {
            Stream::Tcp(stream) => assert!(stream.nodelay().unwrap()),
            #[cfg(any(unix, windows))]
            Stream::Unix(_) => panic!("TCP QMP used a Unix socket"),
        }
    }
}

#[cfg(test)]
mod starting_tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::net::TcpListener;

    /// A QEMU whose main loop is busy answers its first command late. The
    /// start probe waits for that reply, as it waits for any command.
    #[test]
    fn a_greeted_qemu_gets_the_command_timeout_for_its_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let record = Record {
            qmp_port: listener.local_addr().unwrap().port(),
            name: "slow".into(),
            ..Default::default()
        };
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            writeln!(stream, r#"{{"QMP":{{"version":{{"qemu":{{"major":10,"minor":0,"micro":0}},"package":""}},"capabilities":[]}}}}"#).unwrap();
            let reader = std::io::BufReader::new(stream.try_clone().unwrap());
            for line in reader.lines().map_while(|line| line.ok()) {
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                if request["execute"] == "query-name" {
                    std::thread::sleep(PROBE_TIMEOUT + Duration::from_secs(1));
                    writeln!(stream, r#"{{"return":{{"name":"slow"}}}}"#).unwrap();
                } else {
                    writeln!(stream, r#"{{"return":{{}}}}"#).unwrap();
                }
            }
        });
        assert!(verified_qmp_starting(&record).is_ok());
        server.join().unwrap();
    }
}
