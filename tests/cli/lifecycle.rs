//! Starting, watching and stopping a machine: the background runner and the
//! fake QEMU it supervises, including the ways QEMU misbehaves.

use crate::support::{self, create, fail, fake_argv, fake_log, ok, wait_until, Running};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

const START: &[&str] = &["-d", "--display", "none"];

fn start(root: &std::path::Path, machine: &std::path::Path) -> String {
    let mut args = vec!["run", "-m", machine.to_str().unwrap()];
    args.extend(START);
    ok(root, &args)
}

fn status_line(root: &Path, path: &str) -> String {
    let out = ok(root, &["info", "-m", path]);
    out.lines()
        .find_map(|line| line.strip_prefix("status: "))
        .unwrap_or_else(|| panic!("no status line in:\n{out}"))
        .to_owned()
}

#[test]
fn a_machine_runs_in_the_background_and_stops() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    assert!(status_line(root, path).starts_with("stopped"));

    let _guard = Running::new(root, &machine);
    let started = start(root, &machine);
    let pid = started
        .trim()
        .strip_prefix("running: pid ")
        .unwrap_or_else(|| panic!("unexpected output {started:?}"));
    assert_eq!(
        status_line(root, path).trim(),
        format!("running (pid {pid})")
    );

    // The runner gave QEMU the control endpoints the product relies on.
    let argv = fake_argv(&machine);
    assert!(argv.iter().any(|arg| arg.starts_with("unix:")), "{argv:?}");
    assert!(support::has_option(&argv, "-display", "none"), "{argv:?}");
    assert!(
        argv.iter()
            .any(|arg| arg.starts_with("socket,id=origami-console,path=")),
        "{argv:?}"
    );

    assert_eq!(ok(root, &["stop", "-m", path]).trim(), "stopped");
    assert_eq!(status_line(root, path).trim(), "stopped");
    assert!(fake_log(&machine).contains(&"exit".to_string()));
    assert!(!machine.join("state/run.json").exists());
}

#[test]
fn reset_resets_the_guest_and_leaves_the_machine_running() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    assert!(!fail(root, &["reset", "-m", path]).is_empty());
    let _guard = Running::new(root, &machine);
    start(root, &machine);
    assert_eq!(ok(root, &["reset", "-m", path]).trim(), "reset");
    assert!(fake_log(&machine).contains(&"qmp system_reset".to_string()));
    assert!(status_line(root, path).starts_with("running"));
}

/// `stop --force` is for a QEMU that will not quit: it ends the process
/// without the clean exit a quit gives it.
#[test]
fn stop_force_kills_qemu_without_a_clean_exit() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let _guard = Running::new(root, &machine);
    start(root, &machine);
    assert_eq!(ok(root, &["stop", "--force", "-m", path]).trim(), "stopped");
    assert!(status_line(root, path).starts_with("stopped"));
    assert!(!fake_log(&machine).contains(&"exit".to_string()));
    assert!(!machine.join("state/run.json").exists());
    // It can be started again.
    start(root, &machine);
    assert!(status_line(root, path).starts_with("running"));
}

#[test]
fn a_running_machine_cannot_be_started_again() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let _guard = Running::new(root, &machine);
    start(root, &machine);
    let path = machine.to_str().unwrap();
    let error = fail(root, &["run", "-m", path, "-d", "--display", "none"]);
    assert!(error.contains("already running"), "{error}");
    // Nor can it be edited under QEMU.
    let error = fail(root, &["net", "set", "-m", path, "--mode", "none"]);
    assert!(error.contains("stop the machine"), "{error}");
}

