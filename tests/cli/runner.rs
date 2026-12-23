//! The runner as the session host: it is the one client of QEMU's console,
//! serves the control socket and the legacy console port, and writes the
//! run record. The fake QEMU serves one console client at a time, as QEMU's
//! chardev does, so a test that two clients share the console is a test of
//! the runner.

use crate::support::{self, create, fake_argv, fake_log, ok, wait_until, KillOnDrop, Running};
use origami_machine::control;
use origami_protocol::{Client, ConsoleData, ErrorKind, Request};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

const START: &[&str] = &["-d", "--display", "none"];
const TIMEOUT: Duration = Duration::from_secs(10);

fn started(root: &Path, extra: &[&str]) -> (PathBuf, Running) {
    let machine = create(root, "machine", "origin200-1", &[]);
    let guard = Running::new(root, &machine);
    let mut args = vec!["run", "-m", machine.to_str().unwrap()];
    args.extend(START);
    args.extend(extra);
    ok(root, &args);
    (machine, guard)
}

/// A machine whose QEMU outlives a killed runner, as a hung one does on Linux
/// and any does elsewhere.
fn started_without_term(root: &Path) -> (PathBuf, Running) {
    let machine = create(root, "machine", "origin200-1", &[]);
    let guard = Running::new(root, &machine);
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", "ignore-term")
        .args(["run", "-m", machine.to_str().unwrap()])
        .args(START)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    (machine, guard)
}

fn record(machine: &Path) -> control::Record {
    control::read(machine).unwrap()
}

fn client(machine: &Path) -> Client {
    let mut client = Client::connect(record(machine).control_port, TIMEOUT).unwrap();
    client.ping().unwrap();
    client
}

/// Read from `stream` until `text` has appeared, or fail.
fn read_until(stream: &mut impl Read, text: &str) -> String {
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = std::time::Instant::now() + TIMEOUT;
    while !String::from_utf8_lossy(&seen).contains(text) {
        assert!(
            std::time::Instant::now() < deadline,
            "{text:?} did not appear in {:?}",
            String::from_utf8_lossy(&seen)
        );
        match stream.read(&mut chunk) {
            Ok(0) => panic!(
                "closed before {text:?}: {:?}",
                String::from_utf8_lossy(&seen)
            ),
            Ok(n) => seen.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => panic!("{e}"),
        }
    }
    String::from_utf8_lossy(&seen).into_owned()
}

/// A line-reading thread over a child's output, so a test can wait for it.
fn lines_of(mut stream: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 1024];
        while let Ok(n) = stream.read(&mut chunk) {
            if n == 0
                || tx
                    .send(String::from_utf8_lossy(&chunk[..n]).into_owned())
                    .is_err()
            {
                break;
            }
        }
    });
    rx
}

fn wait_for_text(rx: &mpsc::Receiver<String>, text: &str) -> String {
    let mut seen = String::new();
    let deadline = std::time::Instant::now() + TIMEOUT;
    while !seen.contains(text) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(more) => seen.push_str(&more),
            Err(_) => panic!("{text:?} did not appear in {seen:?}"),
        }
    }
    seen
}

