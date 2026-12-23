//! Tier B graphical desktop/VNC and dual-engine (`qemu` vs `iris`) workflow trials (7–8).

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Stdio;
use std::time::Duration;

use crate::support::{
    create_origin200, finish_checks, parse_ephemeral_dir, resolve_session_id, wait_until, Sandbox,
    VmGuard, WorkflowConfig,
};

/// Trial 7: `--display shm`, `guest boot --to desktop`, X11 client without
/// `Xsgi` reset, non-black `origami vnc` frame, input injection, and cropped PNG.
pub fn graphical_desktop_input_and_vnc(cfg: &WorkflowConfig) -> Result<(), String> {
    let gfx_disk = cfg
        .gfx_disk
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_GFX_DISK is not set")?;
    let mut sb = Sandbox::new(cfg, "t7")?;
    let mut failures = Vec::new();

    let base = sb.root.join("gfx");
    let mut create = vec![
        "create".to_owned(),
        base.display().to_string(),
        "--preset".to_owned(),
        "octane-impact".to_owned(),
    ];
    if let Some(prom) = &cfg.gfx_prom {
        create.push("--prom".to_owned());
        create.push(prom.display().to_string());
    }
    sb.ok(&create)?;
    sb.ok([
        OsStr::new("drive"),
        OsStr::new("attach"),
        OsStr::new("-m"),
        base.as_os_str(),
        gfx_disk.as_os_str(),
        OsStr::new("--type"),
        OsStr::new("disk"),
        OsStr::new("--target"),
        OsStr::new("1"),
        OsStr::new("--overlay"),
    ])?;
    sb.freeze_dir_ro(&base)?;

    let run_out = sb.ok([
        OsStr::new("run"),
        OsStr::new("-m"),
        base.as_os_str(),
        OsStr::new("--ephemeral"),
        OsStr::new("--display"),
        OsStr::new("shm"),
        OsStr::new("-d"),
    ])?;
    let eph = parse_ephemeral_dir(&run_out)?;
    let id = resolve_session_id(&sb, &eph)?;
    let mut guard = VmGuard::new(&sb, id.clone(), eph.clone());

    if let Err(e) = sb.json([
        "guest",
        "boot",
        "-m",
        &id,
        "--to",
        "desktop",
        "--timeout-ms",
        "300000",
    ]) {
        failures.push(format!("guest boot --to desktop: {e}"));
    }

    // Launch an X11 client on DISPLAY=:0.0 and confirm Xsgi stays alive.
    match sb.json([
        "guest",
        "exec",
        "-m",
        &id,
        "DISPLAY=:0.0 xset q >/dev/null 2>&1 && ps -ef | grep Xsgi | grep -v grep",
    ]) {
        Ok(v) if v["exit_code"].as_i64() == Some(0) => {}
        Ok(v) => failures.push(format!("X11 client or Xsgi check failed: {v}")),
        Err(e) => failures.push(format!("X11 client exec: {e}")),
    }

    // Start `origami vnc` and verify RFB handshake succeeds.
    let vnc_port = pick_free_port()?;
    let listen = format!("127.0.0.1:{vnc_port}");
    let mut vnc = sb
        .cmd()
        .args(["vnc", "-m", &id, "--listen", &listen])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn origami vnc: {e}"))?;
    let connected = wait_until("origami vnc listen", Duration::from_secs(5), || {
        TcpStream::connect(&listen).is_ok()
    });
    if connected.is_err() {
        failures.push(format!("origami vnc did not listen on {listen}"));
    } else if let Ok(mut tcp) = TcpStream::connect(&listen) {
        if let Err(e) = check_vnc_non_black(&mut tcp) {
            failures.push(format!("VNC frame check failed: {e}"));
        }
    }
    let _ = vnc.kill();
    let _ = vnc.wait();

    // Closed-loop pointer move + cropped screenshot.
    if let Err(e) = sb.json(["input", "move", "-m", &id, "100", "100"]) {
        failures.push(format!("input move: {e}"));
    }
    let shot_path = sb.root.join("shot.png");
    match sb.ok([
        OsStr::new("screen"),
        OsStr::new("shot"),
        OsStr::new("-m"),
        OsStr::new(&id),
        OsStr::new("--crop"),
        OsStr::new("0,0,320,240"),
        OsStr::new("-o"),
        shot_path.as_os_str(),
    ]) {
        Ok(_) => match fs::read(&shot_path) {
            Ok(bytes) if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() > 256 => {}
            Ok(bytes) => failures.push(format!(
                "cropped screenshot invalid/tiny ({} bytes)",
                bytes.len()
            )),
            Err(e) => failures.push(format!("cropped screenshot missing: {e}")),
        },
        Err(e) => failures.push(format!("screen shot: {e}")),
    }

    guard.stop_now();
    finish_checks(failures)
}

