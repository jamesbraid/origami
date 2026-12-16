//! The QEMU adapter against the engine contract suite, with the fake QEMU
//! (`tests/bin/fake.rs`) standing in for the emulator.

#[path = "../support/mod.rs"]
mod support;

use origami_engine::contract::{self, Harness};
use origami_engine::{Control, DisplayRequest, Engine, LaunchPlan, Session, Wake, Wiring};
use origami_machine::control::free_port;
use origami_machine::dir::MachineDir;
use origami_machine::stores::FirmwareSet;
use origami_qemu::{QemuEngine, Runtime};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The fake QEMU reads ORIGAMI_FAKE when it starts, so a test that sets it
/// holds this against every launch that must not see it.
static FAKE_ENV: Mutex<()> = Mutex::new(());

/// Holds `FAKE_ENV`, even after a test panicked holding it, and unsets
/// ORIGAMI_FAKE when dropped, so a failure leaves no fake behaviour behind.
struct FakeEnv(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl FakeEnv {
    fn lock() -> Self {
        Self(FAKE_ENV.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Drop for FakeEnv {
    fn drop(&mut self) {
        std::env::remove_var("ORIGAMI_FAKE");
    }
}

struct QemuHarness {
    engine: QemuEngine,
    root: tempfile::TempDir,
    offering: String,
}

impl QemuHarness {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        // One runtime for every test: a test that sets the variable and
        // locates after another's drop would point at a removed directory.
        static RUNTIME: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
        let (_, runtime) = RUNTIME.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let runtime = support::fake_runtime(dir.path());
            (dir, runtime)
        });
        std::env::set_var("ORIGAMI_RUNTIME_DIR", runtime);
        let engine = QemuEngine::new(Runtime::locate().unwrap());
        let catalogue = engine.catalogue().unwrap();
        let offering = origami_machine::preset(&catalogue, "origin200-1")
            .unwrap()
            .id
            .clone();
        Self {
            engine,
            root,
            offering,
        }
    }

    /// The lines the fake QEMU logged for its last run in `dir`.
    fn qmp_lines(&self, dir: &MachineDir) -> Vec<String> {
        let log = support::fake_log(dir.path());
        let start = log
            .iter()
            .rposition(|l| l.starts_with("argv "))
            .unwrap_or(0);
        log[start..].to_vec()
    }
}

impl Harness for QemuHarness {
    fn engine(&self) -> &dyn Engine {
        &self.engine
    }

    fn root(&self) -> &Path {
        self.root.path()
    }

    fn firmware(&self) -> FirmwareSet {
        FirmwareSet {
            boot_prom: support::synthetic_prom(self.root()),
            io_prom: None,
        }
    }

    fn offering(&self) -> String {
        self.offering.clone()
    }

    fn wiring(&self, name: &str) -> Wiring {
        Wiring {
            display: DisplayRequest::None,
            console_port: free_port().unwrap(),
            control_port: free_port().unwrap(),
            name: format!("sgi-contract-{}-{name}", std::process::id()),
            paused: false,
            shares: None,
            once: vec![],
        }
    }

    fn launch_crashing(
        &self,
        plan: LaunchPlan,
        wake: Wake,
    ) -> origami_engine::Result<Arc<dyn Session>> {
        // The fake reads this when it starts; the suite runs in one test, so
        // nothing else launches meanwhile.
        std::env::set_var("ORIGAMI_FAKE", "crash-after=1");
        let session = self.engine.launch(plan, wake);
        std::env::remove_var("ORIGAMI_FAKE");
        session
    }

    fn controls_seen(&self, dir: &MachineDir) -> Vec<Control> {
        self.qmp_lines(dir)
            .iter()
            .filter_map(|line| match line.strip_prefix("qmp ")? {
                "system_reset" => Some(Control::Reset),
                "inject-nmi" => Some(Control::Nmi),
                "stop" => Some(Control::Pause),
                "cont" => Some(Control::Resume),
                "system_powerdown" => Some(Control::PowerButton),
                _ => None,
            })
            .collect()
    }

    fn media_seen(&self, dir: &MachineDir) -> Vec<(String, Option<PathBuf>)> {
        // The fixture's first drive is `disk` (drive0), its second `cd`.
        self.qmp_lines(dir)
            .iter()
            .filter_map(|line| {
                let (command, arguments) = line.strip_prefix("qmp-args ")?.split_once(' ')?;
                let arguments: serde_json::Value = serde_json::from_str(arguments).ok()?;
                let drive = match arguments["device"].as_str()? {
                    "drive0" => "disk",
                    "drive1" => "cd",
                    other => other,
                };
                let image = match command {
                    "blockdev-change-medium" => Some(arguments["filename"].as_str()?.into()),
                    _ => None,
                };
                Some((drive.to_string(), image))
            })
            .collect()
    }
}

#[test]
fn the_qemu_adapter_meets_the_contract() {
    let _env = FakeEnv::lock();
    contract::run(&QemuHarness::new());
}

#[test]
fn a_taken_port_does_not_fail_the_launch() {
    let _env = FakeEnv::lock();
    contract::launch_survives_a_taken_port(&QemuHarness::new());
}

/// A QEMU that never opens QMP is waited for until the start is cancelled,
/// which ends the launch and the process.
#[cfg(unix)]
#[test]
fn cancelling_a_launch_stops_a_qemu_that_never_opens_qmp() {
    let _env = FakeEnv::lock();
    let h = QemuHarness::new();
    let (plan, dir) = contract::plan_for(&h, "cancelled");
    std::env::set_var("ORIGAMI_FAKE", "no-qmp,lifetime=60");
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let wake: Wake = Arc::new(|_| ());
    let launch = std::thread::scope(|scope| {
        let launch = scope.spawn(|| {
            h.engine
                .launch_cancellable(plan, wake, Arc::new(move || flag.load(Ordering::SeqCst)))
        });
        support::wait_until("QEMU to start", Duration::from_secs(20), || {
            support::fake_log(dir.path())
                .iter()
                .any(|l| l.starts_with("pid "))
        });
        std::thread::sleep(Duration::from_secs(1));
        assert!(!launch.is_finished(), "the launch gave up on its own");
        cancel.store(true, Ordering::SeqCst);
        let cancelled = Instant::now();
        let result = launch.join().unwrap();
        assert!(cancelled.elapsed() < Duration::from_secs(15));
        result
    });
    let error = launch.err().expect("a cancelled launch fails").to_string();
    assert!(error.contains("cancelled"), "{error}");
    let pid: i32 = support::fake_log(dir.path())
        .iter()
        .find_map(|l| l.strip_prefix("pid ")?.parse().ok())
        .unwrap();
    support::wait_until("QEMU to stop", Duration::from_secs(15), || unsafe {
        libc::kill(pid, 0) != 0
    });
}
