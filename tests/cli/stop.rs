//! `origami stop` returns when the machine has exited, not when it was asked to.

use crate::support::{self, create, ok, Running};
use origami_machine::control::{self, Record};
use origami_qemu::control as qemu_control;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

const NAME: &str = "sgi-stop-test";

/// A QMP endpoint that answers like QEMU and, once told to quit, keeps the
/// machine lock for `fold` more before letting go, as a QEMU does while it
/// folds a CHD disk's changes into the image.
fn fake_machine(dir: &std::path::Path, fold: Duration) -> std::thread::JoinHandle<Instant> {
    let lock = control::lock_for_edit(dir, "test").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let record = Record {
        pid: std::process::id(),
        qmp_port: listener.local_addr().unwrap().port(),
        console_port: 0,
        name: NAME.into(),
        qemu_pid: 0,
        ..Default::default()
    };
    control::write(dir, &record).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        writeln!(
            stream,
            r#"{{"QMP": {{"version": {{"qemu": {{"major": 0, "minor": 0, "micro": 0}}, "package": ""}}, "capabilities": []}}}}"#
        )
        .unwrap();
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            if line.contains("query-name") {
                writeln!(stream, r#"{{"return": {{"name": "{NAME}"}}}}"#).unwrap();
            } else if line.contains("quit") {
                writeln!(stream, r#"{{"return": {{}}}}"#).unwrap();
                std::thread::sleep(fold);
                // Stamp first: stop may return the instant the lock drops.
                let released = Instant::now();
                drop(lock);
                return released;
            } else {
                writeln!(stream, r#"{{"return": {{}}}}"#).unwrap();
            }
        }
        panic!("the client left without asking to quit");
    })
}

#[test]
fn stop_waits_for_a_slow_exit() {
    let root = tempfile::tempdir().unwrap();
    let fold = Duration::from_millis(2500);
    let machine = fake_machine(root.path(), fold);
    let started = Instant::now();
    qemu_control::stop(root.path()).unwrap();
    let returned = Instant::now();
    let released = machine.join().unwrap();
    assert!(
        returned >= released,
        "stop returned {:?} before the machine let go",
        released - returned
    );
    assert!(started.elapsed() >= fold, "stop returned during the fold");
    assert!(!control::is_locked(root.path()).unwrap());
}

#[test]
fn stop_of_a_machine_that_is_not_running_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    assert!(qemu_control::stop(root.path()).is_err());
}

/// A stop that was interrupted leaves QEMU folding with its QMP endpoint no
/// longer answering. Stopping again must keep waiting, not report an error.
#[test]
fn a_second_stop_waits_while_qemu_no_longer_answers() {
    let root = tempfile::tempdir().unwrap();
    let lock = control::lock_for_edit(root.path(), "test").unwrap();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    drop(silent);
    control::write(
        root.path(),
        &Record {
            pid: std::process::id(),
            qmp_port: port,
            console_port: 0,
            name: NAME.into(),
            qemu_pid: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let fold = Duration::from_millis(1500);
    let release = std::thread::spawn(move || {
        std::thread::sleep(fold);
        drop(lock);
    });
    let started = Instant::now();
    qemu_control::stop(root.path()).unwrap();
    assert!(started.elapsed() >= fold, "stop returned during the fold");
    release.join().unwrap();
}

#[test]
fn stop_reports_a_dead_machine_whose_lock_is_free() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("state")).unwrap();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    drop(silent);
    control::write(
        root.path(),
        &Record {
            pid: std::process::id(),
            qmp_port: port,
            console_port: 0,
            name: NAME.into(),
            qemu_pid: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(qemu_control::stop(root.path()).is_err());
}

#[test]
fn force_stop_of_a_machine_that_is_not_running_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("state")).unwrap();
    control::write(
        root.path(),
        &Record {
            pid: std::process::id(),
            qmp_port: 0,
            console_port: 0,
            name: NAME.into(),
            qemu_pid: 1,
            ..Default::default()
        },
    )
    .unwrap();
    // The machine lock is free: nothing runs, so nothing is killed, whatever
    // pid the record names.
    let error = qemu_control::force_stop(root.path())
        .unwrap_err()
        .to_string();
    assert!(error.contains("not running"), "{error}");
}

