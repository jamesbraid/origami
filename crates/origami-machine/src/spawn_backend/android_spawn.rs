//! Children on Android come from the app's spawn service (SpawnService.kt), since a fork here can
//! hang in the arm64 translator. The wire format is in dev/development.md, "Starting child processes".

use crate::supervisor::{ChildIo, Io};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};
use std::time::{Duration, Instant};

/// How a child (the runner) learns the socket. The app's own process is told with [`set_service`]
/// instead: its translated code has an environment copy that `Os.setenv` does not reach.
pub const SERVICE_ENV: &str = "ORIGAMI_SPAWN_SERVICE";

static SERVICE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Name the app's spawn service. Every child started from here on is told it too.
pub fn set_service(path: PathBuf) {
    *SERVICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
}

fn service() -> io::Result<PathBuf> {
    let set = SERVICE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    set.or_else(|| std::env::var_os(SERVICE_ENV).map(PathBuf::from))
        .ok_or_else(|| {
            io::Error::other(format!(
                "the app's spawn service is not running (no {SERVICE_ENV}), so no program can be started"
            ))
        })
}

const MAGIC: &[u8; 4] = b"OSP1";

/// How long the service gets to take a request and say it started the child. That is a fork and
/// an exec, not the program's own start, so a service that is silent for this long is dead.
const REPLY_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(400)
} else {
    Duration::from_secs(30)
};
const KILL: u8 = b'K';

/// A child the service started.
pub struct RemoteChild {
    control: UnixStream,
    pid: u32,
    tied: bool,
    status: Option<ExitStatus>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// The request body for `command`, run with the environment this process would give it.
fn encode(command: &Command, service: &Path, tied: bool, kinds: [u8; 3]) -> Vec<u8> {
    let mut env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    env.insert(SERVICE_ENV.into(), service.into());
    encode_in(command, env, tied, kinds)
}

fn encode_in(
    command: &Command,
    mut env: BTreeMap<OsString, OsString>,
    tied: bool,
    kinds: [u8; 3],
) -> Vec<u8> {
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => env.insert(key.to_owned(), value.to_owned()),
            None => env.remove(key),
        };
    }
    let mut out = vec![u8::from(tied)];
    put_bytes(&mut out, command.get_program().as_bytes());
    let args: Vec<&OsStr> = command.get_args().collect();
    out.extend_from_slice(&(args.len() as u32).to_be_bytes());
    for arg in args {
        put_bytes(&mut out, arg.as_bytes());
    }
    out.extend_from_slice(&(env.len() as u32).to_be_bytes());
    for (key, value) in &env {
        put_bytes(&mut out, key.as_bytes());
        put_bytes(&mut out, value.as_bytes());
    }
    match command.get_current_dir() {
        Some(dir) => {
            out.push(1);
            put_bytes(&mut out, dir.as_os_str().as_bytes());
        }
        None => out.push(0),
    }
    out.extend_from_slice(&kinds);
    out
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe2 returned two new descriptors that nothing else owns.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// What the child gets for one stream, and what this side keeps.
struct Stream {
    child: Option<OwnedFd>,
    ours: Option<OwnedFd>,
}

fn stream(io: Io, standard: RawFd, child_reads: bool) -> io::Result<Stream> {
    Ok(match io {
        Io::Null => Stream {
            child: None,
            ours: None,
        },
        Io::Pipe => {
            let (read, write) = pipe()?;
            if child_reads {
                Stream {
                    child: Some(read),
                    ours: Some(write),
                }
            } else {
                Stream {
                    child: Some(write),
                    ours: Some(read),
                }
            }
        }
        // The child gets what this process has, as a child of std's `Command` would.
        Io::Inherit => {
            // SAFETY: the standard descriptors are open for this process's life; the borrow ends here.
            let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(standard) };
            Stream {
                child: Some(borrowed.try_clone_to_owned()?),
                ours: None,
            }
        }
        Io::File(file) => Stream {
            child: Some(file.into()),
            ours: None,
        },
    })
}

