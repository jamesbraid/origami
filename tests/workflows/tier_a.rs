//! Tier A headless stock-IRIX workflow trials (1–6).
//!
//! Each trial collects all sub-check failures instead of aborting on the first
//! mismatch so a single live run produces the full diagnostic scoreboard.

use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::support::{
    create_origin200, deterministic_bytes, ensure_shared, finish_checks, kill_pid,
    parse_ephemeral_dir, resolve_session_id, sha256_bytes, sha256_file, wait_until, Sandbox,
    SharedTierA, VmGuard, WorkflowConfig,
};

/// Trial 1: concurrent `--ephemeral` runs on a 0555 base, distinct ports,
/// `origami clone`, `ORIGAMI_RUNNER` wrapper, clean stop, and SIGKILL reaping.
pub fn sandbox_and_concurrency(cfg: &WorkflowConfig) -> Result<(), String> {
    let disk = cfg
        .disk
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_DISK is not set")?;
    let mut sb = Sandbox::new(cfg, "t1")?;
    let mut failures = Vec::new();

    let base = sb.root.join("ro");
    create_origin200(&sb, &base, cfg.prom.as_deref(), disk, "user", &[])?;
    sb.ok([
        OsStr::new("net"),
        OsStr::new("forward"),
        OsStr::new("add"),
        OsStr::new("-m"),
        base.as_os_str(),
        OsStr::new("ssh"),
        OsStr::new("0:22/tcp"),
    ])?;

    // Check `origami clone` before freezing the base directory.
    let cloned = sb.root.join("cl");
    if let Err(e) = sb.ok([OsStr::new("clone"), base.as_os_str(), cloned.as_os_str()]) {
        failures.push(format!("clone: {e}"));
    }

    sb.freeze_dir_ro(&base)?;

    // Start 2 concurrent --ephemeral runs against the read-only 0555 base.
    let eph1 = match sb.ok([
        OsStr::new("run"),
        OsStr::new("-m"),
        base.as_os_str(),
        OsStr::new("--ephemeral"),
        OsStr::new("--display"),
        OsStr::new("none"),
        OsStr::new("-d"),
    ]) {
        Ok(out) => match parse_ephemeral_dir(&out) {
            Ok(p) => p,
            Err(e) => return Err(format!("run eph1 parse: {e}")),
        },
        Err(e) => return Err(format!("run eph1: {e}")),
    };
    let id1 = resolve_session_id(&sb, &eph1)?;
    let mut g1 = VmGuard::new(&sb, id1.clone(), eph1.clone());

    let eph2 = match sb.ok([
        OsStr::new("run"),
        OsStr::new("-m"),
        base.as_os_str(),
        OsStr::new("--ephemeral"),
        OsStr::new("--display"),
        OsStr::new("none"),
        OsStr::new("-d"),
    ]) {
        Ok(out) => match parse_ephemeral_dir(&out) {
            Ok(p) => p,
            Err(e) => return Err(format!("run eph2 parse: {e}")),
        },
        Err(e) => return Err(format!("run eph2: {e}")),
    };
    let id2 = resolve_session_id(&sb, &eph2)?;
    let mut g2 = VmGuard::new(&sb, id2.clone(), eph2.clone());

    if eph1 == eph2 {
        failures.push("two concurrent --ephemeral runs returned the same directory".into());
    }

    let t0 = Instant::now();
    match sb.json(["ps"]) {
        Ok(ps) => {
            let elapsed = t0.elapsed();
            eprintln!("t1 origami ps --json took {elapsed:?}");
            let rows = ps.as_array().cloned().unwrap_or_default();
            if rows.len() < 2 {
                failures.push(format!(
                    "expected >=2 sessions in ps, got {}: {ps}",
                    rows.len()
                ));
            }
            let p1 = rows
                .iter()
                .find(|r| r["state_dir"].as_str() == Some(eph1.to_str().unwrap_or("")))
                .and_then(|r| r["ports"].as_array())
                .cloned()
                .unwrap_or_default();
            let p2 = rows
                .iter()
                .find(|r| r["state_dir"].as_str() == Some(eph2.to_str().unwrap_or("")))
                .and_then(|r| r["ports"].as_array())
                .cloned()
                .unwrap_or_default();
            if p1.is_empty() || p2.is_empty() || p1 == p2 {
                failures.push(format!(
                    "expected distinct resolved host_port=0 bindings, got p1={p1:?} p2={p2:?}"
                ));
            }
        }
        Err(e) => failures.push(format!("origami ps: {e}")),
    }

    // Verify clean stop deletes eph1 immediately.
    if let Err(e) = sb.ok(["stop", "-m", &id1]) {
        failures.push(format!("stop eph1: {e}"));
    }
    g1.disarm();
    if let Err(e) = wait_until("eph1 removed", Duration::from_secs(5), || !eph1.exists()) {
        failures.push(e);
    }

    // SIGKILL eph2's runner and verify next `origami ps` reaps the orphan dir.
    let run_json = eph2.join("state/run.json");
    let pids = fs::read_to_string(&run_json)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|v| {
            (
                v["pid"].as_u64().unwrap_or(0) as u32,
                v["qemu_pid"].as_u64().unwrap_or(0) as u32,
            )
        })
        .unwrap_or((0, 0));
    g2.disarm();
    if pids.0 != 0 {
        kill_pid(pids.0);
        if pids.1 != 0 {
            // Detached QEMU does not have PDEATHSIG and holds overlays/runner.log open on NFS.
            kill_pid(pids.1);
        }
        let _ = wait_until("eph2 runner dead", Duration::from_secs(5), || {
            !Path::new(&format!("/proc/{}", pids.0)).exists()
        });
        if pids.1 != 0 {
            let _ = wait_until("eph2 qemu dead", Duration::from_secs(5), || {
                !Path::new(&format!("/proc/{}", pids.1)).exists()
            });
        }
        if let Err(e) = sb.json(["ps"]) {
            failures.push(format!("ps after SIGKILL: {e}"));
        }
        if eph2.exists() {
            failures.push(format!(
                "orphan ephemeral dir was not reaped by ps: {}",
                eph2.display()
            ));
        }
    } else {
        if pids.1 != 0 {
            kill_pid(pids.1);
        }
        failures.push(format!(
            "could not read runner pid from {}",
            run_json.display()
        ));
    }

    // Verify ORIGAMI_RUNNER receives machine env vars and launches serve.
    #[cfg(unix)]
    if cloned.exists() {
        use std::os::unix::fs::PermissionsExt;
        let captured = sb.root.join("runner-env.txt");
        let wrapper = sb.root.join("wrap.sh");
        let script = format!(
            "#!/bin/sh\nprintf 'DIR=%s\\nCPUS=%s\\nMEM=%s\\nARGS=%s\\n' \"$ORIGAMI_MACHINE_DIR\" \"$ORIGAMI_MACHINE_CPUS\" \"$ORIGAMI_MACHINE_MEMORY_MIB\" \"$*\" > '{}'\nexec \"$@\"\n",
            captured.display()
        );
        fs::write(&wrapper, script).map_err(|e| e.to_string())?;
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
        let mut cmd = sb.cmd();
        cmd.env("ORIGAMI_RUNNER", &wrapper).args([
            OsStr::new("run"),
            OsStr::new("-m"),
            cloned.as_os_str(),
            OsStr::new("--ephemeral"),
            OsStr::new("--display"),
            OsStr::new("none"),
            OsStr::new("-d"),
        ]);
        match cmd.output() {
            Ok(out) if out.status.success() => {
                if let Ok(eph3) = parse_ephemeral_dir(&String::from_utf8_lossy(&out.stdout)) {
                    let id3 = resolve_session_id(&sb, &eph3).unwrap_or_default();
                    let mut g3 = VmGuard::new(&sb, id3, eph3);
                    let env_text = fs::read_to_string(&captured).unwrap_or_default();
                    if !env_text.contains("CPUS=1\n")
                        || !env_text.contains("MEM=256\n")
                        || !env_text.contains(" serve ")
                    {
                        failures.push(format!("ORIGAMI_RUNNER env mismatch:\n{env_text}"));
                    }
                    g3.stop_now();
                } else {
                    failures.push("ORIGAMI_RUNNER run missing ephemeral: line".into());
                }
            }
            Ok(out) => failures.push(format!(
                "ORIGAMI_RUNNER run failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(e) => failures.push(format!("ORIGAMI_RUNNER spawn: {e}")),
        }
    }

    finish_checks(failures)
}

/// Trial 2: `guest boot --to shell`, short inline cmd, 400-byte single-line cmd
/// (`MAX_CANON = 256`), multi-line quoted script with exit 42, and `409 Conflict` lease.
pub fn boot_and_exec_stock_irix(
    cfg: &WorkflowConfig,
    slot: &Mutex<Option<SharedTierA>>,
) -> Result<(), String> {
    let guard = ensure_shared(cfg, slot)?;
    let s = guard.as_ref().unwrap();
    let mut failures = Vec::new();

    let id = s.session_id.as_str();

    if let Err(e) = s.sandbox.json([
        "guest",
        "boot",
        "-m",
        id,
        "--to",
        "shell",
        "--timeout-ms",
        "120000",
    ]) {
        failures.push(format!("guest boot --to shell: {e}"));
    }

    // Short inline command.
    match s
        .sandbox
        .json(["guest", "exec", "-m", id, "echo origami_short_ok"])
    {
        Ok(v) => {
            let out = v["stdout"].as_str().unwrap_or("");
            if !out.contains("origami_short_ok") || v["exit_code"].as_i64() != Some(0) {
                failures.push(format!("short exec mismatch: {v}"));
            }
        }
        Err(e) => failures.push(format!("short exec: {e}")),
    }

    // 400-byte single-line command (exceeds IRIX MAX_CANON = 256).
    let long_cmd = format!("echo {} END400", "A".repeat(388));
    assert!(long_cmd.len() >= 400);
    match s.sandbox.json(["guest", "exec", "-m", id, &long_cmd]) {
        Ok(v) => {
            let out = v["stdout"].as_str().unwrap_or("");
            if !out.contains("END400") || !out.contains(&"A".repeat(388)) {
                failures.push(format!("400B exec truncated/mismatch: {v}"));
            }
        }
        Err(e) => failures.push(format!("400B exec: {e}")),
    }

    // Multi-line script with quotes and nonzero exit status 42.
    let script_path = s.sandbox.root.join("t2_exit42.sh");
    let script_body = "x='quoted \"val\"'\necho \"line1=$x\"\necho line2\nexit 42\n";
    fs::write(&script_path, script_body).map_err(|e| e.to_string())?;
    let out = s.sandbox.run([
        OsStr::new("guest"),
        OsStr::new("exec"),
        OsStr::new("-m"),
        OsStr::new(id),
        OsStr::new("--script"),
        script_path.as_os_str(),
        OsStr::new("--json"),
    ])?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
    match parsed {
        Some(v) => {
            let rc = v["exit_code"].as_i64();
            let text = v["stdout"].as_str().unwrap_or("");
            if rc != Some(42) || !text.contains("line1=quoted \"val\"") || !text.contains("line2") {
                failures.push(format!("script exit42 mismatch: {v} stderr={stderr}"));
            }
        }
        None => failures.push(format!(
            "script exit42 non-JSON output (status={}): stdout={stdout} stderr={stderr}",
            out.status
        )),
    }

    // Console lease conflict: hold WS lease and assert exec fails with 409 Conflict.
    #[cfg(unix)]
    {
        match hold_ws_lease(&s.eph_dir) {
            Ok(_lease) => {
                let conflict =
                    s.sandbox
                        .run(["guest", "exec", "-m", id, "echo should_conflict", "--json"])?;
                let combined = format!(
                    "{}{}",
                    String::from_utf8_lossy(&conflict.stdout),
                    String::from_utf8_lossy(&conflict.stderr)
                );
                if conflict.status.success()
                    || (!combined.contains("409") && !combined.to_lowercase().contains("lease"))
                {
                    failures.push(format!(
                        "expected 409 lease conflict, got status={} body={combined}",
                        conflict.status
                    ));
                }
            }
            Err(e) => failures.push(format!("hold ws lease: {e}")),
        }
    }

    finish_checks(failures)
}

/// Trial 3: NFS share + pcap, air-gapped `--network none` round-trip `guest cp`
/// to nested `/var/tmp/sub/payload.bin`, standalone `serial put/get` from fresh
/// `csh` login with SHA-256 verification, and offline `origami disk get`.
pub fn data_movement_networked_and_airgapped(
    cfg: &WorkflowConfig,
    slot: &Mutex<Option<SharedTierA>>,
) -> Result<(), String> {
    let guard = ensure_shared(cfg, slot)?;
    let s = guard.as_ref().unwrap();
    let mut failures = Vec::new();

    let id = s.session_id.as_str();

    // 3a: Live NFS share read/write + pcap check.
    let share_in = deterministic_bytes(4096, 301);
    let share_in_sha = sha256_bytes(&share_in);
    fs::write(s.share_dir.join("in.bin"), &share_in).map_err(|e| e.to_string())?;
    let nfs_script = [
        "ifconfig ef0 10.98.0.15 netmask 255.255.255.0 up 2>/dev/null || true",
        "mkdir -p /var/tmp/wfnfs",
        "mount 10.98.0.4:/wfshare /var/tmp/wfnfs",
        "cp /var/tmp/wfnfs/in.bin /var/tmp/wfnfs/out.bin",
        "ls -l /var/tmp/wfnfs/out.bin",
        "umount /var/tmp/wfnfs",
    ]
    .join("\n");
    let nfs_script_path = s.sandbox.root.join("t3_nfs.sh");
    fs::write(&nfs_script_path, &nfs_script).map_err(|e| e.to_string())?;
    match s.sandbox.json([
        OsStr::new("guest"),
        OsStr::new("exec"),
        OsStr::new("-m"),
        OsStr::new(id),
        OsStr::new("--script"),
        nfs_script_path.as_os_str(),
    ]) {
        Ok(v) if v["exit_code"].as_i64() == Some(0) => {
            let out_path = s.share_dir.join("out.bin");
            match sha256_file(&out_path) {
                Ok(got) if got == share_in_sha => {}
                Ok(got) => failures.push(format!(
                    "nfs out.bin sha256 mismatch: {got} != {share_in_sha}"
                )),
                Err(e) => failures.push(format!("nfs out.bin missing: {e}")),
            }
        }
        Ok(v) => failures.push(format!("nfs script failed: {v}")),
        Err(e) => failures.push(format!("nfs script exec: {e}")),
    }

    match fs::metadata(&s.pcap_path) {
        Ok(md) if md.len() > 24 => {}
        Ok(md) => failures.push(format!(
            "pcap file too small ({} bytes): {}",
            md.len(),
            s.pcap_path.display()
        )),
        Err(e) => failures.push(format!("pcap file missing: {e}")),
    }

    // 3b: Standalone `serial put/get` from a fresh `csh` login with SHA-256 check.
    let ser_data = deterministic_bytes(2048, 302);
    let ser_sha = sha256_bytes(&ser_data);
    let ser_local_in = s.sandbox.root.join("ser_in.bin");
    let ser_local_out = s.sandbox.root.join("ser_out.bin");
    fs::write(&ser_local_in, &ser_data).map_err(|e| e.to_string())?;
    let _ = s
        .sandbox
        .run(["serial", "send", "-m", id, "exec /bin/csh\n"]);
    std::thread::sleep(Duration::from_millis(400));
    if let Err(e) = s.sandbox.json([
        OsStr::new("serial"),
        OsStr::new("put"),
        OsStr::new("-m"),
        OsStr::new(id),
        ser_local_in.as_os_str(),
        OsStr::new("/var/tmp/sub_ser/payload.bin"),
    ]) {
        failures.push(format!("serial put (from csh): {e}"));
    } else if let Err(e) = s.sandbox.json([
        OsStr::new("serial"),
        OsStr::new("get"),
        OsStr::new("-m"),
        OsStr::new(id),
        OsStr::new("/var/tmp/sub_ser/payload.bin"),
        ser_local_out.as_os_str(),
    ]) {
        failures.push(format!("serial get (from csh): {e}"));
    } else {
        match sha256_file(&ser_local_out) {
            Ok(got) if got == ser_sha => {}
            Ok(got) => failures.push(format!(
                "serial round-trip sha256 mismatch: {got} != {ser_sha}"
            )),
            Err(e) => failures.push(format!("serial get output missing: {e}")),
        }
    }

    // 3c: Air-gapped `--network none` round-trip `guest cp` to nested path.
    let cp_data = deterministic_bytes(3072, 303);
    let cp_sha = sha256_bytes(&cp_data);
    let cp_in = s.sandbox.root.join("cp_in.bin");
    let cp_out = s.sandbox.root.join("cp_out.bin");
    fs::write(&cp_in, &cp_data).map_err(|e| e.to_string())?;
    let mut ag_sb = Sandbox::new(cfg, "t3ag")?;
    let ag_base = ag_sb.root.join("base");
    if let Err(e) = create_origin200(
        &ag_sb,
        &ag_base,
        cfg.prom.as_deref(),
        &s.disk_path,
        "none",
        &[],
    ) {
        failures.push(format!("airgapped create: {e}"));
    } else {
        ag_sb.freeze_dir_ro(&ag_base)?;
        match ag_sb.ok([
            OsStr::new("run"),
            OsStr::new("-m"),
            ag_base.as_os_str(),
            OsStr::new("--ephemeral"),
            OsStr::new("--display"),
            OsStr::new("none"),
            OsStr::new("-d"),
        ]) {
            Ok(out) => match parse_ephemeral_dir(&out) {
                Ok(ag_eph) => {
                    let ag_id = resolve_session_id(&ag_sb, &ag_eph)?;
                    let mut ag_guard = VmGuard::new(&ag_sb, ag_id.clone(), ag_eph);
                    if let Err(e) = ag_sb.json([
                        "guest",
                        "boot",
                        "-m",
                        &ag_id,
                        "--to",
                        "shell",
                        "--timeout-ms",
                        "240000",
                    ]) {
                        failures.push(format!("airgapped boot: {e}"));
                    } else if let Err(e) = ag_sb.json([
                        OsStr::new("guest"),
                        OsStr::new("cp"),
                        OsStr::new("-m"),
                        OsStr::new(&ag_id),
                        cp_in.as_os_str(),
                        OsStr::new("guest:/var/tmp/sub/payload.bin"),
                    ]) {
                        failures.push(format!("airgapped guest cp put: {e}"));
                    } else if let Err(e) = ag_sb.json([
                        OsStr::new("guest"),
                        OsStr::new("cp"),
                        OsStr::new("-m"),
                        OsStr::new(&ag_id),
                        OsStr::new("guest:/var/tmp/sub/payload.bin"),
                        cp_out.as_os_str(),
                    ]) {
                        failures.push(format!("airgapped guest cp get: {e}"));
                    } else {
                        match sha256_file(&cp_out) {
                            Ok(got) if got == cp_sha => {}
                            Ok(got) => failures.push(format!(
                                "airgapped guest cp sha256 mismatch: {got} != {cp_sha}"
                            )),
                            Err(e) => failures.push(format!("airgapped guest cp out missing: {e}")),
                        }
                    }
                    ag_guard.stop_now();
                }
                Err(e) => failures.push(format!("airgapped run parse: {e}")),
            },
            Err(e) => failures.push(format!("airgapped run: {e}")),
        }
    }

    // 3d: Offline `origami disk get` against the unmodified read-only base image.
    let offline_hosts = s.sandbox.root.join("offline_hosts");
    match s.sandbox.json([
        OsStr::new("disk"),
        OsStr::new("get"),
        s.disk_path.as_os_str(),
        OsStr::new("/etc/hosts"),
        offline_hosts.as_os_str(),
    ]) {
        Ok(_) => match fs::read_to_string(&offline_hosts) {
            Ok(text) if text.contains("localhost") => {}
            Ok(text) => failures.push(format!("offline /etc/hosts missing localhost: {text}")),
            Err(e) => failures.push(format!("offline /etc/hosts unreadable: {e}")),
        },
        Err(e) => failures.push(format!("offline disk get: {e}")),
    }

    finish_checks(failures)
}

/// Trial 4: mock RFC 2217 `dongle-emu` bound to `ioc3_b`, `/dev/ttyd2` framing
/// and packet exchange, pinned `--rtc`, and custom SCSI `INQUIRY` in `hinv`.
pub fn peripheral_dongle_and_identity(
    cfg: &WorkflowConfig,
    _slot: &Mutex<Option<SharedTierA>>,
) -> Result<(), String> {
    let disk = cfg
        .disk
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_DISK is not set")?;
    let mut sb = Sandbox::new(cfg, "t4")?;
    let mut failures = Vec::new();

    let base = sb.root.join("base");
    let extra = [
        "--vendor",
        "ORIGAMI",
        "--product",
        "WFDISK",
        "--serial",
        "WF0001",
    ];
    if let Err(e) = create_origin200(&sb, &base, cfg.prom.as_deref(), disk, "none", &extra) {
        return Err(format!("t4 create with SCSI INQUIRY flags: {e}"));
    }
    let dongle_sock = sb.root.join("d.sock");
    if let Err(e) = sb.ok([
        OsStr::new("port"),
        OsStr::new("bind"),
        OsStr::new("-m"),
        base.as_os_str(),
        OsStr::new("ioc3_b"),
        dongle_sock.as_os_str(),
        OsStr::new("--protocol"),
        OsStr::new("rfc2217"),
    ]) {
        failures.push(format!("port bind ioc3_b rfc2217: {e}"));
    }
    sb.freeze_dir_ro(&base)?;

    let run_out = match sb.ok([
        OsStr::new("run"),
        OsStr::new("-m"),
        base.as_os_str(),
        OsStr::new("--ephemeral"),
        OsStr::new("--display"),
        OsStr::new("none"),
        OsStr::new("--rtc"),
        OsStr::new("2005-06-15T12:00:00Z"),
        OsStr::new("-d"),
    ]) {
        Ok(out) => out,
        Err(e) => {
            failures.push(format!("t4 run (--rtc + SCSI INQUIRY + port bind): {e}"));
            return finish_checks(failures);
        }
    };
    let eph = parse_ephemeral_dir(&run_out)?;
    let id = resolve_session_id(&sb, &eph)?;
    let mut guard = VmGuard::new(&sb, id.clone(), eph);

    if let Err(e) = sb.json([
        "guest",
        "boot",
        "-m",
        &id,
        "--to",
        "shell",
        "--timeout-ms",
        "240000",
    ]) {
        failures.push(format!("t4 boot: {e}"));
        guard.stop_now();
        return finish_checks(failures);
    }

    // Check pinned --rtc guest wall clock.
    match sb.json(["guest", "exec", "-m", &id, "date -u +%Y-%m-%d"]) {
        Ok(v) => {
            let out = v["stdout"].as_str().unwrap_or("");
            if !out.contains("2005-06-15") {
                failures.push(format!(
                    "pinned --rtc mismatch: expected 2005-06-15, got {v}"
                ));
            }
        }
        Err(e) => failures.push(format!("rtc check exec: {e}")),
    }

    // Check SCSI INQUIRY strings via `fx -x` (stock `hinv -v` omits vendor/product).
    match sb.json([
        "guest",
        "exec",
        "-m",
        &id,
        "printf 'dksc\\n0\\n1\\n0\\n..\\n' | fx -x 2>&1",
    ]) {
        Ok(v) => {
            let out = v["stdout"].as_str().unwrap_or("");
            if !out.contains("ORIGAMI") || !out.contains("WFDISK") {
                failures.push(format!("SCSI INQUIRY missing from fx -x: {out}"));
            }
        }
        Err(e) => failures.push(format!("fx -x exec: {e}")),
    }

    // Connect mock RFC 2217 dongle client and verify ioctl baud/framing/packet exchange.
    #[cfg(unix)]
    {
        let stats = Arc::new(Mutex::new(Rfc2217Stats::default()));
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mock = {
            let sock = dongle_sock.clone();
            let stats = stats.clone();
            let stop_flag = stop_flag.clone();
            thread::spawn(move || run_mock_dongle(sock, stats, stop_flag))
        };
        if let Err(e) = wait_until("mock dongle connected", Duration::from_secs(2), || {
            stats.lock().unwrap().connected
        }) {
            failures.push(format!("mock dongle wait failed: {e}"));
        }
        thread::sleep(Duration::from_millis(200));
        let tty_cmd = "stty 19200 cs8 -parenb -cstopb clocal -ixon -ixoff raw < /dev/ttyd2; printf '%.80s' 'DONGLE_REQ_0123456789012345678901234567890123456789012345678901234567890123456789' > /dev/ttyd2";
        if let Err(e) = sb.json(["guest", "exec", "-m", &id, "--timeout-ms", "15000", tty_cmd]) {
            let tail = sb
                .ok(["logs", "-m", &id, "-s", "serial", "-n", "40"])
                .unwrap_or_default();
            failures.push(format!(
                "rfc2217 guest tty_cmd exec failed: {e}\nserial tail:\n{tail}"
            ));
        }
        thread::sleep(Duration::from_millis(800));
        stop_flag.store(true, std::sync::atomic::Ordering::Release);
        if mock.join().is_err() {
            failures.push("mock dongle thread panicked".into());
        }
        let st = stats.lock().unwrap().clone();
        if !st.connected {
            failures.push(format!(
                "mock dongle could not connect to {}",
                dongle_sock.display()
            ));
        } else {
            if st.baud_updates == 0 {
                failures
                    .push("RFC 2217 server never forwarded guest /dev/ttyd2 baud change".into());
            }
            if st.data_bytes < 80 {
                failures.push(format!(
                    "mock dongle received {} data bytes (expected >=80)",
                    st.data_bytes
                ));
            }
        }
    }

    guard.stop_now();
    finish_checks(failures)
}

/// Trial 5: `debug regs/mem/tlb/jit/crash`, live non-locking GDB RSP socket
/// concurrent with `guest cp` + `logs`, and `debug hang` on a spinloop.
pub fn live_triage_and_nonlocking_gdb(
    cfg: &WorkflowConfig,
    slot: &Mutex<Option<SharedTierA>>,
) -> Result<(), String> {
    let guard = ensure_shared(cfg, slot)?;
    let s = guard.as_ref().unwrap();
    let mut failures = Vec::new();

    let id = s.session_id.as_str();
    let status = match s.sandbox.json(["debug", "status", "-m", id]) {
        Ok(v) => v,
        Err(e) => return Err(format!("debug status: {e}")),
    };
    let gdb_port = status["gdb_port"].as_u64().unwrap_or(0) as u16;
    if gdb_port == 0 {
        failures.push(format!("debug status missing live gdb_port: {status}"));
    }

    match s.sandbox.json(["debug", "regs", "-m", id]) {
        Ok(v) => {
            let has_gpr = v["groups"]["gpr"].as_array().is_some_and(|a| a.len() >= 32);
            if !has_gpr {
                failures.push(format!("debug regs missing gpr entries: {v}"));
            }
        }
        Err(e) => failures.push(format!("debug regs: {e}")),
    }
    match s
        .sandbox
        .json(["debug", "mem", "-m", id, "0x0", "--len", "64", "--physical"])
    {
        Ok(v) => {
            let len = v["hex"].as_str().map(str::len).unwrap_or(0);
            if len < 128 && v["bytes"].as_array().is_none_or(|a| a.len() < 64) {
                failures.push(format!("debug mem returned short payload: {v}"));
            }
        }
        Err(e) => failures.push(format!("debug mem: {e}")),
    }
    match s.sandbox.json(["debug", "tlb", "-m", id, "--cpu", "0"]) {
        Ok(v) => {
            if v.get("entries").is_none() {
                failures.push(format!("debug tlb missing entries: {v}"));
            }
        }
        Err(e) => failures.push(format!("debug tlb: {e}")),
    }
    match s.sandbox.json(["debug", "jit", "-m", id]) {
        Ok(v) => {
            if v.get("raw").is_none() && v.get("storm").is_none() {
                failures.push(format!("debug jit missing stats: {v}"));
            }
        }
        Err(e) => failures.push(format!("debug jit: {e}")),
    }

    // Extract `/unix` offline from the read-only base disk and run `debug crash`.
    let unix_elf = s.sandbox.root.join("unix");
    match s.sandbox.json([
        OsStr::new("disk"),
        OsStr::new("get"),
        s.disk_path.as_os_str(),
        OsStr::new("/unix"),
        unix_elf.as_os_str(),
    ]) {
        Ok(_) => match s.sandbox.json([
            OsStr::new("debug"),
            OsStr::new("crash"),
            OsStr::new("-m"),
            OsStr::new(id),
            unix_elf.as_os_str(),
        ]) {
            Ok(v) => {
                let log_text = v["log_text"].as_str().unwrap_or("");
                if !log_text.contains("IRIX") {
                    failures.push(format!("debug crash putbuf missing IRIX boot text: {v}"));
                }
            }
            Err(e) => failures.push(format!("debug crash: {e}")),
        },
        Err(e) => failures.push(format!("disk get /unix for debug crash: {e}")),
    }

    // Hold an open TCP GDB RSP connection concurrently with `guest cp` and `logs`.
    if gdb_port != 0 {
        match TcpStream::connect_timeout(
            &format!("127.0.0.1:{gdb_port}").parse().unwrap(),
            Duration::from_secs(2),
        ) {
            Ok(mut gdb) => {
                let _ = gdb.set_read_timeout(Some(Duration::from_millis(500)));
                gdb.write_all(b"$qSupported#37")
                    .and_then(|_| gdb.flush())
                    .map_err(|e| format!("gdb qSupported write: {e}"))?;
                let mut buf = [0u8; 256];
                match gdb.read(&mut buf) {
                    Ok(n) if n > 0 => {
                        let reply = String::from_utf8_lossy(&buf[..n]);
                        if !reply.contains('+') && !reply.contains('$') {
                            failures.push(format!("unexpected gdb qSupported reply: {reply:?}"));
                        }
                    }
                    Ok(_) => failures.push("gdb qSupported returned EOF".into()),
                    Err(e) => failures.push(format!("gdb qSupported read: {e}")),
                }
                // QEMU's all-stop gdbstub halts on RSP attach; resume while keeping TCP open.
                gdb.write_all(b"$c#63")
                    .and_then(|_| gdb.flush())
                    .map_err(|e| format!("gdb resume write: {e}"))?;
                let _ = gdb.read(&mut buf);

                if let Err(e) = s.sandbox.json(["debug", "regs", "-m", id]) {
                    failures.push(format!("debug regs while gdb connected: {e}"));
                }
                let payload = deterministic_bytes(512, 501);
                let src = s.sandbox.root.join("gdb_concurrent.bin");
                fs::write(&src, &payload).map_err(|e| e.to_string())?;
                if let Err(e) = s.sandbox.json([
                    OsStr::new("guest"),
                    OsStr::new("cp"),
                    OsStr::new("-m"),
                    OsStr::new(id),
                    src.as_os_str(),
                    OsStr::new("guest:/var/tmp/gdb_concurrent.bin"),
                    OsStr::new("--via"),
                    OsStr::new("serial"),
                ]) {
                    failures.push(format!("guest cp while gdb connected: {e}"));
                }
                if let Err(e) = s.sandbox.ok(["logs", "-m", id, "-s", "runner", "-n", "20"]) {
                    failures.push(format!("logs while gdb connected: {e}"));
                }
            }
            Err(e) => failures.push(format!("connect gdb tcp 127.0.0.1:{gdb_port}: {e}")),
        }
    }

    // Push a tiny static MIPS32 BE ELF (`b self; nop`) so PC stays pinned during `debug hang`.
    let spin_path = s.sandbox.root.join("wf_spin");
    fs::write(&spin_path, spinloop_elf()).map_err(|e| e.to_string())?;
    let mut spin_pid = String::new();
    if let Err(e) = s.sandbox.json([
        OsStr::new("guest"),
        OsStr::new("cp"),
        OsStr::new("-m"),
        OsStr::new(id),
        spin_path.as_os_str(),
        OsStr::new("guest:/var/tmp/wf_spin"),
    ]) {
        failures.push(format!("push spinloop ELF: {e}"));
    } else {
        spin_pid = s
            .sandbox
            .json([
                "guest",
                "exec",
                "-m",
                id,
                "chmod 755 /var/tmp/wf_spin; /var/tmp/wf_spin </dev/null >/dev/null 2>&1 & echo $!",
            ])
            .ok()
            .and_then(|v| {
                v["stdout"]
                    .as_str()
                    .and_then(|t| t.lines().rev().find(|l| !l.trim().is_empty()))
                    .map(|l| l.trim().to_owned())
            })
            .unwrap_or_default();
        if spin_pid.is_empty() || !spin_pid.chars().all(|c| c.is_ascii_digit()) {
            failures.push(format!("failed to start spinloop ELF, pid={spin_pid:?}"));
        }
    }
    match s.sandbox.json([
        "debug",
        "hang",
        "-m",
        id,
        "--samples",
        "3",
        "--interval-ms",
        "250",
    ]) {
        Ok(v) => {
            let verdict = v["verdict"].as_str().unwrap_or("");
            if !matches!(verdict, "hung" | "livelock") {
                failures.push(format!(
                    "debug hang expected hung/livelock during spinloop: {v}"
                ));
            }
        }
        Err(e) => failures.push(format!("debug hang: {e}")),
    }
    if !spin_pid.is_empty() && spin_pid.chars().all(|c| c.is_ascii_digit()) {
        let kill_cmd = format!("kill {spin_pid} 2>/dev/null; rm -f /var/tmp/wf_spin");
        let _ = s.sandbox.json(["guest", "exec", "-m", id, &kill_cmd]);
    }

    finish_checks(failures)
}

/// Trial 6: real `origami mcp` stdio session driving `ps`/`list`/`read`/`state`/
/// `cp`/`exec`/`debug`/`disk` JSON-RPC 2.0 tool calls.
pub fn agent_mcp_end_to_end(
    cfg: &WorkflowConfig,
    slot: &Mutex<Option<SharedTierA>>,
) -> Result<(), String> {
    let guard = ensure_shared(cfg, slot)?;
    let s = guard.as_ref().unwrap();
    let mut failures = Vec::new();

    let mut child = s
        .sandbox
        .mcp_command()
        .spawn()
        .map_err(|e| format!("spawn origami mcp: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("mcp stdin missing")?;
    let stdout = child.stdout.take().ok_or("mcp stdout missing")?;
    let mut reader = BufReader::new(stdout);
    let mut next_id = 1u64;

    let init = mcp_rpc(&mut stdin, &mut reader, next_id, "initialize", json!({}))?;
    next_id += 1;
    if init["serverInfo"]["name"] != "origami" {
        failures.push(format!("unexpected mcp serverInfo: {init}"));
    }
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )
    .map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;

    let tools = mcp_rpc(&mut stdin, &mut reader, next_id, "tools/list", json!({}))?;
    next_id += 1;
    let mut rpc = |method: &str, params: Value| -> Result<Value, String> {
        let id = next_id;
        next_id += 1;
        mcp_rpc(&mut stdin, &mut reader, id, method, params)
    };
    let tool_count = tools["tools"].as_array().map_or(0, Vec::len);
    if tool_count != 7 {
        failures.push(format!("expected 7 MCP tools, got {tool_count}"));
    }

    let machine = s.eph_dir.display().to_string();
    let payload = deterministic_bytes(256, 601);
    let src_file = s.sandbox.root.join("mcp_in.bin");
    fs::write(&src_file, &payload).map_err(|e| e.to_string())?;

    let calls: Vec<(&str, Value)> = vec![
        ("origami_machine", json!({ "action": "ps" })),
        (
            "origami_console",
            json!({ "action": "list", "machine": machine }),
        ),
        (
            "origami_console",
            json!({ "action": "read", "machine": machine }),
        ),
        (
            "origami_guest",
            json!({ "action": "state", "machine": machine }),
        ),
        (
            "origami_guest",
            json!({
                "action": "cp",
                "machine": machine,
                "src": src_file.display().to_string(),
                "dst": "guest:/var/tmp/mcp_in.bin",
                "via": "serial"
            }),
        ),
        (
            "origami_guest",
            json!({
                "action": "exec",
                "machine": machine,
                "command": "echo mcp_exec_ok && ls -l /var/tmp/mcp_in.bin"
            }),
        ),
        (
            "origami_debug",
            json!({ "action": "status", "machine": machine }),
        ),
        (
            "origami_debug",
            json!({ "action": "regs", "machine": machine }),
        ),
        (
            "origami_debug",
            json!({ "action": "jit", "machine": machine }),
        ),
        (
            "origami_disk",
            json!({ "action": "info", "target": s.disk_path.display().to_string() }),
        ),
    ];

    for (name, arguments) in calls {
        match rpc(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        ) {
            Ok(res) if res["isError"].as_bool() == Some(true) => {
                failures.push(format!("mcp {name} returned isError: {res}"));
            }
            Ok(res) => {
                if name == "origami_guest" && arguments["action"] == "exec" {
                    let text = res["content"][0]["text"].as_str().unwrap_or("");
                    if !text.contains("mcp_exec_ok")
                        || !text.contains("256")
                        || !text.contains("/var/tmp/mcp_in.bin")
                    {
                        failures.push(format!("mcp exec missing marker/size: {text}"));
                    }
                }
            }
            Err(e) => failures.push(format!("mcp {name} call failed: {e}")),
        }
    }

    drop(stdin);
    let _ = child.wait();
    finish_checks(failures)
}

fn mcp_rpc<W: Write, R: BufRead>(
    stdin: &mut W,
    reader: &mut R,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    writeln!(stdin, "{msg}").map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    if line.is_empty() {
        return Err(format!("EOF from origami mcp waiting for {method}"));
    }
    let reply: Value = serde_json::from_str(&line)
        .map_err(|e| format!("bad JSON-RPC reply for {method}: {e}: {line}"))?;
    if let Some(err) = reply.get("error") {
        return Err(format!("JSON-RPC error for {method}: {err}"));
    }
    Ok(reply["result"].clone())
}

#[cfg(unix)]
#[allow(dead_code)]
enum WsLeaseGuard {
    Unix(std::os::unix::net::UnixStream),
    Tcp(TcpStream),
}

#[cfg(unix)]
fn hold_ws_lease(control_dir: &Path) -> Result<WsLeaseGuard, String> {
    use std::os::unix::net::UnixStream;
    let run_json = fs::read_to_string(control_dir.join("state/run.json"))
        .map_err(|e| format!("read run.json: {e}"))?;
    let val: Value = serde_json::from_str(&run_json).map_err(|e| format!("parse run.json: {e}"))?;
    let req = "GET /v1/serial/console/ws?lease=true HTTP/1.1\r\n\
Host: localhost\r\n\
Upgrade: websocket\r\n\
Connection: Upgrade\r\n\
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
Sec-WebSocket-Version: 13\r\n\r\n";
    let mut buf = [0u8; 512];
    if let Some(sock_path) = val["control_socket"].as_str().filter(|s| !s.is_empty()) {
        let mut stream =
            UnixStream::connect(sock_path).map_err(|e| format!("connect {sock_path}: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        stream
            .write_all(req.as_bytes())
            .map_err(|e| e.to_string())?;
        let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
        let head = String::from_utf8_lossy(&buf[..n]);
        if !head.contains("101") {
            return Err(format!("WS lease upgrade rejected: {head}"));
        }
        return Ok(WsLeaseGuard::Unix(stream));
    }
    let port = val["control_port"]
        .as_u64()
        .filter(|&p| p > 0)
        .ok_or_else(|| format!("neither control_socket nor control_port in run.json: {val}"))?;
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))
        .map_err(|e| format!("connect 127.0.0.1:{port}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(&buf[..n]);
    if !head.contains("101") {
        return Err(format!("WS lease upgrade rejected: {head}"));
    }
    Ok(WsLeaseGuard::Tcp(stream))
}

/// Static 136-byte big-endian MIPS32 O32 ELF that loops at `0x10000080` (`b .; nop`).
fn spinloop_elf() -> [u8; 0x88] {
    let mut elf = [0u8; 0x88];
    elf[0..4].copy_from_slice(b"\x7fELF");
    elf[4] = 1; // ELFCLASS32
    elf[5] = 2; // ELFDATA2MSB
    elf[6] = 1; // EV_CURRENT
    elf[0x10..0x12].copy_from_slice(&2u16.to_be_bytes()); // ET_EXEC
    elf[0x12..0x14].copy_from_slice(&8u16.to_be_bytes()); // EM_MIPS
    elf[0x14..0x18].copy_from_slice(&1u32.to_be_bytes()); // EV_CURRENT
    elf[0x18..0x1c].copy_from_slice(&0x1000_0080u32.to_be_bytes()); // e_entry
    elf[0x1c..0x20].copy_from_slice(&0x34u32.to_be_bytes()); // e_phoff
    elf[0x24..0x28].copy_from_slice(&0x1000_0000u32.to_be_bytes()); // EF_MIPS_ARCH_2
    elf[0x28..0x2a].copy_from_slice(&0x34u16.to_be_bytes()); // e_ehsize
    elf[0x2a..0x2c].copy_from_slice(&0x20u16.to_be_bytes()); // e_phentsize
    elf[0x2c..0x2e].copy_from_slice(&1u16.to_be_bytes()); // e_phnum
                                                          // PT_LOAD covering the full 0x88-byte image at 0x10000000 (PF_R | PF_X).
    elf[0x34..0x38].copy_from_slice(&1u32.to_be_bytes());
    elf[0x3c..0x40].copy_from_slice(&0x1000_0000u32.to_be_bytes());
    elf[0x40..0x44].copy_from_slice(&0x1000_0000u32.to_be_bytes());
    elf[0x44..0x48].copy_from_slice(&0x88u32.to_be_bytes());
    elf[0x48..0x4c].copy_from_slice(&0x88u32.to_be_bytes());
    elf[0x4c..0x50].copy_from_slice(&5u32.to_be_bytes());
    elf[0x50..0x54].copy_from_slice(&0x10000u32.to_be_bytes());
    // Entry: `beq $zero, $zero, -1 ; nop`.
    elf[0x80..0x84].copy_from_slice(&0x1000_ffffu32.to_be_bytes());
    elf
}

#[cfg(unix)]
#[derive(Clone, Default)]
struct Rfc2217Stats {
    connected: bool,
    baud_updates: usize,
    data_bytes: usize,
}

#[cfg(unix)]
fn run_mock_dongle(
    sock: PathBuf,
    stats: Arc<Mutex<Rfc2217Stats>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    use std::os::unix::net::UnixListener;
    // Wait for `origami`'s PortBridge to bind, else bind client connection retries.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut stream = loop {
        if let Ok(s) = std::os::unix::net::UnixStream::connect(&sock) {
            break s;
        }
        if Instant::now() > deadline || stop.load(std::sync::atomic::Ordering::Acquire) {
            // Try passive accept in case QEMU/runner acts as client.
            if let Ok(l) = UnixListener::bind(&sock) {
                let _ = l.set_nonblocking(true);
                while !stop.load(std::sync::atomic::Ordering::Acquire) {
                    if let Ok((_s, _)) = l.accept() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
            return;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    stats.lock().unwrap().connected = true;
    // Negotiate RFC 2217 COM-PORT-OPTION.
    let _ = stream.write_all(&[255, 253, 44, 255, 253, 0, 255, 251, 0]);
    let mut buf = [0u8; 1024];
    let mut raw = Vec::new();
    let mut replied = false;
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                let mut i = 0;
                let mut data = 0;
                while i < raw.len() {
                    if raw[i] == 255 && i + 1 < raw.len() {
                        if raw[i + 1] == 250 {
                            if let Some(end) = raw[i + 2..].windows(2).position(|w| w == [255, 240])
                            {
                                let sb = &raw[i + 2..i + 2 + end];
                                if sb.len() >= 2 && sb[0] == 44 && (sb[1] == 1 || sb[1] == 101) {
                                    stats.lock().unwrap().baud_updates += 1;
                                }
                                i = i + 2 + end + 2;
                                continue;
                            }
                            break;
                        } else if raw[i + 1] == 255 {
                            data += 1;
                            i += 2;
                            continue;
                        } else if i + 2 < raw.len() {
                            i += 3;
                            continue;
                        } else {
                            break;
                        }
                    }
                    data += 1;
                    i += 1;
                }
                raw.drain(..i);
                if data > 0 {
                    let mut st = stats.lock().unwrap();
                    st.data_bytes += data;
                    if !replied && st.data_bytes >= 80 {
                        replied = true;
                        let _ = stream.write_all(&[0x5au8; 84]);
                    }
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
}

/// Boot `machine`, change its disk, halt it cleanly.
fn write_to_disk(sb: &Sandbox, machine: &Path, run_args: &[&str]) -> Result<(), String> {
    let dir = machine.to_string_lossy();
    let mut run = vec!["run", "-d", "--display", "none", "-m", &dir];
    run.extend(run_args);
    let said = sb.ok(&run)?;
    // A disposable run has its own directory and is named by its session.
    let (id, run_dir) = if run_args.contains(&"--ephemeral") {
        let run_dir = parse_ephemeral_dir(&said)?;
        (resolve_session_id(sb, &run_dir)?, run_dir)
    } else {
        (dir.to_string(), machine.join("state"))
    };
    let mut guard = VmGuard::new(sb, id.clone(), run_dir);
    let boot = ["guest", "boot", "--to", "shell", "--timeout-ms", "420000"];
    sb.ok([&boot[..], &["-m", &id]].concat())?;
    let write = "echo written > /wf-mark; sync; cat /wf-mark";
    let said = sb.json(["guest", "exec", "-m", &id, write])?;
    if !said["stdout"].as_str().unwrap_or("").contains("written") {
        return Err(format!("the guest did not write to its disk: {said}"));
    }
    sb.ok(["stop", "--halt", "-m", &id])?;
    guard.disarm();
    Ok(())
}

/// The image is byte for byte the same after a guest wrote to it through `mode`.
pub fn image_is_unchanged(cfg: &WorkflowConfig, mode: &str) -> Result<(), String> {
    let disk = cfg
        .disk
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_DISK is not set")?;
    // Short, as sockets live under it.
    let sb = Sandbox::new(cfg, if mode == "--ephemeral" { "ie" } else { "io" })?;
    let copy = sb
        .root
        .join(disk.file_name().ok_or("the disk has no name")?);
    fs::copy(disk, &copy).map_err(|e| e.to_string())?;
    // A copy of a read-only image is read-only too, and could not fail this test.
    let mut mode_bits = fs::metadata(&copy)
        .map_err(|e| e.to_string())?
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    mode_bits.set_readonly(false);
    fs::set_permissions(&copy, mode_bits).map_err(|e| e.to_string())?;
    let before = sha256_file(&copy)?;

    let machine = sb.root.join("m");
    create_origin200(&sb, &machine, cfg.prom.as_deref(), &copy, "none", &[])?;
    let mut run_args = vec![];
    if mode == "--ephemeral" {
        run_args.push(mode);
        let file = machine.join("machine.toml");
        let text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let plain = text.replace("overlay = true", "overlay = false");
        if plain == text {
            return Err(format!("no overlay to turn off in {text}"));
        }
        fs::write(&file, plain).map_err(|e| e.to_string())?;
    }
    write_to_disk(&sb, &machine, &run_args)?;
    let after = sha256_file(&copy)?;
    if after != before {
        return Err(format!("{mode} changed the image: {before} became {after}"));
    }
    Ok(())
}

/// `--qemu` with a Meson build directory, as an emulator developer runs it.
pub fn boots_on_a_qemu_build_directory(cfg: &WorkflowConfig) -> Result<(), String> {
    let disk = cfg
        .disk
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_DISK is not set")?;
    let build = cfg
        .qemu_build
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_QEMU_BUILD is not set")?;
    let sb = Sandbox::new(cfg, "qb")?;
    let machine = sb.root.join("m");
    create_origin200(&sb, &machine, cfg.prom.as_deref(), disk, "none", &[])?;
    write_to_disk(&sb, &machine, &["--qemu", &build.to_string_lossy()])
}
