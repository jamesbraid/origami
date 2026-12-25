//! [`IrisSession`]: a machine hosted by a runner process, driven over the
//! runner's control socket.

use crate::engine::IrisPlan;
use origami_engine::{
    ConsoleInfo, ConsoleIo, Control, CpuReading, DisplayEndpoint, Facts, Lifetime, MachineId,
    Polled, Result, RunProblem, RunState, Session, Stop, Wake,
};
use origami_machine::control::{read, Record};
use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
use origami_protocol::{Client, Request};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The only console name: the primary serial line.
pub const CONSOLE: &str = "console";

const POLL: Duration = Duration::from_millis(25);
const CONNECT: Duration = Duration::from_secs(2);

struct Exit {
    code: Option<i32>,
    last_error: Option<String>,
}

struct Inner {
    child: Mutex<ManagedChild>,
    exit: Mutex<Option<Exit>>,
    exited: Condvar,
}

pub struct IrisSession {
    id: MachineId,
    inner: Arc<Inner>,
    record: Record,
    removable: Vec<String>,
    display: Option<PathBuf>,
    console_taken: AtomicBool,
    dir: PathBuf,
    /// The resets the run record last gave; a failed read keeps it.
    resets: AtomicU32,
    client: Mutex<Option<Client>>,
    /// The runner's run state, kept by [`poll_state`] so `status` never waits
    /// on the runner, which a UI thread calls.
    polled: Arc<Polled<(RunState, Option<RunProblem>)>>,
    /// The display drawn in this process, when the engine was asked to.
    attached: Option<Arc<origami_display::v4::attach::Attached>>,
}

/// What an engine drawing displays in its own process hands a launch: the GPU import, if any.
pub(crate) type Attach = Option<Option<Arc<dyn origami_display::Importer>>>;