fn send_with_descriptors(socket: &UnixStream, data: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let mut sent = 0;
    let mut pending = fds;
    while sent < data.len() || !pending.is_empty() {
        let mut iov = libc::iovec {
            iov_base: data[sent..].as_ptr() as *mut _,
            iov_len: data.len() - sent,
        };
        // SAFETY: only size arithmetic.
        let space = unsafe { libc::CMSG_SPACE(std::mem::size_of_val(pending) as u32) } as usize;
        let mut control = vec![0u64; space.div_ceil(8)];
        // SAFETY: an all-zero msghdr is valid, and every pointer set below outlives the call.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        if !pending.is_empty() {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = space as _;
            // SAFETY: the control buffer is sized by CMSG_SPACE for these descriptors.
            unsafe {
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of_val(pending) as u32) as _;
                std::ptr::copy_nonoverlapping(
                    pending.as_ptr(),
                    libc::CMSG_DATA(header).cast(),
                    pending.len(),
                );
            }
        }
        // SAFETY: `message` points at live buffers for the call.
        let count = unsafe { libc::sendmsg(socket.as_raw_fd(), &message, libc::MSG_NOSIGNAL) };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        sent += count as usize;
        // The descriptors travel with the first bytes only.
        pending = &[];
    }
    Ok(())
}

/// Connect, giving up after `limit`: a service whose backlog is full leaves a plain `connect` waiting.
fn connect_within(path: &Path, limit: Duration) -> io::Result<UnixStream> {
    let name = path.as_os_str().as_bytes();
    // SAFETY: an all-zero sockaddr_un is valid.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if name.contains(&0) || name.len() >= address.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid socket path",
        ));
    }
    address.sun_family = libc::AF_UNIX as _;
    for (out, byte) in address.sun_path.iter_mut().zip(name) {
        *out = *byte as _;
    }
    // SAFETY: a plain socket call; the descriptor is owned at once.
    let socket = unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        OwnedFd::from_raw_fd(fd)
    };
    let end = Instant::now() + limit;
    loop {
        // SAFETY: `address` is a filled sockaddr_un of the size given.
        let status = unsafe {
            libc::connect(
                socket.as_raw_fd(),
                (&raw const address).cast(),
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            )
        };
        if status == 0 {
            break;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EAGAIN | libc::EINTR) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Some(libc::EAGAIN | libc::EINTR) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the service's backlog stayed full",
                ))
            }
            _ => return Err(error),
        }
    }
    let stream = UnixStream::from(socket);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn read_reply(socket: &mut UnixStream) -> io::Result<u32> {
    let mut head = [0u8; 1];
    socket.read_exact(&mut head)?;
    let mut number = [0u8; 4];
    socket.read_exact(&mut number)?;
    let number = i32::from_be_bytes(number);
    if head[0] == 0 {
        return Ok(number as u32);
    }
    let mut length = [0u8; 2];
    socket.read_exact(&mut length)?;
    let mut message = vec![0u8; u16::from_be_bytes(length) as usize];
    socket.read_exact(&mut message)?;
    let message = String::from_utf8_lossy(&message).into_owned();
    Err(if number > 0 {
        io::Error::from_raw_os_error(number)
    } else {
        io::Error::other(message)
    })
}