/// QEMU takes a quit and keeps the machine for a while before it exits, as
/// it does while it folds a CHD disk's changes into the image. `stop` has to
/// outwait it, and the machine is not stopped until it has.
#[test]
fn stop_waits_for_qemu_to_finish_folding() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let _guard = Running::new(root, &machine);
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", "fold=5000")
        .args(["run", "-m", path, "-d", "--display", "none"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let asked = Instant::now();
    let stop = support::origami(root)
        .args(["stop", "-m", path])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    #[cfg(target_os = "linux")]
    wait_until("info to say so", Duration::from_secs(5), || {
        status_line(root, path).starts_with("saving disks")
    });
    let output = stop.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(
        asked.elapsed() >= Duration::from_millis(5000),
        "{:?}",
        asked.elapsed()
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("waiting for QEMU to exit"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // It is stopped now, not stopping.
    assert!(status_line(root, path).starts_with("stopped"));
    assert!(fake_log(&machine).contains(&"exit".to_string()));
}

/// The runner is killed and QEMU, told to quit, is still writing: the machine
/// is neither stopped nor free to start until the process has gone.
#[cfg(target_os = "linux")]
#[test]
fn a_qemu_that_outlives_its_runner_is_waited_for_while_it_folds() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let _guard = Running::new(root, &machine);
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", "ignore-term,fold=9000")
        .args(["run", "-m", path, "-d", "--display", "none"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let record = origami_machine::control::read(&machine).unwrap();
    // SAFETY: SIGKILL to the runner this test started.
    unsafe { libc::kill(record.pid as libc::pid_t, libc::SIGKILL) };
    wait_until("the runner to die", Duration::from_secs(10), || {
        !origami_machine::control::is_locked(&machine).unwrap()
    });
    let stop = || {
        let mut command = support::origami(root);
        command.args(["stop", "-m", path]);
        command
    };
    let first = stop().spawn().unwrap();
    wait_until("QEMU to take the quit", Duration::from_secs(10), || {
        fake_log(&machine).iter().any(|line| line.contains("quit"))
    });

    // Its request is still unanswered when QEMU exits.
    let second = stop().spawn().unwrap();
    let status = status_line(root, path);
    assert!(status.starts_with("saving disks"), "{status}");
    let error = fail(root, &["run", "-m", path, "-d", "--display", "none"]);
    assert!(error.contains("wait for it to exit"), "{error}");
    assert!(second.wait_with_output().unwrap().status.success());
    assert!(fake_log(&machine).contains(&"exit".to_string()));
    assert!(first.wait_with_output().unwrap().status.success());
}

/// Its starter tells a refusal by the status and shows the reason alone.
#[test]
fn a_runner_refuses_a_machine_in_use_with_a_status_of_its_own() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let _held = origami_machine::control::lock_for_edit(&machine, "testing").unwrap();
    let serve = ["serve", machine.to_str().unwrap(), "--display", "none"];
    let output = support::origami(root).args(serve).output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(75), "{error}");
    assert!(error.contains("origami: stop the machine"), "{error}");
}

#[test]
fn qemu_that_exits_before_it_is_ready_is_reported_with_its_message() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", "exit-early")
        .args(["run", "-m", path, "-d", "--display", "none"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("machine failed to start"), "{error}");
    assert!(
        error.contains("QEMU exited before QMP was ready"),
        "{error}"
    );
    assert!(
        error.contains("full log:") && error.contains("runner.log"),
        "{error}"
    );
    // An ephemeral run deletes its log with its directory, but not the message.
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", "exit-early")
        .args(["run", "-m", path, "-d", "--display", "none", "--ephemeral"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("QEMU exited before QMP was ready"),
        "{error}"
    );
    assert!(status_line(root, path).starts_with("stopped"));
    // The failure left nothing behind that blocks the next start.
    start(root, &machine);
    let _guard = Running::new(root, &machine);
}

/// Start `origami run` with `mode` for a machine whose QEMU behaves as `fake` says.
#[cfg(unix)]
fn starting(root: &Path, machine: &Path, fake: &str, mode: &[&str]) -> std::process::Child {
    use std::process::Stdio;
    support::origami(root)
        .env("ORIGAMI_FAKE", fake)
        .args(["run", "-m", machine.to_str().unwrap(), "--display", "none"])
        .args(mode)
        .stdout(Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

/// The pid the fake QEMU logged.
#[cfg(unix)]
fn qemu_pid(machine: &Path) -> u32 {
    fake_log(machine)
        .iter()
        .find_map(|line| line.strip_prefix("pid ")?.parse().ok())
        .expect("the fake QEMU logged no pid")
}

/// Whether process `pid` is alive.
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// A slow host keeps QEMU busy opening its disks for longer than any fixed
/// limit would allow. While it is alive it is starting, not failed.
#[cfg(unix)]
#[test]
fn qemu_that_greets_late_is_a_started_machine() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let go = root.join("go");
    let _guard = Running::new(root, &machine);
    let mut run = starting(
        root,
        &machine,
        &format!("starting={}", go.display()),
        &["-d"],
    );
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        run.try_wait().unwrap().is_none(),
        "the start gave up on a QEMU that was still starting"
    );
    fs::write(&go, "go").unwrap();
    let output = run.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(status_line(root, path).starts_with("running"));
}

/// A QEMU that dies while starting is reported when it dies.
#[cfg(unix)]
#[test]
fn qemu_that_exits_while_starting_is_reported_at_once() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let go = root.join("go");
    let started = Instant::now();
    let mut run = starting(
        root,
        &machine,
        &format!("starting={}", go.display()),
        &["-d"],
    );
    std::thread::sleep(Duration::from_secs(1));
    assert!(run.try_wait().unwrap().is_none());
    fs::write(&go, "exit").unwrap();
    let output = run.wait_with_output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("QEMU exited before QMP was ready"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(30), "{error}");
    assert!(status_line(root, path).starts_with("stopped"));
}

/// Cancelling a start is the only bound on a QEMU that never greets: it ends
/// the wait, stops QEMU and says so.
#[cfg(unix)]
#[test]
fn cancelling_a_start_stops_a_qemu_that_never_opens_qmp() {
    cancelled_start("no-qmp,lifetime=60");
}

#[cfg(unix)]
#[test]
fn cancelling_a_start_stops_a_qemu_that_accepts_qmp_but_never_answers() {
    cancelled_start("hang,lifetime=60");
}

/// Run in the foreground, Ctrl-C ends the wait and stops QEMU the same way.
#[cfg(unix)]
#[test]
fn interrupting_a_foreground_start_stops_a_qemu_that_never_opens_qmp() {
    cancelled_start_in(&[], "no-qmp,lifetime=60");
}

#[cfg(unix)]
fn cancelled_start(fake: &str) {
    cancelled_start_in(&["-d"], fake);
}

#[cfg(unix)]
fn cancelled_start_in(mode: &[&str], fake: &str) {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let run = starting(root, &machine, fake, mode);
    let qemu = {
        let mut pid = None;
        wait_until("QEMU to start", Duration::from_secs(20), || {
            pid = fake_log(&machine)
                .iter()
                .find_map(|line| line.strip_prefix("pid ")?.parse::<u32>().ok());
            pid.is_some()
        });
        pid.unwrap()
    };
    // Ctrl-C reaches the command alone here, as it does from a script.
    unsafe { libc::kill(run.id() as i32, libc::SIGINT) };
    let cancelled = Instant::now();
    let output = run.wait_with_output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("cancelled"), "{error}");
    // A detached start names the signal: its caller may not know it sent one.
    assert!(
        mode.is_empty() || error.contains("SIGINT or SIGTERM"),
        "{error}"
    );
    wait_until("QEMU to stop", Duration::from_secs(15), || !alive(qemu));
    assert!(cancelled.elapsed() < Duration::from_secs(15));
    assert!(!machine.join("state/run.json").exists());
    assert!(status_line(root, path).starts_with("stopped"));
}

/// A start whose starter is gone has no run record for `stop` to find. The
/// runner that waits for QEMU holds the machine lock, and stop cancels it.
#[cfg(unix)]
#[test]
fn stop_cancels_a_start_whose_starter_is_gone() {
    for force in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let machine = create(root, "machine", "origin200-1", &[]);
        let path = machine.to_str().unwrap();
        let run = starting(root, &machine, "no-qmp,lifetime=60", &["-d"]);
        wait_until("QEMU to start", Duration::from_secs(20), || {
            fake_log(&machine)
                .iter()
                .any(|line| line.starts_with("pid "))
        });
        let qemu = qemu_pid(&machine);
        // The starter dies without a word, as a crashed app does.
        unsafe { libc::kill(run.id() as i32, libc::SIGKILL) };
        run.wait_with_output().unwrap();
        assert!(status_line(root, path).starts_with("running: foreground or starting"));
        let mut stop = vec!["stop", "-m", path];
        if force {
            stop.push("--force");
        }
        assert_eq!(ok(root, &stop).trim(), "stopped");
        wait_until("QEMU to stop", Duration::from_secs(15), || !alive(qemu));
        assert!(status_line(root, path).starts_with("stopped"));
        assert!(!machine.join("state/start-cancelled").exists());
    }
}