#[test]
fn the_run_record_names_every_endpoint_and_who_started_the_machine() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &[]);
    let text = std::fs::read_to_string(machine.join("state/run.json")).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    for key in [
        "pid",
        "name",
        "qmp_port",
        "console_port",
        "control_port",
        "engine_console",
        "qemu_pid",
        "started_by",
    ] {
        assert!(json.get(key).is_some(), "{key} missing from {text}");
    }
    assert_eq!(json["started_by"], "cli");
    let r = record(&machine);
    let mut ports = [r.console_port, r.control_port];
    assert!(ports.iter().all(|port| *port != 0));
    ports.sort();
    assert!(ports[0] != ports[1], "{ports:?}");
    assert_ne!(r.pid, r.qemu_pid);
    // QEMU listens on these sockets itself, so no port is chosen and handed
    // over for another process to take first.
    let (qmp, console) = (r.qmp_socket.unwrap(), r.engine_socket.unwrap());
    assert_eq!((r.qmp_port, r.engine_console), (0, 0));
    assert!(qmp.ends_with("state/qmp.sock") && console.ends_with("state/console.sock"));
    let argv = fake_argv(&machine);
    assert!(argv.contains(&format!("unix:{},server=on,wait=off", qmp.display())));
    assert!(argv
        .iter()
        .any(|arg| arg.contains(&format!("path={},server=on", console.display()))));
    assert!(
        !argv.iter().any(|arg| arg.contains("127.0.0.1")),
        "QEMU was given a loopback address to listen on: {argv:?}"
    );
    // The runner says which QEMU it started, when, and with what.
    assert_eq!(r.engine_version.as_deref(), Some("0.0.0 (origami fake)"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(
        r.started <= now && now - r.started < 120,
        "{} vs {now}",
        r.started
    );
    assert_eq!(r.command_line[1..], argv[..]);
    assert!(!r.command_line[0].is_empty());
    // An older origami's reader sees the fields it knew.
    let old: Value = serde_json::from_str(&text).unwrap();
    assert!(old["console_port"].is_u64() && old["qmp_port"].is_u64());
}

/// Whatever listens where QEMU is about to is a leftover or a stranger, and
/// the start probe, which dials at once, must never reach it.
#[cfg(unix)]
#[test]
fn the_start_probe_never_dials_a_listener_left_at_the_qmp_path() {
    let root = tempfile::tempdir().unwrap();
    let machine = create(root.path(), "machine", "origin200-1", &[]);
    std::fs::create_dir_all(machine.join("state")).unwrap();
    let stranger = std::os::unix::net::UnixListener::bind(machine.join("state/qmp.sock")).unwrap();
    stranger.set_nonblocking(true).unwrap();
    let _guard = Running::new(root.path(), &machine);
    let mut args = vec!["run", "-m", machine.to_str().unwrap()];
    args.extend(START);
    ok(root.path(), &args);
    let dialled = stranger.accept().map(|_| ()).map_err(|e| e.kind());
    assert_eq!(dialled, Err(std::io::ErrorKind::WouldBlock));
}

#[test]
fn each_reset_of_the_guest_is_counted_in_the_run_record() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &[]);
    assert_eq!(record(&machine).resets, 0);
    for want in 1..=2 {
        ok(root.path(), &["reset", "-m", machine.to_str().unwrap()]);
        wait_until("the reset to be counted", TIMEOUT, || {
            record(&machine).resets == want
        });
    }
}

#[test]
fn a_second_console_client_does_not_hang() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &[]);
    let r = record(&machine);
    let mut first = support::origami(root.path())
        .args(["console", "-m", machine.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map(KillOnDrop)
        .unwrap();
    let out = lines_of(first.0.stdout.take().unwrap());
    // The first client is in, so QEMU's chardev is taken: a direct
    // connection now would wait in the backlog and hear nothing.
    wait_for_text(&out, "console login: ");
    let mut direct =
        origami_protocol::Stream::connect_unix(&r.engine_socket.unwrap(), TIMEOUT).unwrap();
    direct
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut buf = [0u8; 64];
    assert!(
        direct.read(&mut buf).is_err(),
        "the fake served two clients"
    );
    drop(direct);
    // Through the runner a second client works, and reaches the guest.
    let mut second = origami_qemu::connect_console(&machine).unwrap();
    let mut seen = Vec::new();
    second
        .command("root", b"# ", TIMEOUT, &mut seen)
        .expect("the second client got no answer");
    // The first client sees the same answer.
    wait_for_text(&out, "# ");
}

/// End the runner this test started, leaving its QEMU running.
fn kill_runner(pid: u32) {
    #[cfg(unix)]
    // SAFETY: SIGKILL to the runner this test started.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL)
    };
    #[cfg(windows)]
    assert!(Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status()
        .unwrap()
        .success());
}