/// Start `command` through the app's spawn service. There is no other way to start a child on
/// Android, so a missing service is an error and not a reason to fork here.
pub fn spawn(command: &Command, io: ChildIo, tied: bool) -> io::Result<RemoteChild> {
    let path = service()?;
    let stdin = stream(io.stdin, 0, true)?;
    let stdout = stream(io.stdout, 1, false)?;
    let stderr = stream(io.stderr, 2, false)?;
    let kinds = [&stdin, &stdout, &stderr].map(|s| u8::from(s.child.is_some()));
    let given: Vec<RawFd> = [&stdin, &stdout, &stderr]
        .iter()
        .filter_map(|s| s.child.as_ref().map(AsRawFd::as_raw_fd))
        .collect();
    let body = encode(command, &path, tied, kinds);
    let mut socket = connect_within(&path, REPLY_TIMEOUT).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "the app's spawn service did not answer at {}: {error}",
                path.display()
            ),
        )
    })?;
    let silent = |error: io::Error| match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "the app's spawn service at {} did not answer within {} s",
                path.display(),
                REPLY_TIMEOUT.as_secs_f32().ceil()
            ),
        ),
        _ => error,
    };
    socket.set_write_timeout(Some(REPLY_TIMEOUT))?;
    socket.set_read_timeout(Some(REPLY_TIMEOUT))?;
    let mut head = MAGIC.to_vec();
    head.extend_from_slice(&(body.len() as u32).to_be_bytes());
    send_with_descriptors(&socket, &head, &given).map_err(silent)?;
    send_with_descriptors(&socket, &body, &[]).map_err(silent)?;
    // The child holds its ends now; keeping ours would stop its pipes from ever ending.
    drop((stdin.child, stdout.child, stderr.child));
    let pid = read_reply(&mut socket).map_err(silent)?;
    // A child may run for as long as it likes: only its start is bounded.
    socket.set_write_timeout(None)?;
    socket.set_read_timeout(None)?;
    Ok(RemoteChild {
        control: socket,
        pid,
        tied,
        status: None,
        stdin: stdin.ours.map(ChildStdin::from),
        stdout: stdout.ours.map(ChildStdout::from),
        stderr: stderr.ours.map(ChildStderr::from),
    })
}

/// Java reports an exit as its code, or 128 plus the signal that ended the process; the two meet
/// at codes above 128, which a child here does not exit with.
fn status_of(value: i32) -> ExitStatus {
    match value {
        129..=192 => ExitStatus::from_raw(value - 128),
        _ => ExitStatus::from_raw((value & 0xff) << 8),
    }
}

impl RemoteChild {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn take_pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>) {
        (self.stdin.take(), self.stdout.take())
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.stderr.take()
    }

    pub fn kill(&mut self) -> io::Result<()> {
        if self.status.is_some() {
            return Ok(());
        }
        let byte = [KILL];
        // SAFETY: a one-byte write from a live buffer; a service that is gone is a child that is.
        // It never waits: a service that stopped reading must not hold a caller that kills.
        let sent = unsafe {
            libc::send(
                self.control.as_raw_fd(),
                byte.as_ptr().cast(),
                1,
                libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT,
            )
        };
        match sent {
            -1 if io::Error::last_os_error().kind() != io::ErrorKind::BrokenPipe => {
                Err(io::Error::last_os_error())
            }
            _ => Ok(()),
        }
    }

    fn receive(&mut self, flags: i32) -> io::Result<Option<ExitStatus>> {
        let mut value = [0u8; 4];
        let mut have = 0;
        while have < 4 {
            // SAFETY: the buffer has `4 - have` bytes free.
            let count = unsafe {
                libc::recv(
                    self.control.as_raw_fd(),
                    value[have..].as_mut_ptr().cast(),
                    4 - have,
                    flags,
                )
            };
            match count {
                // The service closed without a status: it, and so the child, is gone.
                0 => {
                    let status = ExitStatus::from_raw(libc::SIGKILL);
                    self.status = Some(status);
                    return Ok(Some(status));
                }
                -1 => {
                    let error = io::Error::last_os_error();
                    match error.kind() {
                        io::ErrorKind::Interrupted => {}
                        io::ErrorKind::WouldBlock if have == 0 => return Ok(None),
                        io::ErrorKind::WouldBlock => {}
                        _ => return Err(error),
                    }
                }
                n => have += n as usize,
            }
        }
        let status = status_of(i32::from_be_bytes(value));
        self.status = Some(status);
        Ok(Some(status))
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.status.is_some() {
            return Ok(self.status);
        }
        self.receive(libc::MSG_DONTWAIT)
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        Ok(self
            .receive(0)?
            .expect("a blocking read ends with a status"))
    }
}