/// Another command that finds the machine busy must not take the cancel of
/// the start that has it. The runner reads it only between slow probes.
#[cfg(unix)]
#[test]
fn another_command_does_not_eat_a_start_s_cancel() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let run = starting(root, &machine, "hang,lifetime=60", &["-d"]);
    wait_until("QEMU to start", Duration::from_secs(20), || {
        fake_log(&machine)
            .iter()
            .any(|line| line.starts_with("pid "))
    });
    let qemu = qemu_pid(&machine);
    unsafe { libc::kill(run.id() as i32, libc::SIGINT) };
    let cancelled = Instant::now();
    std::thread::sleep(Duration::from_millis(250));
    let other = starting(root, &machine, "hang,lifetime=60", &[]);
    let output = run.wait_with_output().unwrap();
    assert!(
        cancelled.elapsed() < Duration::from_secs(20),
        "the cancel was lost: the start ran on until QEMU's own lifetime ended"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("cancelled"));
    wait_until("QEMU to stop", Duration::from_secs(15), || !alive(qemu));
    assert!(!other.wait_with_output().unwrap().status.success());
}

/// An edit holds the machine lock with no QEMU to cancel. Stop says the
/// machine is busy, and leaves nothing behind to cancel a later start.
#[cfg(unix)]
#[test]
fn stop_leaves_a_machine_that_is_being_edited_alone() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let edit = origami_machine::control::lock_for_edit(&machine, "test").unwrap();
    let mut stop = support::origami(root)
        .args(["stop", "-m", path])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while stop.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let ended = stop.try_wait().unwrap().is_some();
    if !ended {
        stop.kill().unwrap();
    }
    let output = stop.wait_with_output().unwrap();
    assert!(ended, "stop waited for the edit to end");
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("being changed"), "{error}");
    drop(edit);
    assert!(!machine.join("state/start-cancelled").exists());
    // Nothing cancels the start that follows.
    let _guard = Running::new(root, &machine);
    start(root, &machine);
}

