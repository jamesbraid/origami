//! Where a child starts: here with std's `Command`, or on Android in the app, whose Java runtime
//! forks natively (a fork from translated arm64 code can hang). Android code stays in this file.

use crate::supervisor::{ChildIo, ManagedChild};
use std::io;
use std::process::{Command, Output};

// Linux hosts build it for tests too; it needs pipe2 and SOCK_CLOEXEC, which macOS lacks.
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
mod android_spawn;

#[cfg(target_os = "android")]
mod arm {
    use super::android_spawn::spawn;
    use super::*;
    use std::io::Read;

    pub use super::android_spawn::{set_service, RemoteChild};

    /// Every child of the app is tied to it: the service kills one whose connection closes.
    pub fn start(command: Command, io: ChildIo, _private: bool) -> io::Result<ManagedChild> {
        Ok(ManagedChild::Remote(spawn(&command, io, true)?))
    }

    pub fn output(command: &mut Command) -> io::Result<Output> {
        use crate::supervisor::Io;
        let mut child = spawn(command, ChildIo::new(Io::Null, Io::Pipe, Io::Pipe), true)?;
        let mut stderr = child.take_stderr();
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = stderr.as_mut() {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        });
        let mut stdout = Vec::new();
        if let Some(mut pipe) = child.take_pipes().1 {
            pipe.read_to_end(&mut stdout)?;
        }
        let status = child.wait()?;
        let stderr = reader.join().unwrap_or_default();
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    /// Code that forks here with std instead of through `start` is refused.
    pub fn may_fork(what: &str) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{what} is not started on Android"),
        ))
    }

    /// A child gets its standard streams only: no descriptor and no `pre_exec`.
    pub fn children_inherit_descriptors() -> bool {
        false
    }
}

#[cfg(not(target_os = "android"))]
mod arm {
    use super::*;
    use std::path::PathBuf;
    use std::process::{ChildStderr, ChildStdin, ChildStdout, ExitStatus};

    /// There is no spawn service here, so there is no such child.
    pub enum RemoteChild {}

    impl RemoteChild {
        pub fn id(&self) -> u32 {
            match *self {}
        }
        pub fn kill(&mut self) -> io::Result<()> {
            match *self {}
        }
        pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            match *self {}
        }
        pub fn wait(&mut self) -> io::Result<ExitStatus> {
            match *self {}
        }
        pub fn take_pipes(&mut self) -> (Option<ChildStdin>, Option<ChildStdout>) {
            match *self {}
        }
        pub fn take_stderr(&mut self) -> Option<ChildStderr> {
            match *self {}
        }
    }

    pub fn set_service(_: PathBuf) {}

    pub fn start(mut command: Command, io: ChildIo, private: bool) -> io::Result<ManagedChild> {
        command.stdin(io.stdin).stdout(io.stdout).stderr(io.stderr);
        if private {
            #[cfg(target_os = "linux")]
            return Ok(ManagedChild::Private(crate::supervisor::spawn_private(
                command,
            )?));
            #[cfg(not(target_os = "linux"))]
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "private child supervision is unavailable",
            ));
        }
        Ok(ManagedChild::Ordinary(command.spawn()?))
    }

    pub fn output(command: &mut Command) -> io::Result<Output> {
        command.output()
    }

    pub fn may_fork(_: &str) -> io::Result<()> {
        Ok(())
    }

    pub fn children_inherit_descriptors() -> bool {
        true
    }
}

pub(crate) use arm::start;
pub use arm::{children_inherit_descriptors, may_fork, output, set_service, RemoteChild};