impl Drop for RemoteChild {
    fn drop(&mut self) {
        if self.tied && self.status.is_none() {
            let _ = self.kill();
            let _ = self.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::ffi::OsStringExt;
    use std::process::Stdio;
    use std::sync::{Mutex, MutexGuard};
    use std::time::Duration;

    /// The environment variable is process-wide, so tests that set it take turns.
    static ENV: Mutex<()> = Mutex::new(());

    fn u32_at(buffer: &mut &[u8]) -> u32 {
        let (head, rest) = buffer.split_at(4);
        *buffer = rest;
        u32::from_be_bytes(head.try_into().unwrap())
    }

    fn string_at(buffer: &mut &[u8]) -> OsString {
        let length = u32_at(buffer) as usize;
        let (head, rest) = buffer.split_at(length);
        *buffer = rest;
        OsString::from_vec(head.to_vec())
    }

    /// Receive up to `max` bytes and any descriptors that came with them.
    fn receive(socket: &UnixStream, max: usize) -> (Vec<u8>, Vec<OwnedFd>) {
        let mut data = vec![0u8; max];
        let mut iov = libc::iovec {
            iov_base: data.as_mut_ptr().cast(),
            iov_len: max,
        };
        let mut control = [0u64; 32];
        // SAFETY: an all-zero msghdr is valid, and the buffers outlive the call.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut iov;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        // SAFETY: as above.
        let count = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut message, 0) };
        assert!(count >= 0, "{}", io::Error::last_os_error());
        data.truncate(count as usize);
        let mut fds = Vec::new();
        // SAFETY: the kernel filled the control buffer for this message.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_type == libc::SCM_RIGHTS {
                    let n = ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
                    for i in 0..n {
                        let fd = *libc::CMSG_DATA(header).cast::<RawFd>().add(i);
                        fds.push(OwnedFd::from_raw_fd(fd));
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        (data, fds)
    }

    fn read_full(socket: &mut UnixStream, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n];
        socket.read_exact(&mut out).unwrap();
        out
    }

