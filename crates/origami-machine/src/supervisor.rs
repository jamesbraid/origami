//! Owned child processes for Android runners.

#[cfg(any(target_os = "linux", target_os = "android"))]
use std::io;
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::process::{Child, Command, ExitStatus};

#[cfg(any(target_os = "linux", target_os = "android"))]
pub struct SupervisedChild {
    child: Child,
    guard: Option<std::sync::mpsc::Sender<()>>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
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

#[cfg(any(target_os = "linux", target_os = "android"))]
impl Drop for SupervisedChild {
    fn drop(&mut self) {
        if self.guard.is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.guard.take();
        }
    }
}

/// Spawn on a thread that remains alive until the child is reaped.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn spawn_private(mut command: Command) -> io::Result<SupervisedChild> {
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
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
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
    })
}

/// A child owned by the runtime, optionally tied to the parent's lifetime.
pub enum ManagedChild {
    Ordinary(std::process::Child),
    #[cfg(any(target_os = "linux", target_os = "android"))]
    Private(SupervisedChild),
}

impl From<std::process::Child> for ManagedChild {
    fn from(child: std::process::Child) -> Self {
        Self::Ordinary(child)
    }
}

impl ManagedChild {
    pub fn spawn(mut command: std::process::Command, private: bool) -> std::io::Result<Self> {
        if private {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            return Ok(Self::Private(spawn_private(command)?));
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "private child supervision is unavailable",
            ));
        }
        Ok(Self::Ordinary(command.spawn()?))
    }
    pub fn id(&self) -> u32 {
        match self {
            Self::Ordinary(c) => c.id(),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Self::Private(c) => c.id(),
        }
    }
    pub fn kill(&mut self) -> std::io::Result<()> {
        match self {
            Self::Ordinary(c) => c.kill(),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Self::Private(c) => c.kill(),
        }
    }
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self {
            Self::Ordinary(c) => c.try_wait(),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Self::Private(c) => c.try_wait(),
        }
    }
    pub fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match self {
            Self::Ordinary(c) => c.wait(),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Self::Private(c) => c.wait(),
        }
    }
    pub fn take_pipes(
        &mut self,
    ) -> (
        Option<std::process::ChildStdin>,
        Option<std::process::ChildStdout>,
    ) {
        let child = match self {
            Self::Ordinary(child) => child,
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Self::Private(child) => &mut child.child,
        };
        (child.stdin.take(), child.stdout.take())
    }
    pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        match self {
            Self::Ordinary(c) => c.stderr.take(),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            Self::Private(c) => c.child.stderr.take(),
        }
    }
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