/// Start `_serve` for the machine in `dir` and return once it answers, or `cancelled`.
pub(crate) fn launch(
    id: MachineId,
    dir: &Path,
    plan: &IrisPlan,
    wake: Wake,
    attach: Attach,
    cancelled: &dyn Fn() -> bool,
) -> Result<Arc<IrisSession>> {
    if !plan.runner.is_file() {
        return Err(format!("the runner is missing: {}", plan.runner.display()).into());
    }
    fs::create_dir_all(dir.join("logs"))?;
    origami_qemu::runtime::clear_start_cancel(dir);
    let machine_file = dir.join("state/iris-launch.toml");
    fs::write(&machine_file, toml::to_string(&plan.machine)?)?;
    let log_path = dir.join("logs/runner.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let log_start = log.metadata()?.len();
    let mut command = origami_qemu::runtime::packaged_command(&plan.runner);
    command
        .arg("serve")
        .arg(dir)
        .args(["--display", if plan.display { "shm" } else { "none" }])
        .args(["--started-by", "app", "--planned", "--machine-file"])
        .arg(&machine_file);
    if plan.hold {
        command.arg("--hold");
    }
    command.args(plan.options.arguments());
    #[cfg(unix)]
    let display_path = match plan.options.sockets.private_dir() {
        Some(root) => origami_machine::control::PrivatePaths::new(root, dir)?.display,
        None => crate::display_socket(dir),
    };
    #[cfg(not(unix))]
    let display_path = crate::display_socket(dir);
    let io = ChildIo::new(Io::Null, Io::File(log.try_clone()?), Io::File(log));
    let child = ManagedChild::spawn(command, io, plan.options.lifetime == Lifetime::TiedToHost)?;
    let pid = child.id();
    let inner = Arc::new(Inner {
        child: Mutex::new(child),
        exit: Mutex::new(None),
        exited: Condvar::new(),
    });
    let ended = |inner: &Inner| -> Option<origami_machine::Error> {
        let status = inner.child.lock().unwrap().try_wait().ok().flatten()?;
        let said = last_line(&log_path, log_start).unwrap_or_default();
        if let Some(refused) = origami_machine::error::Kinded::refusal(&status, &said) {
            return Some(refused.into());
        }
        let why = exit_text(&status, &log_path, log_start);
        Some(format!("the iris runner failed to start: {why}").into())
    };
    // No deadline: the first start with an overlay reads the whole image.
    let (record, client) = loop {
        if let Ok(record) = read(dir) {
            if record.pid == pid && (record.control_port != 0 || record.control_socket.is_some()) {
                if let Ok(mut client) = Client::connect_endpoint(
                    record.control_port,
                    record.control_socket.as_deref(),
                    CONNECT,
                ) {
                    if client.ping().is_ok() {
                        break (record, client);
                    }
                }
            }
        }
        if let Some(error) = ended(&inner) {
            return Err(error);
        }
        if cancelled() {
            let _ = inner.child.lock().unwrap().kill();
            let _ = inner.child.lock().unwrap().wait();
            return Err("the start was cancelled".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let attached = match (plan.display, attach) {
        (true, Some(importer)) => {
            let alive = inner.clone();
            let attached = origami_display::v4::attach::Attached::connect(
                display_path.clone(),
                importer,
                id,
                wake.clone(),
                move || alive.exit.lock().unwrap().is_none(),
            )?;
            Some(attached)
        }
        _ => None,
    };
    let session = Arc::new(IrisSession {
        id,
        inner: inner.clone(),
        record,
        removable: plan.removable.clone(),
        display: plan.display.then_some(display_path),
        console_taken: AtomicBool::new(false),
        dir: dir.to_path_buf(),
        resets: AtomicU32::new(0),
        client: Mutex::new(Some(client)),
        polled: Arc::new(Polled::new((RunState::Running, None))),
        attached,
    });
    // Asked once here, off any UI thread, so the first status is true.
    let polled = session.polled.clone();
    if let Ok(mut client) = Client::connect_endpoint(
        session.record.control_port,
        session.record.control_socket.as_deref(),
        CONNECT,
    ) {
        let status = fetch_state(&mut client, session.record.pid);
        polled.set_now((status.state, status.problem));
    }
    let polling = (inner.clone(), session.record.clone(), wake.clone());
    std::thread::spawn(move || poll_state(&polling.0, &polled, polling.1, &polling.2, id));
    std::thread::spawn(move || monitor(&inner, &log_path, log_start, &wake, id));
    Ok(session)
}

/// How the runner ended, for a person: its last line of output, else the
/// signal or status.
fn exit_text(status: &std::process::ExitStatus, log: &Path, start: u64) -> String {
    match (last_line(log, start), signal_of(status)) {
        (Some(line), Some(signal)) => {
            format!("the runner was ended by signal {signal}; its last line: {line}")
        }
        (None, Some(signal)) => format!("the runner was ended by signal {signal}"),
        (Some(line), None) => line,
        (None, None) => format!("the runner exited with {status}"),
    }
}

#[cfg(unix)]
fn signal_of(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn signal_of(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

fn last_line(path: &Path, start: u64) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(bytes.get(start as usize..)?);
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
}

struct RunnerStatus {
    state: RunState,
    problem: Option<RunProblem>,
    problem_reported: bool,
}

impl RunnerStatus {
    fn unknown(reason: impl Into<String>) -> Self {
        Self {
            state: RunState::Unknown(reason.into()),
            problem: None,
            problem_reported: false,
        }
    }

    fn can_update(&self, held: Option<RunProblem>) -> bool {
        held.is_none()
            || self.problem.is_some()
            || (self.state == RunState::Running && self.problem_reported)
    }
}

fn read_runner_status(data: &Value, pid: u32) -> RunnerStatus {
    if data["pid"].as_u64() != Some(u64::from(pid)) {
        return RunnerStatus::unknown("the runner belongs to another session");
    }
    let state = match data["state"].as_str() {
        Some("prelaunch") => RunState::Prelaunch,
        Some("paused") => RunState::Paused,
        Some("running") => RunState::Running,
        _ => return RunnerStatus::unknown("the runner gave no live state"),
    };
    let problem = match data.get("problem") {
        Some(value) => match serde_json::from_value::<Option<RunProblem>>(value.clone()) {
            Ok(problem) if state == RunState::Paused || problem.is_none() => problem,
            _ => return RunnerStatus::unknown("the runner gave an invalid problem"),
        },
        None => None,
    };
    RunnerStatus {
        state,
        problem,
        problem_reported: data.get("problem").is_some(),
    }
}

fn fetch_state(client: &mut Client, pid: u32) -> RunnerStatus {
    match client.call_data_timeout(&Request::Status {}, Duration::from_secs(2)) {
        Ok(data) => read_runner_status(&data, pid),
        Err(error) => RunnerStatus::unknown(error.to_string()),
    }
}

/// Ask the runner for its run state until it exits, on a connection of its own
/// and only while someone reads it, backing off when it will not connect.
fn poll_state(
    inner: &Inner,
    polled: &Polled<(RunState, Option<RunProblem>)>,
    record: Record,
    wake: &Wake,
    id: MachineId,
) {
    let mut client: Option<Client> = None;
    let mut wait = Duration::from_secs(1);
    loop {
        if polled.wanted() {
            if client.is_none() {
                client = Client::connect_endpoint(
                    record.control_port,
                    record.control_socket.as_deref(),
                    CONNECT,
                )
                .ok();
            }
            match client.as_mut() {
                Some(live) => {
                    let generation = polled.begin();
                    let status = fetch_state(live, record.pid);
                    // A failed call leaves the connection suspect.
                    if matches!(status.state, RunState::Unknown(_)) {
                        client = None;
                    }
                    wait = Duration::from_secs(1);
                    if status.can_update(polled.get().1)
                        && polled.finish(generation, (status.state, status.problem))
                    {
                        wake(id);
                    }
                }
                None => wait = (wait * 2).min(Duration::from_secs(8)),
            }
        }
        let exit = inner.exit.lock().unwrap();
        if exit.is_some() || inner.exited.wait_timeout(exit, wait).unwrap().0.is_some() {
            return;
        }
    }
}

/// Watch the runner until it exits, record how, and say so.
fn monitor(inner: &Inner, log: &Path, start: u64, wake: &Wake, id: MachineId) {
    let status = loop {
        match inner.child.lock().unwrap().try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => break Some(status),
            Err(_) => break None,
        }
        std::thread::sleep(POLL);
    };
    let success = status.is_some_and(|status| status.success());
    let exit = Exit {
        code: status.and_then(|status| status.code()),
        last_error: status
            .filter(|_| !success)
            .map(|status| exit_text(&status, log, start)),
    };
    *inner.exit.lock().unwrap() = Some(exit);
    inner.exited.notify_all();
    wake(id);
}

impl IrisSession {
    fn exited(&self) -> bool {
        self.inner.exit.lock().unwrap().is_some()
    }

    fn call(&self, request: &Request) -> Result<Value> {
        self.call_for(request, Duration::from_secs(10))
    }

    /// One request to the runner, on a connection kept between calls.
    fn call_for(&self, request: &Request, timeout: Duration) -> Result<Value> {
        if self.exited() {
            return Err("the machine has exited".into());
        }
        let mut slot = self.client.lock().unwrap();
        for attempt in 0..2 {
            if slot.is_none() {
                *slot = Some(Client::connect_endpoint(
                    self.record.control_port,
                    self.record.control_socket.as_deref(),
                    CONNECT,
                )?);
            }
            let client = slot.as_mut().expect("connected above");
            let result = client.call_data_timeout(request, timeout);
            match result {
                Ok(data) => return Ok(data),
                // An engine's refusal is an answer; a dead connection is not.
                Err(error)
                    if attempt == 1
                        || matches!(error, origami_protocol::ClientError::Remote { .. }) =>
                {
                    return Err(error.into())
                }
                Err(_) => *slot = None,
            }
        }
        unreachable!("the second attempt returns")
    }

    /// Wait for the exit up to `timeout`; true when it happened.
    fn wait_exit(&self, timeout: Option<Duration>) -> bool {
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        let mut exit = self.inner.exit.lock().unwrap();
        while exit.is_none() {
            let wait = match deadline {
                None => Duration::from_secs(3600),
                Some(deadline) => match deadline.checked_duration_since(Instant::now()) {
                    Some(left) => left,
                    None => return false,
                },
            };
            exit = self.inner.exited.wait_timeout(exit, wait).unwrap().0;
        }
        true
    }
}

impl Session for IrisSession {
    fn id(&self) -> MachineId {
        self.id
    }

    fn display(&self) -> DisplayEndpoint {
        if let Some(attached) = &self.attached {
            return DisplayEndpoint::Frames(attached.clone());
        }
        match &self.display {
            Some(socket) => DisplayEndpoint::Socket(socket.clone()),
            None => DisplayEndpoint::None,
        }
    }

    fn consoles(&self) -> Vec<ConsoleInfo> {
        vec![ConsoleInfo {
            name: CONSOLE.into(),
            primary: true,
        }]
    }

    fn open_console(&self, name: &str) -> Result<Box<dyn ConsoleIo>> {
        if name != CONSOLE {
            return Err(format!("no console named {name}").into());
        }
        if self.console_taken.swap(true, Ordering::SeqCst) {
            return Err("the console is already open".into());
        }
        if self.record.control_socket.is_some() {
            let result = (|| -> Result<Box<dyn ConsoleIo>> {
                let mut client = Client::connect_endpoint(
                    self.record.control_port,
                    self.record.control_socket.as_deref(),
                    CONNECT,
                )?;
                // A busy host holds replies back; a console that fails here stays down.
                client.set_reply_timeout(Duration::from_secs(30));
                client.ping()?;
                let (data, stream) = client.console("", false, None)?;
                let data: origami_protocol::ConsoleData = serde_json::from_value(data)?;
                Ok(Box::new(origami_qemu::RunnerConsole::new(
                    stream,
                    data.live_from.saturating_sub(data.start),
                )))
            })();
            if result.is_err() {
                self.console_taken.store(false, Ordering::SeqCst);
            }
            return result;
        }
        // The runner's raw console port: it connects iris's serial line on
        // the first client and shares it.
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.record.console_port);
        match TcpStream::connect_timeout(&address.into(), Duration::from_secs(5)) {
            Ok(stream) => Ok(Box::new(stream)),
            Err(error) => {
                self.console_taken.store(false, Ordering::SeqCst);
                Err(error.into())
            }
        }
    }

    fn send_input(&self, events: &[origami_engine::InputEvent]) -> Result<()> {
        if let Some(attached) = &self.attached {
            return attached.send_input(events);
        }
        let _ = events;
        Err("this session's display takes its own input".into())
    }

    fn set_host_audio_muted(&self, muted: bool) -> Result<()> {
        self.call(&Request::SetAudioMuted { muted })?;
        Ok(())
    }

    fn control(&self, c: Control) -> Result<()> {
        let request = match c {
            Control::Reset => Request::Reset {},
            Control::Pause => Request::Pause {},
            Control::Resume => Request::Resume {},
            Control::PowerButton => return Err("iris does not model a power button".into()),
            Control::Nmi => return Err("iris does not model an NMI".into()),
        };
        self.call(&request)?;
        // Wait for the runner to confirm it has resumed after a write failure.
        let state = match c {
            Control::Pause => Some(RunState::Paused),
            Control::Resume => Some(RunState::Running),
            _ => None,
        };
        if let Some(state) = state {
            self.polled
                .set_now_if((state, None), |(_, problem)| problem.is_none());
        }
        Ok(())
    }

    fn media(&self, drive: &str, image: Option<&Path>) -> Result<()> {
        if !self.removable.iter().any(|name| name == drive) {
            return Err(format!("{drive} is not a removable drive of this machine").into());
        }
        let drive = Some(drive.to_owned());
        self.call(&match image {
            Some(image) => Request::CdromLoad {
                path: image.display().to_string(),
                drive,
            },
            None => Request::CdromEject { drive },
        })
        .map(|_| ())
    }

    fn screendump(&self, head: usize, path: &Path) -> Result<()> {
        // The first picture waits for the PROM to set a video mode.
        let request = Request::Screenshot {
            head: head as u32,
            path: path.display().to_string(),
        };
        self.call_for(&request, Duration::from_secs(40)).map(|_| ())
    }

    fn stop(&self, how: Stop) -> Result<()> {
        match how {
            Stop::Clean { timeout } => {
                if !self.exited() {
                    let request = Request::Stop {
                        clean: true,
                        timeout: timeout.map(|t| t.as_secs()),
                    };
                    let _ = self.call(&request);
                }
                if !self.wait_exit(timeout) {
                    return Err("the runner is still exiting; it was not killed".into());
                }
                match &*self.inner.exit.lock().unwrap() {
                    Some(Exit { code: Some(0), .. }) => Ok(()),
                    Some(Exit { last_error, .. }) => Err(last_error
                        .clone()
                        .unwrap_or_else(|| "the runner did not exit cleanly".into())
                        .into()),
                    None => Ok(()),
                }
            }
            Stop::Force => {
                {
                    let mut child = self.inner.child.lock().unwrap();
                    if self.record.control_socket.is_some() {
                        if child.try_wait()?.is_none() {
                            child.kill()?;
                        }
                    } else {
                        let _ = child.kill();
                    }
                }
                if self.wait_exit(Some(Duration::from_secs(30))) {
                    Ok(())
                } else {
                    Err("the runner was killed but has not exited after 30 seconds".into())
                }
            }
        }
    }

    fn status(&self) -> Facts {
        if let Some(exit) = &*self.inner.exit.lock().unwrap() {
            return Facts {
                state: RunState::Exited {
                    code: exit.code,
                    signal: None,
                    last_error: exit.last_error.clone(),
                },
                pid: None,
            };
        }
        Facts {
            state: self.polled.get().0,
            pid: Some(self.record.pid),
        }
    }

    fn run_problem(&self) -> Option<RunProblem> {
        if self.inner.exit.lock().unwrap().is_some() {
            return None;
        }
        self.polled.get().1
    }

    fn resets(&self) -> u32 {
        if let Ok(record) = read(&self.dir) {
            self.resets.store(record.resets, Ordering::Release);
        }
        self.resets.load(Ordering::Acquire)
    }

    /// iris names its CPU threads `MIPS-CPU`, `MIPS-CPU1`, ...; a paused CPU
    /// has no thread, so the list can be short while the machine is held.
    fn cpu_times(&self) -> Result<CpuReading> {
        if !origami_engine::CAN_NAME_THREADS {
            return Ok(CpuReading::Unavailable(
                "iris CPU load is measured on Linux and macOS only".into(),
            ));
        }
        Ok(CpuReading::Times(origami_engine::named_thread_times(
            self.record.pid,
            origami_engine::iris_cpu_index,
        )?))
    }
}

#[cfg(test)]
#[test]
fn only_explicit_running_status_clears_a_known_disk_write_problem() {
    use serde_json::json;

    let held = Some(RunProblem::DiskWriteNoSpace);
    for data in [
        Value::Null,
        json!({"pid":7,"state":"prelaunch","problem":null}),
        json!({"pid":7,"state":"paused","problem":null}),
        json!({"pid":7,"state":"paused"}),
        json!({"pid":7,"state":"running"}),
        json!({"pid":7,"state":"running","problem":"invalid"}),
        json!({"pid":7,"state":"made-up","problem":null}),
        json!({"pid":8,"state":"running","problem":null}),
    ] {
        assert!(!read_runner_status(&data, 7).can_update(held), "{data}");
    }
    let status = read_runner_status(&json!({"pid":7,"state":"running","problem":null}), 7);
    assert!(status.can_update(held));
    let older = read_runner_status(&json!({"pid":7,"state":"paused"}), 7);
    assert!(older.can_update(None));
    assert_eq!(older.state, RunState::Paused);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    /// A runner that runs `body`, and the plan to launch it.
    fn runner(dir: &Path, body: &str) -> (std::path::PathBuf, IrisPlan) {
        let runner = dir.join("runner");
        // Written by a child, so no descriptor open for writing is inherited by a fork.
        let written = Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"",
                "sh",
            ])
            .arg(&runner)
            .arg(body)
            .status()
            .unwrap();
        assert!(written.success());
        let machine = dir.join("machine");
        fs::create_dir_all(machine.join("state")).unwrap();
        let plan = IrisPlan {
            runner,
            options: Default::default(),
            machine: origami_machine::files::Texts {
                machine: String::new(),
                host: String::new(),
            },
            name: "cancel".into(),
            hold: false,
            removable: vec![],
            display: false,
        };
        (machine, plan)
    }

    /// The reason stands alone, and an app can tell that trying again helps.
    #[test]
    fn a_runner_that_refuses_a_busy_machine_is_quoted_and_nothing_else() {
        use origami_machine::error::{Kind, Kinded};
        let start = |status: u8| {
            let dir = tempfile::tempdir().unwrap();
            let body = format!("echo 'origami: start it again' >&2; exit {status}");
            let (machine, plan) = runner(dir.path(), &body);
            launch(
                MachineId(1),
                &machine,
                &plan,
                Arc::new(|_| ()),
                None,
                &|| false,
            )
            .err()
            .expect("the runner ended")
        };
        let busy = start(origami_machine::error::BUSY_EXIT);
        assert_eq!(busy.to_string(), "start it again");
        assert_eq!(Kinded::kind_of(busy.as_ref()), Some(Kind::Busy));
        assert!(start(1).to_string().starts_with("the iris runner failed"));
    }

    /// The runner has not answered yet, so the launch waits on it, and a
    /// cancel kills it and ends the launch.
    #[test]
    fn cancelling_a_launch_kills_a_runner_that_has_not_answered() {
        let dir = tempfile::tempdir().unwrap();
        let (machine, plan) = runner(dir.path(), "sleep 60");
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_secs(1));
                cancel.store(true, Ordering::SeqCst);
            });
            launch(
                MachineId(1),
                &machine,
                &plan,
                Arc::new(|_| ()),
                None,
                &|| cancel.load(Ordering::SeqCst),
            )
        });
        let error = result.err().expect("a cancelled launch fails").to_string();
        assert!(error.contains("cancelled"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    /// A runner that takes its time over the console, as on a loaded host.
    struct SlowRunner;

    impl origami_protocol::Handler for SlowRunner {
        fn engine(&self) -> String {
            "iris".into()
        }

        fn handle(&self, _: &origami_protocol::Conn, _: Request) -> origami_protocol::Outcome {
            std::thread::sleep(Duration::from_secs(3));
            let data = origami_protocol::ConsoleData {
                start: 0,
                live_from: 0,
                leased: false,
                conn: 1,
            };
            origami_protocol::Outcome::Raw(origami_protocol::Reply::data(data))
        }
    }

    #[test]
    fn a_console_opens_on_a_slow_runner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("control");
        let _server = origami_protocol::Server::bind_unix(&socket, Arc::new(SlowRunner)).unwrap();
        let io = || Io::Null;
        let child =
            ManagedChild::spawn(Command::new("true"), ChildIo::new(io(), io(), io()), false)
                .unwrap();
        let session = IrisSession {
            id: MachineId(1),
            inner: Arc::new(Inner {
                child: Mutex::new(child),
                exit: Mutex::new(None),
                exited: Condvar::new(),
            }),
            record: Record {
                control_socket: Some(socket),
                ..Default::default()
            },
            removable: vec![],
            display: None,
            console_taken: AtomicBool::new(false),
            dir: dir.path().to_path_buf(),
            resets: AtomicU32::new(0),
            client: Mutex::new(None),
            polled: Arc::new(Polled::new((RunState::Running, None))),
            attached: None,
        };
        session.open_console(CONSOLE).unwrap();
    }
}