    /// The service as the app implements it, for the client's tests: it runs the request with
    /// std and answers in the wire format.
    fn serve(listener: std::os::unix::net::UnixListener) {
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let mut socket = connection.unwrap();
                std::thread::spawn(move || {
                    let (head, fds) = receive(&socket, 8);
                    assert_eq!(&head[..4], MAGIC);
                    let length = u32::from_be_bytes(head[4..8].try_into().unwrap()) as usize;
                    let body = read_full(&mut socket, length);
                    let mut rest: &[u8] = &body;
                    let tied = rest[0] == 1;
                    rest = &rest[1..];
                    let program = string_at(&mut rest);
                    let mut command = Command::new(program);
                    for _ in 0..u32_at(&mut rest) {
                        command.arg(string_at(&mut rest));
                    }
                    command.env_clear();
                    for _ in 0..u32_at(&mut rest) {
                        let key = string_at(&mut rest);
                        command.env(key, string_at(&mut rest));
                    }
                    if rest[0] == 1 {
                        rest = &rest[1..];
                        command.current_dir(string_at(&mut rest));
                    } else {
                        rest = &rest[1..];
                    }
                    let mut fds = fds.into_iter();
                    let mut pick = |kind: u8| match kind {
                        1 => Stdio::from(fds.next().unwrap()),
                        _ => Stdio::null(),
                    };
                    command.stdin(pick(rest[0]));
                    command.stdout(pick(rest[1]));
                    command.stderr(pick(rest[2]));
                    let mut child = match command.spawn() {
                        Ok(child) => child,
                        Err(error) => {
                            let message = error.to_string();
                            let mut reply = vec![1u8];
                            reply.extend(error.raw_os_error().unwrap_or(0).to_be_bytes());
                            reply.extend((message.len() as u16).to_be_bytes());
                            reply.extend(message.as_bytes());
                            socket.write_all(&reply).unwrap();
                            return;
                        }
                    };
                    drop(command);
                    let mut reply = vec![0u8];
                    reply.extend((child.id() as i32).to_be_bytes());
                    socket.write_all(&reply).unwrap();
                    let mut watcher = socket.try_clone().unwrap();
                    let id = child.id() as libc::pid_t;
                    std::thread::spawn(move || {
                        let mut byte = [0u8; 1];
                        loop {
                            match watcher.read(&mut byte) {
                                Ok(1) if byte[0] == KILL => unsafe {
                                    libc::kill(id, libc::SIGKILL);
                                },
                                Ok(1) => {}
                                _ => {
                                    if tied {
                                        unsafe { libc::kill(id, libc::SIGKILL) };
                                    }
                                    return;
                                }
                            }
                        }
                    });
                    let status = child.wait().unwrap();
                    let value = match status.signal() {
                        Some(signal) => 128 + signal,
                        None => status.code().unwrap(),
                    };
                    let _ = socket.write_all(&value.to_be_bytes());
                });
            }
        });
    }

    fn with_service() -> (tempfile::TempDir, MutexGuard<'static, ()>) {
        let guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spawn");
        serve(std::os::unix::net::UnixListener::bind(&path).unwrap());
        set_service(path);
        (dir, guard)
    }

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn an_exit_code_and_a_signal_come_back_as_std_reports_them() {
        let (_dir, _guard) = with_service();
        let io = || ChildIo::new(Io::Null, Io::Null, Io::Null);
        let mut child = spawn(&sh("exit 3"), io(), true).unwrap();
        let status = child.wait().unwrap();
        assert_eq!((status.code(), status.signal()), (Some(3), None));
        let mut child = spawn(&sh("kill -SEGV $$"), io(), true).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(
            (status.code(), status.signal()),
            (None, Some(libc::SIGSEGV))
        );
    }

    #[test]
    fn standard_streams_reach_the_child_as_pipes_and_files() {
        let (dir, _guard) = with_service();
        let log = dir.path().join("log");
        let file = std::fs::File::create(&log).unwrap();
        let mut child = spawn(
            &sh("read line; echo \"out $line\"; echo err >&2; cat >/dev/null"),
            ChildIo::new(Io::Pipe, Io::Pipe, Io::File(file)),
            true,
        )
        .unwrap();
        let (stdin, stdout) = child.take_pipes();
        let mut stdin = stdin.unwrap();
        stdin.write_all(b"hello\n").unwrap();
        drop(stdin);
        let mut out = String::new();
        stdout.unwrap().read_to_string(&mut out).unwrap();
        assert_eq!(out, "out hello\n");
        assert!(child.wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(log).unwrap(), "err\n");
    }

    #[test]
    fn standard_error_comes_back_as_a_pipe() {
        let (_dir, _guard) = with_service();
        let mut child = spawn(
            &sh("echo oops >&2"),
            ChildIo::new(Io::Null, Io::Null, Io::Pipe),
            true,
        )
        .unwrap();
        let mut text = String::new();
        child
            .take_stderr()
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "oops\n");
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn environment_directory_and_service_reach_the_child() {
        let (dir, _guard) = with_service();
        let mut command = sh("echo \"$ORIGAMI_SPAWN_TEST $PWD $ORIGAMI_SPAWN_SERVICE\"");
        command
            .env("ORIGAMI_SPAWN_TEST", "yes")
            .current_dir(dir.path());
        let mut child = spawn(&command, ChildIo::new(Io::Null, Io::Pipe, Io::Null), true).unwrap();
        let mut out = String::new();
        child
            .take_pipes()
            .1
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        let (cwd, socket) = (dir.path().canonicalize().unwrap(), dir.path().join("spawn"));
        assert_eq!(
            out.trim(),
            format!("yes {} {}", cwd.display(), socket.display())
        );
    }

    #[test]
    fn a_program_that_cannot_run_fails_with_its_errno() {
        let (_dir, _guard) = with_service();
        let error = spawn(
            &Command::new("/nonexistent/program"),
            ChildIo::new(Io::Null, Io::Null, Io::Null),
            true,
        )
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    }

    #[test]
    fn kill_ends_the_child_and_a_second_kill_is_harmless() {
        let (_dir, _guard) = with_service();
        let mut child = spawn(
            &sh("sleep 30"),
            ChildIo::new(Io::Null, Io::Null, Io::Null),
            true,
        )
        .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        child.kill().unwrap();
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn a_tied_child_dies_with_its_connection_and_an_untied_one_does_not() {
        let (_dir, _guard) = with_service();
        let alive = |pid: u32| unsafe { libc::kill(pid as i32, 0) == 0 };
        let none = || ChildIo::new(Io::Null, Io::Null, Io::Null);
        let tied = spawn(&sh("sleep 30"), none(), true).unwrap();
        let loose = spawn(&sh("sleep 30"), none(), false).unwrap();
        let (tied_pid, loose_pid) = (tied.id(), loose.id());
        // Dropping a tied child kills it and waits; the untied one is left running.
        drop(tied);
        assert!(!alive(tied_pid));
        drop(loose);
        std::thread::sleep(Duration::from_millis(200));
        assert!(alive(loose_pid));
        unsafe { libc::kill(loose_pid as i32, libc::SIGKILL) };
    }

    #[test]
    fn without_the_service_a_start_fails_and_does_not_fork() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        *SERVICE.lock().unwrap() = None;
        std::env::remove_var(SERVICE_ENV);
        let error = spawn(
            &sh("true"),
            ChildIo::new(Io::Null, Io::Null, Io::Null),
            true,
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains(SERVICE_ENV), "{error}");
    }

    /// The same bytes are decoded by `SpawnRequestTest` in the app.
    #[test]
    fn a_service_that_stops_answering_fails_the_start_instead_of_hanging_it() {
        let guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spawn");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        // Connections are accepted and held, and nothing is ever said.
        let held = std::thread::spawn(move || {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept() {
                sockets.push(socket);
            }
        });
        set_service(path);
        let began = std::time::Instant::now();
        let error = spawn(
            &sh("true"),
            ChildIo::new(Io::Null, Io::Null, Io::Null),
            true,
        )
        .err()
        .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(began.elapsed() < Duration::from_secs(5), "{error}");
        drop(guard);
        drop(held);
    }

    #[test]
    fn a_service_whose_backlog_is_full_fails_the_connect_instead_of_hanging_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("full");
        let name = path.as_os_str().as_bytes();
        // SAFETY: plain socket calls on a descriptor this test owns and drops last.
        let (listener, _queued) = unsafe {
            let mut address: libc::sockaddr_un = std::mem::zeroed();
            address.sun_family = libc::AF_UNIX as _;
            for (out, byte) in address.sun_path.iter_mut().zip(name) {
                *out = *byte as _;
            }
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
            let size = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
            assert_eq!(libc::bind(fd, (&raw const address).cast(), size), 0);
            // Nothing accepts, and a backlog of 0 queues one connection.
            assert_eq!(libc::listen(fd, 0), 0);
            let queued = UnixStream::connect(&path).unwrap();
            (OwnedFd::from_raw_fd(fd), queued)
        };
        let began = Instant::now();
        let error = connect_within(&path, Duration::from_millis(300))
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(began.elapsed() < Duration::from_secs(5));
        drop(listener);
    }

    #[test]
    fn the_request_is_laid_out_as_the_service_reads_it() {
        let mut command = Command::new("/bin/echo");
        command
            .arg("a")
            .env("P", "Q")
            .env_remove("K")
            .current_dir("/tmp");
        let base = BTreeMap::from([("K".into(), "V".into()), ("L".into(), "M".into())]);
        let body = encode_in(&command, base, true, [0, 1, 1]);
        let hex: String = body.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            concat!(
                "01",
                "00000009",
                "2f62696e2f6563686f",
                "00000001",
                "0000000161",
                "00000002",
                "000000014c",
                "000000014d",
                "0000000150",
                "0000000151",
                "01",
                "00000004",
                "2f746d70",
                "000101"
            )
        );
    }
}