#[test]
fn force_stop_will_not_guess_at_a_record_that_does_not_name_qemu() {
    let root = tempfile::tempdir().unwrap();
    let _lock = control::lock_for_edit(root.path(), "test").unwrap();
    control::write(
        root.path(),
        &Record {
            pid: std::process::id(),
            qmp_port: 0,
            console_port: 0,
            name: NAME.into(),
            qemu_pid: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let error = qemu_control::force_stop(root.path())
        .unwrap_err()
        .to_string();
    assert!(error.contains("older origami"), "{error}");
}

/// A running machine whose guest plays `script`.
fn running(root: &std::path::Path, script: &str) -> (std::path::PathBuf, Running) {
    running_with(root, script, &[])
}

fn running_with(
    root: &std::path::Path,
    script: &str,
    extra: &[&str],
) -> (std::path::PathBuf, Running) {
    let machine = create(root, "machine", "origin200-1", &[]);
    let guest = root.join("guest.txt");
    std::fs::write(&guest, script).unwrap();
    let guard = Running::new(root, &machine);
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", format!("guest-file={}", guest.display()))
        .args(["run", "-d", "--display", "none", "-m"])
        .arg(&machine)
        .args(extra)
        .output()
        .unwrap();
    assert!(output.status.success());
    (machine, guard)
}

/// Run `stop --halt` and return its success and standard error.
fn halt(root: &std::path::Path, machine: &std::path::Path, extra: &[&str]) -> (bool, String) {
    let output = support::origami(root)
        .args(["stop", "--halt", "-m"])
        .arg(machine)
        .args(extra)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    (output.status.success(), said)
}

const SHELL: &str = "out IRIS console login:\\x20\nin root\\r\nout \\r\\n#\\x20\n";

#[test]
fn halt_returns_once_the_guest_has_powered_off() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let script = format!("{SHELL}shell IRIX64\nin halt -p\\r\nwait 500\npoweroff\n");
    let (machine, _guard) = running(root, &script);
    let (halted, said) = halt(root, &machine, &[]);
    assert!(halted, "{said}");
    let info = ok(root, &["info", "-m", machine.to_str().unwrap()]);
    assert!(info.contains("stopped (the guest powered off)"), "{info}");
}

/// Each guest that cannot be halted is left running, with the way out named.
#[test]
fn a_guest_that_cannot_be_halted_is_left_running() {
    let cases = [
        (
            "no power-off",
            format!("{SHELL}shell IRIX64\nin halt -p\\r\n"),
            "did not power off",
        ),
        (
            "password",
            "out IRIS console login:\\x20\nin root\\r\nout \\r\\nPassword:\n".into(),
            "password",
        ),
        // `halt -p` here would power the machine off, so it must not be sent.
        (
            "not IRIX",
            format!("{SHELL}shell Linux\nin halt -p\\r\npoweroff\n"),
            "not IRIX",
        ),
    ];
    for (case, script, why) in cases {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let (machine, _guard) = running(root, &script);
        let (halted, said) = halt(root, &machine, &["--timeout-ms", "5000"]);
        assert!(!halted, "{case}");
        assert!(said.contains(why), "{case}: {said}");
        assert!(
            said.contains("`origami stop` ends it at once"),
            "{case}: {said}"
        );
        assert!(control::is_locked(&machine).unwrap(), "{case}");
    }
}

/// A disposable run's exit note is deleted with its directory.
#[test]
fn halt_of_a_disposable_machine_tells_a_power_off_from_a_crash() {
    for (end, clean) in [("poweroff", true), ("crash", false)] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let script = format!("{SHELL}shell IRIX64\nin halt -p\\r\nwait 500\n{end}\n");
        let (machine, _guard) = running_with(root, &script, &["--ephemeral"]);
        let (halted, said) = halt(root, &machine, &[]);
        assert_eq!(halted, clean, "{end}: {said}");
        if !clean {
            assert!(said.contains("not by the guest powering off"), "{said}");
        }
    }
}
