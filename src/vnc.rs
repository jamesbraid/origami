//! Local viewer attachment (`origami attach`) and RFB 3.8 bridge (`origami vnc`).

use origami_host::DisplayBridge;
use origami_machine::{control, Result};
use origami_qemu::{interrupt, runtime};
use origami_vnc::{Frame, FramebufferSource, Server};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

struct VncBridge {
    inner: Arc<DisplayBridge>,
    head: u32,
}

impl FramebufferSource for VncBridge {
    fn latest_frame(&self) -> Option<Frame> {
        let (w, h, bgra) = self.inner.latest_bgra_frame(self.head)?;
        let w = u16::try_from(w).ok()?;
        let h = u16::try_from(h).ok()?;
        Some(Frame::bgra(w, h, bgra))
    }

    fn on_key_event(&self, keysym: u32, down: bool) {
        self.inner.send_rfb_key(keysym, down);
    }

    fn on_pointer_event(&self, x: u16, y: u16, button_mask: u8) {
        self.inner.send_rfb_pointer(self.head, x, y, button_mask);
    }
}

/// Resolve the live `display.sock` path for a running machine.
pub fn display_socket_for(control_dir: &Path) -> Result<PathBuf> {
    let rec = origami_host::client::running(control_dir)?.ok_or("the machine is not running")?;
    if rec.display_protocol == 0 {
        return Err(
            "the running machine has no shared-memory display; start it with --display shm".into(),
        );
    }
    if let Some(sock) = existing_display_socket(control_dir) {
        return Ok(sock);
    }
    Err(format!(
        "display socket not found for running machine (expected {})",
        runtime::display_socket(control_dir).display()
    )
    .into())
}

fn existing_display_socket(control_dir: &Path) -> Option<PathBuf> {
    let sock = runtime::display_socket(control_dir);
    // An iris machine serves from a directory of its own.
    let iris = origami_iris::display_socket(control_dir);
    let fallback = control_dir.join("state").join("display.sock");
    if let Some(found) = [sock, iris, fallback].into_iter().find(|p| p.exists()) {
        return Some(found);
    }
    #[cfg(unix)]
    if let Ok(rt_dir) = control::runtime_dir() {
        if let Ok(private) = control::PrivatePaths::new(&rt_dir, control_dir) {
            if private.display.exists() {
                return Some(private.display);
            }
        }
    }
    None
}

/// Whether `candidate` is a viewer to launch. Windows and macOS ignore case, so
/// "Origami" can name this command itself.
fn is_viewer(candidate: &Path, own: Option<&Path>) -> bool {
    candidate.is_file() && !own.is_some_and(|own| same_file(candidate, own))
}

/// By file identity, which does not depend on how the name was spelled.
#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |path: &Path| path.metadata().ok().map(|m| (m.dev(), m.ino()));
    id(a).is_some() && id(a) == id(b)
}

