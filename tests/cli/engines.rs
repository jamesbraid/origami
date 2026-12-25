#[cfg(feature = "iris")]
use crate::support::Running;
use crate::support::{self, fail, ok};
use origami_machine::{read_machine, write_machine};
use std::path::Path;

/// A machine QEMU made that has since moved to iris.
fn on_iris(root: &Path) -> std::path::PathBuf {
    let dir = support::create(root, "machine", "octane2-vpro", &["--graphics", "none"]);
    let mut file = read_machine(&dir).unwrap();
    file.engine.switch("iris");
    write_machine(&dir, &file).unwrap();
    dir
}

fn engine(dir: &Path) -> String {
    read_machine(dir).unwrap().engine.id
}

#[cfg(not(feature = "iris"))]
#[test]
fn a_machine_on_an_engine_this_origami_lacks_stays_there() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = on_iris(root);
    let path = dir.to_str().unwrap();
    for command in [
        &["run", "-m", path, "--engine", "qemu"][..],
        &["config", "set", "-m", path, "--engine", "qemu"],
    ] {
        let error = fail(root, command);
        assert!(error.contains("last ran on Iris"), "{error}");
    }
    assert_eq!(engine(&dir), "iris");
}

#[cfg(feature = "iris")]
#[test]
fn config_set_moves_a_machine_to_another_engine() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = on_iris(root);
    let path = dir.to_str().unwrap();
    let info = ok(root, &["info", "-m", path]);
    assert!(info.contains("QEMU (Origami) can run it"), "{info}");
    let said = ok(root, &["config", "set", "-m", path, "--engine", "qemu"]);
    assert!(said.starts_with("runs on QEMU (Origami)\n"), "{said}");
    assert_eq!(engine(&dir), "qemu");
    assert!(ok(root, &["info", "-m", path]).contains("runs on QEMU (Origami)"));
}

#[cfg(feature = "iris")]
#[test]
fn a_run_on_another_engine_is_remembered_once_it_starts() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = on_iris(root);
    let path = dir.to_str().unwrap();
    let run = [
        "run",
        "-m",
        path,
        "--engine",
        "qemu",
        "-d",
        "--display",
        "none",
    ];
    let mut failing = support::origami(root);
    let failed = failing.env("ORIGAMI_FAKE", "exit-early").args(run).output();
    assert!(!failed.unwrap().status.success());
    assert_eq!(engine(&dir), "iris");

    let _guard = Running::new(root, &dir);
    ok(root, &run);
    assert_eq!(engine(&dir), "qemu");
}

#[cfg(feature = "iris")]
#[test]
fn what_qemu_says_it_would_not_build_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = on_iris(root);
    let path = dir.to_str().unwrap();
    let mut command = support::origami(root);
    let output = command
        .env("ORIGAMI_FAKE", "schema-5,refuse=no such board")
        .args(["config", "set", "-m", path, "--engine", "qemu"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("QEMU (Origami) cannot run it: no such board"),
        "{error}"
    );
    assert_eq!(engine(&dir), "iris");
}

#[test]
fn a_stand_in_is_taken_only_for_a_part_the_machine_records() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = support::create(root, "machine", "octane2-vpro", &["--graphics", "none"]);
    let run = ["run", "-m", dir.to_str().unwrap(), "--stand-in", "memory/0"];
    assert!(fail(root, &run).contains("needs no stand-in"));

    let path = dir.join("machine.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let part = "\n[[part]]\nat = \"processor/0\"\nrevision = \"2.6\"\n";
    std::fs::write(&path, text + part).unwrap();
    let error = fail(root, &["run", "-m", dir.to_str().unwrap()]);
    assert!(
        error.contains("`origami run --stand-in processor/0`"),
        "{error}"
    );
}

