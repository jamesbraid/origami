//! Target resolution (`-m`, cwd ancestor, `ORIGAMI_MACHINE`) and `--json` output.

use crate::support::{self, create, ok, Running};
use serde_json::Value;
use std::fs;
use std::path::Path;

fn parse_json(stdout: &[u8]) -> Value {
    let text = String::from_utf8_lossy(stdout);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{text}"))
}

#[test]
fn target_resolution_uses_flag_cwd_ancestor_env_and_never_guesses() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let xdg = root.join("xdg");
    fs::create_dir_all(&xdg).unwrap();
    let machine = create(root, "alpha", "origin200-1", &[]);
    let nested = machine.join("nested/sub");
    fs::create_dir_all(&nested).unwrap();

    let _guard = Running::new(root, &machine);
    let started = support::origami(root)
        .env("XDG_RUNTIME_DIR", &xdg)
        .args([
            "--json",
            "run",
            "-m",
            machine.to_str().unwrap(),
            "-d",
            "--display",
            "none",
        ])
        .output()
        .unwrap();
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let started_json = parse_json(&started.stdout);
    assert_eq!(started_json["running"], true);

    // `ps --json` reports the active session.
    let ps_out = support::origami(root)
        .env("XDG_RUNTIME_DIR", &xdg)
        .args(["ps", "--json"])
        .output()
        .unwrap();
    assert!(ps_out.status.success());
    let ps_json = parse_json(&ps_out.stdout);
    let id = ps_json[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(ps_json[0]["name"], "alpha");

    // Resolve by session id and by unique directory basename.
    for selector in [id.as_str(), "alpha"] {
        let out = support::origami(root)
            .env("XDG_RUNTIME_DIR", &xdg)
            .args(["info", "-m", selector, "--json"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{selector}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let info = parse_json(&out.stdout);
        assert_eq!(info["status"]["state"], "running");
    }

    // Resolve from a nested subdirectory of a machine directory.
    let from_cwd = support::origami(root)
        .current_dir(&nested)
        .env("XDG_RUNTIME_DIR", &xdg)
        .args(["info", "--json"])
        .output()
        .unwrap();
    assert!(
        from_cwd.status.success(),
        "{}",
        String::from_utf8_lossy(&from_cwd.stderr)
    );
    assert_eq!(parse_json(&from_cwd.stdout)["status"]["state"], "running");

    // Resolve from ORIGAMI_MACHINE.
    let from_env = support::origami(root)
        .current_dir(root)
        .env("XDG_RUNTIME_DIR", &xdg)
        .env("ORIGAMI_MACHINE", machine.as_os_str())
        .args(["info", "--json"])
        .output()
        .unwrap();
    assert!(
        from_env.status.success(),
        "{}",
        String::from_utf8_lossy(&from_env.stderr)
    );
    assert_eq!(parse_json(&from_env.stdout)["status"]["state"], "running");

    // With no target context, never guess the running VM; print ps table instead.
    let missing = support::origami(root)
        .current_dir(root)
        .env("XDG_RUNTIME_DIR", &xdg)
        .env_remove("ORIGAMI_MACHINE")
        .arg("info")
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let err = String::from_utf8_lossy(&missing.stderr);
    assert!(err.contains("ORIGAMI_MACHINE"), "{err}");
    assert!(err.contains("alpha"), "missing ps table in:\n{err}");

    // Pause, resume, logs, serial, and list nouns emit valid JSON.
    for args in [
        vec!["pause", "-m", &id, "--json"],
        vec!["resume", "-m", &id, "--json"],
        vec!["logs", "-m", &id, "-s", "runner", "-n", "5", "--json"],
        vec!["serial", "ls", "-m", &id, "--json"],
        vec!["drive", "ls", "-m", &id, "--json"],
        vec!["net", "forward", "ls", "-m", &id, "--json"],
        vec!["share", "ls", "-m", &id, "--json"],
    ] {
        let out = support::origami(root)
            .env("XDG_RUNTIME_DIR", &xdg)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let _ = parse_json(&out.stdout);
    }

    let _ = ok(root, &["stop", "-m", machine.to_str().unwrap()]);
}

#[test]
fn presets_and_version_emit_valid_json() {
    let root = tempfile::tempdir().unwrap();
    let root: &Path = root.path();
    let presets = support::origami(root)
        .args(["presets", "--json"])
        .output()
        .unwrap();
    assert!(presets.status.success());
    let parsed = parse_json(&presets.stdout);
    assert!(parsed["presets"].as_array().is_some_and(|a| !a.is_empty()));

    let version = support::origami(root)
        .args(["--version", "--json"])
        .output()
        .unwrap();
    assert!(version.status.success());
    let parsed = parse_json(&version.stdout);
    assert!(parsed["components"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));
}
