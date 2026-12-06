//! The runner: starts a machine and hosts it until it exits.
//!
//! It is the one client of the engine's console line, serves the machine's
//! control socket and the legacy raw console port, and writes the run
//! record that tells every other process where they are. QMP stays with
//! QEMU: requests open a connection each, so a user's own QMP session is
//! never locked out by the runner. [`host`] runs any engine's session;
//! [`serve`] is QEMU's.

use crate::broker::{Broker, Config, RawPort};
use crate::host::{state_text, Host};
use crate::link::{Link, LinkSink};
use origami_engine::{RunState, Session, Stop, Wake};
use origami_machine::control as record;
use origami_machine::{MachineFile, Machines, Offering, Result};
use origami_protocol::Server;
use origami_qemu::runtime::{self, Display, LaunchOptions, Runtime};
use origami_qemu::QemuEngine;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How often the runner asks QEMU for its run state.
const POLL: Duration = Duration::from_secs(1);

pub struct ServeArgs<'a> {
    pub rt: &'a Runtime,
    pub machines: &'a Machines,
    pub dir: &'a Path,
    pub file: &'a MachineFile,
    pub offering: &'a Offering,
    pub display: Display,
    pub once: &'a [String],
    /// `cli` or `app`, for the run record.
    pub started_by: &'a str,
    /// The terminal is the console too: a run in the foreground.
    pub foreground: bool,
    /// What the launch is asked for besides the machine: `hold` starts QEMU
    /// paused, until a client sends `cont`.
    pub options: LaunchOptions,
}

/// How QEMU ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    /// None when a signal ended it.
    pub code: Option<i32>,
}

impl Exit {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.code {
            Some(code) => write!(f, "exit status: {code}"),
            None => write!(f, "signal"),
        }
    }
}

/// What an engine's launch gives the runner to host.
pub struct Hosted {
    pub session: Arc<dyn Session>,
    /// The engine id the control socket reports.
    pub engine: &'static str,
    /// The loopback port of the engine's console line, which only the runner
    /// connects to.
    pub engine_console: u16,
    /// QMP's port; zero for an engine without one.
    pub qmp_port: u16,
    pub events_port: u16,
    pub name: String,
    /// The engine process's id for the run record; zero when the engine runs
    /// inside the runner.
    pub engine_pid: u32,
    /// The shared-memory display protocol, 3 or 4, or 0 for none.
    pub display_protocol: u32,
    /// The engine's own version, if it says one, for the run record.
    pub engine_version: Option<String>,
    /// The engine's program and arguments; empty when it runs inside the runner.
    pub command_line: Vec<String>,
    /// Removable drives, by guest name.
    pub removable: Vec<String>,
    /// Connect the console line at once, for an engine that keeps no log of
    /// the output a late client would miss.
    pub connect_console: bool,
    /// Held until the machine exits: the machine lock, the share switch.
    pub keep: Box<dyn std::any::Any + Send>,
}

/// Run the machine in this process until it exits. The background runner
/// and `origami run` in the foreground are this same function.
pub fn serve(a: ServeArgs) -> Result<Exit> {
    host(a.dir, a.started_by, a.foreground, |wake| {
        let mut launched = runtime::launch(
            a.rt, a.machines, a.dir, a.file, a.offering, a.display, a.once, &a.options,
        )?;
        let session = QemuEngine::new(a.rt.clone()).adopt(&mut launched, wake);
        // Asked of the program just started, so a record names the QEMU that runs.
        let engine_version = runtime::version(&a.rt.qemu());
        Ok(Hosted {
            session,
            engine: "qemu",
            engine_console: launched.engine_console,
            qmp_port: launched.qmp_port,
            events_port: launched.events_port,
            name: launched.name.clone(),
            engine_pid: launched.pid(),
            display_protocol: launched.display_protocol,
            engine_version,
            command_line: launched.command_line.clone(),
            removable: launched.removable.iter().map(|(n, _)| n.clone()).collect(),
            connect_console: false,
            keep: Box::new(launched),
        })
    })
}

