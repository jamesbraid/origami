//! `serial wait`: which pattern matched, and the exit status for each outcome.

use crate::support::{self, create, run, Running};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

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

/// A guest that says two words together once it hears from the host.
const TWO_WORDS: &str = "in go\noutln onetwo\n";

#[test]
fn a_scenario_sees_output_right_after_a_match() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), TWO_WORDS, &[]);
    let scenario = root.path().join("scenario.toml");
    fs::write(
        &scenario,
        "[[step]]\nsend = \"go\"\nexpect = \"one\"\n\n\
         [[step]]\nexpect = \"two\"\ntimeout_ms = 5000\n",
    )
    .unwrap();
    support::ok(
        root.path(),
        &[
            "guest",
            "interact",
            "-m",
            machine.to_str().unwrap(),
            scenario.to_str().unwrap(),
        ],
    );
}

#[test]
fn the_mcp_console_cursor_stops_at_the_end_of_a_match() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), TWO_WORDS, &[]);
    let call = |id: u32, mut arguments: serde_json::Value| {
        arguments["machine"] = machine.to_str().unwrap().into();
        serde_json::json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": "origami_console", "arguments": arguments },
        })
    };
    let requests = [
        call(1, serde_json::json!({ "action": "send", "data": "go" })),
        call(
            2,
            serde_json::json!({ "action": "wait", "since": 0, "pattern": "one" }),
        ),
        call(
            3,
            serde_json::json!({ "action": "wait", "pattern": "two", "timeout_ms": 5000 }),
        ),
    ];
    let mut mcp = support::origami(root.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    for request in requests {
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let replies = String::from_utf8(mcp.wait_with_output().unwrap().stdout).unwrap();
    let last = replies.lines().last().unwrap();
    assert!(last.contains("\\\"pattern\\\": \\\"two\\\""), "{last}");
}