#[test]
fn stop_falls_back_to_qmp_when_the_runner_is_killed() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started_without_term(root.path());
    let r = record(&machine);
    kill_runner(r.pid);
    wait_until("the runner to die", TIMEOUT, || {
        !control::is_locked(&machine).unwrap()
    });
    let path = machine.to_str().unwrap();
    assert_eq!(
        ok(root.path(), &["info", "-m", path])
            .lines()
            .find_map(|l| l.strip_prefix("status: "))
            .unwrap_or(""),
        format!("runner gone, QEMU pid {} still running", r.qemu_pid)
    );
    assert_eq!(ok(root.path(), &["stop", "-m", path]).trim(), "stopped");
    wait_until("QEMU to exit", TIMEOUT, || {
        fake_log(&machine).contains(&"exit".to_string())
    });
    assert!(!machine.join("state/run.json").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn qemu_exits_with_a_killed_runner_and_the_console_says_so() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &[]);
    let path = machine.to_str().unwrap();
    kill_runner(record(&machine).pid);
    wait_until("QEMU to exit", TIMEOUT, || {
        ok(root.path(), &["info", "-m", path]).contains("status: stopped")
    });
    let console = support::origami(root.path())
        .args(["console", "-m", path])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&console.stderr);
    assert!(error.contains("the machine is not running"), "{error}");
}

#[test]
fn a_runnerless_console_reconnects_to_qemu_with_a_warning() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started_without_term(root.path());
    let r = record(&machine);
    kill_runner(r.pid);
    wait_until("the runner to die", TIMEOUT, || {
        !control::is_locked(&machine).unwrap()
    });
    let mut console = support::origami(root.path())
        .args(["console", "-m", machine.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map(KillOnDrop)
        .unwrap();
    let out = lines_of(console.0.stdout.take().unwrap());
    let err = lines_of(console.0.stderr.take().unwrap());
    wait_for_text(&err, "the runner for this machine is gone");
    wait_for_text(&out, "console login: ");
    // Stopping still works, over QMP.
    let path = machine.to_str().unwrap();
    drop(console);
    assert_eq!(ok(root.path(), &["stop", "-m", path]).trim(), "stopped");
}

#[test]
fn a_second_console_beside_a_running_install_does_not_hang() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "machine", "origin200-1", &[]);
    let path = machine.to_str().unwrap();
    ok(
        root,
        &["install", "init", "-m", path, "--profile", "minimal"],
    );
    // The recorded install, held back long enough to attach a second client.
    let script = root.join("slow-install.txt");
    std::fs::write(
        &script,
        format!(
            "wait 2500\n{}",
            include_str!("../fixtures/guests/install-6.5.30-minimal.txt")
        ),
    )
    .unwrap();
    let output = support::origami(root)
        .env("ORIGAMI_FAKE", format!("guest-file={}", script.display()))
        .args(["run", "-m", path])
        .args(START)
        .output()
        .unwrap();
    assert!(output.status.success());
    let _guard = Running::new(root, &machine);
    let mut install = support::origami(root)
        .args(["install", "apply", "-m", path])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map(KillOnDrop)
        .unwrap();
    let install_out = lines_of(install.0.stdout.take().unwrap());
    let install_err = lines_of(install.0.stderr.take().unwrap());
    std::thread::sleep(Duration::from_millis(500));
    let mut console = support::origami(root)
        .args(["console", "-m", path])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map(KillOnDrop)
        .unwrap();
    let watching = lines_of(console.0.stdout.take().unwrap());
    // The second client sees what the guest says to the install.
    wait_for_text(&watching, "Inst 4.1 Main Menu");
    wait_for_text(&install_out, "Installed IRIX reached serial login");
    drop(install_err);
    assert!(install.0.wait().unwrap().success());
}