/// Host the session `start` launches until it exits: the console broker,
/// the control socket and the run record. `start` gets the wake to hand its
/// engine.
pub fn host(
    dir: &Path,
    started_by: &str,
    foreground: bool,
    start: impl FnOnce(Wake) -> Result<Hosted>,
) -> Result<Exit> {
    let (link, tail) = Link::new(dir);
    let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
    link.set_writer(writer);
    let woken = Arc::new((Mutex::new(false), Condvar::new()));
    let wake: Wake = {
        let woken = woken.clone();
        Arc::new(move |_| {
            *woken.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            woken.1.notify_all();
        })
    };
    let hosted = start(wake)?;
    let session = hosted.session.clone();
    link.set_port(hosted.engine_console);
    let host = Host::new(
        hosted.engine,
        session.clone(),
        broker.clone(),
        link.clone(),
        hosted.removable,
    );

    let bound = (|| -> std::io::Result<_> {
        let attach = link.clone();
        let raw = RawPort::bind_with((Ipv4Addr::LOCALHOST, 0), broker.clone(), move || {
            // A failure shows as a console that stays silent; the next
            // client or request tries again.
            let _ = attach.ensure();
        })?;
        let server = Server::bind((Ipv4Addr::LOCALHOST, 0), host.clone())?;
        Ok((raw, server))
    })();
    let (mut raw, mut server) = match bound {
        Ok(b) => b,
        Err(e) => {
            let _ = session.stop(Stop::Force);
            return Err(format!("cannot open the console and control sockets: {e}").into());
        }
    };
    let mut rec = record::Record {
        pid: std::process::id(),
        qmp_port: hosted.qmp_port,
        qmp_socket: None,
        console_port: raw.local_addr().port(),
        name: hosted.name,
        qemu_pid: hosted.engine_pid,
        control_port: server.local_addr().port(),
        control_socket: None,
        engine_console: hosted.engine_console,
        started_by: started_by.into(),
        display_protocol: hosted.display_protocol,
        serial_from: link.serial_from(),
        resets: 0,
        started: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        engine_version: hosted.engine_version.clone(),
        command_line: hosted.command_line.clone(),
    };
    record::clear_exit(dir);
    if let Err(e) = record::write(dir, &rec) {
        let _ = session.stop(Stop::Force);
        return Err(e);
    }
    let counting = (hosted.events_port != 0)
        .then(|| crate::resets::Watch::start(dir, hosted.events_port, rec.clone()))
        .flatten();
    if hosted.connect_console {
        let _ = link.ensure();
    }
    let terminal = foreground
        .then(|| crate::tty::attach(&broker, &link))
        .transpose()?;

    let mut shown = state_text(&session.status().state);
    let ended = loop {
        let facts = session.status();
        // An engine that counts its own guest resets (iris); QEMU's come as events.
        let resets = session.resets();
        if resets != rec.resets {
            rec.resets = resets;
            if let Err(e) = record::write(dir, &rec) {
                eprintln!("origami: cannot record a guest reset: {e}");
            }
        }
        if let RunState::Exited {
            code,
            signal,
            last_error,
        } = facts.state
        {
            break record::Exit {
                code,
                signal,
                last_error,
                requested: record::read_stop_note(dir),
            };
        }
        let now = state_text(&facts.state);
        if now != shown {
            shown = now;
            host.state_changed(now);
        }
        let mut flag = woken.0.lock().unwrap_or_else(|e| e.into_inner());
        if !*flag {
            flag = woken
                .1
                .wait_timeout(flag, POLL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *flag = false;
    };
    if let Some(counting) = counting {
        counting.finish();
    }
    let _ = record::write_exit(dir, &ended);
    // Remove the record before the lock goes: anyone who sees the machine
    // stopped must not find a record of it.
    record::clear_if_current(dir, &rec);
    host.state_changed("exited");
    server.shutdown();
    raw.shutdown();
    if let Some(t) = terminal {
        t.finish();
    }
    drop(hosted.keep);
    Ok(Exit { code: ended.code })
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_engine::fake::FakeEngine;
    use origami_engine::{Engine, LaunchPlan};
    use std::time::{Duration, Instant};

    #[test]
    fn the_run_record_says_when_and_how_the_engine_was_started() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        let engine = FakeEngine::new();
        let plan = LaunchPlan::new("fake", dir.path().to_path_buf(), serde_json::json!({}));
        let (tx, rx) = std::sync::mpsc::channel();
        let path = dir.path().to_path_buf();
        let runner = std::thread::spawn(move || {
            host(&path, "test", false, |wake| {
                let session = engine.launch(plan, wake)?;
                tx.send(session.clone()).unwrap();
                Ok(Hosted {
                    session,
                    engine: "fake",
                    engine_console: 0,
                    qmp_port: 0,
                    events_port: 0,
                    name: "m".into(),
                    engine_pid: 0,
                    display_protocol: 0,
                    engine_version: Some("1.2".into()),
                    command_line: vec!["fake".into(), "-S".into()],
                    removable: vec![],
                    connect_console: false,
                    keep: Box::new(()),
                })
            })
        });
        let session = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let deadline = Instant::now() + Duration::from_secs(10);
        let rec = loop {
            match record::read(dir.path()) {
                Ok(rec) => break rec,
                Err(e) => assert!(Instant::now() < deadline, "no run record: {e}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(rec.started + 10 >= before && rec.started <= before + 10);
        assert_eq!(rec.engine_version.as_deref(), Some("1.2"));
        assert_eq!(rec.command_line, ["fake", "-S"]);
        session.stop(Stop::Force).unwrap();
        runner.join().unwrap().unwrap();
    }
}