/// Trial 8: side-by-side `--engine qemu` vs `--engine iris --iris $ORIGAMI_IRIS`
/// on the same base machine disk.
pub fn dual_engine_qemu_vs_iris(cfg: &WorkflowConfig) -> Result<(), String> {
    let disk = cfg
        .disk
        .as_ref()
        .ok_or("ORIGAMI_WORKFLOW_DISK is not set")?;
    let iris = cfg.iris_bin.as_ref().ok_or("ORIGAMI_IRIS is not set")?;
    let mut sb = Sandbox::new(cfg, "t8")?;
    let mut failures = Vec::new();

    let base = sb.root.join("base");
    create_origin200(&sb, &base, cfg.prom.as_deref(), disk, "user", &[])?;
    sb.freeze_dir_ro(&base)?;

    for (label, args) in [
        ("qemu", vec!["--engine".to_owned(), "qemu".to_owned()]),
        (
            "iris",
            vec![
                "--engine".to_owned(),
                "iris".to_owned(),
                "--iris".to_owned(),
                iris.display().to_string(),
            ],
        ),
    ] {
        let mut run_args = vec![
            "run".to_owned(),
            "-m".to_owned(),
            base.display().to_string(),
            "--ephemeral".to_owned(),
            "--display".to_owned(),
            "none".to_owned(),
            "-d".to_owned(),
        ];
        run_args.extend(args);
        match sb.ok(&run_args) {
            Ok(out) => match parse_ephemeral_dir(&out) {
                Ok(eph) => {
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
                        "900000",
                    ]) {
                        failures.push(format!("{label} boot: {e}"));
                    } else if let Err(e) = sb.json(["guest", "exec", "-m", &id, "hinv"]) {
                        failures.push(format!("{label} hinv: {e}"));
                    }
                    if let Err(e) = sb.json(["debug", "regs", "-m", &id]) {
                        failures.push(format!("{label} debug regs: {e}"));
                    }
                    // The guard ignores failures, so a VM could outlive the test unseen.
                    if let Err(e) = sb.ok(["stop", "-m", &id]) {
                        failures.push(format!("{label} stop: {e}"));
                    }
                    guard.stop_now();
                }
                Err(e) => failures.push(format!("{label} parse ephemeral: {e}")),
            },
            Err(e) => failures.push(format!("{label} run: {e}")),
        }
    }

    finish_checks(failures)
}

fn check_vnc_non_black(tcp: &mut TcpStream) -> Result<(), String> {
    tcp.set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let mut banner = [0u8; 12];
    tcp.read_exact(&mut banner).map_err(|e| e.to_string())?;
    if !banner.starts_with(b"RFB 003.") {
        return Err(format!("unexpected VNC banner: {banner:?}"));
    }
    tcp.write_all(b"RFB 003.008\n").map_err(|e| e.to_string())?;
    let mut ntypes = [0u8; 1];
    tcp.read_exact(&mut ntypes).map_err(|e| e.to_string())?;
    let mut types = vec![0u8; ntypes[0] as usize];
    tcp.read_exact(&mut types).map_err(|e| e.to_string())?;
    if !types.contains(&1) {
        return Err(format!("VNC server did not offer None auth: {types:?}"));
    }
    tcp.write_all(&[1]).map_err(|e| e.to_string())?;
    let mut sec_result = [0u8; 4];
    tcp.read_exact(&mut sec_result).map_err(|e| e.to_string())?;
    if u32::from_be_bytes(sec_result) != 0 {
        return Err(format!("VNC security handshake failed: {sec_result:?}"));
    }
    tcp.write_all(&[1]).map_err(|e| e.to_string())?;
    let mut init = [0u8; 24];
    tcp.read_exact(&mut init).map_err(|e| e.to_string())?;
    let w = u16::from_be_bytes([init[0], init[1]]);
    let h = u16::from_be_bytes([init[2], init[3]]);
    let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
    let mut name = vec![0u8; name_len];
    tcp.read_exact(&mut name).map_err(|e| e.to_string())?;
    // Request a 32bpp raw update covering the full desktop to confirm non-black pixels.
    let req_w = w.min(1280);
    let req_h = h.min(1024);
    let mut req = Vec::with_capacity(18);
    req.extend_from_slice(&[2, 0, 0, 1]);
    req.extend_from_slice(&0i32.to_be_bytes());
    req.extend_from_slice(&[3, 0]);
    req.extend_from_slice(&0u16.to_be_bytes());
    req.extend_from_slice(&0u16.to_be_bytes());
    req.extend_from_slice(&req_w.to_be_bytes());
    req.extend_from_slice(&req_h.to_be_bytes());
    tcp.write_all(&req).map_err(|e| e.to_string())?;
    let mut hdr = [0u8; 4];
    tcp.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    if hdr[0] != 0 {
        return Err(format!("unexpected RFB message type {}", hdr[0]));
    }
    let rects = u16::from_be_bytes([hdr[2], hdr[3]]);
    let mut any_non_black = false;
    let bpp = (init[4] / 8).max(1) as usize;
    for _ in 0..rects {
        let mut rh = [0u8; 12];
        tcp.read_exact(&mut rh).map_err(|e| e.to_string())?;
        let rw = u16::from_be_bytes([rh[4], rh[5]]) as usize;
        let rht = u16::from_be_bytes([rh[6], rh[7]]) as usize;
        let mut px = vec![0u8; rw * rht * bpp];
        tcp.read_exact(&mut px).map_err(|e| e.to_string())?;
        let is_non_black = if bpp >= 4 {
            px.chunks_exact(bpp).any(|p| p[..3].iter().any(|&b| b != 0))
        } else {
            px.iter().any(|&b| b != 0)
        };
        if is_non_black {
            any_non_black = true;
            break;
        }
    }
    if !any_non_black {
        return Err(format!("VNC {w}x{h} update was entirely black"));
    }
    Ok(())
}

fn pick_free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    Ok(listener.local_addr().map_err(|e| e.to_string())?.port())
}