#[test]
fn the_control_socket_serves_every_verb_against_the_fake() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &[]);
    let mut c = client(&machine);

    let ping = c.ping().unwrap();
    assert_eq!(ping.protocol, 1);
    assert_eq!(ping.engine, "qemu");
    assert_eq!(ping.verbs.len(), 26);

    let status = c.call_data(&Request::Status {}).unwrap();
    assert_eq!(status["state"], "running");
    assert_eq!(status["pid"], record(&machine).pid);

    let found = c
        .call_data_timeout(
            &Request::WaitSerial {
                line: String::new(),
                pattern: "console login: ".into(),
                timeout_ms: 10_000,
                since: None,
            },
            TIMEOUT,
        )
        .unwrap();
    let after = found["offset"].as_u64().unwrap();
    c.call_data(&Request::SerialSend {
        line: String::new(),
        data: "root".into(),
    })
    .unwrap();
    let read = c
        .call_data_timeout(
            &Request::WaitSerial {
                line: String::new(),
                pattern: "# ".into(),
                timeout_ms: 10_000,
                since: Some(after),
            },
            TIMEOUT,
        )
        .unwrap();
    assert!(read["offset"].as_u64().unwrap() > after);
    let text = c
        .call_data(&Request::SerialRead {
            line: String::new(),
            since: Some(after),
            max: None,
        })
        .unwrap();
    assert!(text["data"].as_str().unwrap().contains("# "), "{text}");

    let shot = root.path().join("shot.ppm");
    c.call_data(&Request::Screenshot {
        head: 0,
        path: shot.display().to_string(),
    })
    .unwrap();
    assert!(shot.exists());
    let png = c.screenshot_png(0).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let spec = c.openapi().unwrap();
    assert_eq!(spec["openapi"], "3.1.0");

    for request in [Request::Pause {}, Request::Resume {}, Request::Nmi {}] {
        c.call_data(&request).unwrap();
    }
    let reset = c.call_data(&Request::Reset {}).unwrap();
    assert!(reset["boot_offset"].as_u64().is_some());
    let log = fake_log(&machine);
    for command in ["qmp stop", "qmp inject-nmi", "qmp system_reset"] {
        assert!(log.contains(&command.to_string()), "{command}: {log:?}");
    }

    // A machine with no CD-ROM says so rather than guessing a drive.
    let eject = c.call(&Request::CdromEject { drive: None }).unwrap();
    assert!(!eject.ok);
    assert_eq!(eject.kind, Some(ErrorKind::Unsupported));

    // `cont` only means something for a machine started paused.
    let cont = c.call(&Request::Cont {}).unwrap();
    assert!(!cont.ok);

    // The fake powers off like a guest that shuts down when asked.
    c.call_data(&Request::PowerButton {}).unwrap();
    wait_until("the machine to stop", TIMEOUT, || {
        !machine.join("state/run.json").exists()
    });
}

#[test]
fn a_held_machine_waits_for_cont_and_the_install_reader_starts_at_its_boot() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &["--hold"]);
    assert!(fake_argv(&machine).contains(&"-S".to_string()));
    let mut c = client(&machine);
    assert_eq!(
        c.call_data(&Request::Status {}).unwrap()["state"],
        "prelaunch"
    );
    // The installer takes the lease first, then lets the machine go.
    let (data, mut stream) = c.console("", true, None).expect("console with a lease");
    let data: ConsoleData = serde_json::from_value(data).unwrap();
    assert!(data.leased);
    let mut control = client(&machine);
    let cont = control.call_data(&Request::Cont {}).unwrap();
    let boot_offset = cont["boot_offset"].as_u64().unwrap();
    assert!(boot_offset >= data.start);
    assert_eq!(
        control.call_data(&Request::Status {}).unwrap()["state"],
        "running"
    );
    // The lease holder reads the boot from the offset `cont` returned.
    let (data, mut from_boot) = client(&machine)
        .console("", false, Some(boot_offset))
        .unwrap();
    let data: ConsoleData = serde_json::from_value(data).unwrap();
    assert_eq!(data.start, boot_offset);
    from_boot
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    read_until(&mut from_boot, "console login: ");
    read_until(&mut stream, "console login: ");
    // Another connection's typing is dropped while the lease is held, and
    // the lease holder's is not.
    stream.write_all(b"root\n").unwrap();
    read_until(&mut stream, "# ");
}

