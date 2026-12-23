//! Owned child processes.

#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::process::{Child, Command, ExitStatus};

#[cfg(target_os = "linux")]
pub struct SupervisedChild {
    child: Child,
    guard: Option<std::sync::mpsc::Sender<()>>,
    kill_on_drop: bool,
}

#[cfg(target_os = "linux")]
impl SupervisedChild {
    pub fn id(&self) -> u32 {
        self.child.id()
    }
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.guard.take();
        }
        Ok(status)
    }
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.guard.take();
        Ok(status)
    }
}

#[cfg(target_os = "linux")]
impl Drop for SupervisedChild {
    fn drop(&mut self) {
        if self.kill_on_drop && self.guard.is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.guard.take();
        }
    }
}

/// Spawn on a thread that remains alive until the child is reaped.
#[cfg(target_os = "linux")]
pub fn spawn_private(command: Command) -> io::Result<SupervisedChild> {
    spawn_supervised(command, libc::SIGKILL, true)
}

/// The kernel sends `signal` when the spawning thread ends, so that thread is kept.
#[cfg(target_os = "linux")]
fn spawn_supervised(
    mut command: Command,
    signal: libc::c_int,
    kill_on_drop: bool,
) -> io::Result<SupervisedChild> {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id() as libc::pid_t;
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let (guard, ended) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("child-supervisor".into())
        .spawn(move || {
            // SAFETY: only async-signal-safe syscalls run before exec.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, signal) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                });
            }
            match command.spawn() {
                Ok(child) => {
                    if let Err(error) = ready_tx.send(Ok(child)) {
                        if let Ok(mut child) = error.0 {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                        return;
                    }
                    let _ = ended.recv();
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                }
            }
        })?;
    let child = ready_rx
        .recv()
        .map_err(|_| io::Error::other("child supervisor stopped"))??;
    Ok(SupervisedChild {
        child,
        guard: Some(guard),
        kill_on_drop,
    })
}

/// A child's standard stream, stated by the caller since std's `Command` cannot be asked. On Android
/// a `File` or `Inherit` stream is reopened by path (`/proc/self/fd/N`): a file or pipe, with its own offset.
pub enum Io {
    Null,
    /// A pipe this side keeps the other end of.
    Pipe,
    /// This process's own stream.
    Inherit,
    File(std::fs::File),
}

pub struct ChildIo {
    pub stdin: Io,
    pub stdout: Io,
    pub stderr: Io,
}

impl ChildIo {
    pub fn new(stdin: Io, stdout: Io, stderr: Io) -> Self {
        Self {
            stdin,
            stdout,
            stderr,
        }
    }
}

impl From<Io> for std::process::Stdio {
    fn from(io: Io) -> Self {
        match io {
            Io::Null => Self::null(),
            Io::Pipe => Self::piped(),
            Io::Inherit => Self::inherit(),
            Io::File(file) => Self::from(file),
        }
    }
}

/// A child owned by the runtime, optionally tied to the parent's lifetime.
pub enum ManagedChild {
    Ordinary(std::process::Child),
    #[cfg(target_os = "linux")]
    Private(SupervisedChild),
    Remote(crate::spawn_backend::RemoteChild),
}

impl From<std::process::Child> for ManagedChild {
    fn from(child: std::process::Child) -> Self {
        Self::Ordinary(child)
    }
}

impl ManagedChild {
    /// Start `command` with the standard streams `io`. A `private` child dies with this process.
    pub fn spawn(
        command: std::process::Command,
        io: ChildIo,
        private: bool,
    ) -> std::io::Result<Self> {
        crate::spawn_backend::start(command, io, private)
    }

