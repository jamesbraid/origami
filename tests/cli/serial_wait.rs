//! `serial wait`: which pattern matched, and the exit status for each outcome.

use crate::support::{self, create, run, Running};
use std::fs;
use std::path::{Path, PathBuf};

/// A running machine whose guest plays `script`.
fn started(root: &Path, script: &str, extra: &[&str]) -> (PathBuf, Running) {
    let machine = create(root, "machine", "origin200-1", &[]);
    let guard = Running::new(root, &machine);
    let file = root.join("guest.txt");
    fs::write(&file, script).unwrap();
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", format!("guest-file={}", file.display()))
        .args(["run", "-d", "--display", "none", "-m"])
        .arg(&machine)
        .args(extra)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    (machine, guard)
}

#[test]
fn the_first_pattern_to_appear_wins_and_a_timeout_exits_3() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), "outln PANIC: fake\noutln login:\n", &[]);
    let path = machine.to_str().unwrap();
    let wait = |patterns: &[&str], timeout: &str| {
        let mut args = vec!["serial", "wait", "-m", path, "--since", "0"];
        args.extend(["--timeout-ms", timeout]);
        args.extend(patterns);
        run(root.path(), &args)
    };

    let matched = wait(&["login:", "PANIC:"], "10000");
    assert_eq!(matched.status.code(), Some(0), "{matched:?}");
    let text = String::from_utf8_lossy(&matched.stdout);
    assert!(text.ends_with(": PANIC:\n"), "{text}");

    let timed_out = wait(&["never"], "200");
    assert_eq!(timed_out.status.code(), Some(3), "{timed_out:?}");
}

#[test]
fn a_guest_that_powers_off_ends_the_wait_with_exit_4() {
    let root = tempfile::tempdir().unwrap();
    // Ephemeral, so the exit note is deleted with the run's directory.
    let (machine, _guard) = started(root.path(), "wait 5000\npoweroff\n", &["--ephemeral"]);
    let ended = run(
        root.path(),
        &[
            "serial",
            "wait",
            "-m",
            machine.to_str().unwrap(),
            "--since",
            "0",
            "never",
        ],
    );
    assert_eq!(ended.status.code(), Some(4), "{ended:?}");
    let error = String::from_utf8_lossy(&ended.stderr);
    assert!(error.contains("the guest powered off"), "{error}");
}