#[test]
fn a_viewer_is_told_on_stderr_that_an_installer_holds_the_console() {
    let root = tempfile::tempdir().unwrap();
    let (machine, _guard) = started(root.path(), &[]);
    let mut viewer = support::origami(root.path())
        .args(["console", "-m", machine.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map(KillOnDrop)
        .unwrap();
    let err = lines_of(viewer.0.stderr.take().unwrap());
    let out = lines_of(viewer.0.stdout.take().unwrap());
    wait_for_text(&out, "console login: ");
    let mut holder = client(&machine);
    holder
        .call_data(&Request::Lease {
            line: String::new(),
        })
        .unwrap();
    viewer
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"root\n")
        .unwrap();
    let notice = wait_for_text(&err, "holds the console");
    assert!(notice.starts_with("origami: "), "{notice}");
    // The legacy port gets the same rule with no notice, and never hangs.
    let mut legacy = origami_qemu::connect_console(&machine).unwrap();
    legacy.send("root\n").unwrap();
}

#[cfg(unix)]
#[test]
fn three_concurrent_runs_appear_in_ps_and_sigkill_evicts_dead_socket() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let xdg = root.join("xdg");
    std::fs::create_dir_all(&xdg).unwrap();
    let (rt_var, rt_dir) = support::runtime_dir_in(&xdg);
    origami_machine::control::prepare_runtime_dir(&rt_dir).unwrap();

    let mut guards = Vec::new();
    let mut machines = Vec::new();
    for name in ["vm-a", "vm-b", "vm-c"] {
        let machine = create(root, name, "origin200-1", &[]);
        let guard = Running::new(root, &machine);
        let out = support::origami(root)
            .env(rt_var, &xdg)
            .args(["run", "-m", machine.to_str().unwrap()])
            .args(START)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        machines.push(machine);
        guards.push(guard);
    }

    let start = std::time::Instant::now();
    let sessions = origami_host::client::list_sessions_in(&rt_dir).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(sessions.len(), 3, "{sessions:?}");
    // A session that does not answer is given 500 ms, and all three answer.
    assert!(
        elapsed < Duration::from_millis(500),
        "ps fan-out took {elapsed:?}"
    );

    let ps_out = support::origami(root)
        .env(rt_var, &xdg)
        .arg("ps")
        .output()
        .unwrap();
    assert!(ps_out.status.success());
    let text = String::from_utf8_lossy(&ps_out.stdout);
    assert!(text.starts_with("ID"), "{text}");
    for name in ["vm-a", "vm-b", "vm-c"] {
        assert!(text.contains(name), "{name} missing from:\n{text}");
    }

    // Kill vm-b's runner without clean shutdown so its socket stays on disk.
    let killed_rec = record(&machines[1]);
    let dead_sock = origami_machine::control::runtime_socket(&rt_dir, &machines[1]).unwrap();
    assert!(dead_sock.exists());
    kill_runner(killed_rec.pid);
    wait_until("killed runner to exit", TIMEOUT, || {
        !control::is_locked(&machines[1]).unwrap()
    });
    assert!(
        dead_sock.exists(),
        "SIGKILL should leave socket for eviction"
    );

    let ps_after = support::origami(root)
        .env(rt_var, &xdg)
        .arg("ps")
        .output()
        .unwrap();
    assert!(ps_after.status.success());
    let after = String::from_utf8_lossy(&ps_after.stdout);
    assert!(after.contains("vm-a"), "{after}");
    assert!(!after.contains("vm-b"), "{after}");
    assert!(after.contains("vm-c"), "{after}");
    assert!(
        !dead_sock.exists(),
        "origami ps must unlink dead socket {}",
        dead_sock.display()
    );

    // Clean up vm-b's orphaned fake QEMU so temp dir drops cleanly.
    let _ = origami_host::client::stop(&machines[1]);
}