/// A runner that died without cleaning up leaves its name behind, and its pid
/// can be a live process by now. Taking the lock for an edit clears it.
#[cfg(unix)]
#[test]
fn a_stale_runner_name_does_not_make_an_edit_a_start() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let mut unrelated = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    fs::write(machine.join("state/runner.pid"), unrelated.id().to_string()).unwrap();
    let edit = origami_machine::control::lock_for_edit(&machine, "test").unwrap();
    let mut stop = support::origami(root)
        .args(["stop", "-m", path])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while stop.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let ended = stop.try_wait().unwrap().is_some();
    if !ended {
        stop.kill().unwrap();
    }
    let output = stop.wait_with_output().unwrap();
    drop(edit);
    let _ = unrelated.kill();
    let _ = unrelated.wait();
    assert!(ended, "stop took the edit for a start and waited");
    assert!(String::from_utf8_lossy(&output.stderr).contains("being changed"));
    let _guard = Running::new(root, &machine);
    start(root, &machine);
}

/// A cancel left behind by an earlier stop must not cancel the next start.
#[cfg(unix)]
#[test]
fn a_stale_cancel_does_not_cancel_the_next_start() {
    for mode in [&["-d"][..], &[][..]] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let machine = create(root, "machine", "origin200-1", &[]);
        let path = machine.to_str().unwrap();
        fs::write(machine.join("state/start-cancelled"), "").unwrap();
        let _guard = Running::new(root, &machine);
        let run = starting(root, &machine, "lifetime=60", mode);
        wait_until("the machine to run", Duration::from_secs(20), || {
            status_line(root, path).starts_with("running (pid")
        });
        drop(run);
    }
}

#[test]
fn a_machine_whose_qemu_crashes_is_stopped_and_can_start_again() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let crash = root.join("crash");
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", format!("crash-when={}", crash.display()))
        .args(["run", "-m", path, "-d", "--display", "none"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(&crash, "").unwrap();
    wait_until(
        "the crashed machine to read as stopped",
        Duration::from_secs(20),
        || status_line(root, path).starts_with("stopped"),
    );
    assert!(!machine.join("state/run.json").exists());
    let status = status_line(root, path);
    assert!(
        status.starts_with("stopped unexpectedly (crashed"),
        "{status}"
    );
    let _guard = Running::new(root, &machine);
    start(root, &machine);
}

/// The runner removes `state/run.json` as soon as QEMU exits, which can fall
/// between `status` checking the machine and reporting it. Here QEMU goes in
/// the middle of its last QMP answer, which makes that every time.
#[test]
fn status_reports_a_machine_whose_qemu_exits_while_it_looks() {
    use std::io::{BufRead, BufReader, Write};
    let root = tempfile::tempdir().unwrap();
    let dir = create(root.path(), "machine", "origin200-1", &[]);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let record = origami_machine::control::Record {
        pid: 4242,
        qmp_port: listener.local_addr().unwrap().port(),
        console_port: 0,
        name: "sgi-exits-while-asked".into(),
        qemu_pid: 0,
        ..Default::default()
    };
    origami_machine::control::write(&dir, &record).unwrap();
    let qemu = {
        let dir = dir.clone();
        let name = record.name.clone();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            writeln!(
                stream,
                r#"{{"QMP": {{"version": {{"qemu": {{"major": 0, "minor": 0, "micro": 0}}, "package": ""}}, "capabilities": []}}}}"#
            )
            .unwrap();
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                if line.unwrap().contains("query-name") {
                    origami_machine::control::clear_if_current(&dir, &record);
                    writeln!(stream, r#"{{"return": {{"name": "{name}"}}}}"#).unwrap();
                    return;
                }
                writeln!(stream, r#"{{"return": {{}}}}"#).unwrap();
            }
        })
    };
    let status = status_line(root.path(), dir.to_str().unwrap());
    qemu.join().unwrap();
    assert_eq!(status, "running (pid 4242)");
    assert_eq!(status_line(root.path(), dir.to_str().unwrap()), "stopped");
}