/// A machine QEMU made runs in the real iris, which hands the clock back.
#[cfg(feature = "iris")]
#[test]
fn a_qemu_octane2_runs_on_iris_and_keeps_its_clock() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = support::create(root, "machine", "octane2-vpro", &["--graphics", "none"]);
    let path = dir.to_str().unwrap();
    // Saved at a time long past; the guest's clock then read a later one.
    let clock = [
        b"DS168RF1".to_vec(),
        1_000_000_000_i64.to_le_bytes().to_vec(),
        1_100_000_000_i64.to_le_bytes().to_vec(),
    ]
    .concat();
    let kept = dir.join("state/nvram0-clock.raw");
    std::fs::write(&kept, &clock).unwrap();
    let info = ok(root, &["info", "-m", path]);
    assert!(info.contains("Iris can run it"), "{info}");

    let _guard = Running::new(root, &dir);
    ok(
        root,
        &[
            "run",
            "-m",
            path,
            "--engine",
            "iris",
            "-d",
            "--display",
            "none",
        ],
    );
    assert_eq!(engine(&dir), "iris");
    ok(root, &["stop", "-m", path]);
    assert!(dir.join("state/nvram0.raw.clock").is_file());
    let saved = std::fs::read(&kept).unwrap();
    assert_eq!(saved[..8], clock[..8]);
    let time = |bytes: &[u8], at| i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert!(time(&saved, 8) > 1_700_000_000, "{saved:?}");
    let ahead = time(&saved, 16) - time(&saved, 8);
    assert!((ahead - 100_000_000).abs() < 60, "{ahead}");
}

#[test]
fn a_machine_with_a_device_on_a_serial_line_opens_and_moves_but_does_not_run() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = support::create(root, "machine", "octane2-vpro", &["--graphics", "none"]);
    let path = dir.to_str().unwrap();
    let mut file = read_machine(&dir).unwrap();
    file.peripheral = vec![origami_machine::peripherals::Peripheral {
        line: "ioc3_b".into(),
        devices: vec!["sony-deck".into()],
        options: Default::default(),
    }];
    if cfg!(feature = "iris") {
        file.engine.switch("iris");
    }
    write_machine(&dir, &file).unwrap();
    ok(root, &["config", "set", "-m", path, "--engine", "qemu"]);
    ok(root, &["info", "-m", path]);
    for command in [
        &["config", "validate", "-m", path][..],
        &["run", "-m", path],
        &["run", "-d", "-m", path],
    ] {
        let error = fail(root, command);
        assert!(error.contains("sony-deck on serial line ioc3_b"), "{error}");
    }

    let start = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "origami_machine", "arguments": {"action": "start", "machine": path}},
    });
    let requests = root.join("requests");
    std::fs::write(&requests, format!("{start}\n")).unwrap();
    let mut mcp = support::origami(root);
    mcp.arg("mcp").stdin(std::fs::File::open(requests).unwrap());
    let said = String::from_utf8(mcp.output().unwrap().stdout).unwrap();
    assert!(said.contains("sony-deck on serial line ioc3_b"), "{said}");
}

#[test]
fn an_external_iris_does_not_start_on_a_disk_with_writes_it_cannot_see() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = support::create(root, "machine", "octane2-vpro", &["--graphics", "none"]);
    let path = dir.to_str().unwrap();
    let image = root.join("system.raw");
    std::fs::write(&image, vec![0; 512]).unwrap();
    let image = image.to_str().unwrap();
    let attach = ["drive", "attach", "-m", path, "--type", "disk"];
    ok(root, &[&attach[..], &["--target", "1", image]].concat());
    let slot = origami_machine::sha256_hex(b"0:1");
    std::fs::create_dir_all(dir.join("state/overlays").join(slot)).unwrap();
    let run = [
        "run",
        "-m",
        path,
        "--engine",
        "iris",
        "--iris",
        "/bin/false",
    ];
    let error = fail(root, &run);
    // Only a Unix host can read that folder.
    let said = match cfg!(unix) {
        true => "origami drive fold",
        false => "Origami cannot copy it on this system",
    };
    assert!(error.contains(said), "{error}");
}