#[cfg(unix)]
#[test]
fn origami_runner_wrapper_receives_machine_env_and_launches_serve() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let xdg = root.join("xdg");
    std::fs::create_dir_all(&xdg).unwrap();
    let (rt_var, _) = support::runtime_dir_in(&xdg);
    let machine = create(root, "wrapped", "origin200-2", &[]);
    let _guard = Running::new(root, &machine);
    let captured = root.join("runner-env.txt");
    let wrapper = root.join("wrapper.sh");
    support::script(
        &wrapper,
        &format!(
            "printf 'DIR=%s\\nCPUS=%s\\nMEM=%s\\nARGS=%s\\n' \"$ORIGAMI_MACHINE_DIR\" \"$ORIGAMI_MACHINE_CPUS\" \"$ORIGAMI_MACHINE_MEMORY_MIB\" \"$*\" > \"{}\"\n\"$@\"\n",
            captured.display()
        ),
    );
    let out = support::origami(root)
        .env(rt_var, &xdg)
        .env("ORIGAMI_RUNNER", &wrapper)
        .args(["run", "-m", machine.to_str().unwrap()])
        .args(START)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env_text = std::fs::read_to_string(&captured).unwrap();
    assert!(
        env_text.contains(&format!(
            "DIR={}\n",
            machine.canonicalize().unwrap().display()
        )),
        "{env_text}"
    );
    assert!(env_text.contains("CPUS=2\n"), "{env_text}");
    assert!(env_text.contains("MEM=256\n"), "{env_text}");
    assert!(env_text.contains(" serve "), "{env_text}");
    assert!(ok(root, &["info", "-m", machine.to_str().unwrap()]).contains("running"));
}

#[cfg(unix)]
#[test]
fn serve_handles_sigterm_with_clean_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let xdg = root.join("xdg");
    std::fs::create_dir_all(&xdg).unwrap();
    let (rt_var, rt_dir) = support::runtime_dir_in(&xdg);
    let machine = create(root, "sigterm-vm", "origin200-1", &[]);
    let mut child = support::origami(root)
        .env(rt_var, &xdg)
        .args(["serve", machine.to_str().unwrap(), "--display", "none"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("run record", TIMEOUT, || {
        machine.join("state/run.json").exists()
    });
    let sock = origami_machine::control::runtime_socket(&rt_dir, &machine).unwrap();
    assert!(sock.exists());
    // SAFETY: sends SIGTERM to the serve child started by this test.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "serve exited with {status}");
    assert!(!sock.exists());
    assert!(!machine.join("state/run.json").exists());
    let exit = control::read_exit(&machine).expect("exit.json missing");
    assert_eq!(exit.requested.as_deref(), Some("stop"));
    assert!(fake_log(&machine).contains(&"exit".to_string()));
}

#[cfg(unix)]
struct RestoreMode {
    paths: Vec<(PathBuf, u32)>,
}

#[cfg(unix)]
impl Drop for RestoreMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in self.paths.iter().rev() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode));
        }
    }
}

#[cfg(unix)]
fn parse_ephemeral_dir(stdout: &str) -> PathBuf {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("ephemeral: "))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("missing ephemeral: line in:\n{stdout}"))
}

