//! The wait for a starting QEMU to answer QMP. A starting QEMU is never ended
//! by a timer: it greets, it exits, or the caller cancels the start.

use origami_machine::Result;
use std::time::Duration;

/// How often the wait looks at the process and the cancel flag.
const POLL: Duration = Duration::from_millis(100);

/// How a wait for QMP ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Wait<S> {
    Ready,
    /// The process exited first, with this status.
    Exited(S),
    Cancelled,
}

/// Run `command` for its output, killing it and failing if `cancelled` turns true.
/// It starts through the supervisor, as `supervisor::output` does, since Android forks only there.
pub(crate) fn output_until(
    command: std::process::Command,
    cancelled: &dyn Fn() -> bool,
) -> Result<std::process::Output> {
    use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
    use std::io::Read;
    let mut child =
        ManagedChild::spawn(command, ChildIo::new(Io::Null, Io::Pipe, Io::Pipe), false)?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.take_pipes().1.map(|p| Box::new(p) as _));
    let stderr = drain(child.take_stderr().map(|p| Box::new(p) as _));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => (),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the start was cancelled".into());
        }
        std::thread::sleep(POLL);
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Wait until `ready`, the process has exited, or `cancelled`.
pub(crate) fn wait_for_qmp<S>(
    ready: impl FnMut() -> bool,
    exited: impl FnMut() -> Result<Option<S>>,
    cancelled: impl FnMut() -> bool,
) -> Result<Wait<S>> {
    wait_with(std::thread::sleep, ready, exited, cancelled)
}

/// [`wait_for_qmp`] with its own `sleep`, so a test can run it without waiting.
fn wait_with<S>(
    sleep: impl Fn(Duration),
    mut ready: impl FnMut() -> bool,
    mut exited: impl FnMut() -> Result<Option<S>>,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Wait<S>> {
    loop {
        if ready() {
            return Ok(Wait::Ready);
        }
        if let Some(status) = exited()? {
            return Ok(Wait::Exited(status));
        }
        if cancelled() {
            return Ok(Wait::Cancelled);
        }
        sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    type NoExit = Result<Option<()>>;

    /// A clock that moves only when the wait sleeps.
    #[derive(Default)]
    struct Virtual(Cell<Duration>);

    impl Virtual {
        fn sleep(&self, time: Duration) {
            self.0.set(self.0.get() + time);
        }
        fn passed(&self) -> Duration {
            self.0.get()
        }
    }

    /// QEMU that is alive and greets only at 150 s, past the old 120 s limit.
    #[test]
    fn a_process_that_greets_after_150_seconds_is_waited_for() {
        let clock = Virtual::default();
        let wait = wait_with(
            |time| clock.sleep(time),
            || clock.passed() >= Duration::from_secs(150),
            || -> NoExit { Ok(None) },
            || false,
        )
        .unwrap();
        assert_eq!(wait, Wait::Ready);
        assert!(clock.passed() >= Duration::from_secs(150));
    }

    #[test]
    fn a_process_that_exits_is_reported_at_once() {
        let clock = Virtual::default();
        let wait = wait_with(
            |time| clock.sleep(time),
            || false,
            || Ok((clock.passed() >= Duration::from_secs(3)).then_some(7)),
            || false,
        )
        .unwrap();
        assert_eq!(wait, Wait::Exited(7));
        assert!(clock.passed() < Duration::from_secs(4));
    }

    #[test]
    fn a_cancel_ends_the_wait_on_the_next_poll() {
        let clock = Virtual::default();
        let wait = wait_with(
            |time| clock.sleep(time),
            || false,
            || -> NoExit { Ok(None) },
            || clock.passed() >= Duration::from_secs(40),
        )
        .unwrap();
        assert_eq!(wait, Wait::Cancelled);
        assert_eq!(clock.passed(), Duration::from_secs(40));
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_runs_on_is_killed_when_the_start_is_cancelled() {
        use std::process::Command;
        let started = std::time::Instant::now();
        let asked = Cell::new(0);
        let mut sleep = Command::new("sleep");
        sleep.arg("60");
        let error = output_until(sleep, &|| {
            asked.set(asked.get() + 1);
            asked.get() > 3
        })
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_finishes_gives_its_output() {
        let mut sh = std::process::Command::new("sh");
        sh.args(["-c", "echo out; echo err >&2; exit 3"]);
        let output = output_until(sh, &|| false).unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
    }

    #[test]
    fn a_greeting_wins_over_an_exit_and_a_cancel_that_arrive_with_it() {
        let wait = wait_with(|_| (), || true, || Ok(Some(1)), || true).unwrap();
        assert_eq!(wait, Wait::Ready);
    }
}