#[cfg(not(unix))]
fn same_file(a: &Path, b: &Path) -> bool {
    matches!((dunce::canonicalize(a), dunce::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn find_viewer_binary() -> Result<PathBuf> {
    if let Ok(explicit) = std::env::var("ORIGAMI_GUI") {
        if !explicit.is_empty() {
            let p = PathBuf::from(&explicit);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!("ORIGAMI_GUI points to missing file: {}", p.display()).into());
        }
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["origami-gui.exe", "Origami.exe"]
    } else {
        // origami-gtk is the app the Linux packages ship.
        &["origami-gui", "Origami", "origami-gtk"]
    };
    let own = std::env::current_exe().ok();
    if let Some(exe) = &own {
        if let Some(dir) = exe.parent() {
            for name in candidates {
                let p = dir.join(name);
                if is_viewer(&p, own.as_deref()) {
                    return Ok(p);
                }
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in candidates {
                let p = dir.join(name);
                if is_viewer(&p, own.as_deref()) {
                    return Ok(p);
                }
            }
        }
    }
    Err(
        "no desktop viewer found: open the machine in the Origami app, use `origami vnc`, or set ORIGAMI_GUI"
            .into(),
    )
}

/// The command that shows the running machine in `machine_dir` with `viewer`.
fn viewer_command(viewer: &Path, machine_dir: &Path, control_dir: &Path) -> Result<Command> {
    let mut command = Command::new(viewer);
    if viewer.file_stem().is_none_or(|stem| stem != "origami-gtk") {
        command.arg(machine_dir);
        return Ok(command);
    }
    // The app opens a machine by its folder, which for a disposable run is the base machine.
    if control_dir != machine_dir {
        return Err("the app cannot show a disposable run; use `origami vnc`".into());
    }
    let dir = dunce::canonicalize(machine_dir)?;
    if let Some(library) = dir.parent() {
        command.arg("--library").arg(library);
    }
    command.arg("--start").arg(&dir);
    Ok(command)
}

/// Launch the desktop viewer onto a running `shm` VM; closing it leaves the VM running.
pub fn attach(machine_dir: &Path, control_dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let sock = display_socket_for(control_dir)?;
    let viewer = find_viewer_binary()?;
    // Deliberately omit --stop-on-exit so closing the viewer detaches (State::LeftRunning).
    let status = viewer_command(&viewer, machine_dir, control_dir)?
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("cannot launch desktop viewer {}: {e}", viewer.display()))?;
    if !status.success() {
        return Err(format!("desktop viewer exited with {status}").into());
    }
    Ok((viewer, sock))
}

/// Serve a pure-Rust RFB 3.8 bridge over `display.sock` until SIGINT/SIGTERM.
pub fn serve_vnc(
    control_dir: &Path,
    listen: &str,
    head: u32,
    on_ready: impl FnOnce(std::net::SocketAddr, &Path),
) -> Result<()> {
    let sock = display_socket_for(control_dir)?;
    let bridge = DisplayBridge::connect(sock.clone())?;
    let name = control_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "origami".into());
    let mut server = Server::bind(
        listen,
        Arc::new(VncBridge {
            inner: bridge,
            head,
        }),
        name,
    )?;
    let addr = server.local_addr();
    on_ready(addr, &sock);
    let _guard = interrupt::Interrupt::catch();
    while !interrupt::raised() {
        std::thread::sleep(Duration::from_millis(50));
    }
    server.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_command_is_not_taken_for_the_viewer() {
        let dir = tempfile::tempdir().unwrap();
        let (own, other) = (dir.path().join("origami"), dir.path().join("viewer"));
        std::fs::write(&own, b"").unwrap();
        std::fs::write(&other, b"").unwrap();
        // A second name for the command, as a case-insensitive disk gives.
        let alias = dir.path().join("Origami");
        if !alias.exists() {
            std::fs::hard_link(&own, &alias).unwrap();
        }
        assert!(!is_viewer(&alias, Some(&own)));
        assert!(is_viewer(&other, Some(&own)));
    }

    #[test]
    fn the_app_is_told_which_machine_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let machine = dunce::canonicalize(dir.path()).unwrap();
        let app = Path::new("/usr/bin/origami-gtk");
        let command = viewer_command(app, &machine, &machine).unwrap();
        let args: Vec<_> = command.get_args().collect();
        let library = machine.parent().unwrap().as_os_str();
        assert_eq!(
            args,
            [
                "--library".as_ref(),
                library,
                "--start".as_ref(),
                machine.as_os_str()
            ]
        );
        assert!(viewer_command(app, &machine, Path::new("/elsewhere")).is_err());
    }

    #[test]
    fn an_iris_display_socket_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let sock = origami_iris::display_socket(dir.path());
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        std::fs::write(&sock, b"").unwrap();
        assert_eq!(existing_display_socket(dir.path()), Some(sock));
    }
}