#[cfg(unix)]
#[test]
fn two_concurrent_ephemeral_runs_share_read_only_base_and_reap_orphans() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let xdg = root.join("xdg");
    let eph_root = root.join("eph");
    std::fs::create_dir_all(&xdg).unwrap();
    let (rt_var, rt_dir) = support::runtime_dir_in(&xdg);
    origami_machine::control::prepare_runtime_dir(&rt_dir).unwrap();
    origami_machine::control::prepare_runtime_dir(&eph_root).unwrap();

    let machine = create(root, "ro-base", "origin200-1", &[]);
    let raw = machine.join("drives/disk.raw");
    std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
    std::fs::write(&raw, vec![0u8; 4096]).unwrap();
    ok(
        root,
        &[
            "drive",
            "attach",
            "-m",
            machine.to_str().unwrap(),
            raw.to_str().unwrap(),
            "--type",
            "disk",
            "--target",
            "1",
        ],
    );

    // Remove any edit lock left by drive-attach before freezing the base dir.
    let _ = std::fs::remove_file(machine.join("state/machine.lock"));

    // Make the base machine directory and its state/drives read-only (0555).
    let mut restore = RestoreMode { paths: Vec::new() };
    for dir in [
        machine.join("state"),
        machine.join("drives"),
        machine.join("logs"),
        machine.clone(),
    ] {
        if dir.exists() {
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
            restore.paths.push((dir.clone(), mode));
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
    }

    let start_eph = || {
        let out = support::origami(root)
            .env(rt_var, &xdg)
            .env("ORIGAMI_EPHEMERAL_DIR", &eph_root)
            .args(["run", "-m", machine.to_str().unwrap(), "--ephemeral"])
            .args(START)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        parse_ephemeral_dir(&String::from_utf8_lossy(&out.stdout))
    };

    let eph1 = start_eph();
    let eph2 = start_eph();
    let _g1 = Running::new(root, &eph1);
    let _g2 = Running::new(root, &eph2);
    assert_ne!(eph1, eph2);
    assert!(eph1.join("ephemeral.lock").is_file());
    assert!(eph2.join("ephemeral.lock").is_file());
    assert!(!machine.join("state/machine.lock").exists());
    assert!(!machine.join("state/run.json").exists());

    // Both ephemeral runs appear simultaneously in ps with distinct IDs.
    let sessions = origami_host::client::list_sessions_in(&rt_dir).unwrap();
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    assert_ne!(sessions[0].id, sessions[1].id);
    assert!(sessions.iter().all(|s| s.ephemeral));

    // The directory `run` printed names that run, not its machine.
    let info = support::origami(root)
        .env(support::runtime_dir_in(&xdg).0, &xdg)
        .args(["info", "-m", eph1.to_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&info.stdout);
    assert!(text.contains("status: running"), "{info:?}");

    // Clean stop removes eph1 immediately.
    origami_host::client::stop(&eph1).unwrap();
    wait_until("eph1 removed after clean stop", TIMEOUT, || !eph1.exists());
    assert!(eph2.exists());

    // SIGKILLing eph2 leaves an orphan directory until the next origami ps reaps it.
    let rec2 = record(&eph2);
    kill_runner(rec2.pid);
    wait_until("killed ephemeral runner to release lock", TIMEOUT, || {
        !control::is_locked(&eph2).unwrap_or(false)
    });
    assert!(
        eph2.exists(),
        "SIGKILL should leave orphan until ps reaps it"
    );

    let ps_out = support::origami(root)
        .env(rt_var, &xdg)
        .env("ORIGAMI_EPHEMERAL_DIR", &eph_root)
        .arg("ps")
        .output()
        .unwrap();
    assert!(ps_out.status.success());
    assert!(
        !eph2.exists(),
        "origami ps must delete orphaned ephemeral dir"
    );

    // Clean up eph2's orphaned fake QEMU process now that eph2 is deleted.
    if rec2.qemu_pid != 0 {
        kill_runner(rec2.qemu_pid);
    }
    drop(restore);
}

#[cfg(unix)]
#[test]
fn run_prom_only_detaches_all_drives() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let machine = create(root, "prom-only", "origin200-1", &[]);
    let raw = root.join("disk.raw");
    std::fs::write(&raw, vec![0u8; 4096]).unwrap();
    ok(
        root,
        &[
            "drive",
            "attach",
            "-m",
            machine.to_str().unwrap(),
            raw.to_str().unwrap(),
            "--type",
            "disk",
            "--target",
            "1",
        ],
    );
    let _guard = Running::new(root, &machine);
    ok(
        root,
        &[
            "run",
            "-m",
            machine.to_str().unwrap(),
            "--prom-only",
            "-d",
            "--display",
            "none",
        ],
    );
    let argv = fake_argv(&machine);
    assert!(
        !argv.iter().any(|a| a == "-drive"),
        "expected no drives in --prom-only argv: {argv:?}"
    );
}