    /// Start an emulator, which on Linux gets SIGTERM, and so can flush its disks,
    /// if this process dies. A `tied` one is still killed when dropped.
    pub fn spawn_guest(
        command: std::process::Command,
        io: ChildIo,
        tied: bool,
    ) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let mut command = command;
            command.stdin(io.stdin).stdout(io.stdout).stderr(io.stderr);
            spawn_supervised(command, libc::SIGTERM, tied).map(Self::Private)
        }
        #[cfg(not(target_os = "linux"))]
        Self::spawn(command, io, tied)
    }

    pub fn id(&self) -> u32 {
        match self {
            Self::Ordinary(c) => c.id(),
            #[cfg(target_os = "linux")]
            Self::Private(c) => c.id(),
            Self::Remote(c) => c.id(),
        }
    }
    pub fn kill(&mut self) -> std::io::Result<()> {
        match self {
            Self::Ordinary(c) => c.kill(),
            #[cfg(target_os = "linux")]
            Self::Private(c) => c.kill(),
            Self::Remote(c) => c.kill(),
        }
    }
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self {
            Self::Ordinary(c) => c.try_wait(),
            #[cfg(target_os = "linux")]
            Self::Private(c) => c.try_wait(),
            Self::Remote(c) => c.try_wait(),
        }
    }
    pub fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match self {
            Self::Ordinary(c) => c.wait(),
            #[cfg(target_os = "linux")]
            Self::Private(c) => c.wait(),
            Self::Remote(c) => c.wait(),
        }
    }
    pub fn take_pipes(
        &mut self,
    ) -> (
        Option<std::process::ChildStdin>,
        Option<std::process::ChildStdout>,
    ) {
        match self {
            Self::Ordinary(c) => (c.stdin.take(), c.stdout.take()),
            #[cfg(target_os = "linux")]
            Self::Private(c) => (c.child.stdin.take(), c.child.stdout.take()),
            Self::Remote(c) => c.take_pipes(),
        }
    }
    pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        match self {
            Self::Ordinary(c) => c.stderr.take(),
            #[cfg(target_os = "linux")]
            Self::Private(c) => c.child.stderr.take(),
            Self::Remote(c) => c.take_stderr(),
        }
    }
}

/// Run `command` to its end and collect its output, as `Command::output` does, with no input.
pub fn output(command: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    crate::spawn_backend::output(command)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn a_child_outlives_the_starting_thread_and_is_reaped_on_drop() {
        let mut child = std::thread::spawn(|| {
            let mut c = Command::new("sleep");
            c.arg("30");
            spawn_private(c)
        })
        .join()
        .unwrap()
        .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_none());
        let pid = child.id();
        drop(child);
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    }

    #[test]
    fn an_exited_child_is_reaped_normally() {
        let mut child = spawn_private(Command::new("true")).unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
    }

    #[test]
    fn a_detached_guest_is_told_to_terminate_when_its_parent_process_dies() {
        const VAR: &str = "ORIGAMI_SUPERVISOR_TEST_DIR";
        if let Some(dir) = std::env::var_os(VAR) {
            let mut c = Command::new("sh");
            c.current_dir(&dir).args([
                "-c",
                "trap 'echo > term; exit' TERM; echo $$ > pid; while :; do sleep 0.1; done",
            ]);
            let io = ChildIo::new(Io::Null, Io::Null, Io::Null);
            let _child = ManagedChild::spawn_guest(c, io, false).unwrap();
            while !std::path::Path::new(&dir).join("pid").exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::process::exit(0);
        }
        let dir = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "supervisor::tests::a_detached_guest_is_told_to_terminate_when_its_parent_process_dies",
            ])
            .env(VAR, dir.path())
            .status()
            .unwrap();
        assert!(status.success());
        let end = Instant::now() + Duration::from_secs(5);
        while !dir.path().join("term").exists() {
            assert!(Instant::now() < end, "child got no SIGTERM");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_child_is_killed_when_its_parent_process_dies() {
        const VAR: &str = "ORIGAMI_SUPERVISOR_TEST_PID_FILE";
        if let Some(path) = std::env::var_os(VAR) {
            let mut c = Command::new("sleep");
            c.arg("30");
            let child = spawn_private(c).unwrap();
            std::fs::write(path, child.id().to_string()).unwrap();
            std::process::exit(0);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pid");
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "supervisor::tests::a_child_is_killed_when_its_parent_process_dies",
            ])
            .env(VAR, &path)
            .status()
            .unwrap();
        assert!(status.success());
        let pid: i32 = std::fs::read_to_string(path).unwrap().parse().unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            if stat.is_err() || stat.is_ok_and(|s| s.split_whitespace().nth(2) == Some("Z")) {
                break;
            }
            assert!(Instant::now() < end, "child remained alive");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