#[test]
fn a_run_record_left_by_a_dead_machine_is_not_a_running_machine() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    // A port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    fs::create_dir_all(machine.join("state")).unwrap();
    fs::write(
        machine.join("state/run.json"),
        format!(
            r#"{{"pid": 2147483000, "qmp_port": {port}, "console_port": {port}, "name": "gone"}}"#
        ),
    )
    .unwrap();
    assert!(status_line(root, path).starts_with("stopped"));
    let error = fail(root, &["stop", "-m", path]);
    assert!(!error.is_empty());
    // The stale record does not stop a start from replacing it.
    let _guard = Running::new(root, &machine);
    start(root, &machine);
    assert!(status_line(root, path).starts_with("running"));
}

#[test]
fn the_console_reaches_the_guest() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let _guard = Running::new(root, &machine);
    start(root, &machine);
    let mut console = origami_qemu::connect_console(&machine).unwrap();
    let mut seen = Vec::new();
    let timeout = Duration::from_secs(10);
    console
        .wait_for(b"console login: ", timeout, &mut seen)
        .unwrap();
    console.command("root", b"# ", timeout, &mut seen).unwrap();
    let uname = console
        .command("uname -m", b"# ", timeout, &mut seen)
        .unwrap();
    assert!(uname.contains("IP27"), "{uname}");
    let hinv = console.command("hinv", b"# ", timeout, &mut seen).unwrap();
    assert!(hinv.contains("Main memory size"), "{hinv}");
    assert!(String::from_utf8_lossy(&seen).contains("The system is coming up."));
}

#[test]
fn the_machine_list_and_version_come_from_the_runtime() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machines = ok(root, &["presets"]);
    assert!(machines.contains("origin200-1"), "{machines}");
    let version = ok(root, &["--version"]);
    assert!(version.starts_with("Origami "), "{version}");
    assert!(version.contains("QEMU 0.0.0 (origami fake)\n"), "{version}");
    assert!(
        version.contains("Instigator 0.0.0 (origami fake)\n"),
        "{version}"
    );
}

#[test]
fn show_command_points_qemu_at_its_data_directory() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let shown = ok(
        root,
        &["info", "--command", "-m", machine.to_str().unwrap()],
    );
    assert!(shown.contains(" -L "), "{shown}");
    let data = Path::new("share").join("origami").join("qemu");
    assert!(shown.contains(&data.display().to_string()), "{shown}");
}

#[test]
fn stopping_a_machine_that_is_not_running_says_so() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    for args in [["stop", "-m", path, ""], ["stop", "--force", "-m", path]] {
        let args: Vec<&str> = args.into_iter().filter(|a| !a.is_empty()).collect();
        assert_eq!(ok(root, &args).trim(), "not running");
    }
}