#[cfg(unix)]
#[test]
fn clone_produces_standalone_bootable_copy_after_source_removed() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let src = create(root, "src-vm", "origin200-1", &[]);
    let raw = src.join("drives/disk.raw");
    std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
    std::fs::write(&raw, vec![0u8; 4096]).unwrap();
    ok(
        root,
        &[
            "drive",
            "attach",
            "-m",
            src.to_str().unwrap(),
            raw.to_str().unwrap(),
            "--type",
            "disk",
            "--target",
            "1",
            "--overlay",
        ],
    );
    let src_mac = origami_machine::read_machine(&src)
        .unwrap()
        .identity
        .unwrap()
        .mac;

    let dst = root.join("cloned-vm");
    let kept = root.join("kept-mac-vm");
    ok(
        root,
        &["clone", src.to_str().unwrap(), dst.to_str().unwrap()],
    );
    ok(
        root,
        &[
            "clone",
            src.to_str().unwrap(),
            kept.to_str().unwrap(),
            "--keep-mac",
        ],
    );
    let dst_mac = origami_machine::read_machine(&dst)
        .unwrap()
        .identity
        .unwrap()
        .mac;
    let kept_mac = origami_machine::read_machine(&kept)
        .unwrap()
        .identity
        .unwrap()
        .mac;
    assert_ne!(dst_mac, src_mac);
    assert_eq!(kept_mac, src_mac);

    // Delete source completely; clone must still validate and boot.
    std::fs::remove_dir_all(&src).unwrap();
    ok(root, &["config", "validate", "-m", dst.to_str().unwrap()]);
    let _guard = Running::new(root, &dst);
    ok(
        root,
        &[
            "run",
            "-m",
            dst.to_str().unwrap(),
            "-d",
            "--display",
            "none",
        ],
    );
    assert!(ok(root, &["info", "-m", dst.to_str().unwrap()]).contains("running"));
}

#[test]
fn a_qemu_that_describes_itself_in_schema_4_makes_and_starts_a_machine() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let origami = |args: &[&str]| {
        let mut command = support::origami(root);
        let output = command.env("ORIGAMI_FAKE", "schema-4").args(args).output();
        let output = output.unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let machine = root.join("machine");
    let path = machine.to_str().unwrap();
    let prom = support::synthetic_prom(root);
    origami(&[
        "create",
        path,
        "--preset",
        "origin200-1",
        "--prom",
        prom.to_str().unwrap(),
    ]);
    let arrangement =
        "origin200,topology=origin200,nodes=1,population=1,processor=r10000-180mhz-1mb";
    assert!(support::init_args(root).contains(arrangement));
    let _guard = Running::new(root, &machine);
    origami(&[&["run", "-m", path], START].concat());
    assert!(fake_log(&machine)
        .concat()
        .contains(&format!("{arrangement},")));
    assert_eq!(origami(&["stop", "-m", path]).trim(), "stopped");
}