#[test]
fn a_command_on_a_stopped_machine_says_it_is_not_running() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let error = fail(root, &["guest", "state", "-m", machine.to_str().unwrap()]);
    assert!(error.contains("the machine is not running"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_port_binding_can_be_removed_stopped_or_running() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let socket = root.join("uart.sock");
    let bind = [
        "port",
        "bind",
        "-m",
        path,
        "ioc3_b",
        socket.to_str().unwrap(),
    ];
    let unbind = ["port", "unbind", "-m", path, "ioc3_b"];

    ok(root, &bind);
    ok(root, &unbind);
    assert_eq!(ok(root, &["port", "ls", "-m", path]), "");

    let _guard = Running::new(root, &machine);
    start(root, &machine);
    ok(root, &bind);
    assert!(socket.exists());
    ok(root, &unbind);
    assert!(!socket.exists());
    assert_eq!(ok(root, &["port", "ls", "-m", path]), "");
    let refused = fail(root, &unbind);
    assert!(refused.contains("port ioc3_b is not bound; see origami port ls"));
}

#[cfg(not(feature = "iris"))]
#[test]
fn an_iris_machine_is_not_created_without_iris() {
    let root = tempfile::tempdir().unwrap();
    let machine = root.path().join("indy");
    let path = machine.to_str().unwrap();
    for engine in [&["--engine", "iris"][..], &[]] {
        let output = support::origami(root.path())
            .args(["create", path, "--preset", "indy"])
            .args(engine)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{engine:?}");
        assert!(stderr.contains("built without iris"), "{stderr}");
        assert!(!machine.exists());
    }
}

/// The script does not act on QEMU's option, which is all there is on macOS.
#[cfg(target_os = "linux")]
#[test]
fn a_qemu_asked_what_it_builds_goes_with_a_killed_origami() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let (qemu, pid) = (
        support::fake_runtime(root).join("qemu-system-mips64"),
        root.join("pid"),
    );
    std::fs::remove_file(&qemu).unwrap();
    let body = format!("echo $$ $* > {}\nexec sleep 60\n", pid.display());
    support::script(&qemu, &body);
    let mut origami = support::origami(root).arg("presets").spawn().unwrap();
    let asked = || std::fs::read_to_string(&pid).unwrap_or_default();
    support::wait_until("QEMU to start", Duration::from_secs(30), || {
        asked().ends_with('\n')
    });
    let asked = asked();
    assert!(asked.contains("-run-with exit-with-parent=on"), "{asked}");
    origami.kill().unwrap();
    origami.wait().unwrap();
    let left = format!("/proc/{}/cmdline", asked.split(' ').next().unwrap());
    support::wait_until("QEMU to go", Duration::from_secs(10), || {
        std::fs::read(&left).is_ok_and(|line| line.is_empty()) || !Path::new(&left).exists()
    });
}

#[cfg(not(feature = "iris"))]
#[test]
fn iris_only_presets_are_listed_when_iris_can_run_them() {
    let root = tempfile::tempdir().unwrap();
    assert!(!ok(root.path(), &["presets"]).contains("indy"));
    let output = support::origami(root.path())
        .env("ORIGAMI_IRIS", "iris")
        .arg("presets")
        .output()
        .unwrap();
    let table = String::from_utf8_lossy(&output.stdout);
    let indy = table.lines().find(|line| line.starts_with("indy "));
    assert!(
        indy.is_some_and(|l| l.ends_with("(iris engine only)")),
        "{table}"
    );
}

#[test]
fn qemu_clock_options_are_refused_on_iris() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    for (option, verb) in [
        (["--icount", "3"], &["run", "-m", path][..]),
        (["--rtc", "2001-01-01T00:00:00Z"], &["run", "-m", path]),
        (["--rtc", "vm"], &["serve", path]),
    ] {
        let output = support::origami(root)
            .args(verb)
            .args(["--engine", "iris", "--iris", "no-such-iris"])
            .args(option)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{option:?}");
        let refusal = format!("{} does not apply to the iris engine", option[0]);
        assert!(stderr.contains(&refusal), "{stderr}");
    }
}

#[test]
fn an_iris_program_is_not_ignored_on_a_qemu_machine() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    for verb in [&["run", "-m", path][..], &["serve", path]] {
        let output = support::origami(root)
            .args(verb)
            .args(["--iris", "no-such-iris"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{verb:?}");
        assert!(stderr.contains("--engine iris"), "{stderr}");
    }
}

#[test]
fn serial_send_can_press_return() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    let script = root.join("echo.txt");
    fs::write(&script, "in root\\r\noutln got-return\n").unwrap();
    let _guard = Running::new(root, &machine);
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", format!("guest-file={}", script.display()))
        .args(["run", "-m", path])
        .args(START)
        .output()
        .unwrap();
    assert!(output.status.success());
    ok(root, &["serial", "send", "-m", path, "--enter", "root"]);
    let wait = ["serial", "wait", "-m", path, "got-return", "--since", "0"];
    ok(root, &wait);
}
