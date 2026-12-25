use super::error::{plain_start, plain_upgrade};
use super::*;
use crate::{Change, NetworkMode};
use origami_engine::fake::{FakeEngine, FakeSession};
use origami_engine::{Engine, StartMute};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

// Only a hang-detector: a copy's fsync can stall for many seconds on a busy CI disk.
const WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
    changed: Condvar,
}

impl Observer for Recorder {
    fn on_event(&self, event: Event) {
        self.events.lock().unwrap().push(event);
        self.changed.notify_all();
    }
}

impl Recorder {
    /// Wait until some event satisfies `want`.
    fn wait_for(&self, want: impl Fn(&Event) -> bool) -> bool {
        let guard = self.events.lock().unwrap();
        let (guard, result) = self
            .changed
            .wait_timeout_while(guard, WAIT, |events| !events.iter().any(&want))
            .unwrap();
        drop(guard);
        !result.timed_out()
    }
}

struct Fixture {
    root: tempfile::TempDir,
    engine: Arc<FakeEngine>,
    core: Core,
}

fn fixture_with(observer: Option<Arc<dyn Observer>>, ring: usize) -> Fixture {
    fixture_tuned(observer, |config| config.console_ring_bytes = ring)
}

fn fixture_tuned(observer: Option<Arc<dyn Observer>>, tune: impl FnOnce(&mut Config)) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(FakeEngine::new());
    let mut config = Config::new(root.path());
    tune(&mut config);
    let core = Core::new(config, vec![engine.clone()], observer).unwrap();
    Fixture { root, engine, core }
}

/// A second core over the library of an earlier fixture.
fn fixture_in(root: &Path) -> Fixture {
    let engine = Arc::new(FakeEngine::new());
    let core = Core::new(Config::new(root), vec![engine.clone()], None).unwrap();
    Fixture {
        root: tempfile::tempdir().unwrap(),
        engine,
        core,
    }
}

/// A fixture whose host copies media in and publishes a machine once it is whole.
fn fixture_private() -> Fixture {
    fixture_tuned(None, |config| {
        config.profile.media_copied_in = true;
        config.profile.publish_after_copy = true;
    })
}

fn at(bus: u32, target: u32) -> crate::ScsiAddress {
    crate::ScsiAddress { bus, target }
}

fn cd_request(file: &Path, target: u32) -> crate::DriveRequest {
    crate::DriveRequest::new(file, crate::DriveKind::Cdrom, at(0, target))
}

fn fixture() -> Fixture {
    fixture_with(None, 1 << 20)
}

impl Fixture {
    fn create(&self, name: &str, offering: &str) -> String {
        let prom = self.root.path().join("prom.bin");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let op = self
            .core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: offering.into(),
                boot_prom: Some(prom),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
        op.result_machine().unwrap()
    }

    fn session(&self, key: &str) -> Arc<FakeSession> {
        self.engine.session_in(Path::new(key)).unwrap()
    }

    fn started(&self, name: &str) -> (Machine, Arc<FakeSession>) {
        let key = self.create(name, "fake.1");
        let machine = self.core.start_machine(&key).unwrap();
        let session = self.session(&key);
        (machine, session)
    }
}

#[test]
fn machine_diagnostics_without_frame_counts_keeps_machine_facts() {
    let f = fixture();
    let key = f.create("indy", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let counted = machine.diagnostics_report("Stopped", 48, 47);
    let uncounted = machine.diagnostics_report_without_frame_counts("Stopped");
    let facts = |report: &str| {
        report
            .lines()
            .filter_map(|line| {
                let (label, value) = line.split_once(':')?;
                (label != "Frame updates").then(|| (label.to_owned(), value.trim().to_owned()))
            })
            .collect::<Vec<_>>()
    };
    assert!(counted.text.contains("48 received, 47 shown"));
    assert!(!uncounted.text.contains("Frame updates:"));
    assert_eq!(facts(&counted.text), facts(&uncounted.text));
    assert_eq!(counted.title, uncounted.title);
    assert_eq!(counted.folded, uncounted.folded);
}

#[test]
fn the_library_lists_created_machines_and_the_catalogue_lists_offerings() {
    let f = fixture();
    assert!(f.core.list_machines().unwrap().is_empty());
    let offerings = f.core.catalogue().unwrap();
    assert_eq!(
        offerings.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
        [
            "fake.1",
            "fake.1-1",
            "fakeview.1",
            "fakeblind.1",
            "fakeblank.1",
            "fakebig.1",
            "origin200.1",
            "indy.1",
            "fakerack.1",
            "fakerack.1+001c04=fake-node+001i14=fake-io",
            "fakerack.1-1+001c04=fake-node+001c07=fake-node+001i14=fake-io"
        ]
    );
    assert_eq!(offerings[0].engine, "fake");
    assert_eq!(offerings[0].memory_accepted_mib, [64, 128, 256]);
    let a = f.create("b-machine", "fake.1-1");
    f.create("a-machine", "fake.1");
    let list = f.core.list_machines().unwrap();
    assert_eq!(
        list.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        ["a-machine", "b-machine"]
    );
    assert_eq!(list[1].key, a);
    assert_eq!(
        (list[1].nodes, list[1].state, list[1].problem.clone()),
        (2, MachineState::NotRunning, None)
    );
    // The same machine opened twice is one machine.
    let first = f.core.open_machine("a-machine").unwrap();
    let second = f.core.open_machine(&list[0].key).unwrap();
    assert!(Arc::ptr_eq(&first.inner, &second.inner));
}

#[test]
fn a_started_machine_runs_has_a_head_and_reports_state_changes_as_events() {
    let recorder = Arc::new(Recorder::default());
    let f = fixture_with(Some(recorder.clone()), 1 << 20);
    let key = f.create("m", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    assert_eq!(machine.view().state, MachineState::NotRunning);
    let op = machine.start().unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(op.result_machine().as_deref(), Some(key.as_str()));
    let view = machine.view();
    assert_eq!(view.state, MachineState::Running);
    assert_eq!(view.engine, "fake");
    assert_eq!(
        (view.heads.len(), view.heads[0].width, view.heads[0].height),
        (1, 64, 48)
    );
    assert!(recorder
        .wait_for(|e| e.machine.as_deref() == Some(&key) && e.kinds.contains(&EventKind::State)));
    assert!(recorder.wait_for(
        |e| e.machine.as_deref() == Some(&key) && e.kinds.contains(&EventKind::Operation)
    ));
    assert!(recorder.wait_for(|e| e.machine.is_none() && e.kinds.contains(&EventKind::Operation)));
}

#[test]
fn a_burst_of_frames_reaches_the_observer_once_per_machine() {
    // Hold the observer on its first event while the engine publishes 500
    // frames; when released it must see the burst as one event, not 500.
    struct Gate {
        calls: AtomicU32,
        entered: Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl Observer for Gate {
        fn on_event(&self, event: Event) {
            if event.machine.is_some() && self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
            }
        }
    }
    let (entered, entered_rx) = channel();
    let (release_tx, release) = channel();
    let gate = Arc::new(Gate {
        calls: AtomicU32::new(0),
        entered,
        release: Mutex::new(release),
    });
    let f = fixture_with(Some(gate.clone()), 1 << 20);
    let (_machine, session) = f.started("m");
    entered_rx.recv_timeout(WAIT).unwrap();
    // Let the start operation finish raising its own events first.
    std::thread::sleep(Duration::from_millis(200));
    let before = gate.calls.load(Ordering::SeqCst);
    for _ in 0..500 {
        session.advance_frame();
    }
    release_tx.send(()).unwrap();
    // One more delivery carries the whole burst, then it goes quiet.
    std::thread::sleep(Duration::from_millis(300));
    let after = gate.calls.load(Ordering::SeqCst);
    assert!(
        after - before <= 1,
        "{} events for one burst",
        after - before
    );
}

#[test]
fn the_observer_can_call_back_into_the_core_without_deadlock() {
    struct Reentrant {
        core: Mutex<Option<Core>>,
        done: Sender<usize>,
    }
    impl Observer for Reentrant {
        fn on_event(&self, event: Event) {
            let Some(key) = event.machine else { return };
            let core = self.core.lock().unwrap().clone().unwrap();
            let listed = core.list_machines().unwrap().len();
            let machine = core.open_machine(&key).unwrap();
            let _ = machine.view();
            let _ = machine.heads();
            let _ = self.done.send(listed);
        }
    }
    let (done, done_rx) = channel();
    let observer = Arc::new(Reentrant {
        core: Mutex::new(None),
        done,
    });
    let f = fixture_with(Some(observer.clone()), 1 << 20);
    *observer.core.lock().unwrap() = Some(f.core.clone());
    let (_machine, session) = f.started("m");
    session.advance_frame();
    assert_eq!(done_rx.recv_timeout(WAIT).unwrap(), 1);
    f.core.shutdown();
}

#[test]
fn a_created_machine_gets_the_identity_the_cli_gives() {
    let f = fixture();
    let key = f.create("i", "fake.1");
    let file = origami_machine::read_machine(Path::new(&key)).unwrap();
    assert!(file.identity.is_some_and(|i| i.emu_id.is_some()));
}

#[test]
fn a_frame_source_is_available_before_its_first_head() {
    struct WaitingForHead;
    impl origami_engine::FrameSource for WaitingForHead {
        fn heads(&self) -> Vec<origami_engine::HeadInfo> {
            Vec::new()
        }
        fn take_frame(&self, _: usize, _: &mut Vec<u8>) -> Option<origami_engine::Frame> {
            None
        }
    }

    let f = fixture();
    let (machine, _) = f.started("waiting");
    machine.inner.run.lock().unwrap().frames = Some(Arc::new(WaitingForHead));
    assert!(machine.view().heads.is_empty());
    assert!(!f.core.list_machines().unwrap()[0].has_display);
    assert!(machine.has_frame_source());

    machine.inner.run.lock().unwrap().frames = None;
    assert!(!machine.has_frame_source());
}

#[test]
fn a_live_picture_clears_the_cached_no_picture_state_before_the_tab_poll() {
    struct DelayedPicture(AtomicU32);
    impl origami_engine::FrameSource for DelayedPicture {
        fn heads(&self) -> Vec<origami_engine::HeadInfo> {
            let active = self.0.load(Ordering::Acquire) != 0;
            vec![origami_engine::HeadInfo {
                width: 64,
                height: 48,
                seq: u64::from(active),
                active,
            }]
        }

        fn take_frame(&self, _: usize, _: &mut Vec<u8>) -> Option<origami_engine::Frame> {
            None
        }

        fn lit(&self, _: usize) -> Option<bool> {
            Some(false)
        }
    }

    let f = fixture_tuned(None, |config| {
        config.stage_timing.no_picture_after = Some(Duration::ZERO);
    });
    let key = f.create("delayed", "fakeblank.1");
    let machine = f.core.open_machine(&key).unwrap();
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let frames = Arc::new(DelayedPicture(AtomicU32::new(0)));
    machine.inner.run.lock().unwrap().frames = Some(frames.clone());

    machine.show_surface(Surface::Screen);
    let epoch = {
        let run = machine.inner.run.lock().unwrap();
        let resets = run.session.as_ref().unwrap().resets()
            + machine.inner.asked_resets.load(Ordering::Acquire);
        (run.serial, resets)
    };
    let blank = machine.view();
    assert!(blank.has_display, "{blank:?}");
    assert!(machine.inner.stage.lock().unwrap().no_picture_for(epoch));
    assert_eq!(blank.shown(false), ShownState::NoPicture);
    frames.0.store(1, Ordering::Release);
    assert_eq!(machine.view().shown(false), ShownState::Running);
    machine.inner.stage_step();
    assert!(!machine.inner.stage.lock().unwrap().no_picture_for(epoch));
}

#[test]
fn a_running_machine_with_no_head_says_why_it_shows_nothing() {
    let f = fixture();
    let key = f.create("b", "fakeblind.1");
    let machine = f.core.start_machine(&key).unwrap();
    let view = machine.view();
    assert!(view.heads.is_empty());
    assert!(
        view.reason.contains("the fake display has no head"),
        "{}",
        view.reason
    );
    let (shown, _) = f.started("s");
    assert_eq!(shown.view().reason, "The machine is running.");
}

#[test]
fn a_graphics_product_the_machine_cannot_take_fails_the_create() {
    let f = fixture();
    let op = f
        .core
        .create_machine(CreateRequest {
            name: "g".into(),
            offering: "fake.1".into(),
            graphics: Some("v12".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(matches!(op.wait(Some(WAIT)), OperationState::Failed(_)));
    assert!(!f.core.root().join("g").exists());
}

#[test]
fn errors_carry_a_kind_a_program_can_branch_on() {
    let f = fixture();
    let kind = |r: CoreResult<_>| r.map(|_: ()| ()).unwrap_err().kind;
    assert_eq!(
        kind(f.core.open_machine("nope").map(|_| ())),
        ErrorKind::NotFound
    );
    let key = f.create("m", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    assert_eq!(
        kind(machine.stop(StopKind::Clean).map(|_| ())),
        ErrorKind::NotRunning
    );
    assert_eq!(kind(machine.send_key(Key::A, true)), ErrorKind::NotRunning);
    assert_eq!(kind(machine.console_send(b"x")), ErrorKind::NotRunning);
    assert_eq!(
        kind(machine.take_frame(0, &mut vec![]).map(|_| ())),
        ErrorKind::NotRunning
    );
    machine.start().unwrap().wait(Some(WAIT));
    assert_eq!(kind(machine.start().map(|_| ())), ErrorKind::Busy);
    let bad = f.core.create_machine(CreateRequest {
        name: "../x".into(),
        offering: "fake.1".into(),
        ..Default::default()
    });
    assert_eq!(kind(bad.map(|_| ())), ErrorKind::Invalid);
    let op = f
        .core
        .create_machine(CreateRequest {
            name: "n".into(),
            offering: "no.such".into(),
            ..Default::default()
        })
        .unwrap();
    match op.wait(Some(WAIT)) {
        OperationState::Failed(error) => assert_eq!(error.kind, ErrorKind::NotFound),
        other => panic!("{other:?}"),
    }
    // Unreadable machine files are listed with a problem, not an error.
    std::fs::create_dir(f.root.path().join("broken")).unwrap();
    std::fs::write(f.root.path().join("broken/machine.toml"), "not toml [").unwrap();
    let broken = f
        .core
        .list_machines()
        .unwrap()
        .into_iter()
        .find(|m| m.name == "broken")
        .unwrap();
    assert!(broken.problem.is_some());
}

#[test]
fn a_power_off_the_guest_ignores_fails_in_bounded_time_and_force_quit_ends_it() {
    let f = fixture_tuned(None, |config| {
        config.stop_patience = Duration::from_millis(100)
    });
    let (machine, session) = f.started("stuck");
    session.ignore_clean_stop();
    let started = std::time::Instant::now();
    let op = machine.stop(StopKind::Clean).unwrap();
    assert_eq!(machine.view().state, MachineState::Stopping);
    let error = match op.wait(Some(WAIT)) {
        OperationState::Failed(error) => error,
        other => panic!("{other:?}"),
    };
    assert!(
        started.elapsed() < WAIT,
        "the stop waited past its patience"
    );
    assert_eq!(error.kind, ErrorKind::Busy);
    assert!(error.message.contains("did not power off"), "{error}");
    // Still up, so Power Off and Force Quit are offered again.
    assert_eq!(machine.view().state, MachineState::Running);
    assert_eq!(
        machine.stop(StopKind::Force).unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert_eq!(machine.view().state, MachineState::Exited);
}

#[test]
fn a_clean_stop_and_a_forced_stop_end_the_machine_differently() {
    let f = fixture();
    let (clean, _) = f.started("clean");
    let op = clean.stop(StopKind::Clean).unwrap();
    assert!(!op.cancel(), "a clean stop never gives up");
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    let view = clean.view();
    assert_eq!(
        (view.state, view.exit_code),
        (MachineState::Exited, Some(0))
    );

    let (forced, _) = f.started("forced");
    assert_eq!(
        forced.stop(StopKind::Force).unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let view = forced.view();
    assert_eq!((view.state, view.exit_code), (MachineState::Exited, None));

    // An exited machine starts again.
    clean.start().unwrap().wait(Some(WAIT));
    assert_eq!(clean.view().state, MachineState::Running);
}

#[test]
fn a_disk_write_failure_belongs_to_one_live_machine() {
    let f = fixture();
    let (first, failed) = f.started("first");
    let (second, _) = f.started("second");
    failed.pause_for_problem(RunProblem::DiskWriteNoSpace);

    let view = first.view();
    assert_eq!(view.state, MachineState::Paused);
    assert_eq!(view.problem, Some(RunProblem::DiskWriteNoSpace));
    assert_eq!(
        view.last_error.as_deref(),
        Some(UiString::TheMachinePausedBecauseTheresNo.text())
    );
    let other = second.view();
    assert_eq!((other.problem, other.last_error), (None, None));

    origami_engine::Session::control(failed.as_ref(), Control::Resume).unwrap();
    let view = first.view();
    assert_eq!(view.state, MachineState::Running);
    assert_eq!((view.problem, view.last_error), (None, None));
}

#[test]
fn a_crash_is_seen_with_the_last_error() {
    let f = fixture();
    let (machine, session) = f.started("m");
    session.crash(3, "bus error");
    let view = machine.view();
    assert_eq!(view.state, MachineState::Exited);
    assert_eq!(
        (view.exit_code, view.last_error.as_deref()),
        (Some(3), Some("bus error"))
    );
}

#[test]
fn release_all_keys_lifts_what_is_held_and_reaches_the_engine() {
    let f = fixture();
    let (machine, session) = f.started("m");
    machine.send_key(Key::ShiftLeft, true).unwrap();
    machine.send_key(Key::A, true).unwrap();
    machine.send_key(Key::A, false).unwrap();
    machine
        .send_input(&[InputEvent::Button {
            button: PointerButton::Left,
            down: true,
        }])
        .unwrap();
    assert_eq!(machine.release_all_keys().unwrap(), 2);
    let input = session.input();
    assert_eq!(
        input[4..],
        [
            InputEvent::Key {
                key: Key::ShiftLeft,
                down: false
            },
            InputEvent::Button {
                button: PointerButton::Left,
                down: false
            },
        ]
    );
    assert_eq!(machine.release_all_keys().unwrap(), 0);
    assert_eq!(session.input().len(), 6);
}

#[test]
fn hiding_a_machine_reaches_its_frame_source() {
    let f = fixture();
    let (machine, session) = f.started("m");
    assert!(session.frames_visible());
    machine.set_visible(false).unwrap();
    assert!(!session.frames_visible());
    machine.set_visible(true).unwrap();
    assert!(session.frames_visible());
}

#[test]
fn the_console_keeps_a_ring_that_several_readers_can_follow() {
    let f = fixture_with(None, 32);
    let (machine, session) = f.started("m");
    let wait_total = |n: u64| {
        for _ in 0..500 {
            if machine.view().console.total >= n {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("console total stayed at {}", machine.view().console.total);
    };
    wait_total(19);
    let chunk = machine.console_read(0, 1024);
    assert_eq!(chunk.bytes, b"fake console\r\nlogin: ");
    assert_eq!((chunk.next, chunk.dropped), (21, 0));
    machine.console_send(b"root\r\n").unwrap();
    wait_total(27);
    assert_eq!(machine.console_read(chunk.next, 1024).bytes, b"root\r\n");
    // A reader that fell behind the 32-byte ring is told how much it lost.
    session.say(&"x".repeat(40));
    wait_total(67);
    let late = machine.console_read(0, 1024);
    assert_eq!((late.bytes.len(), late.dropped, late.next), (32, 35, 67));
    assert!(machine.view().console.connected);
    machine.stop(StopKind::Clean).unwrap().wait(Some(WAIT));
    for _ in 0..500 {
        if !machine.view().console.connected {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!machine.view().console.connected);
    assert_eq!(
        machine.console_send(b"x").unwrap_err().kind,
        ErrorKind::NotRunning
    );
}

#[test]
fn frame_hooks_run_on_a_new_frame_and_not_otherwise() {
    let f = fixture();
    let (machine, session) = f.started("m");
    let count = Arc::new(AtomicU32::new(0));
    let counter = count.clone();
    let id = machine.add_frame_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(count.load(Ordering::SeqCst), 0);
    session.advance_frame();
    session.advance_frame();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let mut pixels = Vec::new();
    let frame = machine.take_frame(0, &mut pixels).unwrap();
    assert!(matches!(frame, Some(Frame::Rows(_))));
    assert_eq!(pixels.len(), 64 * 48 * 4);
    assert!(machine.take_frame(0, &mut pixels).unwrap().is_none());
    machine.remove_frame_hook(id);
    session.advance_frame();
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[test]
fn a_kept_picture_goes_to_the_next_view_of_the_same_run_only() {
    let f = fixture();
    let (machine, _session) = f.started("m");
    let woke = Arc::new(AtomicU32::new(0));
    let w = woke.clone();
    machine.add_frame_hook(Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }));
    // The view goes away; the next one gets its picture once, and the hooks are told.
    machine.keep_picture(machine.run_serial(), 0, Box::new(7u32));
    assert_eq!(woke.load(Ordering::SeqCst), 1);
    assert!(machine.take_kept_picture(1).is_none(), "another head's");
    let got = machine.take_kept_picture(0).unwrap();
    assert_eq!(*got.downcast::<u32>().unwrap(), 7);
    assert!(machine.take_kept_picture(0).is_none(), "once");
    // A stopped machine forgets it.
    machine.keep_picture(machine.run_serial(), 0, Box::new(8u32));
    machine.stop(StopKind::Force).unwrap().wait(Some(WAIT));
    let _ = machine.view();
    assert!(machine.take_kept_picture(0).is_none());
}

#[test]
fn a_kept_picture_does_not_survive_a_restart() {
    let f = fixture();
    let (machine, _session) = f.started("m");
    let old_run = machine.run_serial();
    machine.keep_picture(old_run, 0, Box::new(1u32));
    machine.stop(StopKind::Force).unwrap().wait(Some(WAIT));
    let _ = machine.view();
    // A view of the stopped run drops late: refused.
    machine.keep_picture(old_run, 0, Box::new(2u32));
    machine.start().unwrap().wait(Some(WAIT));
    assert!(machine.take_kept_picture(0).is_none());
    // A view of the old run drops after the restart: refused, the run has a new number.
    machine.keep_picture(old_run, 0, Box::new(3u32));
    assert!(machine.take_kept_picture(0).is_none());
    assert_ne!(old_run, machine.run_serial());
}

#[test]
fn a_frame_hook_runs_when_a_start_attaches_the_display() {
    // An engine may wake before the start has stored its display.
    let f = fixture();
    let key = f.create("m", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let count = Arc::new(AtomicU32::new(0));
    let counter = count.clone();
    machine.add_frame_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    let machine = f.core.start_machine(&key).unwrap();
    assert!(count.load(Ordering::SeqCst) >= 1);
    assert!(!machine.heads().is_empty());
}

#[test]
fn controls_and_media_reach_the_engine_and_a_missing_drive_is_refused() {
    let f = fixture();
    let (machine, session) = f.started("m");
    machine.control(Control::Pause).unwrap();
    assert_eq!(machine.view().state, MachineState::Paused);
    machine.control(Control::Resume).unwrap();
    assert_eq!(session.controls(), [Control::Pause, Control::Resume]);
    assert_eq!(
        machine.change_media("cdrom0", None).err().unwrap().kind,
        ErrorKind::Engine
    );
    let shot = f.root.path().join("shot.ppm");
    machine.screendump(0, &shot).unwrap();
    assert!(std::fs::read(&shot)
        .unwrap()
        .starts_with(b"P6\n64 48\n255\n"));
}

#[test]
fn the_command_table_names_each_command_and_when_it_applies() {
    let f = fixture();
    let commands = f.core.commands();
    let ids: Vec<&str> = commands.iter().map(|c| c.id.as_str()).collect();
    for id in [
        "machine.new",
        "machine.start",
        "machine.stop",
        "machine.reset",
        "machine.force-quit",
        "machine.eject-cd",
        "window.console",
        "window.diagnostics",
        "machine.settings",
        "machine.install-irix",
        "machine.pause",
        "machine.resume",
        "machine.release-keys",
        "machine.mute",
        "machine.screenshot",
        "app.quit",
    ] {
        assert!(ids.contains(&id), "{id}");
    }
    let by = |id: &str| commands.iter().find(|c| c.id == id).unwrap();
    // Mute is for a machine that is up; its words, Mute and Unmute, come from UiString.
    assert_eq!(by("machine.mute").title, "Mute");
    assert!(by("machine.mute")
        .enabled_when
        .holds(Some(MachineState::Running)));
    assert!(!by("machine.mute")
        .enabled_when
        .holds(Some(MachineState::NotRunning)));
    assert!(by("machine.new").enabled_when.holds(None));
    assert!(!by("machine.start").enabled_when.holds(None));
    assert!(by("machine.start")
        .enabled_when
        .holds(Some(MachineState::Exited)));
    assert!(!by("machine.start")
        .enabled_when
        .holds(Some(MachineState::Running)));
    assert!(by("machine.resume")
        .enabled_when
        .holds(Some(MachineState::Paused)));
    assert!(!by("machine.pause")
        .enabled_when
        .holds(Some(MachineState::Paused)));
    // A starting machine has no session to stop; the Start is cancelled instead.
    assert!(!by("machine.stop")
        .enabled_when
        .holds(Some(MachineState::Starting)));
    assert!(by("machine.stop")
        .enabled_when
        .holds(Some(MachineState::Running)));
    let cancel = by("machine.cancel-start");
    assert_eq!(cancel.title, "Cancel start");
    assert!(cancel.enabled_when.holds(Some(MachineState::Starting)));
    assert!(!cancel.enabled_when.holds(Some(MachineState::Running)));
    assert_eq!(by("view.cpu-load").title, "CPU load");
    assert_eq!(by("app.quit").shortcuts[0].accelerator, "Cmd+Q");
}

#[test]
fn the_mute_command_silences_the_machines_host_output_on_every_platform() {
    let f = fixture();
    let (machine, session) = f.started("indy");
    assert!(!session.host_audio_muted());
    machine.set_host_audio_muted(true).unwrap();
    assert!(session.host_audio_muted());
    machine.set_host_audio_muted(false).unwrap();
    assert!(!session.host_audio_muted());
    assert_eq!(
        (UiString::Mute.text(), UiString::Unmute.text()),
        ("Mute", "Unmute")
    );
}

#[test]
fn the_view_says_whether_host_audio_is_muted_until_the_machine_stops() {
    let f = fixture();
    f.engine.set_start_mute(StartMute::User);
    let (machine, session) = f.started("indy");
    assert!(machine.view().host_audio_muted, "a start with start_muted");
    machine.set_host_audio_muted(false).unwrap();
    assert!(!machine.view().host_audio_muted);
    machine.set_host_audio_muted(true).unwrap();
    assert!(machine.view().host_audio_muted && session.host_audio_muted());
    let op = machine.stop(StopKind::Clean).unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    assert!(!machine.view().host_audio_muted, "a stop clears it");
    f.engine.set_start_mute(StartMute::No);
    let op = machine.start().unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    assert!(
        !machine.view().host_audio_muted,
        "a start that is not muted"
    );
}

#[test]
fn a_silence_the_host_holds_is_not_the_users_mute() {
    let f = fixture();
    let (machine, session) = f.started("indy");
    // Losing audio focus silences the engine and leaves what the person chose.
    machine.set_host_audio_silenced(true).unwrap();
    assert!(session.host_audio_muted());
    assert!(!machine.view().host_audio_muted);
    // Unmuting during the loss changes the choice and takes effect on regaining focus.
    machine.set_host_audio_muted(true).unwrap();
    machine.set_host_audio_muted(false).unwrap();
    assert!(session.host_audio_muted(), "still silenced");
    machine.set_host_audio_silenced(false).unwrap();
    assert!(!session.host_audio_muted() && !machine.view().host_audio_muted);
    // A mute made before the loss survives it.
    machine.set_host_audio_muted(true).unwrap();
    machine.set_host_audio_silenced(true).unwrap();
    machine.set_host_audio_silenced(false).unwrap();
    assert!(session.host_audio_muted() && machine.view().host_audio_muted);
}

#[test]
fn a_start_the_host_silenced_is_not_reported_as_muted() {
    let f = fixture();
    f.engine.set_start_mute(StartMute::Host);
    let (machine, session) = f.started("indy");
    assert!(session.host_audio_muted());
    assert!(!machine.view().host_audio_muted);
    machine.set_host_audio_silenced(false).unwrap();
    assert!(!session.host_audio_muted());
}

#[test]
fn the_command_shortcuts_match_the_design() {
    let f = fixture();
    let commands = f.core.commands();
    let keys = |id: &str| -> Vec<&str> {
        let c = commands.iter().find(|c| c.id == id).unwrap();
        c.shortcuts.iter().map(|s| s.accelerator.as_str()).collect()
    };
    assert_eq!(
        keys("machine.start"),
        ["Cmd+R", "Ctrl+Shift+R", "Ctrl+Shift+R", "Ctrl+Shift+R"]
    );
    assert_eq!(
        commands
            .iter()
            .find(|c| c.id == "machine.start")
            .unwrap()
            .shortcuts
            .iter()
            .map(|s| s.platform)
            .collect::<Vec<_>>(),
        [
            Platform::Macos,
            Platform::Windows,
            Platform::Linux,
            Platform::Android
        ],
    );
    assert_eq!(
        keys("machine.stop"),
        ["Alt+Cmd+P", "Ctrl+Shift+P", "Ctrl+Shift+P", "Ctrl+Shift+P"]
    );
    assert_eq!(
        commands
            .iter()
            .find(|c| c.id == "machine.stop")
            .unwrap()
            .title,
        "Power off"
    );
    assert!(keys("machine.reset").is_empty());
    assert!(keys("machine.force-quit").is_empty());
    assert_eq!(keys("view.console")[1], "Ctrl+Shift+O");
    // The console panel and the separate window have no shortcut.
    assert!(keys("view.console-panel").is_empty());
    assert!(keys("window.console").is_empty());
    // Screenshot would collide with Power off, so it is Mac-only.
    assert_eq!(keys("machine.screenshot"), ["Cmd+Shift+3"]);
}

#[test]
fn a_start_applies_the_pending_first_boot_settings_first() {
    let f = fixture();
    let key = f.create("m", "fake.1");
    let file = Path::new(&key).join("machine.toml");
    let mut text = std::fs::read_to_string(&file)
        .unwrap()
        .replace("id = \"qemu\"", "id = \"fake\"");
    text.push_str("\n[firstboot.nvram]\nconsole = \"d\"\n");
    std::fs::write(&file, text).unwrap();
    // The fake topology has no NVRAM layout, so the settings cannot apply;
    // that is a warning, and the machine still starts.
    let machine = f.core.open_machine(&key).unwrap();
    let state = machine.start().unwrap().wait(Some(WAIT));
    assert!(matches!(state, OperationState::Succeeded), "{state:?}");
    assert_ne!(machine.view().state, MachineState::NotRunning);
}

#[test]
fn settings_read_what_the_machine_file_holds() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("s", "fake.1-1")).unwrap();
    let s = machine.settings().unwrap();
    assert_eq!(
        (s.processor.as_str(), s.processor_part.as_str()),
        ("fake-cpu", "FAKE1")
    );
    assert_eq!((s.cpus_per_node, s.cpus_per_node_allowed), (1, vec![1]));
    assert_eq!(
        (s.memory_per_node_mib, s.memory_allowed_mib),
        (128, vec![64, 128, 256])
    );
    assert_eq!(s.network.mode, NetworkMode::User);
    assert!(s.forwards.is_empty() && s.shares.is_empty() && s.drives.is_empty());
}

#[test]
fn a_change_keeps_only_what_the_new_mode_uses() {
    use crate::NetworkMode::{Private, Tap, User, Vmnet};
    let f = fixture();
    let machine = f.core.open_machine(&f.create("b", "fake.1")).unwrap();
    let net = || machine.settings().unwrap().network;
    machine
        .apply_change(&Change::SetNetwork(crate::NetworkChange {
            mode: Private,
            endpoint: Some("/run/net.sock".into()),
            interface: None,
            share_address: None,
            subnet: None,
            mac: None,
        }))
        .unwrap();
    machine.set_network(Private, "", None, None).unwrap();
    assert_eq!(net().endpoint.as_deref(), Some("/run/net.sock"));
    // Another mode must not inherit it: a private endpoint goes to the network socket.
    machine.set_network(Vmnet, "/x/vmnet", None, None).unwrap();
    assert_eq!((net().device, net().warnings.len()), ("/x/vmnet".into(), 1));
    machine.set_network(Private, "", None, None).unwrap();
    assert_eq!(net().endpoint, None);
    machine
        .set_network(Tap, "tap0", Some("192.168.1.5/24"), None)
        .unwrap();
    machine
        .set_network(User, "tap0", Some("192.168.1.5/24"), None)
        .unwrap();
    let n = net();
    assert!(n.device.is_empty() && n.share_address.is_none());
    let error = machine
        .set_network(Tap, " ", None, None)
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("Enter the ") && !error.contains("--"),
        "{error}"
    );
}

#[test]
fn moving_the_subnet_or_the_network_returns_the_lease_advice() {
    use crate::NetworkMode::{Tap, User};
    let f = fixture();
    let machine = f.core.open_machine(&f.create("a", "fake.1")).unwrap();
    let advice = |r: crate::Report| {
        r.lines
            .into_iter()
            .filter(|l| l.kind == crate::Kind::Advice)
            .collect::<Vec<_>>()
    };
    let moved = advice(
        machine
            .set_network(User, "", None, Some("10.42.0.0/24"))
            .unwrap(),
    );
    assert!(moved.len() == 1 && moved[0].text.contains("booted on 10.98.0.0/24"));
    assert_eq!(
        moved[0].copy_text(),
        Some("rm /var/adm/proclaim.lease_info* /etc/resolv.conf")
    );
    assert!(advice(
        machine
            .set_network(User, "", None, Some("10.42.0.0/24"))
            .unwrap()
    )
    .is_empty());
    assert_eq!(
        advice(machine.set_network(Tap, "tap0", None, None).unwrap()).len(),
        1
    );
    let error = machine
        .set_network(User, "", None, Some("8.8.8.0/24"))
        .unwrap_err();
    assert!(error.to_string().contains("private"), "{error}");
}

#[test]
fn a_share_says_how_the_guest_mounts_it_or_why_it_cannot() {
    use crate::NetworkMode::{None as Off, Tap, User};
    let f = fixture();
    let machine = f.core.open_machine(&f.create("s", "fake.1")).unwrap();
    let dir = f.root.path().to_path_buf();
    machine
        .apply_change(&Change::AddShare {
            name: "src".into(),
            host_dir: dir,
        })
        .unwrap();
    let share = || machine.settings().unwrap().shares.remove(0);
    assert_eq!(
        share().mount_lines,
        ["mkdir -p /mnt/src", "mount 10.98.0.4:/src /mnt/src"]
    );
    machine
        .set_network(User, "", None, Some("10.42.0.0/24"))
        .unwrap();
    assert_eq!(share().mount_lines[1], "mount 10.42.0.4:/src /mnt/src");
    machine
        .set_network(Tap, "tap0", Some("192.168.1.50/24"), None)
        .unwrap();
    assert_eq!(share().mount_lines[1], "mount 192.168.1.50:/src /mnt/src");
    machine.set_network(Tap, "tap0", None, None).unwrap();
    let s = share();
    assert!(s.mount_lines.is_empty() && s.needs_address);
    assert_eq!(
        s.mount_problem.as_deref(),
        Some("Set an address for shared folders in Network.")
    );
    machine.set_network(Off, "", None, None).unwrap();
    assert_eq!(
        share().mount_problem.as_deref(),
        Some("Turn the network on to use shared folders.")
    );
}

#[test]
fn a_share_name_is_checked_and_suggested_from_the_folder() {
    assert!(check_share_name("src-1.x").is_ok());
    assert!(
        check_share_name("a/b").is_err()
            && check_share_name(".hidden").is_err()
            && check_share_name("").is_err()
    );
    assert_eq!(suggest_share_name("/home/me/My Code/"), "My-Code");
    assert_eq!(suggest_share_name(r"C:\Users\me\.cache"), "cache");
    assert_eq!(suggest_share_name("/"), "share");
    assert!(check_share_name(&suggest_share_name("/x/\u{e9}t\u{e9}")).is_ok());
}

#[test]
fn a_new_machine_previews_its_id_and_address_and_refuses_ones_taken() {
    let f = fixture();
    let key = f.create("first", "fake.1");
    let held = origami_machine::read_machine(Path::new(&key))
        .unwrap()
        .identity
        .unwrap();
    let id = held.emu_id.unwrap();
    let preview = |id: &str, mac: Option<&str>| {
        f.core
            .preview_new_identity("fake.1", None, id, mac)
            .unwrap()
    };
    let next = preview("", None);
    assert!(
        next.emu_id != id
            && next.problem.is_none()
            && next.from_id
            && next.mac.starts_with("08:00:69:e1:")
    );
    let taken = preview(&id.to_string(), None);
    assert_eq!(
        taken.problem,
        Some(format!("first already uses ID {id}. Choose another."))
    );
    assert_eq!(taken.problem_field, Some(IdentityField::Id));
    for bad in ["x", "0", "3000", "4095"] {
        let p = preview(bad, None);
        assert_eq!(
            p.problem.as_deref(),
            Some("Choose a number from 1 to 2999."),
            "{bad}"
        );
        assert_eq!(p.problem_field, Some(IdentityField::Id));
    }
    let clash = preview("77", Some(&held.mac));
    assert_eq!(clash.problem_field, Some(IdentityField::Address));
    assert!(clash.problem.as_deref().unwrap().contains("collides"));
    assert!(preview("77", Some(&held.mac))
        .problem
        .unwrap()
        .contains("collides"));
    assert!(preview("77", Some("nonsense")).problem.is_some());
    let own = preview(" 77 ", Some("08:00:69:12:34:56"));
    assert!(own.problem.is_none());
    assert_eq!((own.emu_id, own.mac.as_str()), (77, "08:00:69:12:34:56"));
    let op = f
        .core
        .create_machine(CreateRequest {
            name: "m".into(),
            offering: "fake.1".into(),
            boot_prom: Some(f.root.path().join("prom.bin")),
            emu_id: Some("41".into()),
            mac: Some("08:00:69:12:34:50".into()),
            ..Default::default()
        })
        .unwrap();
    op.wait(Some(WAIT));
    let made = origami_machine::read_machine(&f.root.path().join("m"))
        .unwrap()
        .identity
        .unwrap();
    assert_eq!(
        (made.emu_id, made.mac.as_str()),
        (Some(41), "08:00:69:12:34:50")
    );
}

#[test]
fn the_console_line_is_chosen_from_the_machines_lines_and_put_back() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("c", "fake.1")).unwrap();
    let s = machine.settings().unwrap();
    assert_eq!(s.console_port, "ttyS0");
    let lines: Vec<_> = s
        .console_ports
        .iter()
        .map(|p| (p.name.as_str(), p.is_default))
        .collect();
    assert_eq!(lines, [("ttyS0", true), ("ttyS1", false)]);
    assert_eq!(s.console_ports[0].label, "ttyS0 (default)");
    assert_eq!(s.console_ports[1].label, "ttyS1");
    machine
        .apply_change(&Change::SetConsole(Some("ttyS1".into())))
        .unwrap();
    assert_eq!(machine.settings().unwrap().console_port, "ttyS1");
    machine.apply_change(&Change::SetConsole(None)).unwrap();
    assert_eq!(machine.settings().unwrap().console_port, "ttyS0");
}

#[test]
fn host_gpu_is_not_offered_on_an_engine_that_is_not_qemu() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("g", "fake.1")).unwrap();
    assert_eq!(machine.settings().unwrap().host_gpu, None);
    let error = machine.apply_change(&Change::SetHostGpu(true)).unwrap_err();
    assert!(
        error.to_string().contains("needs the QEMU engine"),
        "{error}"
    );
    machine.apply_change(&Change::SetHostGpu(false)).unwrap();
    assert_eq!(machine.settings().unwrap().host_gpu, None);
}

#[test]
fn an_edit_takes_hold_on_a_stopped_machine_and_is_refused_on_a_running_one() {
    let f = fixture();
    let key = f.create("e", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    machine.apply_change(&Change::SetMemory(256)).unwrap();
    assert_eq!(machine.settings().unwrap().memory_per_node_mib, 256);
    // The next start launches the edited file, not the one opened.
    machine.start().unwrap().wait(Some(WAIT));
    assert_eq!(machine.view().state, MachineState::Running);
    let error = machine.apply_change(&Change::SetMemory(64)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    assert_eq!(machine.settings().unwrap().memory_per_node_mib, 256);
}

#[test]
fn a_create_names_its_engine_or_takes_the_first_that_offers_the_offering() {
    let f = fixture();
    let prom = f.root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let create = |name: &str, offering: &str, engine: Option<&str>| {
        let op = f
            .core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: offering.into(),
                engine: engine.map(Into::into),
                boot_prom: Some(prom.clone()),
                ..Default::default()
            })
            .unwrap();
        op.wait(Some(WAIT))
    };
    assert_eq!(create("a", "fake.1", None), OperationState::Succeeded);
    assert_eq!(
        create("b", "fake.1", Some("fake")),
        OperationState::Succeeded
    );
    let failed = |state| match state {
        OperationState::Failed(error) => (error.kind, error.detail),
        other => panic!("{other:?}"),
    };
    let unknown = failed(create("c", "fake.1", Some("nope")));
    assert_eq!(unknown, (ErrorKind::NotFound, Some("engine".into())));
    let wrong = failed(create("d", "no.such", Some("fake")));
    assert_eq!(wrong, (ErrorKind::NotFound, Some("offering".into())));
    assert!(!f.core.root().join("c").exists());
}

#[test]
fn an_edit_in_progress_refuses_a_start_and_another_edit() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("e", "fake.1")).unwrap();
    // One edit's validations, the last of which is the reload.
    let before = f.engine.validations();
    machine.apply_change(&Change::SetMemory(256)).unwrap();
    let reload = f.engine.validations() - before;
    let target = f.engine.validations() + reload;
    let (entered, entered_rx) = channel();
    let (release, release_rx) = channel::<()>();
    let (entered, release_rx) = (Mutex::new(entered), Mutex::new(release_rx));
    f.engine.set_validate_hook(Arc::new(move |call| {
        if call == target {
            entered.lock().unwrap().send(()).unwrap();
            release_rx.lock().unwrap().recv().unwrap();
        }
        None
    }));
    let editor = machine.clone();
    let edit = std::thread::spawn(move || editor.apply_change(&Change::SetMemory(64)));
    entered_rx.recv_timeout(WAIT).unwrap();
    assert_eq!(machine.start().err().unwrap().kind, ErrorKind::Busy);
    let second = machine.apply_change(&Change::SetMemory(128)).unwrap_err();
    assert_eq!(second.kind, ErrorKind::Busy);
    release.send(()).unwrap();
    edit.join().unwrap().unwrap();
    assert_eq!(machine.settings().unwrap().memory_per_node_mib, 64);
}

#[test]
fn a_reload_that_fails_after_the_write_says_the_change_was_saved() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("r", "fake.1")).unwrap();
    let before = f.engine.validations();
    machine.apply_change(&Change::SetMemory(256)).unwrap();
    let target = f.engine.validations() + (f.engine.validations() - before);
    f.engine.set_validate_hook(Arc::new(move |call| {
        (call == target).then(|| "the engine gave up".to_string())
    }));
    let error = machine.apply_change(&Change::SetMemory(64)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Internal);
    assert!(error.message.contains("saved"), "{error}");
    let file = origami_machine::read_machine(Path::new(machine.key())).unwrap();
    assert_eq!(file.machine.memory_per_node, "64MiB");
    // The edit lock is free again and a later edit works.
    machine.apply_change(&Change::SetMemory(128)).unwrap();
}

#[test]
fn a_start_racing_an_edit_launches_the_edited_file_or_is_refused() {
    let f = fixture();
    for round in 0..20 {
        let machine = f
            .core
            .open_machine(&f.create(&format!("r{round}"), "fake.1"))
            .unwrap();
        let editor = machine.clone();
        let edit = std::thread::spawn(move || editor.apply_change(&Change::SetMemory(256)));
        let started = machine.start();
        let edited = edit.join().unwrap();
        // Each is either done or told Busy; a start that wins is never edited under.
        for refused in [started.as_ref().err(), edited.as_ref().err()]
            .into_iter()
            .flatten()
        {
            assert_eq!(refused.kind, ErrorKind::Busy, "{refused}");
        }
        if let Ok(op) = started {
            assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
        }
        let want = if edited.is_ok() { 256 } else { 128 };
        assert_eq!(machine.settings().unwrap().memory_per_node_mib, want);
    }
}

/// Holds a start inside the engine until the returned sender fires; the
/// receiver says when it is held.
fn hold_start_in(f: &Fixture, launch: bool) -> (Sender<()>, std::sync::mpsc::Receiver<()>) {
    let (entered, entered_rx) = channel();
    let (release, release_rx) = channel::<()>();
    let held = Arc::new(Mutex::new(Some((entered, release_rx))));
    let hold = move || {
        if let Some((entered, release)) = held.lock().unwrap().take() {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
    };
    if launch {
        f.engine.set_launch_hook(Arc::new(hold));
    } else {
        f.engine.set_validate_hook(Arc::new(move |_| {
            hold();
            None
        }));
    }
    (release, entered_rx)
}

#[test]
fn stopping_a_machine_that_is_starting_cancels_the_start_and_leaves_it_stopped() {
    // Held before the engine launches, and held inside the launch itself.
    for launch in [false, true] {
        for how in [StopKind::Force, StopKind::Clean] {
            let f = fixture();
            let key = f.create("cancel", "fake.1");
            let machine = f.core.open_machine(&key).unwrap();
            let (release, entered) = hold_start_in(&f, launch);
            let start = machine.start().unwrap();
            entered.recv_timeout(WAIT).unwrap();
            assert_eq!(machine.view().state, MachineState::Starting);
            let stop = machine.stop(how).unwrap();
            assert_eq!(stop.id(), start.id());
            release.send(()).unwrap();
            assert_eq!(stop.wait(Some(WAIT)), OperationState::Cancelled);
            assert_eq!(machine.view().state, MachineState::NotRunning);
            assert_eq!(machine.view().start_error, None);
            assert!(f.engine.session_in(Path::new(&key)).is_none() != launch);
            if launch {
                let state = origami_engine::Session::status(&*f.session(&key)).state;
                assert!(
                    matches!(state, origami_engine::RunState::Exited { .. }),
                    "{state:?}"
                );
            }
            // The edit lock is free, and the machine starts again.
            machine.apply_change(&Change::SetMemory(256)).unwrap();
            machine.start().unwrap().wait(Some(WAIT));
            assert_eq!(machine.view().state, MachineState::Running);
        }
    }
}

/// A start waits for its machine to answer for as long as the machine takes, so
/// cancelling it has to reach the engine that waits.
#[test]
fn cancelling_a_start_reaches_an_engine_that_waits_for_its_machine() {
    let f = fixture();
    let key = f.create("waiting", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let waiting = f.engine.wait_for_cancel_in_launch();
    let start = machine.start().unwrap();
    waiting.recv_timeout(WAIT).unwrap();
    assert_eq!(machine.view().state, MachineState::Starting);
    let stop = machine.stop(StopKind::Clean).unwrap();
    assert_eq!(stop.id(), start.id());
    assert_eq!(stop.wait(Some(WAIT)), OperationState::Cancelled);
    assert_eq!(machine.view().state, MachineState::NotRunning);
    assert_eq!(machine.view().start_error, None);
}

#[test]
fn a_cancel_racing_a_start_that_completes_ends_stopped() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("race", "fake.1")).unwrap();
    for round in 0..50 {
        let start = machine.start().unwrap();
        let how = if round % 2 == 0 {
            StopKind::Force
        } else {
            StopKind::Clean
        };
        let stop = machine.stop(how).unwrap();
        assert!(matches!(
            stop.wait(Some(WAIT)),
            OperationState::Cancelled | OperationState::Succeeded
        ));
        start.wait(Some(WAIT));
        let state = machine.view().state;
        assert!(
            matches!(state, MachineState::NotRunning | MachineState::Exited),
            "round {round}: {state:?}"
        );
    }
}

#[test]
fn stopping_a_running_machine_still_stops_it_with_its_own_operation() {
    let f = fixture();
    let (machine, _) = f.started("running");
    let stop = machine.stop(StopKind::Force).unwrap();
    assert_eq!(stop.title(), "Force stop");
    assert_eq!(stop.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(machine.view().state, MachineState::Exited);
}

#[test]
fn a_machine_that_exited_on_its_own_starts_again() {
    let f = fixture();
    let (machine, session) = f.started("m");
    session.crash(0, "");
    assert_eq!(machine.view().state, MachineState::Exited);
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert_eq!(machine.view().state, MachineState::Running);
}

#[test]
fn an_exit_says_why_the_machine_ended() {
    let f = fixture();
    let n = std::cell::Cell::new(0);
    let ended = |stop: Option<StopKind>, end: &dyn Fn(&FakeSession)| {
        n.set(n.get() + 1);
        let (machine, session) = f.started(&format!("m{}", n.get()));
        if let Some(how) = stop {
            machine.stop(how).unwrap().wait(Some(WAIT));
        }
        end(&session);
        let view = machine.view();
        (view.exit_reason, view.exit_detail)
    };
    let guest = ended(None, &|s| s.shut_down());
    assert_eq!(guest, (Some(ExitReason::GuestPoweredOff), None));
    let host = ended(Some(StopKind::Clean), &|_| {});
    assert_eq!(host.0, Some(ExitReason::HostStopped));
    assert_eq!(ended(Some(StopKind::Force), &|_| {}).0, host.0);
    let crash = ended(None, &|s| s.crash(3, "bus error"));
    assert_eq!(crash, (Some(ExitReason::Crashed), Some("bus error".into())));
    let killed = ended(None, &|s| s.kill(9));
    assert_eq!(killed, (Some(ExitReason::Crashed), Some("signal 9".into())));
    assert_eq!(
        ended(None, &|s| s.vanish()).0,
        Some(ExitReason::RunnerError)
    );
    let (machine, _) = f.started("running");
    assert_eq!(machine.view().exit_reason, None);
}

#[test]
fn a_stop_another_process_asked_for_is_still_a_host_stop() {
    let f = fixture();
    let ended = |name: &str, requested: Option<&str>, end: &dyn Fn(&FakeSession)| {
        let (machine, session) = f.started(name);
        let note = origami_machine::control::Exit {
            requested: requested.map(Into::into),
            ..Default::default()
        };
        origami_machine::control::write_exit(Path::new(machine.key()), &note).unwrap();
        end(&session);
        machine.view().exit_reason
    };
    assert_eq!(
        ended("a", Some("stop"), &|s| s.shut_down()),
        Some(ExitReason::HostStopped)
    );
    assert_eq!(
        ended("b", Some("force"), &|s| s.kill(9)),
        Some(ExitReason::HostStopped)
    );
    assert_eq!(ended("c", None, &|s| s.kill(9)), Some(ExitReason::Crashed));
}

#[test]
fn a_stop_that_failed_or_a_power_button_the_guest_ignored_does_not_claim_the_exit() {
    let f = fixture_tuned(None, |config| {
        config.stop_patience = Duration::from_millis(100)
    });
    let (machine, session) = f.started("stuck");
    session.ignore_clean_stop();
    let op = machine.stop(StopKind::Clean).unwrap();
    assert!(matches!(op.wait(Some(WAIT)), OperationState::Failed(_)));
    session.shut_down();
    assert_eq!(
        machine.view().exit_reason,
        Some(ExitReason::GuestPoweredOff)
    );
    let (machine, session) = f.started("button");
    machine.pressed_power_button_at(std::time::Instant::now() - Duration::from_secs(600));
    session.shut_down();
    assert_eq!(
        machine.view().exit_reason,
        Some(ExitReason::GuestPoweredOff)
    );
}

#[test]
fn a_machine_another_process_runs_is_listed_as_left_running() {
    let f = fixture();
    let key = f.create("m", "fake.1");
    let dir = Path::new(&key);
    let state = || f.core.list_machines().unwrap()[0].state;
    // An edit holds the lock too, but leaves no run record.
    let lock = origami_machine::control::lock_for_edit(dir, "t").unwrap();
    assert_eq!(state(), MachineState::NotRunning);
    origami_machine::control::write(dir, &Default::default()).unwrap();
    assert_eq!(state(), MachineState::LeftRunning);
    drop(lock);
    assert_eq!(state(), MachineState::NotRunning);
}

#[test]
fn start_attaches_to_a_machine_left_running() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("l", "fake.1")).unwrap();
    let dir = Path::new(machine.key());
    let _lock = origami_machine::control::lock_for_edit(dir, "t").unwrap();
    origami_machine::control::write(dir, &Default::default()).unwrap();
    let ended = machine.start().unwrap().wait(Some(WAIT));
    assert!(matches!(ended, OperationState::Succeeded), "{ended:?}");
}

#[test]
fn stop_powers_off_a_machine_left_running() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("l", "fake.1")).unwrap();
    let dir = Path::new(machine.key());
    let _lock = origami_machine::control::lock_for_edit(dir, "t").unwrap();
    origami_machine::control::write(dir, &Default::default()).unwrap();
    let ended = machine.stop(StopKind::Clean).unwrap().wait(Some(WAIT));
    assert!(matches!(ended, OperationState::Succeeded), "{ended:?}");
    assert_eq!(machine.view().state, MachineState::Exited);
}

#[test]
fn an_edit_of_a_machine_another_process_runs_is_busy() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("l", "fake.1")).unwrap();
    let dir = Path::new(machine.key());
    let _lock = origami_machine::control::lock_for_edit(dir, "t").unwrap();
    origami_machine::control::write(dir, &Default::default()).unwrap();
    let error = machine.apply_change(&Change::SetMemory(256)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    assert_eq!(machine.settings().unwrap().memory_per_node_mib, 128);
}

#[test]
fn stopping_a_machine_that_has_ended_says_it_is_not_running() {
    let f = fixture();
    let (machine, session) = f.started("m");
    session.shut_down();
    for how in [StopKind::Clean, StopKind::Force] {
        assert_eq!(machine.stop(how).err().unwrap().kind, ErrorKind::NotRunning);
    }
}

#[test]
fn cpu_load_follows_the_engine_and_is_empty_when_the_machine_is_not_running() {
    let f = fixture();
    let key = f.create("m", "fake.1");
    let idle = f.core.open_machine(&key).unwrap();
    let report = idle.cpu_load();
    assert!(report.cpus.is_empty());
    assert_eq!(
        report.unavailable.as_deref(),
        Some("the machine is not running")
    );

    let machine = f.core.start_machine(&key).unwrap();
    // The first sample lands after two readings, one interval apart.
    let report = (0..40)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            Some(machine.cpu_load()).filter(|r| !r.cpus.is_empty())
        })
        .expect("a sample within four seconds");
    assert_eq!(report.unavailable, None);
    let near = |got: f32, want: f32| (got - want).abs() < 5.0;
    let (a, b) = (report.cpus[0], report.cpus[1]);
    assert!(near(a.user_pct, 30.0) && near(a.sys_pct, 10.0), "{a:?}");
    assert!(near(b.user_pct, 60.0) && near(b.sys_pct, 5.0), "{b:?}");
    let view = machine.osview();
    assert_eq!(view.bars.len(), 2);
    assert_eq!(view.bars[1].title, "CPU 1 host time");
}

#[test]
fn a_running_machines_diagnostics_has_the_run_rows_and_a_stopped_ones_only_its_folder() {
    let f = fixture();
    let key = f.create("m", "fake.1");
    let stopped = f
        .core
        .open_machine(&key)
        .unwrap()
        .diagnostics_report("Stopped", 0, 0);
    for row in ["Started", "Resets", "CPU use"] {
        assert!(!stopped.text.contains(row), "{row} in {}", stopped.text);
    }
    let folder = Redactor::here().apply(&dunce::simplified(Path::new(&key)).display().to_string());
    assert!(
        stopped
            .text
            .contains(&format!("Machine folder:  {folder}\n")),
        "{}",
        stopped.text
    );
    assert!(stopped.text.ends_with("Logs:            none yet\n"));
    assert_eq!(stopped.folded, None);

    let machine = f.core.start_machine(&key).unwrap();
    f.session(&key).reset_guest();
    machine.control(Control::Reset).unwrap();
    // The load shows once two readings are an interval apart.
    let group = (0..40)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(100));
            Some(machine.diagnostics_report("Running", 0, 0)).filter(|g| g.text.contains("cores"))
        })
        .expect("a load within four seconds");
    let text = &group.text;
    assert!(text.contains("Engine:          fake 0.1\n"), "{text}");
    assert!(text.contains("UTC, just now\n"), "{text}");
    assert!(text.contains("Resets:          2\n"), "{text}");
    // The fake runs at 1.1 cores; a stretched sampling window moves what is read.
    assert!((0.5..=2.0).contains(&cores_in(text)), "{text}");
    let command = group.folded.expect("the command line").text;
    assert!(command.starts_with("fake-engine -drive "), "{command}");
    assert!(
        command.contains("net=10.98.0.0/24,hostfwd=tcp:127.0.0.1:2222"),
        "{command}"
    );
}

/// The number in the `CPU use: N.N cores` row.
fn cores_in(report: &str) -> f64 {
    let line = report.lines().find(|l| l.starts_with("CPU use:")).unwrap();
    line.trim_start_matches("CPU use:")
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no cores in {line}"))
}

#[test]
fn a_process_that_cannot_be_read_does_not_keep_its_last_cores_on_show() {
    let f = fixture();
    let (machine, session) = f.started("m");
    let until = |want: &dyn Fn(&str) -> bool| {
        (0..60).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            want(&machine.diagnostics_report("Running", 0, 0).text)
        })
    };
    assert!(
        until(&|t| t.contains(" cores\n")),
        "cores within six seconds"
    );
    session.fail_process_times(true);
    assert!(
        until(&|t| t.contains("(emulated CPUs only)")),
        "the emulated CPUs stand in once the process cannot be read"
    );
}

#[test]
fn diagnostics_asks_how_a_run_started_once_not_every_second() {
    let f = fixture();
    let (machine, session) = f.started("m");
    for _ in 0..3 {
        machine.diagnostics_report("Running", 0, 0);
    }
    assert_eq!(session.run_info_reads(), 1);
    // A new run is a new question.
    machine.stop(StopKind::Force).unwrap().wait(Some(WAIT));
    let key = machine.key().to_string();
    let machine = f.core.start_machine(&key).unwrap();
    machine.diagnostics_report("Running", 0, 0);
    assert_eq!(f.session(&key).run_info_reads(), 1);
}

#[test]
fn offerings_and_machines_say_what_they_are_called_and_whether_they_have_a_display() {
    let f = fixture();
    let offerings = f.core.catalogue().unwrap();
    // The fake description names no board; an engine says for itself whether
    // a configuration has a display, so one with heads does and a blind one not.
    assert_eq!(
        (
            offerings[0].product_label.as_str(),
            offerings[0].has_display
        ),
        ("fake", true)
    );
    let blind = offerings.iter().find(|o| o.id == "fakeblind.1").unwrap();
    assert!(!blind.has_display);
    let key = f.create("m", "fake.1");
    let summary = |f: &Fixture| f.core.list_machines().unwrap().remove(0);
    assert_eq!(summary(&f).product_label, "fake");
    assert!(!summary(&f).has_display);
    assert!(!f.core.open_machine(&key).unwrap().view().has_display);
    // A machine file with a pipe has a display, whatever the engine says.
    let toml = Path::new(&key).join("machine.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(
        &toml,
        text + "\n[[graphics]]\nslot = \"widget-13\"\nfamily = \"odyssey\"\nboard = \"v12\"\n",
    )
    .unwrap();
    assert!(summary(&f).has_display);
    // The view of the same machine, opened by a fresh core, agrees.
    let again = fixture_in(f.root.path());
    assert!(again.core.open_machine(&key).unwrap().view().has_display);
    // A product the name table knows reaches the summary by its real name.
    let text = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(
        &toml,
        text.replace("product = \"fake\"", "product = \"origin200\""),
    )
    .unwrap();
    assert_eq!(summary(&f).product_label, "Origin 200");
}

#[test]
fn changing_the_root_relists_at_once_and_keeps_a_running_machine() {
    let recorder = Arc::new(Recorder::default());
    let f = fixture_with(Some(recorder.clone()), 1 << 20);
    let (machine, _session) = f.started("old");
    let other = tempfile::tempdir().unwrap();
    f.core.set_root(other.path());
    assert!(recorder.wait_for(|e| e.machine.is_none() && e.kinds.contains(&EventKind::Library)));
    assert_eq!(f.core.root(), other.path());
    assert!(f.core.list_machines().unwrap().is_empty());
    assert_eq!(machine.view().state, MachineState::Running);
    let prom = other.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let op = f
        .core
        .create_machine(CreateRequest {
            name: "new".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    let names: Vec<_> = f
        .core
        .list_machines()
        .unwrap()
        .into_iter()
        .map(|m| m.name)
        .collect();
    assert_eq!(names, ["new"]);
}

/// A format 4 Origin 200 in the library, from the repository's fixture.
fn old_machine(f: &Fixture) -> std::path::PathBuf {
    let dir = f.root.path().join("old");
    std::fs::create_dir(&dir).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/machines/format4-origin200.toml");
    std::fs::copy(fixture, dir.join("machine.toml")).unwrap();
    dir
}

#[test]
fn an_older_machine_is_listed_as_needing_an_upgrade_and_will_not_open() {
    let f = fixture();
    let dir = old_machine(&f);
    let current = f.create("current", "fake.1");
    let list = f.core.list_machines().unwrap();
    assert_eq!(
        list.iter().map(|m| m.needs_upgrade).collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(
        f.core.open_machine("old").err().unwrap().kind,
        ErrorKind::NeedsUpgrade
    );
    assert!(f.core.open_machine(&current).is_ok());
    // A format 1 file does not read at all; the listing still says why.
    std::fs::write(dir.join("machine.toml"), "format = 1\n").unwrap();
    let old = &f.core.list_machines().unwrap()[1];
    assert!(old.needs_upgrade && old.problem.is_some());
}

#[test]
fn upgrading_an_older_machine_reports_what_the_guest_sees_and_then_it_opens() {
    let f = fixture();
    let dir = old_machine(&f);
    let before = std::fs::read(dir.join("machine.toml")).unwrap();
    let report = f.core.upgrade_machine("old").unwrap();
    assert!(report.lines.iter().any(|l| l.text.starts_with("upgraded ")));
    // The file-format line is kept for the log and never shown to a person.
    let note = report
        .lines
        .iter()
        .find(|l| l.text.starts_with("machine.toml is now"));
    assert_eq!(
        note.map(|l| (l.kind, l.shown())),
        Some((crate::Kind::Detail, None))
    );
    assert!(f
        .core
        .list_machines()
        .unwrap()
        .iter()
        .all(|m| !m.needs_upgrade));
    assert!(f.core.open_machine("old").is_ok());
    // The format 4 file is kept, as the CLI keeps it.
    assert_eq!(
        std::fs::read(dir.join("machine.toml.format4")).unwrap(),
        before
    );
    let again = f.core.upgrade_machine("old").unwrap();
    assert!(again.lines[0].text.contains("needs no upgrade"));
}

#[test]
fn an_upgraded_machine_starts_on_the_engine_it_was_made_on() {
    let wait = Some(Duration::from_secs(20));
    for has_qemu in [true, false] {
        let f = fixture();
        let mut engines: Vec<Arc<dyn Engine>> = vec![Arc::new(FakeEngine::new())];
        if has_qemu {
            engines.push(Arc::new(FakeEngine::second("qemu", |_| ())));
        }
        let core = Core::new(Config::new(f.root.path()), engines, None).unwrap();
        let dir = old_machine(&f);
        std::fs::create_dir(dir.join("state")).unwrap();
        for name in ["nvram0", "flash0"] {
            std::fs::write(dir.join(format!("state/{name}.raw")), [0; 16]).unwrap();
        }
        core.upgrade_machine("old").unwrap();
        let machine = core.open_machine("old").unwrap();
        let ended = machine.start().unwrap().wait(wait);
        let engine = || origami_machine::read_machine(&dir).unwrap().engine.id;
        assert_eq!(engine(), "qemu");
        if has_qemu {
            assert_eq!(ended, OperationState::Succeeded);
            continue;
        }
        let OperationState::Failed(error) = ended else {
            panic!("{ended:?}");
        };
        assert!(error.message.contains("does not have it"), "{error}");
        // The self-tests of the apps have the fake engine alone, and do this.
        let host = std::fs::read_to_string(dir.join("host.toml")).unwrap();
        let host = host.replace("engine = \"qemu\"", "engine = \"fake\"");
        std::fs::write(dir.join("host.toml"), host).unwrap();
        let ended = machine.start().unwrap().wait(wait);
        assert_eq!(ended, OperationState::Succeeded);
        assert_eq!(engine(), "fake");
    }
}

#[test]
fn a_failed_upgrade_leaves_an_unwritten_file_alone_and_a_machine_that_runs_is_busy() {
    let f = fixture();
    let dir = old_machine(&f);
    let text = std::fs::read_to_string(dir.join("machine.toml")).unwrap();
    std::fs::write(
        dir.join("machine.toml"),
        text.replace("origin200", "nosuchbox"),
    )
    .unwrap();
    let before = std::fs::read(dir.join("machine.toml")).unwrap();
    assert!(f.core.upgrade_machine("old").is_err());
    assert_eq!(std::fs::read(dir.join("machine.toml")).unwrap(), before);
    let _lock = origami_machine::control::lock_for_edit(&dir, "t").unwrap();
    assert_eq!(
        f.core.upgrade_machine("old").unwrap_err().kind,
        ErrorKind::Busy
    );
}

#[test]
fn a_forced_stop_reads_as_ours_whatever_status_the_kill_leaves() {
    for (code, signal) in [(None, Some(9)), (Some(1), None)] {
        let (reason, _) = classify_exit(code, signal, None, Some(StopKind::Force));
        assert_eq!(reason, ExitReason::HostStopped);
    }
    let (reason, _) = classify_exit(Some(1), None, None, None);
    assert_eq!(reason, ExitReason::Crashed);
}

fn irix_disk() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/machines/disk-irix-6.5.30.img"
    ))
    .unwrap()
}

impl Fixture {
    fn create_with(&self, name: &str, system_disk: SystemDisk) -> (String, OperationState) {
        let prom = self.root.path().join("prom.bin");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let op = self
            .core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: "fake.1".into(),
                boot_prom: Some(prom),
                system_disk: Some(system_disk),
                ..Default::default()
            })
            .unwrap();
        let state = op.wait(Some(WAIT));
        (self.root.path().join(name).to_string_lossy().into(), state)
    }
}

#[test]
fn a_drive_goes_on_the_next_bus_when_the_first_is_full() {
    let f = fixture();
    let machine = f
        .core
        .open_machine(&f.create("irix", "origin200.1"))
        .unwrap();
    let disk = f.root.path().join("d.img");
    std::fs::write(&disk, vec![0u8; 1 << 20]).unwrap();
    let place = || machine.settings().unwrap().disk_target.unwrap();
    while place().bus == 0 {
        let mut request = crate::DriveRequest::new(&disk, crate::DriveKind::Disk, place());
        request.vendor = Some("SGI".into());
        machine.apply_change(&Change::AttachDrive(request)).unwrap();
    }
    let cd = machine.settings().unwrap().cd_target.unwrap();
    assert_eq!(cd.bus, 1);

    // Another disc stays in the same drive, which keeps what it was told to be.
    let mut request = crate::DriveRequest::new(&disk, crate::DriveKind::Cdrom, cd);
    request.product = Some("CDU-76S".into());
    machine.apply_change(&Change::AttachDrive(request)).unwrap();
    let name = format!("cdrom{cd}");
    machine.change_media(&name, Some(&disk)).unwrap();
    let file = origami_machine::read_machine(Path::new(machine.key())).unwrap();
    let drive = file.drive.iter().find(|d| d.name == name).unwrap();
    assert_eq!((drive.bus, drive.target), (cd.bus, cd.target));
    assert_eq!(drive.product.as_deref(), Some("CDU-76S"));
}

#[test]
fn a_new_machine_gets_an_empty_disk_at_target_one() {
    let f = fixture();
    let (key, state) = f.create_with("empty", SystemDisk::Empty { gb: 1 });
    assert_eq!(state, OperationState::Succeeded);
    let s = f.core.open_machine(&key).unwrap().settings().unwrap();
    assert_eq!((s.drives.len(), s.drives[0].target), (1, 1));
    assert_eq!(
        (s.disk_target, s.cd_target),
        (Some(at(0, 2)), Some(at(0, 4)))
    );
}

#[test]
fn machine_keys_are_plain_paths_never_windows_verbatim_ones() {
    let f = fixture();
    let (key, _) = f.create_with("plain", SystemDisk::Empty { gb: 1 });
    let listed = f.core.list_machines().unwrap();
    for shown in std::iter::once(key).chain(listed.into_iter().map(|m| m.key)) {
        assert!(!shown.starts_with(r"\\?\"), "{shown}");
    }
}

#[test]
fn an_image_is_used_in_place_or_copied_into_the_machines_folder() {
    let f = fixture();
    let image = f.root.path().join("irix.img");
    std::fs::write(&image, irix_disk()).unwrap();
    let place = |copy| SystemDisk::Image {
        file: image.clone(),
        copy,
        overlay: false,
    };
    let (key, state) = f.create_with("in-place", place(false));
    assert_eq!(state, OperationState::Succeeded);
    let drives = f
        .core
        .open_machine(&key)
        .unwrap()
        .settings()
        .unwrap()
        .drives;
    // Windows temp paths can come back in their short 8.3 form, so compare files, not text.
    let canon = |p: &str| dunce::canonicalize(p).unwrap();
    assert_eq!(canon(&drives[0].image), canon(&image.to_string_lossy()));
    let (key, state) = f.create_with("copied", place(true));
    assert_eq!(state, OperationState::Succeeded);
    let drives = f
        .core
        .open_machine(&key)
        .unwrap()
        .settings()
        .unwrap()
        .drives;
    assert_eq!(drives[0].image, "drives/irix.img");
    assert_eq!(
        std::fs::read(f.root.path().join("copied/drives/irix.img")).unwrap(),
        irix_disk()
    );
}

#[test]
fn a_cancelled_copy_leaves_no_file_and_a_machine_with_no_disk() {
    let f = fixture();
    let dir = f.root.path().join("half");
    let (go, wait) = channel::<()>();
    let slot = super::event::Dispatcher::new(None).slot(None);
    let src = f.root.path().join("src.img");
    std::fs::write(&src, irix_disk()).unwrap();
    let to = dir.clone();
    let op = super::operation::spawn(1, "copy", None, true, slot, move |control| {
        wait.recv().unwrap();
        super::disks::copy_into(&src, &to, control).map(|_| None)
    });
    op.cancel();
    go.send(()).unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Cancelled);
    assert_eq!(std::fs::read_dir(dir.join("drives")).unwrap().count(), 0);
}

#[test]
fn an_image_is_attached_with_progress_and_refused_while_running() {
    let f = fixture();
    let key = f.create("add", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let image = f.root.path().join("scratch.img");
    std::fs::write(&image, irix_disk()).unwrap();
    let request = crate::DriveRequest {
        file: image,
        kind: crate::DriveKind::Disk,
        bus: 0,
        target: 2,
        overlay: false,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    };
    let op = machine.import_drive(request.clone(), true).unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(op.fraction(), Some(1.0));
    assert!(op.progress().contains("of"));
    let drives = machine.settings().unwrap().drives;
    assert_eq!(
        (drives[0].target, drives[0].image.as_str()),
        (2, "drives/scratch.img")
    );
    machine.start().unwrap().wait(Some(WAIT));
    assert_eq!(
        machine.import_drive(request, true).err().unwrap().kind,
        ErrorKind::Busy
    );
}

#[test]
fn the_cd_is_swapped_and_ejected_on_a_stopped_machine() {
    let f = fixture();
    let machine = f.core.open_machine(&f.create("cd", "fake.1")).unwrap();
    let (a, b) = (f.root.path().join("a.iso"), f.root.path().join("b.iso"));
    std::fs::write(&a, [1u8; 512]).unwrap();
    std::fs::write(&b, [2u8; 512]).unwrap();
    let cd = |image: &Path| crate::DriveRequest {
        file: image.into(),
        kind: crate::DriveKind::Cdrom,
        bus: 0,
        target: 4,
        overlay: false,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    };
    machine.apply_change(&Change::AttachDrive(cd(&a))).unwrap();
    machine.change_media("cdrom4", Some(&b)).unwrap();
    let drives = machine.settings().unwrap().drives;
    assert_eq!(drives.len(), 1);
    assert!(drives[0].image.ends_with("b.iso"));
    machine.change_media("cdrom4", None).unwrap();
    assert!(machine.settings().unwrap().drives.is_empty());
    assert_eq!(
        machine.change_media("cdrom4", None).err().unwrap().kind,
        ErrorKind::NotFound
    );
}

#[test]
fn what_a_host_does_comes_from_its_profile_alone() {
    let mut profile = super::HostProfile::desktop();
    profile.guarded_removal = true;
    let computer = super::network::network_modes(&profile);
    profile.device_words = true;
    let device = super::network::network_modes(&profile);
    assert_eq!(
        computer[0].detail,
        UiString::InternetThroughThisComputer.text()
    );
    assert_eq!(device[0].detail, UiString::InternetThroughThisDevice.text());

    let folder = tempfile::tempdir().unwrap();
    let layout = super::HostLayout::desktop(folder.path());
    let phone = Config::for_host(super::HostProfile::android(), &layout);
    assert_eq!(
        phone.stage_timing.no_picture_after,
        Some(Duration::from_secs(90))
    );
    let entry = folder.path().join("machine");
    std::fs::create_dir(&entry).unwrap();
    (phone.trash)(&entry).unwrap();
    assert!(!entry.exists());
    let desktop = Config::for_host(super::HostProfile::desktop(), &layout);
    assert_eq!(desktop.stage_timing.no_picture_after, None);
}

#[test]
fn a_start_is_not_offered_while_a_settings_edit_or_a_run_is_in_the_way() {
    let f = fixture();
    let key = f.create("start-gate", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    assert_eq!(machine.start_problem(), None);
    machine.inner.run.lock().unwrap().phase = super::machine::Phase::Editing;
    assert_eq!(
        machine.start_problem().map(|p| p.kind),
        Some(StartProblemKind::OperationInFlight)
    );
    assert_eq!(machine.start().err().unwrap().kind, ErrorKind::Busy);
    machine.inner.run.lock().unwrap().phase = super::machine::Phase::Idle;
    let running = f.core.start_machine(&key).unwrap();
    assert_eq!(
        running.start_problem().map(|p| p.kind),
        Some(StartProblemKind::Running)
    );
}

#[test]
fn the_cd_drive_says_what_may_change_and_why_not() {
    let f = fixture();
    let key = f.create("cd-state", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let state = |m: &Machine| m.cd_change().unwrap();
    let empty = state(&machine);
    assert_eq!((empty.drive, empty.target), (None, Some(at(0, 4))));
    assert!(empty.can_insert && !empty.can_eject && empty.problem.is_none());

    machine.inner.run.lock().unwrap().phase = super::machine::Phase::Editing;
    let busy = state(&machine);
    assert!(!busy.can_insert && !busy.can_eject);
    assert_eq!(busy.problem.unwrap().kind, CdProblemKind::Busy);
    machine.inner.run.lock().unwrap().phase = super::machine::Phase::Idle;

    let image = f.root.path().join("a.iso");
    std::fs::write(&image, [1u8; 512]).unwrap();
    machine
        .apply_change(&Change::AttachDrive(cd_request(&image, 4)))
        .unwrap();
    let held = state(&machine);
    assert_eq!(held.drive.as_deref(), Some("cdrom4"));
    assert!(held.can_insert && held.can_eject && held.problem.is_none());
    machine.change_media("cdrom4", None).unwrap();

    let running = f.core.start_machine(&key).unwrap();
    let live = state(&running);
    assert!(!live.can_insert && !live.can_eject);
    assert_eq!(live.problem.unwrap().kind, CdProblemKind::PowerOff);
}

#[test]
fn the_cd_is_swapped_and_ejected_on_a_running_machine_through_its_session() {
    let f = fixture();
    let key = f.create("live", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let (a, b) = (f.root.path().join("a.iso"), f.root.path().join("b.iso"));
    std::fs::write(&a, [1u8; 512]).unwrap();
    std::fs::write(&b, [2u8; 512]).unwrap();
    machine
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: a,
            kind: crate::DriveKind::Cdrom,
            bus: 0,
            target: 4,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    let machine = f.core.start_machine(&key).unwrap();
    let session = f.session(&key);
    machine.change_media("cdrom4", Some(&b)).unwrap();
    machine.change_media("cdrom4", None).unwrap();
    assert_eq!(
        session.media_changes(),
        [
            ("cdrom4".to_string(), Some(b)),
            ("cdrom4".to_string(), None)
        ]
    );
}

#[test]
fn a_disk_is_named_by_its_operating_system_and_read_again_when_it_changes() {
    let f = fixture();
    let image = f.root.path().join("irix.img");
    std::fs::write(&image, irix_disk()).unwrap();
    assert_eq!(
        f.core.disk_os(&image).unwrap().as_deref(),
        Some("IRIX 6.5.30")
    );
    std::fs::write(
        &image,
        include_bytes!("../../../../tests/fixtures/machines/disk-openbsd-6.9.img"),
    )
    .unwrap();
    assert_eq!(
        f.core.disk_os(&image).unwrap().as_deref(),
        Some("OpenBSD 6.9")
    );
    std::fs::write(&image, vec![0u8; 1 << 16]).unwrap();
    assert_eq!(f.core.disk_os(&image).unwrap(), None);
    assert_eq!(
        f.core
            .disk_os(&f.root.path().join("none"))
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
}

#[test]
fn the_library_row_learns_the_system_disk_in_the_background() {
    let f = fixture();
    let image = f.root.path().join("irix.img");
    std::fs::write(&image, irix_disk()).unwrap();
    let (key, _) = f.create_with(
        "row",
        SystemDisk::Image {
            file: image,
            copy: false,
            overlay: false,
        },
    );
    let machine = f.core.open_machine(&key).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    let label = loop {
        let row = f.core.list_machines().unwrap().remove(0);
        if row.system_disk.is_some() || std::time::Instant::now() > deadline {
            break row.system_disk;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(label.as_deref(), Some("IRIX 6.5.30"));
    assert_eq!(
        machine.drive_os("disk1").unwrap().as_deref(),
        Some("IRIX 6.5.30")
    );
}

#[test]
fn an_image_check_reports_size_room_and_a_machine_that_already_uses_it() {
    let f = fixture();
    let image = f.root.path().join("irix.img");
    std::fs::write(&image, irix_disk()).unwrap();
    let check = f.core.check_disk_image(&image, None).unwrap();
    assert_eq!(
        (check.bytes, check.is_chd, check.used_by.clone()),
        (irix_disk().len() as u64, false, None)
    );
    assert!(check.free_bytes > 0 && check.problem.is_none());
    f.create_with(
        "user",
        SystemDisk::Image {
            file: image.clone(),
            copy: false,
            overlay: false,
        },
    );
    assert_eq!(
        f.core
            .check_disk_image(&image, None)
            .unwrap()
            .used_by
            .as_deref(),
        Some("user")
    );
    let key = f.root.path().join("user").to_string_lossy().into_owned();
    assert_eq!(
        f.core.check_disk_image(&image, Some(&key)).unwrap().used_by,
        None
    );
    let chd = f.root.path().join("bad.chd");
    std::fs::write(&chd, b"not a chd").unwrap();
    assert!(f
        .core
        .check_disk_image(&chd, None)
        .unwrap()
        .problem
        .unwrap()
        .contains("not a CHD"));
}

#[test]
fn an_image_verdict_says_the_same_words_for_every_app() {
    let check = |used_by: Option<&str>, problem: Option<&str>| DiskImageCheck {
        bytes: 9_000_000_000,
        is_chd: false,
        free_bytes: 1_200_000_000,
        used_by: used_by.map(Into::into),
        problem: problem.map(Into::into),
    };
    let v = image_verdict(&check(None, None), true);
    assert!(!v.ready && v.warning);
    assert_eq!(
        v.note.unwrap(),
        "A copy needs 9.0 GB and 1.2 GB is free. Use the disk where it is."
    );
    let v = image_verdict(&check(None, None), false);
    assert!(
        v.ready
            && v.warning
            && v.note
                .unwrap()
                .starts_with("IRIX will write into this file")
    );
    let v = image_verdict(&check(Some("Fuel"), None), false);
    assert_eq!(
        v.note.unwrap(),
        "Fuel already uses this file. Two machines writing to one disk will corrupt it."
    );
    assert!(!image_verdict(&check(None, Some("not a CHD")), false).ready);
    let roomy = DiskImageCheck {
        free_bytes: u64::MAX,
        is_chd: true,
        ..check(None, None)
    };
    assert!(image_verdict(&roomy, true)
        .note
        .unwrap()
        .ends_with("keeps your original safe."));
    assert_eq!(image_verdict(&roomy, false).note, None);
}

#[test]
fn a_missing_system_disk_starts_no_read_and_raises_no_event() {
    let recorder = Arc::new(Recorder::default());
    let f = fixture_with(Some(recorder.clone()), 1 << 20);
    let image = f.root.path().join("gone.img");
    std::fs::write(&image, irix_disk()).unwrap();
    f.create_with(
        "row",
        SystemDisk::Image {
            file: image.clone(),
            copy: false,
            overlay: false,
        },
    );
    std::fs::remove_file(&image).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let before = recorder.events.lock().unwrap().len();
    assert_eq!(f.core.list_machines().unwrap()[0].system_disk, None);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(recorder.events.lock().unwrap().len(), before);
}

#[test]
fn a_create_whose_disk_fails_leaves_no_machine_and_a_file_that_is_not_one_is_refused() {
    let f = fixture();
    let folder = f.root.path().join("not-a-file");
    std::fs::create_dir(&folder).unwrap();
    let (_, state) = f.create_with(
        "bad",
        SystemDisk::Image {
            file: folder.clone(),
            copy: true,
            overlay: false,
        },
    );
    assert!(matches!(state, OperationState::Failed(_)), "{state:?}");
    assert!(!f.root.path().join("bad").exists());
    assert!(f.core.check_disk_image(&folder, None).is_err());
}

#[test]
fn machine_exposes_a_retained_interruption_without_clearing_it() {
    let f = fixture();
    let key = f.create("interrupted", "fake.1");
    let dir = Path::new(&key);
    let lock = origami_machine::control::lock_for_edit(dir, "testing").unwrap();
    let rec = origami_machine::control::Record {
        name: "old".into(),
        control_socket: Some(dir.join("socket")),
        ..Default::default()
    };
    origami_machine::control::write(dir, &rec).unwrap();
    origami_machine::control::recover_interrupted(dir, &lock).unwrap();
    drop(lock);
    let machine = f.core.open_machine(&key).unwrap();
    assert!(machine
        .interruption()
        .unwrap()
        .unwrap()
        .detail
        .contains("interrupted"));
    assert!(machine.interruption().unwrap().is_some());
}

#[test]
fn opening_an_interrupted_machine_reports_it_before_restart() {
    let f = fixture();
    let key = f.create("interrupted-before-start", "fake.1");
    let dir = Path::new(&key);
    let rec = origami_machine::control::Record {
        name: "old".into(),
        control_socket: Some(dir.join("absent.sock")),
        ..Default::default()
    };
    origami_machine::control::write(dir, &rec).unwrap();
    let machine = f.core.open_machine(&key).unwrap();
    assert!(machine
        .interruption()
        .unwrap()
        .unwrap()
        .detail
        .contains("interrupted"));
    assert!(origami_machine::control::read(dir).is_err());
}

#[test]
fn offline_default_is_applied_when_creating_a_machine() {
    let f = fixture_tuned(None, |config| config.profile.offline_by_default = true);
    let key = f.create("offline", "fake.1");
    let file = origami_machine::read_machine(std::path::Path::new(&key)).unwrap();
    assert_eq!(file.network.mode, "none");
}

#[test]
fn each_core_uses_its_explicit_cache_directory() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let key = "a".repeat(64);
    let cached = first.path().join("disks").join(&key);
    std::fs::create_dir_all(&cached).unwrap();
    std::fs::write(cached.join("disk.chd"), b"disk").unwrap();
    let a = fixture_tuned(None, |config| {
        config.cache_dir = Some(first.path().to_path_buf())
    });
    let b = fixture_tuned(None, |config| {
        config.cache_dir = Some(second.path().to_path_buf())
    });
    assert_eq!(a.core.cached_disks().unwrap().len(), 1);
    assert!(b.core.cached_disks().unwrap().is_empty());
    b.core.remove_cached_disk(&key).unwrap();
    assert!(cached.exists());
}

#[test]
fn a_cached_ready_disk_is_copied_into_the_machine_and_the_cache_is_left_alone() {
    let cache = tempfile::tempdir().unwrap();
    // Nothing else in this test binary reads the cache directory.
    std::env::set_var("ORIGAMI_CACHE_DIR", cache.path());
    let image = irix_disk();
    let sha = origami_machine::sha256_hex(&image);
    let folder = cache.path().join("disks").join(&sha);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.img"), &image).unwrap();
    std::fs::write(
        cache.path().join("disks/index.json"),
        format!(
            r#"{{"format":1,"disks":[{{"name":"irix/a.img","url":"https://origami-dist.irix.fans/irix/a.img",
            "sha256":"{sha}","size":{},"version":"6.5.30","board":"ip30","machines":["fake"]}}]}}"#,
            image.len()
        ),
    )
    .unwrap();
    let f = fixture();
    // A disk for another product is refused, and the refusal leaves no machine.
    let other = std::fs::read_to_string(cache.path().join("disks/index.json")).unwrap();
    std::fs::write(
        cache.path().join("disks/index.json"),
        other.replace(r#""fake""#, r#""indy""#),
    )
    .unwrap();
    let (_, state) = f.create_with(
        "wrong",
        SystemDisk::Ready {
            name: "irix/a.img".into(),
        },
    );
    assert!(matches!(state, OperationState::Failed(_)), "{state:?}");
    assert!(!f.root.path().join("wrong").exists());
    std::fs::write(cache.path().join("disks/index.json"), other).unwrap();
    let (key, state) = f.create_with(
        "ready",
        SystemDisk::Ready {
            name: "irix/a.img".into(),
        },
    );
    assert_eq!(state, OperationState::Succeeded);
    let s = f.core.open_machine(&key).unwrap().settings().unwrap();
    assert_eq!(s.drives.len(), 1);
    assert!(std::path::Path::new(&key).join("drives/a.img").is_file());
    assert_eq!(std::fs::read(folder.join("a.img")).unwrap(), image);
    let cached = f.core.cached_disks().unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].label, "IRIX 6.5.30 (a.img)");
    f.core.remove_cached_disk(&sha).unwrap();
    assert!(f.core.cached_disks().unwrap().is_empty());
}

#[test]
fn a_games_disk_is_told_from_its_base_disk_in_the_downloaded_list() {
    let cache = tempfile::tempdir().unwrap();
    let (base, games) = ("a".repeat(64), "b".repeat(64));
    let entry = |name: &str, sha: &str, size: u64, contents: &str| {
        format!(
            r#"{{"name":"irix/{name}","url":"https://origami-dist.irix.fans/irix/{name}","sha256":"{sha}",
            "size":{size},"version":"6.5.30","board":"ip30","machines":["fake"]{contents}}}"#
        )
    };
    let index = format!(
        r#"{{"format":1,"disks":[{},{}]}}"#,
        entry(
            "base.chd",
            &base,
            1_400_000_000,
            r#","contents":{"irix":"6.5.30"}"#
        ),
        entry(
            "games.chd",
            &games,
            1_500_000_000,
            r#","contents":{"based_on":"irix/base.chd","games":["SGI Quake","SGI Doom"]}"#
        ),
    );
    std::fs::create_dir_all(cache.path().join("disks")).unwrap();
    std::fs::write(cache.path().join("disks/index.json"), &index).unwrap();
    for (sha, file) in [(&base, "base.chd"), (&games, "games.chd")] {
        let folder = cache.path().join("disks").join(sha);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(file), b"x").unwrap();
    }
    let f = fixture_tuned(None, |config| {
        config.cache_dir = Some(cache.path().to_path_buf())
    });
    let mut cached: Vec<String> = f
        .core
        .cached_disks()
        .unwrap()
        .into_iter()
        .map(|d| d.label)
        .collect();
    cached.sort();
    assert_eq!(
        cached,
        [
            "IRIX 6.5.30 (base.chd)",
            "IRIX 6.5.30 with games (games.chd)"
        ]
    );
}

fn setup(release: &str, profile: &str, addons: &[&str]) -> InstallSetup {
    InstallSetup {
        method: None,
        release: release.into(),
        profile: profile.into(),
        media_root: None,
        addons: addons
            .iter()
            .map(|name| InstallSetupAddon {
                name: (*name).into(),
                source: None,
                install: vec![],
            })
            .collect(),
    }
}

#[test]
fn the_install_setup_is_prepared_read_back_and_reset() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    assert_eq!(f.core.install_plan(&key).unwrap(), None);
    f.core
        .install_prepare(&key, &setup("6.5.30", "standard", &["mipspro"]))
        .unwrap();
    let plan = f.core.install_plan(&key).unwrap().unwrap();
    // A setup written before the method was stored reads as Guided.
    assert_eq!(plan.method, InstallMethod::Guided);
    assert_eq!(
        (
            plan.release.as_str(),
            plan.profile.as_str(),
            plan.local_media
        ),
        ("6.5.30", "standard", false)
    );
    assert_eq!(plan.addons, ["mipspro"]);
    // A second setup replaces the first, as the assistant's Back does.
    f.core
        .install_prepare(&key, &setup("6.5.22", "standard", &[]))
        .unwrap();
    let plan = f.core.install_plan(&key).unwrap().unwrap();
    assert_eq!((plan.release.as_str(), plan.addons.len()), ("6.5.22", 0));
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    let guide = f.core.install_guide(&key).unwrap();
    assert_eq!(guide.server, "10.98.0.2");
    assert_eq!(
        guide.prepare[2].typed[0].text,
        "boot -f bootp():/6.5.22/stand/fx.64"
    );
    assert_eq!(
        guide.packages[0].typed[0].text,
        "admin source 10.98.0.2:/irix.cmds"
    );
    f.core.install_reset(&key).unwrap();
    assert_eq!(f.core.install_plan(&key).unwrap(), None);
}

#[test]
fn the_catalogue_decides_which_releases_a_machine_installs() {
    let f = fixture();
    let names = |key: &str| -> Vec<String> {
        let releases = f.core.install_releases(key).unwrap();
        releases.into_iter().map(|r| r.release).collect()
    };
    let origin = f.create("irix", "origin200.1");
    assert_eq!(names(&origin), ["6.5.30", "6.5.22"]);
    let indy = f.create("indy", "indy.1");
    assert_eq!(names(&indy), ["6.5.22", "6.2", "5.3"]);
    let detail = |release: &str| {
        let releases = f.core.install_releases(&indy).unwrap();
        let r = releases.into_iter().find(|r| r.release == release).unwrap();
        (r.profiles[0].detail.clone(), r.software)
    };
    assert_eq!(detail("5.3"), ("1 disc".into(), false));
    assert_eq!(detail("6.2"), ("All 2 discs".into(), false));
    let error = f
        .core
        .install_prepare(&origin, &setup("5.3", "standard", &[]))
        .unwrap_err();
    assert!(
        error.message.contains("IRIX 5.3 does not install on"),
        "{}",
        error.message
    );
    assert_eq!(f.core.install_plan(&origin).unwrap(), None);
}

#[test]
fn an_older_release_guide_types_inst_commands_and_labels_5_3_as_one_partition() {
    let f = fixture();
    let key = f.create("indy", "indy.1");
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    let typed = |steps: &[GuideStep]| -> Vec<String> {
        steps
            .iter()
            .flat_map(|s| s.typed.iter().map(|t| t.text.clone()))
            .collect()
    };
    f.core
        .install_prepare(&key, &setup("6.2", "standard", &[]))
        .unwrap();
    let guide = f.core.install_guide(&key).unwrap();
    assert_eq!(
        guide.prepare[2].typed[0].text,
        "boot -f bootp():/6.2/stand/fx.ARCS"
    );
    assert_eq!(guide.prepare[4].typed[0].text, "/l/sy");
    assert_eq!(
        typed(&guide.packages),
        [
            "from 10.98.0.2:/6.2/dist",
            "Space",
            "2",
            "install default",
            "go"
        ]
    );
    assert_eq!(
        guide.installer.last().unwrap().title,
        "Skip the startup script"
    );
    f.core
        .install_prepare(&key, &setup("5.3", "standard", &[]))
        .unwrap();
    let guide = f.core.install_guide(&key).unwrap();
    assert_eq!(guide.prepare[4].typed[0].text, "/r/ro");
    assert_eq!(
        guide.installer.last().unwrap().confirm.as_deref(),
        Some("Inst> ")
    );
    assert_eq!(
        typed(&guide.packages),
        ["from 10.98.0.2:/5.3/dist", "indy", "install default", "go"]
    );
    let all: Vec<_> = guide.steps.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(all.len(), guide.steps.len());
}

/// The Indigo's R3000 board has another PROM, which names the server as a tape.
#[test]
fn the_guide_of_an_r3000_indigo_follows_its_own_prom() {
    let root = tempfile::tempdir().unwrap();
    let r3000 = "r3000a-33-0m";
    let engine = FakeEngine::second("indigos", |machines| {
        for machine in machines.machines.iter_mut().filter(|m| m.name == "indy") {
            machine.name = "indigo".into();
            machine.processors[0].id = r3000.into();
        }
        for build in machines.builds.iter_mut().filter(|b| b.product == "indy") {
            build.product = "indigo".into();
            build.id.product = "indigo".into();
            build.processor.id = r3000.into();
        }
    });
    let core = Core::new(Config::new(root.path()), vec![Arc::new(engine)], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0; 16]).unwrap();
    let request = CreateRequest {
        name: "r3000".into(),
        offering: "indigo.1".into(),
        boot_prom: Some(prom),
        ..Default::default()
    };
    let created = core.create_machine(request).unwrap();
    assert_eq!(created.wait(Some(WAIT)), OperationState::Succeeded);
    let key = created.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    machine
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    core.install_prepare(&key, &setup("5.3", "standard", &[]))
        .unwrap();
    let guide = core.install_guide(&key).unwrap();
    let typed = |steps: &[GuideStep]| -> Vec<String> {
        let typed = steps.iter().flat_map(|step| &step.typed);
        typed.map(|typed| typed.text.clone()).collect()
    };
    assert_eq!(
        typed(&guide.prepare),
        [
            "5",
            "boot -f bootp():/5.3/stand/fx.IP12 --x",
            "Return",
            "0",
            "1",
            "/r/ro",
            "y",
            "/l/sy",
            "/exi"
        ]
    );
    assert_eq!(
        typed(&guide.installer),
        ["2", "n", "10.98.0.2:/5.3/dist", "yes", "y"]
    );
    let mut before = guide.prepare.iter().chain(&guide.installer);
    assert!(before.all(|step| step.send.is_none() && step.confirm.is_some()));
}

#[test]
fn a_running_machine_is_not_prepared_for_an_install() {
    let f = fixture();
    let (machine, _session) = f.started("busy");
    let error = f
        .core
        .install_prepare(machine.key(), &setup("6.5.30", "minimal", &[]))
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
}

#[test]
fn the_install_choices_follow_the_profile_and_the_media_folder() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    let choices = |profile| f.core.install_addon_choices(&key, profile).unwrap();
    assert!(!choices("standard")[0].locked);
    let minimal = &choices("minimal")[0];
    assert!(minimal.locked && !minimal.checked);
    assert_eq!(minimal.note.as_deref(), Some("Not in the Minimal install."));
    let releases = f.core.install_releases(&key).unwrap();
    assert_eq!(releases[0].release, "6.5.30");
    assert_eq!(releases[0].profiles.len(), 2);
    assert_eq!(releases[1].profiles.len(), 1);

    let folder = tempfile::tempdir().unwrap();
    let check = |profile| install_media_folder(folder.path(), "6.5.30", profile).unwrap();
    for profile in ["minimal", "standard"] {
        assert_eq!(
            check(profile).verdict,
            "That folder has no 6.5.30 or 6.5-base folder."
        );
    }
    let paths = origami_machine::install::local_media_paths("6.5.30", "minimal").unwrap();
    for path in &paths[1..] {
        let file = folder.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"x").unwrap();
    }
    let partial = check("minimal");
    assert_eq!((partial.found, partial.total), (5, 6));
    assert!(partial.verdict.starts_with("Found 5 of 6 discs. Missing: "));
    let file = folder.path().join(&paths[0]);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, b"x").unwrap();
    assert!(check("minimal").complete);
}

#[test]
fn the_install_server_needs_the_program_the_config_names() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    let error = f.core.install_serve(&key).err().unwrap();
    assert_eq!(error.kind, ErrorKind::Unsupported);
}

#[test]
fn a_failed_setup_keeps_the_old_one() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    f.core
        .install_prepare(&key, &setup("6.5.30", "standard", &["mipspro"]))
        .unwrap();
    let error = f
        .core
        .install_prepare(&key, &setup("6.5.30", "no-such-profile", &[]))
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    let plan = f.core.install_plan(&key).unwrap().unwrap();
    assert_eq!(
        (plan.profile.as_str(), plan.addons.as_slice()),
        ("standard", ["mipspro".to_string()].as_slice())
    );
    assert!(std::fs::read_to_string(Path::new(&key).join("host.toml"))
        .unwrap()
        .contains("private"));
}

#[test]
fn the_install_disk_names_the_one_to_erase_with_its_bus_and_target() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    assert_eq!(f.core.install_disk(&key).unwrap(), None);
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    let disk = f.core.install_disk(&key).unwrap().unwrap();
    assert!(
        disk.text.starts_with(&disk.name)
            && !disk.text.contains("SCSI")
            && !disk.text.contains("target"),
        "{}",
        disk.text
    );
    f.core
        .install_prepare(&key, &setup("6.5.30", "standard", &[]))
        .unwrap();
    let steps = f.core.install_guide(&key).unwrap().steps;
    assert_eq!(disk.bus, 0);
    let choose = steps.iter().find(|s| s.title == "Choose the disk").unwrap();
    let typed: Vec<_> = choose.typed.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(
        typed,
        ["yes", "Return", "0", disk.target.to_string().as_str()]
    );
    // The recorded run answers yes to extended mode, labels with /l/sy and leaves with /exi.
    let sends: Vec<_> = steps.iter().filter_map(|s| s.send.as_deref()).collect();
    let choose_send = format!("yes\r\r0\r{}\r", disk.target);
    for want in [choose_send.as_str(), "/l/sy\r", "/exi\r"] {
        assert!(sends.contains(&want), "{want}: {sends:?}");
    }
    assert!(steps.iter().all(|s| !s.title.contains("write out changes")));
    // On a serial console every miniroot answer can be typed for the person.
    for want in [
        "10.98.0.2\r",
        "/6.5.30/dist\r",
        "yes\r",
        "y\r",
        "4096\r",
        "10.98.0.65\r",
        "255.255.255.0\r",
    ] {
        assert!(sends.contains(&want), "{want}: {sends:?}");
    }
}

#[test]
fn the_network_is_put_back_as_it_was_before_the_setup() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    let machine = f.core.open_machine(&key).unwrap();
    let mode = || machine.settings().unwrap().network.mode;
    let prepare = |release: &str| f.core.install_prepare(&key, &setup("6.5.30", release, &[]));
    machine
        .set_network(NetworkMode::None, "", None, None)
        .unwrap();
    prepare("standard").unwrap();
    assert_eq!(mode(), NetworkMode::Private);
    assert!(f.core.install_restore_pending(&key).unwrap());
    // A second setup must not remember the installation network as the old one.
    prepare("minimal").unwrap();
    f.core.install_restore_network(&key).unwrap();
    assert_eq!(
        (
            mode().as_str(),
            f.core.install_restore_pending(&key).unwrap()
        ),
        ("none", false)
    );
    // A change made after the person left the network private is the next "before".
    prepare("standard").unwrap();
    f.core.install_reset(&key).unwrap();
    machine
        .set_network(NetworkMode::User, "", None, None)
        .unwrap();
    prepare("standard").unwrap();
    f.core.install_restore_network(&key).unwrap();
    assert_eq!(mode(), NetworkMode::User);
    // A network changed during the install stays; the snapshot goes.
    prepare("standard").unwrap();
    machine
        .set_network(NetworkMode::None, "", None, None)
        .unwrap();
    f.core.install_restore_network(&key).unwrap();
    assert_eq!(
        (
            mode().as_str(),
            f.core.install_restore_pending(&key).unwrap()
        ),
        ("none", false)
    );
    // A failed setup leaves no snapshot of its own.
    prepare("no-such-profile").unwrap_err();
    assert!(!f.core.install_restore_pending(&key).unwrap());
    // With nothing remembered the machine goes to Shared (NAT).
    prepare("standard").unwrap();
    std::fs::remove_file(Path::new(&key).join("install/network-before.json")).unwrap();
    f.core.install_restore_network(&key).unwrap();
    assert_eq!(mode(), NetworkMode::User);
}

#[test]
fn only_machines_that_run_irix_are_set_up_and_the_o2_family_uses_fx_arcs() {
    let names = origami_machine::vocabulary::get();
    assert!(names.runs_irix("origin200") && !names.runs_irix("altix350"));
    assert_eq!(names.installer_for("o2", ""), ("fx.ARCS", "2"));
    assert_eq!(names.installer_for("octane2", ""), ("fx.64", "1"));
}

#[test]
fn the_boot_console_is_serial_for_a_headless_machine_and_screen_for_one_with_graphics() {
    let f = fixture();
    let headless = f
        .core
        .open_machine(&f.create("o200", "origin200.1"))
        .unwrap();
    assert_eq!(headless.boot_console().unwrap(), BootConsole::Serial);
    let key = f.create("view", "origin200.1");
    let toml = Path::new(&key).join("machine.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    let pipe = |family, product| {
        format!("\n[[graphics]]\nslot = \"pci-5\"\nfamily = \"{family}\"\nboard = \"{product}\"\n")
    };
    std::fs::write(&toml, format!("{text}{}", pipe("odyssey", "v12"))).unwrap();
    let graphics = fixture_in(f.root.path()).core.open_machine(&key).unwrap();
    assert_eq!(graphics.boot_console().unwrap(), BootConsole::Screen);
    // A RAD4 has no PROM console of its own.
    std::fs::write(&toml, format!("{text}{}", pipe("psitech", "rad4"))).unwrap();
    let rad4 = fixture_in(f.root.path()).core.open_machine(&key).unwrap();
    assert_eq!(rad4.boot_console().unwrap(), BootConsole::Serial);
}

#[test]
fn a_stopped_install_names_how_far_it_got() {
    use super::install::failure_kind as kind;
    use origami_machine::install::ApplyStage::*;
    assert_eq!(kind(Prompt, false, false), InstallFailure::Setup);
    assert_eq!(kind(Packages, true, false), InstallFailure::Conflict);
    assert_eq!(kind(Packages, false, false), InstallFailure::Lost);
    assert_eq!(kind(Packages, false, true), InstallFailure::Cancelled);
    // A cancel keeps its stage once the packages are in.
    assert_eq!(kind(Login, false, true), InstallFailure::Login);
    assert_eq!(kind(Shutdown, false, true), InstallFailure::Shutdown);
    assert_eq!(kind(Login, false, false), InstallFailure::Login);
}

#[test]
fn an_automated_install_will_not_type_unless_the_console_ends_at_inst() {
    let f = fixture();
    let (machine, session) = f.started("o200");
    session.say("Option? ");
    for _ in 0..500 {
        let end = machine.console_read(u64::MAX, 0).next;
        if machine
            .console_read(end.saturating_sub(8), 8)
            .bytes
            .ends_with(b"Option? ")
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let error = f.core.install_apply_from(machine.key()).err().unwrap();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(error.message.contains("not at Inst>"), "{error}");
}

#[test]
fn a_server_that_ends_after_a_halted_install_is_not_an_error() {
    let halted = Mutex::new(std::collections::HashSet::new());
    assert!(!super::install::server_ended_normally(&halted, "m"));
    halted.lock().unwrap().insert("m".into());
    assert!(super::install::server_ended_normally(&halted, "m"));
}

#[test]
fn a_disk_the_core_cannot_name_has_no_label_and_a_release_drops_its_stream_letter() {
    let f = fixture();
    let image = f.root.path().join("blank.img");
    std::fs::write(&image, vec![0u8; 1 << 16]).unwrap();
    assert_eq!(f.core.disk_os(&image).unwrap(), None);
    let irix = f.root.path().join("irix.img");
    std::fs::write(&irix, irix_disk()).unwrap();
    assert_eq!(
        f.core.disk_os(&irix).unwrap().as_deref(),
        Some("IRIX 6.5.30")
    );
    assert_eq!(f.core.disk_size(&irix).unwrap(), irix_disk().len() as u64);
    assert_eq!(
        disks::label_of(&disk_detect::Detected::Irix {
            version: "6.5.30m".into()
        }),
        "IRIX 6.5.30"
    );
}

#[test]
fn the_system_card_appears_once_the_disk_is_read() {
    let f = fixture();
    let image = f.root.path().join("irix.img");
    std::fs::write(&image, irix_disk()).unwrap();
    let (_, state) = f.create_with(
        "irix",
        SystemDisk::Image {
            file: image,
            copy: true,
            overlay: false,
        },
    );
    assert_eq!(state, OperationState::Succeeded);
    // The first listing starts the read; a later one has its result.
    let deadline = std::time::Instant::now() + WAIT;
    let summary = loop {
        let m = f.core.list_machines().unwrap().remove(0);
        if m.system_disk.is_some() || std::time::Instant::now() > deadline {
            break m;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let last = summary.cards.last().unwrap();
    assert_eq!(
        (last.title.as_str(), last.value.as_str()),
        ("System", "IRIX 6.5.30")
    );
}

static TRASHED: Mutex<Vec<std::path::PathBuf>> = Mutex::new(Vec::new());

/// Stands in for the platform trash: records what it is given and removes it.
fn record_trash(path: &Path) -> Result<(), String> {
    TRASHED.lock().unwrap().push(path.to_path_buf());
    std::fs::remove_dir_all(path).map_err(|e| e.to_string())
}

fn trashing_fixture() -> Fixture {
    fixture_tuned(None, |config| config.trash = record_trash)
}

#[test]
fn a_machine_moves_to_the_trash_unless_it_runs() {
    let f = trashing_fixture();
    let (machine, _session) = f.started("busy");
    let error = f.core.remove_machine(machine.key()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    assert!(Path::new(machine.key()).exists());

    let outside = f.root.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let disks: Vec<_> = ["a.img", "b.img"].map(|n| outside.join(n)).into();
    for d in &disks {
        std::fs::write(d, vec![0u8; 1 << 16]).unwrap();
    }
    let (key, state) = f.create_with(
        "idle",
        SystemDisk::Image {
            file: disks[0].clone(),
            copy: false,
            overlay: false,
        },
    );
    assert_eq!(state, OperationState::Succeeded);
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: disks[1].clone(),
            kind: crate::DriveKind::Disk,
            bus: 0,
            target: 2,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    // The alert asks first, so the plan is known before anything moves.
    let plan = f.core.remove_plan(&key).unwrap();
    assert!(Path::new(&key).exists());
    let removed = f.core.remove_machine(&key).unwrap();
    assert_eq!(removed, plan);
    assert_eq!(removed.name, "idle");
    let left: Vec<_> = removed.disk_left.iter().map(Path::new).collect();
    let want: Vec<_> = disks
        .iter()
        .map(|d| dunce::canonicalize(d).unwrap())
        .collect();
    assert_eq!(left, want.iter().map(|p| p.as_path()).collect::<Vec<_>>());
    assert!(TRASHED
        .lock()
        .unwrap()
        .contains(&Path::new(&key).to_path_buf()));
    assert!(disks.iter().all(|d| d.exists()));
    let names: Vec<_> = f
        .core
        .list_machines()
        .unwrap()
        .into_iter()
        .map(|m| m.name)
        .collect();
    assert_eq!(names, ["busy"]);
}

#[cfg(unix)]
#[test]
fn android_deletes_only_the_stopped_library_entry() {
    let f = fixture_tuned(None, |config| config.trash = super::core::android_delete);
    let (running, _) = f.started("running");
    assert_eq!(
        f.core
            .remove_android_machine(running.key())
            .unwrap_err()
            .kind,
        ErrorKind::Busy
    );
    assert!(Path::new(running.key()).exists());

    let disk = f.root.path().join("external.img");
    std::fs::write(&disk, vec![0u8; 1 << 16]).unwrap();
    let (key, state) = f.create_with(
        "idle",
        SystemDisk::Image {
            file: disk.clone(),
            copy: false,
            overlay: false,
        },
    );
    assert_eq!(state, OperationState::Succeeded);
    let removed = f.core.remove_android_machine(&key).unwrap();
    assert!(!Path::new(&key).exists());
    assert!(disk.exists());
    assert_eq!(
        removed.disk_left,
        [dunce::canonicalize(&disk)
            .unwrap()
            .to_string_lossy()
            .into_owned()]
    );
    assert!(Path::new(running.key()).exists());

    let real = tempfile::tempdir().unwrap();
    let key = f.create("real", "fake.1");
    let moved = real.path().join("moved");
    std::fs::rename(&key, &moved).unwrap();
    let link = f.core.root().join("linked");
    std::os::unix::fs::symlink(&moved, &link).unwrap();
    f.core
        .remove_android_machine(&moved.to_string_lossy())
        .unwrap();
    assert!(!link.exists());
    assert!(moved.exists());
}

#[cfg(unix)]
static DELETE_GATE: (Mutex<(bool, bool)>, Condvar) = (Mutex::new((false, false)), Condvar::new());

#[cfg(unix)]
fn blocking_android_delete(path: &Path) -> Result<(), String> {
    let mut state = DELETE_GATE.0.lock().unwrap();
    state.0 = true;
    DELETE_GATE.1.notify_all();
    let (next, timeout) = DELETE_GATE
        .1
        .wait_timeout_while(state, WAIT, |state| !state.1)
        .unwrap();
    state = next;
    if timeout.timed_out() {
        return Err("Deletion test timed out.".into());
    }
    drop(state);
    super::core::android_delete(path)
}

#[cfg(unix)]
#[test]
fn android_deletion_blocks_a_concurrent_start() {
    let f = fixture_tuned(None, |config| config.trash = blocking_android_delete);
    let key = f.create("delete", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    std::thread::scope(|scope| {
        let deleting = scope.spawn(|| f.core.remove_android_machine(&key));
        let mut state = DELETE_GATE.0.lock().unwrap();
        let (next, timeout) = DELETE_GATE
            .1
            .wait_timeout_while(state, WAIT, |state| !state.0)
            .unwrap();
        state = next;
        assert!(!timeout.timed_out());
        assert!(matches!(machine.start(), Err(error) if error.kind == ErrorKind::Busy));
        state.1 = true;
        DELETE_GATE.1.notify_all();
        drop(state);
        deleting.join().unwrap().unwrap();
    });
}

#[cfg(unix)]
#[test]
fn android_deleted_handles_and_pending_opens_cannot_use_a_recreated_machine() {
    let f = fixture_tuned(None, |config| config.trash = super::core::android_delete);
    let key = f.create("retired", "fake.1");
    let old = f.core.open_machine(&key).unwrap();
    f.core.remove_android_machine(&key).unwrap();
    let recreated = f.create("retired", "fake.1");
    assert!(matches!(old.start(), Err(error) if error.kind == ErrorKind::NotFound));
    assert!(
        matches!(f.core.install_operation(&old, "install", |_| Ok(None)), Err(error) if error.kind == ErrorKind::NotFound)
    );
    assert!(f.core.open_machine(&recreated).is_ok());

    let pending_key = f.create("pending", "fake.1");
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let hook_gate = gate.clone();
    *f.core.inner.open_test_hook.lock().unwrap() = Some(Arc::new(move || {
        let mut state = hook_gate.0.lock().unwrap();
        state.0 = true;
        hook_gate.1.notify_all();
        let (next, timeout) = hook_gate
            .1
            .wait_timeout_while(state, WAIT, |state| !state.1)
            .unwrap();
        state = next;
        assert!(!timeout.timed_out());
        drop(state);
    }));
    std::thread::scope(|scope| {
        let opening = scope.spawn(|| f.core.open_machine(&pending_key));
        let mut state = gate.0.lock().unwrap();
        let (next, timeout) = gate
            .1
            .wait_timeout_while(state, WAIT, |state| !state.0)
            .unwrap();
        state = next;
        assert!(!timeout.timed_out());
        f.core.remove_android_machine(&pending_key).unwrap();
        f.create("pending", "fake.1");
        state.1 = true;
        gate.1.notify_all();
        drop(state);
        assert!(matches!(opening.join().unwrap(), Err(error) if error.kind == ErrorKind::NotFound));
    });
    *f.core.inner.open_test_hook.lock().unwrap() = None;
    assert!(f.core.open_machine(&pending_key).is_ok());
}

#[cfg(unix)]
#[test]
fn android_stale_delete_does_not_remove_a_recreated_machine() {
    let f = fixture_tuned(None, |config| config.trash = super::core::android_delete);
    let key = f.create("stale", "fake.1");
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let hook_gate = gate.clone();
    *f.core.inner.remove_test_hook.lock().unwrap() = Some(Arc::new(move || {
        let mut state = hook_gate.0.lock().unwrap();
        if !state.0 {
            state.0 = true;
            hook_gate.1.notify_all();
            let (_guard, timeout) = hook_gate
                .1
                .wait_timeout_while(state, WAIT, |state| !state.1)
                .unwrap();
            assert!(!timeout.timed_out());
        }
    }));
    std::thread::scope(|scope| {
        let stale = scope.spawn(|| f.core.remove_android_machine(&key));
        let state = gate.0.lock().unwrap();
        let (state, timeout) = gate
            .1
            .wait_timeout_while(state, WAIT, |state| !state.0)
            .unwrap();
        assert!(!timeout.timed_out());
        drop(state);
        f.core.remove_android_machine(&key).unwrap();
        let recreated = f.create("stale", "fake.1");
        let mut state = gate.0.lock().unwrap();
        state.1 = true;
        gate.1.notify_all();
        drop(state);
        assert!(matches!(stale.join().unwrap(), Err(error) if error.kind == ErrorKind::NotFound));
        assert!(Path::new(&recreated).join("machine.toml").is_file());
    });
    *f.core.inner.remove_test_hook.lock().unwrap() = None;
}

#[test]
fn only_a_machine_the_library_lists_is_removed() {
    let f = trashing_fixture();
    let (machine, _session) = f.started("kept");
    let _ = machine;
    let root = f.core.root();
    let plain = root.join("not-a-machine");
    std::fs::create_dir(&plain).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let ancestor = root.parent().unwrap().to_string_lossy().into_owned();
    for key in [
        "",
        ".",
        &root.to_string_lossy(),
        &ancestor,
        &plain.to_string_lossy(),
        &elsewhere.path().to_string_lossy(),
    ] {
        let error = f.core.remove_machine(key).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotFound, "{key:?}");
    }
    for kept in [&root, &plain, &root.join("kept"), elsewhere.path()] {
        assert!(kept.exists(), "{kept:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_machine_folder_is_removed_by_its_link_and_named_for_it() {
    let f = trashing_fixture();
    let real = tempfile::tempdir().unwrap();
    let key = f.create("real", "fake.1");
    let moved = real.path().join("moved");
    std::fs::rename(&key, &moved).unwrap();
    let link = f.core.root().join("linked");
    std::os::unix::fs::symlink(&moved, &link).unwrap();
    let key = f.core.list_machines().unwrap().remove(0).key;
    let removed = f.core.remove_machine(&key).unwrap();
    assert_eq!(removed.name, "linked");
    assert!(TRASHED.lock().unwrap().contains(&link));
    assert!(
        moved.exists(),
        "the folder the link points at is not touched"
    );
}

#[test]
fn the_drives_list_titles_each_drive_and_says_what_is_in_it() {
    let f = fixture();
    let image = f.root.path().join("irix.img");
    std::fs::write(&image, irix_disk()).unwrap();
    let (key, _) = f.create_with(
        "irix",
        SystemDisk::Image {
            file: image,
            copy: true,
            overlay: false,
        },
    );
    let machine = f.core.open_machine(&key).unwrap();
    let iso = f.root.path().join("disc.iso");
    std::fs::write(&iso, [0u8; 512]).unwrap();
    machine
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: iso,
            kind: crate::DriveKind::Cdrom,
            bus: 0,
            target: 4,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    let rows = machine.drive_rows().unwrap();
    assert_eq!(
        rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
        ["System disk", "CD drive"]
    );
    assert!(
        rows[0].caption.starts_with("irix.img, ") && rows[0].caption.ends_with(", IRIX 6.5.30"),
        "{}",
        rows[0].caption
    );
    assert!(
        rows[1].caption.starts_with("disc.iso, "),
        "{}",
        rows[1].caption
    );
    assert_eq!(
        machine.drive_os(&rows[0].name).unwrap().as_deref(),
        Some("IRIX 6.5.30")
    );
}

#[test]
fn the_install_guide_lists_every_step_with_the_prompt_it_waits_for() {
    let f = fixture();
    let key = f.create("irix", "origin200.1");
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    f.core
        .install_prepare(&key, &setup("6.5.30", "standard", &[]))
        .unwrap();
    let steps = f.core.install_guide(&key).unwrap().steps;
    let titles: Vec<_> = steps.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles[..6],
        [
            "Get past \"Unable to boot\"",
            "Open the command monitor",
            "Start the disk tool",
            "Choose the disk",
            "Label the disk",
            "Leave the disk tool",
        ]
    );
    assert!(steps.iter().all(|s| !s.title.is_empty()));
    // Every step but the last says what shows it is done.
    assert!(steps[..steps.len() - 1].iter().all(|s| s.confirm.is_some()));
    assert!(steps.last().unwrap().confirm.is_none());
    let disk = &steps[3];
    assert_eq!(disk.typed.last().unwrap().text, "1");
    let fx = &steps[2];
    assert_eq!(fx.typed[0].text, "boot -f bootp():/6.5.30/stand/fx.64");
}

/// A message a person reads names no path, flag, address or file of ours.
fn plain(error: &CoreError) {
    for bad in ["/", "\\", "--", "@", "machine.toml"] {
        assert!(!error.message.contains(bad), "{bad} in {}", error.message);
    }
}

#[test]
fn the_errors_people_meet_are_plain_and_keep_the_technical_part_in_detail() {
    let f = fixture();
    f.create("fuel", "fake.1");
    let create = |name: &str, id: Option<&str>| {
        f.core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: "fake.1".into(),
                emu_id: id.map(Into::into),
                ..Default::default()
            })
            .err()
            .unwrap()
    };
    let taken = create("fuel", None);
    assert_eq!(
        taken.message,
        "A machine named fuel already exists. Choose another name."
    );
    assert!(taken.detail.as_deref().unwrap().ends_with("fuel"));
    for (name, want) in [
        ("", "Give the machine a name."),
        ("  ", "Give the machine a name."),
        ("a/b", "Use a name without slashes."),
        ("..", "Choose a name other than one or two dots."),
    ] {
        let error = create(name, None);
        assert_eq!(error.message, want, "{name:?}");
        plain(&error);
        assert!(
            error.detail.as_deref().unwrap().contains("directory"),
            "{name:?}: {error:?}"
        );
    }
    assert_eq!(super::core::name_problem("a:b", false), None);
    for name in ["a:b", "a?", "end.", "end "] {
        let said = super::core::name_problem(name, true).unwrap();
        assert!(said.starts_with("Use a name without"), "{name}: {said}");
        plain(&CoreError::new(ErrorKind::Invalid, said));
    }
    for id in ["0", "3000", "4095", "x"] {
        let error = create("new", Some(id));
        assert_eq!(error.message, "Choose a number from 1 to 2999.", "{id}");
        plain(&error);
    }
    let share = check_share_name("a b").unwrap_err();
    assert_eq!(
        share.message,
        "Use letters, digits, hyphens and underscores."
    );
    assert!(share.detail.is_some());
}

#[test]
fn a_start_that_cannot_find_its_disk_or_graphics_says_so_with_a_fix() {
    let raw = |text: &str| CoreError::new(ErrorKind::Invalid, text);
    let disk = plain_start(
        "fuel",
        raw("missing drive image /lib/fuel/disk.img"),
        Some("disk"),
        false,
    );
    assert_eq!(
        (disk.message.as_str(), disk.fix),
        ("fuel's disk can't be found.", ErrorFix::ChooseDisk)
    );
    assert_eq!(
        disk.detail.as_deref(),
        Some("missing drive image /lib/fuel/disk.img")
    );
    // A missing CD image is not "the disk", and choosing a disk would not fix it.
    let cd = plain_start(
        "fuel",
        raw("missing drive image /x/disc.iso"),
        Some("cdrom"),
        false,
    );
    assert_eq!(
        cd.message,
        "fuel's CD drive points at a file that can't be found."
    );
    assert_eq!(cd.fix, ErrorFix::OpenSettings);
    let pipe = plain_start("fuel", raw("two graphics pipes in widget-11"), None, true);
    assert_eq!(pipe.fix, ErrorFix::OpenSettings);
    plain(&pipe);
    assert_eq!(
        plain_start("fuel", raw("memory_per_node must use MiB"), None, false).fix,
        ErrorFix::None
    );
    // A word that merely sounds related is not enough, and neither is the word graphics.
    assert_eq!(
        plain_start("fuel", raw("unsupported SCSI slot"), None, false).fix,
        ErrorFix::None
    );
    assert_eq!(
        plain_start("fuel", raw("graphics is mentioned"), None, false).fix,
        ErrorFix::None
    );
    let kinded = CoreError::machine(
        origami_machine::error::Kinded::new(
            origami_machine::error::Kind::MissingFirmware,
            "any words at all",
        )
        .into(),
    );
    // The engine's words no longer decide: text alone is not firmware.
    assert_eq!(
        plain_upgrade("old", raw("download failed; supply --prom FILE")).fix,
        ErrorFix::None
    );
    let upgrade = plain_upgrade("old", kinded);
    assert_eq!(
        upgrade.message,
        "old can't be upgraded: it has no firmware files."
    );
    assert_eq!(upgrade.fix, ErrorFix::ChooseFirmware);
    assert_eq!(
        plain_upgrade("old", raw("--prom is not a file")).fix,
        ErrorFix::None
    );
}

#[test]
fn asking_for_an_install_operation_that_runs_gives_the_same_one() {
    let f = fixture();
    let (machine, _session) = f.started("busy");
    let work = |control: &operation::Control| {
        while !control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(None)
    };
    let first = f.core.install_operation(&machine, "Serve", work).unwrap();
    let again = f.core.install_operation(&machine, "Serve", work).unwrap();
    assert_eq!(first.id(), again.id());
    first.cancel();
}

fn guide_steps(f: &Fixture) -> Vec<GuideStep> {
    let key = f.create("irix", "origin200.1");
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    f.core
        .install_prepare(&key, &setup("6.5.30", "standard", &[]))
        .unwrap();
    f.core.install_guide(&key).unwrap().steps
}

#[test]
fn a_real_automated_install_console_shows_every_guide_step_seen_in_order() {
    let f = fixture();
    let steps = guide_steps(&f);
    // The serial console of an automated install of IRIX 6.5.30 on an Origin 200.
    let console = include_bytes!("../../tests/data/irix-install-console.txt");
    // Only the last step, logging in and halting, has nothing to wait for.
    assert_eq!(seen_steps(&steps, console), steps.len() - 1);
    // Marks come in order: the first prompts alone give the first steps.
    let upto = |prompt: &str| {
        let text = String::from_utf8_lossy(console);
        let end = text.find(prompt).unwrap() + prompt.len();
        seen_steps(&steps, &console[..end])
    };
    assert_eq!(upto("Option? "), 1);
    assert_eq!(upto("extended mode with all options available?"), 3);
    assert_eq!(upto("Install software from:"), 18);
    assert_eq!(upto("Reading fileset information"), 19);
    assert_eq!(upto("instigator: post-install commands finished"), 20);
    // The same text a few bytes at a time, with a prompt split between reads.
    let mut seen = install::GuideSeen::default();
    let mut last = 0;
    for chunk in console.chunks(7) {
        let now = seen.feed(&steps, chunk);
        assert!(now >= last && now <= last + 1);
        last = now;
    }
    assert_eq!(last, steps.len() - 1);
}

#[test]
fn the_real_install_consoles_of_5_3_and_6_2_show_every_guide_step_seen() {
    let f = fixture();
    let key = f.create("indy", "indy.1");
    f.core
        .open_machine(&key)
        .unwrap()
        .apply_change(&Change::CreateDisk { size_mib: 64 })
        .unwrap();
    // Serial consoles of installs on an iris Indy named for its machine directory.
    let consoles: [(&str, &[u8]); 2] = [
        (
            "5.3",
            include_bytes!("../../tests/data/irix-5.3-install-console.txt"),
        ),
        (
            "6.2",
            include_bytes!("../../tests/data/irix-6.2-install-console.txt"),
        ),
    ];
    for (release, console) in consoles {
        f.core
            .install_prepare(&key, &setup(release, "standard", &[]))
            .unwrap();
        let steps = f.core.install_guide(&key).unwrap().steps;
        assert_eq!(seen_steps(&steps, console), steps.len() - 1, "{release}");
    }
}

#[test]
fn a_control_sequence_ends_at_its_final_byte_even_when_that_is_a_tilde() {
    let step = |c: &str| GuideStep {
        send: None,
        title: "t".into(),
        watch: None,
        typed: vec![],
        note: None,
        confirm: Some(c.into()),
    };
    // ESC [ 3 ~ is Delete: the Y that follows is text, not part of the sequence.
    assert_eq!(seen_steps(&[step("Yes")], b"\x1b[3~Yes"), 1);
    assert_eq!(seen_steps(&[step("Yes")], b"\x1b[1;31mY\x1b[0mes"), 1);
}

#[test]
fn the_seen_steps_stay_seen_when_the_console_history_wraps() {
    let f = fixture_with(None, 256);
    let steps: Vec<_> = ["Option? ", ">> "]
        .map(|c| GuideStep {
            send: None,
            title: "t".into(),
            watch: None,
            typed: vec![],
            note: None,
            confirm: Some(c.into()),
        })
        .into();
    let (machine, session) = f.started("irixm");
    let seen = |at_least: usize| {
        let deadline = std::time::Instant::now() + WAIT;
        while machine.guide_seen(&steps) < at_least && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        machine.guide_seen(&steps)
    };
    session.say("Option? \r\n");
    assert_eq!(seen(1), 1);
    // Far more than the 256 bytes the machine keeps: the first prompt is long gone.
    session.say(&"noise ".repeat(200));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(machine.guide_seen(&steps), 1);
    session.say(">> ");
    assert_eq!(seen(2), 2);
}

/// Uses the host's real trash, so it only runs when asked.
#[test]
#[ignore]
fn the_platform_trash_takes_a_machine_folder() {
    let f = fixture();
    let key = f.create("junk", "fake.1");
    f.core.remove_machine(&key).unwrap();
    assert!(!Path::new(&key).exists());
}

#[test]
fn a_clean_shutdown_lists_as_stopped_and_a_crash_as_exited() {
    let f = fixture();
    let (_, clean) = f.started("clean");
    let (_, crashed) = f.started("crashed");
    clean.shut_down();
    crashed.crash(3, "bus error");
    let state = |name: &str| {
        let list = f.core.list_machines().unwrap();
        list.into_iter().find(|m| m.name == name).unwrap().state
    };
    assert_eq!(state("clean"), MachineState::NotRunning);
    assert_eq!(state("crashed"), MachineState::Exited);
}

#[test]
fn the_error_of_a_failed_start_stays_in_the_view_until_the_next_start() {
    let f = fixture();
    let key = f.create("fuel", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    f.engine.set_validate_hook(Arc::new(|call| {
        (call == 1).then(|| "missing drive image disk.img".to_string())
    }));
    assert!(matches!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Failed(_)
    ));
    let error = machine.view().start_error.unwrap();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(error.message.contains("drive image"), "{error}");
    assert!(machine.start().unwrap().wait(Some(WAIT)) == OperationState::Succeeded);
    assert_eq!(machine.view().start_error, None);
}

#[test]
fn the_bridged_fields_are_named_in_plain_words_with_the_technical_name_under_them() {
    let setup = bridged_setup();
    for jargon in ["socket_vmnet", "TAP", "Tap", "tap0", "ADDRESS", "PREFIX"] {
        assert!(!setup.field.contains(jargon), "{}", setup.field);
    }
    assert!(setup.field.starts_with("Network "));
    assert!(setup.field_note.ends_with('.') && setup.share_note.ends_with('.'));
    assert_eq!(setup.share_example, "192.168.1.20/24");
}

#[test]
fn a_bridged_machines_device_and_share_address_change_in_one_call() {
    let f = fixture();
    let key = f.create("fuel", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let bridge = |device: &str, address: &str| {
        machine
            .set_network(NetworkMode::Tap, device, Some(address), None)
            .unwrap();
        let n = machine.settings().unwrap().network;
        (n.mode, n.device, n.share_address.unwrap())
    };
    assert_eq!(
        bridge("tap0", "192.168.1.5/24"),
        (NetworkMode::Tap, "tap0".into(), "192.168.1.5/24".into())
    );
    // Same mode, both fields new: one edit, one report.
    assert_eq!(
        bridge("tap1", "192.168.1.9/24"),
        (NetworkMode::Tap, "tap1".into(), "192.168.1.9/24".into())
    );
}

/// A started machine with a RAD4 head, whose PROM prints on the console, so
/// its stage starts there. A picture must last 300 ms to count.
fn console_first() -> (Fixture, Machine, Arc<FakeSession>) {
    console_first_settling(Duration::from_millis(300))
}

/// A running fake machine whose only head has no picture yet.
fn blank_view(tune: impl FnOnce(&mut Config)) -> MachineView {
    struct BlankHead;
    impl origami_engine::FrameSource for BlankHead {
        fn heads(&self) -> Vec<origami_engine::HeadInfo> {
            vec![origami_engine::HeadInfo {
                width: 64,
                height: 48,
                seq: 0,
                active: false,
            }]
        }

        fn take_frame(&self, _: usize, _: &mut Vec<u8>) -> Option<origami_engine::Frame> {
            None
        }

        fn lit(&self, _: usize) -> Option<bool> {
            Some(false)
        }
    }

    let f = fixture_tuned(None, tune);
    let key = f.create("blank", "fakeblank.1");
    let machine = f.core.open_machine(&key).unwrap();
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    machine.inner.run.lock().unwrap().frames = Some(Arc::new(BlankHead));
    machine.show_surface(Surface::Screen);
    machine.view()
}

#[test]
fn a_desktop_machine_with_a_blank_screen_shows_no_picture_at_once() {
    let view = blank_view(|config| config.stage_timing.no_picture_after = None);
    assert_eq!(view.shown(false), ShownState::NoPicture);
}

#[test]
fn an_android_machine_waits_before_showing_no_picture() {
    let view = blank_view(|config| {
        config.stage_timing.no_picture_after = Some(Duration::from_secs(90));
    });
    assert_eq!(view.shown(false), ShownState::Running);
}

fn console_first_settling(settle: Duration) -> (Fixture, Machine, Arc<FakeSession>) {
    let f = fixture();
    let key = f.create("rad", "fake.1");
    let toml = Path::new(&key).join("machine.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    std::fs::write(
        &toml,
        text + "\n[[graphics]]\nslot = \"pci-5\"\nfamily = \"psitech\"\nboard = \"rad4\"\n",
    )
    .unwrap();
    let engine = Arc::new(FakeEngine::new());
    let mut config = Config::new(f.root.path());
    config.stage_timing = StageTiming {
        settle,
        no_picture_after: Some(Duration::from_secs(90)),
        key_quiet: Duration::from_secs(5),
        fresh: Duration::ZERO,
    };
    let core = Core::new(config, vec![engine.clone()], None).unwrap();
    let machine = core.start_machine(&key).unwrap();
    let session = engine.session_in(Path::new(&key)).unwrap();
    // The machine keeps running past this helper, with its core.
    std::mem::forget(core);
    (f, machine, session)
}

fn settle() {
    std::thread::sleep(Duration::from_millis(450));
}

#[test]
fn a_stage_starts_on_the_console_and_shows_the_screen_after_a_lasting_picture() {
    let (_f, machine, session) = console_first();
    session.set_lit(false);
    let stage = machine.stage(Platform::Macos);
    assert_eq!((stage.surface, stage.has_screen), (Surface::Console, true));
    assert_eq!(stage.toggle, "Show Screen", "Title Case on a Mac");
    session.set_lit(true);
    assert_eq!(machine.stage(Platform::Macos).surface, Surface::Console);
    settle();
    let stage = machine.stage(Platform::Macos);
    assert_eq!(stage.surface, Surface::Screen);
    assert_eq!(stage.toggle, "Show Console");
    assert!(!stage.screen_ready);
}

#[test]
fn a_built_in_display_is_waited_for_before_it_has_a_head() {
    /// A display that connects once it is true.
    struct Late(AtomicBool);
    impl origami_engine::FrameSource for Late {
        fn heads(&self) -> Vec<origami_engine::HeadInfo> {
            let head = origami_engine::HeadInfo {
                width: 64,
                height: 48,
                seq: 1,
                active: true,
            };
            let connected = self.0.load(Ordering::Acquire);
            connected.then_some(head).into_iter().collect()
        }

        fn take_frame(&self, _: usize, _: &mut Vec<u8>) -> Option<origami_engine::Frame> {
            None
        }
    }

    let (_f, machine, _session) = console_first();
    let display = Arc::new(Late(AtomicBool::new(false)));
    {
        let mut model = machine.inner.model.lock().unwrap();
        model.graphics.clear();
        model.product = "o2".into();
    }
    machine.inner.run.lock().unwrap().frames = Some(display.clone());
    machine.inner.asked_resets.fetch_add(1, Ordering::AcqRel);
    let stage = machine.stage(Platform::Linux);
    assert_eq!((stage.surface, stage.has_screen), (Surface::Console, true));
    display.0.store(true, Ordering::Release);
    machine.stage(Platform::Linux);
    settle();
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Screen);
}

#[test]
fn a_reset_inside_the_guest_returns_the_stage_to_the_console() {
    let (_f, machine, session) = console_first();
    session.set_lit(true);
    machine.stage(Platform::Linux);
    settle();
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Screen);
    session.reset_guest();
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Console);
}

#[test]
fn a_choice_made_before_the_stage_has_seen_the_start_is_kept() {
    let (_f, machine, _session) = console_first();
    machine.show_surface(Surface::Screen);
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Screen);
}

#[test]
fn a_reset_the_core_asks_for_starts_over_on_the_console_whatever_the_engine_reports() {
    let (_f, machine, session) = console_first();
    session.set_lit(true);
    machine.stage(Platform::Linux);
    settle();
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Screen);
    machine.control(Control::Reset).unwrap();
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Console);
}

#[test]
fn a_console_with_focus_or_a_recent_key_keeps_the_stage_and_offers_the_screen() {
    let (_f, machine, session) = console_first();
    machine.set_console_use(ConsoleUse {
        focused: true,
        ..Default::default()
    });
    session.set_lit(true);
    machine.stage(Platform::Linux);
    settle();
    let stage = machine.stage(Platform::Linux);
    assert_eq!(
        (stage.surface, stage.screen_ready),
        (Surface::Console, true)
    );
    machine.screen_ready_shown();
    machine.set_console_use(ConsoleUse::default());
    settle();
    let stage = machine.stage(Platform::Linux);
    assert_eq!(
        (stage.surface, stage.screen_ready),
        (Surface::Console, false)
    );

    // A key alone, with no focus, does the same on the next start.
    session.reset_guest();
    machine.stage(Platform::Linux);
    machine.console_keyed();
    settle();
    assert!(machine.stage(Platform::Linux).screen_ready);
    machine.show_surface(Surface::Screen);
    assert_eq!(machine.stage(Platform::Linux).surface, Surface::Screen);
}

#[test]
fn the_first_look_after_a_reset_already_sees_the_picture() {
    let (_f, machine, session) = console_first_settling(Duration::ZERO);
    session.set_lit(true);
    machine.stage(Platform::Linux);
    machine.set_console_use(ConsoleUse {
        focused: true,
        ..Default::default()
    });
    session.reset_guest();
    // With no settle time, one look decides; a stale look would need a second.
    assert!(machine.stage(Platform::Linux).screen_ready);
}

#[test]
fn a_machine_without_a_screen_stays_on_the_console_and_says_why_it_cannot_toggle() {
    let f = fixture();
    let key = f.create("blind", "fakeblind.1");
    let machine = f.core.start_machine(&key).unwrap();
    let stage = machine.stage(Platform::Windows);
    assert_eq!((stage.surface, stage.has_screen), (Surface::Console, false));
    assert_eq!(stage.tooltip, "This machine has no screen.");
}

/// Written by a child so that this process never holds the script open for
/// writing while another test thread forks and runs it ("Text file busy").
#[cfg(unix)]
fn executable(path: &Path, body: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(writer.stdin.take().unwrap(), "#!/bin/sh\n{body}").unwrap();
    assert!(writer.wait().unwrap().success());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_media_checks_format_and_private_create_copies_disk() {
    let f = fixture_private();
    let prom = f.root.path().join("prom.bin");
    let disk = f.root.path().join("disk.img");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(&disk, [0u8; 512]).unwrap();
    assert!(f
        .core
        .check_android_media(&disk, &prom, "fake.1", "fake")
        .is_ok());
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "private".into(),
            offering: "fake.1".into(),
            engine: Some("fake".into()),
            boot_prom: Some(prom.clone()),
            system_disk: Some(SystemDisk::Image {
                file: disk.clone(),
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(
        f.core
            .open_machine(&operation.result_machine().unwrap())
            .unwrap()
            .settings()
            .unwrap()
            .drives
            .len(),
        1
    );
    std::fs::write(&disk, b"QFI\xfb disguised").unwrap();
    assert!(f
        .core
        .check_android_media(&disk, &prom, "fake.1", "fake")
        .is_err());
    let qcow = f.root.path().join("disk.qcow2");
    std::fs::write(&qcow, [0u8; 104]).unwrap();
    assert_eq!(
        f.core
            .check_android_media(&qcow, &prom, "fake.1", "fake")
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn android_ready_disk_is_copied_into_a_private_machine() {
    let cache = tempfile::tempdir().unwrap();
    let image = irix_disk();
    let sha = origami_machine::sha256_hex(&image);
    let folder = cache.path().join("disks").join(&sha);
    std::fs::create_dir_all(&folder).unwrap();
    let cached = folder.join("a.img");
    std::fs::write(&cached, &image).unwrap();
    std::fs::write(
        cache.path().join("disks/index.json"),
        format!(
            r#"{{"format":1,"disks":[{{"name":"irix/a.img","url":"https://origami-dist.irix.fans/irix/a.img",
            "sha256":"{sha}","size":{},"version":"6.5.30","board":"ip30","machines":["fake"]}}]}}"#,
            image.len()
        ),
    )
    .unwrap();
    let f = fixture_tuned(None, |config| {
        config.cache_dir = Some(cache.path().into());
        config.profile.offline_by_default = true;
        config.profile.media_copied_in = true;
        config.profile.publish_after_copy = true;
    });
    let prom = f.root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();

    let request = CreateRequest {
        name: "ready".into(),
        offering: "fake.1".into(),
        engine: Some("fake".into()),
        boot_prom: Some(prom),
        system_disk: Some(SystemDisk::Ready {
            name: "irix/a.img".into(),
        }),
        ..Default::default()
    };
    let operation = f.core.create_machine(request.clone()).unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = f.root.path().join("ready");
    assert_eq!(std::fs::read(machine.join("drives/a.img")).unwrap(), image);
    assert_eq!(std::fs::read(&cached).unwrap(), image);
    assert_eq!(
        origami_machine::read_machine(&machine)
            .unwrap()
            .network
            .mode,
        "none"
    );

    let mut altered = image.clone();
    *altered.last_mut().unwrap() ^= 1;
    std::fs::write(&cached, altered).unwrap();
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "corrupt".into(),
            ..request.clone()
        })
        .unwrap();
    match operation.wait(Some(WAIT)) {
        OperationState::Failed(error) => assert_eq!(error.kind, ErrorKind::Invalid),
        state => panic!("{state:?}"),
    }
    assert!(!f.root.path().join("corrupt").exists());

    f.core.remove_cached_disk(&sha).unwrap();
    assert!(!cached.exists());
    assert_eq!(std::fs::read(machine.join("drives/a.img")).unwrap(), image);
    std::fs::write(folder.join("a.img.part"), &image).unwrap();
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "retried".into(),
            ..request
        })
        .unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(
        std::fs::read(f.root.path().join("retried/drives/a.img")).unwrap(),
        image
    );
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn private_publish_is_no_clobber_and_cancellation_wins_before_publish() {
    let f = fixture();
    let stage = f.root.path().join(".origami-create-test");
    let dest = f.root.path().join("existing");
    std::fs::create_dir(&stage).unwrap();
    std::fs::create_dir(&dest).unwrap();
    std::fs::write(dest.join("keep"), b"existing").unwrap();
    assert!(super::core::publish_stage(&stage, &dest).is_err());
    assert_eq!(std::fs::read(dest.join("keep")).unwrap(), b"existing");
    assert!(stage.is_dir());
    let (go, wait) = channel::<()>();
    let slot = super::event::Dispatcher::new(None).slot(None);
    let output = f.root.path().join("new");
    let copied = stage.clone();
    let op = super::operation::spawn(1, "publish", None, true, slot, move |control| {
        wait.recv().unwrap();
        control.publish(|| super::core::publish_stage(&copied, &output))?;
        Ok(None)
    });
    assert!(op.cancel());
    go.send(()).unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Cancelled);
    assert!(stage.exists());
    assert!(!f.root.path().join("new").exists());
}

#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn cancellation_cannot_win_after_private_publish() {
    let f = fixture();
    let (published, seen) = channel::<()>();
    let (go, wait) = channel::<()>();
    let slot = super::event::Dispatcher::new(None).slot(None);
    let op = super::operation::spawn(1, "publish", None, true, slot, move |control| {
        control.publish(|| Ok(()))?;
        published.send(()).unwrap();
        wait.recv().unwrap();
        Ok(None)
    });
    seen.recv().unwrap();
    assert!(!op.cancel());
    go.send(()).unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    assert!(f.core.list_machines().unwrap().is_empty());
}

#[test]
fn private_disk_headers_enforce_formats_and_standalone_qcow() {
    use origami_engine::DiskFormat::{Chd, Qcow2, Raw};
    let f = fixture();
    let chd = f.root.path().join("disk.chd");
    let mut chd_data = include_bytes!("../../tests/fixtures/private-disk.chd").to_vec();
    std::fs::write(&chd, &chd_data).unwrap();
    assert!(super::core::check_private_disk(&chd, &[Chd, Raw]).is_ok());
    chd_data[104] = 1;
    std::fs::write(&chd, &chd_data).unwrap();
    assert!(super::core::check_private_disk(&chd, &[Chd]).is_err());
    std::fs::write(&chd, &chd_data[..104]).unwrap();
    assert!(super::core::check_private_disk(&chd, &[Chd]).is_err());
    let qcow = f.root.path().join("disk.qcow2");
    let mut qcow_data = include_bytes!("../../tests/fixtures/private-disk.qcow2").to_vec();
    std::fs::write(&qcow, &qcow_data).unwrap();
    assert!(super::core::check_private_disk(&qcow, &[Qcow2, Raw]).is_ok());
    let uppercase = f.root.path().join("disk.QCOW2");
    std::fs::write(&uppercase, &qcow_data).unwrap();
    assert!(super::core::check_private_disk(&uppercase, &[Qcow2]).is_err());
    assert!(super::core::check_private_disk(&qcow, &[Raw, Chd]).is_err());
    for (offset, bytes) in [
        (8, 104u64.to_be_bytes()),
        (72, 2u64.to_be_bytes()),
        (72, 4u64.to_be_bytes()),
        (72, 32u64.to_be_bytes()),
    ] {
        let original = qcow_data[offset..offset + 8].to_vec();
        qcow_data[offset..offset + 8].copy_from_slice(&bytes);
        std::fs::write(&qcow, &qcow_data).unwrap();
        assert!(super::core::check_private_disk(&qcow, &[Qcow2]).is_err());
        qcow_data[offset..offset + 8].copy_from_slice(&original);
    }
    for offset in [20, 36, 56, 100] {
        let original = qcow_data[offset..offset + 4].to_vec();
        qcow_data[offset..offset + 4].fill(0);
        std::fs::write(&qcow, &qcow_data).unwrap();
        assert!(
            super::core::check_private_disk(&qcow, &[Qcow2]).is_err(),
            "offset {offset}"
        );
        qcow_data[offset..offset + 4].copy_from_slice(&original);
    }
    let original_l1 = qcow_data[40..48].to_vec();
    let refs_offset = qcow_data[48..56].to_vec();
    qcow_data[40..48].copy_from_slice(&refs_offset);
    std::fs::write(&qcow, &qcow_data).unwrap();
    assert!(super::core::check_private_disk(&qcow, &[Qcow2]).is_err());
    qcow_data[40..48].copy_from_slice(&original_l1);
    qcow_data[72..80].copy_from_slice(&16u64.to_be_bytes());
    qcow_data[24..32].copy_from_slice(&(512u64 * 1024 * 1024).to_be_bytes());
    std::fs::write(&qcow, &qcow_data).unwrap();
    assert!(super::core::check_private_disk(&qcow, &[Qcow2]).is_err());
    std::fs::write(&qcow, &qcow_data[..104]).unwrap();
    assert!(super::core::check_private_disk(&qcow, &[Qcow2]).is_err());
}

// Private creation serves the Android app; its staging is Unix-only.
#[cfg(unix)]
#[test]
fn private_stage_recovery_keeps_active_and_unknown_directories() {
    let f = fixture();
    let active = f.root.path().join(".origami-create-active");
    let held = super::core::CreationStage::reserve(&active).unwrap();
    std::fs::write(active.join("partial"), b"active").unwrap();
    let abandoned = f.root.path().join(".origami-create-abandoned");
    std::fs::create_dir(&abandoned).unwrap();
    std::fs::write(
        abandoned.join(".origami-creation"),
        b"origami-private-create-v1\n",
    )
    .unwrap();
    std::fs::write(abandoned.join("partial"), b"abandoned").unwrap();
    let existing = f.create("existing", "fake.1");
    let old_name = f.root.path().join(".origami-create-existing");
    std::fs::rename(existing, &old_name).unwrap();
    super::core::recover_creation_stages(f.root.path());
    assert!(active.join("partial").exists());
    assert!(!abandoned.exists());
    assert!(old_name.exists());
    assert!(f
        .core
        .list_machines()
        .unwrap()
        .iter()
        .any(|m| m.name == ".origami-create-existing"));
    drop(held);
    assert!(!active.exists());
}

// Private creation serves the Android app; its staging is Unix-only.
#[cfg(unix)]
#[test]
fn private_stage_recovers_after_creator_process_exits() {
    const STAGE_ENV: &str = "ORIGAMI_TEST_ABANDONED_STAGE";
    if let Some(path) = std::env::var_os(STAGE_ENV) {
        let _stage = super::core::CreationStage::reserve(Path::new(&path)).unwrap();
        std::fs::write(Path::new(&path).join("partial"), b"partial").unwrap();
        std::process::exit(0);
    }
    let f = fixture();
    let stage = f.root.path().join(".origami-create-child");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "facade::tests::private_stage_recovers_after_creator_process_exits",
        ])
        .env(STAGE_ENV, &stage)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(stage.join("partial").exists());
    super::core::recover_creation_stages(f.root.path());
    assert!(!stage.exists());
}

// Private creation serves the Android app; its staging is Unix-only.
#[cfg(unix)]
#[test]
fn private_create_cancellation_discards_the_staged_machine() {
    let f = fixture_private();
    let prom = f.root.path().join("prom.bin");
    let disk = f.root.path().join("disk.img");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(&disk, [0u8; 512]).unwrap();
    let (entered, seen) = channel();
    let (go, wait) = channel();
    let wait = Mutex::new(wait);
    f.engine.set_validate_hook(Arc::new(move |call| {
        if call == 1 {
            entered.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        }
        None
    }));
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "cancelled".into(),
            offering: "fake.1".into(),
            engine: Some("fake".into()),
            boot_prom: Some(prom),
            system_disk: Some(SystemDisk::Image {
                file: disk,
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    seen.recv_timeout(WAIT).unwrap();
    assert!(f.core.list_machines().unwrap().is_empty());
    assert!(operation.cancel());
    go.send(()).unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Cancelled);
    assert!(!f.root.path().join("cancelled").exists());
    assert!(f.core.list_machines().unwrap().is_empty());
    assert!(!std::fs::read_dir(f.root.path())
        .unwrap()
        .flatten()
        .any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with(".origami-create-")));
}

#[test]
fn private_create_failure_discards_the_staged_machine() {
    let f = fixture_private();
    let prom = f.root.path().join("prom.bin");
    let disk = f.root.path().join("disk.img");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(&disk, [0u8; 512]).unwrap();
    f.engine
        .set_validate_hook(Arc::new(|_| Some("attachment failed".into())));
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "failed".into(),
            offering: "fake.1".into(),
            engine: Some("fake".into()),
            boot_prom: Some(prom),
            system_disk: Some(SystemDisk::Image {
                file: disk,
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(matches!(
        operation.wait(Some(WAIT)),
        OperationState::Failed(_)
    ));
    assert!(!f.root.path().join("failed").exists());
    assert!(f.core.list_machines().unwrap().is_empty());
    assert!(!std::fs::read_dir(f.root.path())
        .unwrap()
        .flatten()
        .any(|e| e
            .file_name()
            .to_string_lossy()
            .starts_with(".origami-create-")));
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn private_publish_waits_for_identity_scan() {
    let f = fixture_private();
    let prom = f.root.path().join("prom.bin");
    let disk = f.root.path().join("disk.img");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(&disk, [0u8; 512]).unwrap();
    let (entered, seen) = channel();
    let (go, wait) = channel();
    let wait = Mutex::new(wait);
    f.engine.set_validate_hook(Arc::new(move |call| {
        if call == 1 {
            entered.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        }
        None
    }));
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "waiting".into(),
            offering: "fake.1".into(),
            engine: Some("fake".into()),
            boot_prom: Some(prom),
            system_disk: Some(SystemDisk::Image {
                file: disk,
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    seen.recv_timeout(WAIT).unwrap();
    let lock = origami_machine::emu_id::lock(&f.root.path().join("other")).unwrap();
    go.send(()).unwrap();
    assert_eq!(
        operation.wait(Some(Duration::from_millis(100))),
        OperationState::Running
    );
    assert!(!f.root.path().join("waiting").exists());
    drop(lock);
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    assert!(f.root.path().join("waiting").is_dir());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn private_create_keeps_its_root_when_the_library_moves() {
    let f = fixture_private();
    let other = tempfile::tempdir().unwrap();
    let prom = f.root.path().join("prom.bin");
    let disk = f.root.path().join("disk.img");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(&disk, [0u8; 512]).unwrap();
    let (entered, seen) = channel();
    let (go, wait) = channel();
    let wait = Mutex::new(wait);
    f.engine.set_validate_hook(Arc::new(move |call| {
        if call == 1 {
            entered.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        }
        None
    }));
    let operation = f
        .core
        .create_machine(CreateRequest {
            name: "original-root".into(),
            offering: "fake.1".into(),
            engine: Some("fake".into()),
            boot_prom: Some(prom),
            system_disk: Some(SystemDisk::Image {
                file: disk,
                copy: true,
                overlay: false,
            }),
            ..Default::default()
        })
        .unwrap();
    seen.recv_timeout(WAIT).unwrap();
    f.core.set_root(other.path());
    go.send(()).unwrap();
    assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
    assert!(f.root.path().join("original-root/machine.toml").is_file());
    assert!(!other.path().join("original-root").exists());
}

#[cfg(unix)]
#[test]
fn cancelled_private_chd_copy_leaves_no_receipt() {
    let f = fixture();
    let stage = f.root.path().join(".origami-create-cancelled-receipt");
    let held = super::core::CreationStage::reserve(&stage).unwrap();
    std::fs::create_dir(stage.join("drives")).unwrap();
    let disk = f.root.path().join("disk.chd");
    std::fs::write(
        &disk,
        include_bytes!("../../tests/fixtures/private-disk.chd"),
    )
    .unwrap();
    let (go, wait) = channel::<()>();
    let slot = super::event::Dispatcher::new(None).slot(None);
    let dest = stage.clone();
    let op = super::operation::spawn(1, "copy", None, true, slot, move |control| {
        wait.recv().unwrap();
        super::disks::copy_private_disk(&disk, &dest, control, None).map(|_| None)
    });
    assert!(op.cancel());
    go.send(()).unwrap();
    assert_eq!(op.wait(Some(WAIT)), OperationState::Cancelled);
    assert_eq!(std::fs::read_dir(stage.join("drives")).unwrap().count(), 0);
    drop(held);
    assert!(!stage.exists());
}

#[cfg(unix)]
#[test]
fn the_versions_list_the_app_the_engines_and_the_install_server() {
    let dir = tempfile::tempdir().unwrap();
    let instigator = dir.path().join("instigator");
    executable(&instigator, "echo 'instigator version v0.6.0'");
    let with = |path: Option<PathBuf>| fixture_tuned(None, |config| config.instigator = path);

    let f = with(Some(instigator.clone()));
    let parts = f.core.versions();
    let ids: Vec<_> = parts.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["app", "fake", "instigator"]);
    assert_eq!(parts[0].version.as_deref(), Some(app_version()));
    assert_eq!(parts[1].version.as_deref(), Some("fake"));
    assert_eq!(parts[2].version.as_deref(), Some("0.6.0"));
    assert_eq!(parts[2].path.as_deref(), Some(instigator.as_path()));
    let text = f.core.version_text();
    assert!(
        text.starts_with(&format!("Origami {}\n", app_version())),
        "{text}"
    );
    assert!(text.contains("\nInstigator 0.6.0\n"), "{text}");

    // A program that is not there has no version, and a build without one has no row.
    let f = with(Some(dir.path().join("missing")));
    assert_eq!(f.core.versions()[2].version, None);
    assert!(f.core.version_text().contains("\nInstigator not found\n"));
    assert_eq!(with(None).core.versions().len(), 2);

    // A failed ask is made again; an answer is kept.
    let f = with(Some(dir.path().join("late")));
    assert_eq!(f.core.versions()[2].version, None);
    executable(&dir.path().join("late"), "echo 'instigator version v0.7.1'");
    assert_eq!(f.core.versions()[2].version.as_deref(), Some("0.7.1"));
    executable(&dir.path().join("late"), "echo 'instigator version v0.8.0'");
    assert_eq!(f.core.versions()[2].version.as_deref(), Some("0.7.1"));
}

#[cfg(unix)]
#[test]
fn private_chd_copy_publishes_a_verified_managed_receipt() {
    let f = fixture();
    let prom = f.root.path().join("prom.bin");
    let disk = f.root.path().join("disk.chd");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    std::fs::write(
        &disk,
        include_bytes!("../../tests/fixtures/private-disk.chd"),
    )
    .unwrap();
    // The fake engine advertises only raw; exercise the same copy and publish primitives.
    let stage = f.root.path().join(".origami-create-receipt");
    let held = super::core::CreationStage::reserve(&stage).unwrap();
    std::fs::create_dir(stage.join("drives")).unwrap();
    let slot = super::event::Dispatcher::new(None).slot(None);
    let source = disk.clone();
    let dest = stage.clone();
    let op = super::operation::spawn(1, "copy", None, true, slot, move |control| {
        super::disks::copy_private_disk(&source, &dest, control, None).map(|_| None)
    });
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    let copied = stage.join("drives/disk.chd");
    assert!(
        origami_machine::protected_media::BaseIdentity::read_managed(&stage, &copied)
            .unwrap()
            .is_some()
    );
    drop(held);
    assert!(!stage.exists());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_copied_cd_attach_and_eject_can_repeat_without_leaving_copies() {
    let f = fixture_private();
    let key = f.create("cd-private", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let image = f.root.path().join("source.iso");
    std::fs::write(&image, [1u8; 2048]).unwrap();
    for _ in 0..2 {
        let operation = machine.import_drive(cd_request(&image, 4), true).unwrap();
        assert_eq!(operation.wait(Some(WAIT)), OperationState::Succeeded);
        assert_eq!(machine.settings().unwrap().drives.len(), 1);
        machine.change_media("cdrom4", None).unwrap();
        assert!(machine.settings().unwrap().drives.is_empty());
    }
    assert_eq!(std::fs::read(&image).unwrap(), [1u8; 2048]);
    machine.start().unwrap().wait(Some(WAIT));
    assert_eq!(
        machine
            .import_drive(cd_request(&image, 4), true)
            .err()
            .unwrap()
            .kind,
        ErrorKind::Busy
    );
    assert!(std::fs::read_dir(Path::new(&key).join("drives"))
        .unwrap()
        .all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".android-cd-")));
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn ejecting_a_copied_cd_preserves_shared_and_symlinked_files() {
    let f = fixture_private();
    let key = f.create("shared-cd", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let source = f.root.path().join("source.iso");
    std::fs::write(&source, [7u8; 2048]).unwrap();
    assert_eq!(
        machine
            .import_drive(cd_request(&source, 4), true)
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let image = origami_machine::resolve(
        Path::new(&key),
        &machine.settings().unwrap().drives[0].image,
    );
    machine
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: image.clone(),
            kind: crate::DriveKind::Cdrom,
            bus: 0,
            target: 2,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    machine.change_media("cdrom4", None).unwrap();
    assert!(image.is_file());
    assert_eq!(std::fs::read(&image).unwrap(), [7u8; 2048]);
    machine.change_media("cdrom2", None).unwrap();
    assert!(!image.exists());
    let external = f.root.path().join("external");
    std::fs::create_dir(&external).unwrap();
    std::fs::write(external.join("target.iso"), b"keep").unwrap();
    let fake = Path::new(&key).join("drives/.android-cd-forged");
    std::fs::create_dir(&fake).unwrap();
    std::fs::write(fake.join("owner"), b"origami-android-cd-v1\n").unwrap();
    std::os::unix::fs::symlink(&external, fake.join("drives")).unwrap();
    super::machine::remove_android_cd_folder(&fake, Some(&fake.join("drives/target.iso")));
    assert_eq!(std::fs::read(external.join("target.iso")).unwrap(), b"keep");
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn an_interrupted_cd_import_is_cleared_by_the_next_one() {
    let f = fixture_private();
    let key = f.create("stale-cd", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let folder = Path::new(&key).join("drives/.android-cd-4");
    let source = f.root.path().join("source.iso");
    std::fs::write(&source, [1u8; 2048]).unwrap();
    let import = || {
        machine
            .import_drive(cd_request(&source, 4), true)
            .unwrap()
            .wait(Some(WAIT))
    };
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("owner"), b"origami-android-cd-v1\n").unwrap();
    std::fs::create_dir(folder.join("drives")).unwrap();
    std::fs::write(folder.join("drives/cd.iso"), b"partial").unwrap();
    std::fs::write(folder.join("unexpected"), b"keep").unwrap();
    assert!(matches!(import(), OperationState::Failed(_)));
    assert_eq!(std::fs::read(folder.join("unexpected")).unwrap(), b"keep");
    std::fs::remove_file(folder.join("unexpected")).unwrap();
    assert_eq!(import(), OperationState::Succeeded);
    assert!(!folder.join("drives/cd.iso").exists());
    machine.change_media("cdrom4", None).unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("owner"), b"origami-").unwrap();
    assert_eq!(import(), OperationState::Succeeded);
    assert!(source.exists());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_copied_cd_is_refused_when_the_machine_already_has_one() {
    let f = fixture_private();
    let machine = f.core.open_machine(&f.create("two-cds", "fake.1")).unwrap();
    let source = f.root.path().join("source.iso");
    std::fs::write(&source, [1u8; 2048]).unwrap();
    let import = |target| {
        machine
            .import_drive(cd_request(&source, target), true)
            .unwrap()
            .wait(Some(WAIT))
    };
    assert_eq!(import(4), OperationState::Succeeded);
    assert!(matches!(import(2), OperationState::Failed(_)));
    assert_eq!(machine.settings().unwrap().drives.len(), 1);
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_copied_cd_must_be_a_raw_image_before_anything_is_copied() {
    let f = fixture_private();
    let machine = f.core.open_machine(&f.create("raw-cd", "fake.1")).unwrap();
    let empty = f.root.path().join("empty.iso");
    let qcow = f.root.path().join("disc.iso");
    let chd = f.root.path().join("disc.img");
    let wrong_name = f.root.path().join("disc.bin");
    std::fs::write(&empty, []).unwrap();
    std::fs::write(&qcow, b"QFI\xfb0000").unwrap();
    std::fs::write(&chd, b"MComprHD0000").unwrap();
    std::fs::write(&wrong_name, [1u8; 2048]).unwrap();
    for image in [&empty, &qcow, &chd, &wrong_name] {
        let refused = machine
            .import_drive(cd_request(image, 4), true)
            .err()
            .unwrap();
        assert_eq!(refused.message, "Choose a raw CD image.");
        assert_eq!(refused.kind, ErrorKind::Invalid);
        let swap = machine.change_media("cdrom4", Some(image)).err().unwrap();
        assert_eq!(swap.message, "Choose a raw CD image.");
    }
    assert!(!Path::new(&machine.name()).join("drives").exists());
}

// Private creation publishes with renameat2, which only Linux and Android have.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_failed_cd_import_preserves_the_source_and_cleans_the_slot() {
    let f = fixture_private();
    let key = f.create("bad-cd", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let source = f.root.path().join("bad.iso");
    std::fs::write(&source, [2u8; 2048]).unwrap();
    let op = machine.import_drive(cd_request(&source, 99), true).unwrap();
    assert!(matches!(op.wait(Some(WAIT)), OperationState::Failed(_)));
    assert_eq!(std::fs::read(&source).unwrap(), [2u8; 2048]);
    assert!(!Path::new(&key).join("drives/.android-cd-99").exists());
}

/// The fake engine, refusing where a test says, in the words it says.
struct Refusing {
    inner: FakeEngine,
    firmware: std::sync::Mutex<Option<String>>,
    plan: std::sync::Mutex<Option<String>>,
}

impl Refusing {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: FakeEngine::new(),
            firmware: Default::default(),
            plan: Default::default(),
        })
    }
}

fn no_firmware(words: &str) -> origami_engine::Result<()> {
    Err(
        origami_machine::error::Kinded::new(origami_machine::error::Kind::MissingFirmware, words)
            .into(),
    )
}

impl origami_engine::Engine for Refusing {
    fn info(&self) -> origami_engine::EngineInfo {
        self.inner.info()
    }
    fn describe(&self) -> origami_engine::Result<Arc<origami_engine::Description>> {
        self.inner.describe()
    }
    fn firmware(
        &self,
        o: &origami_machine::Build,
        boot: Option<&Path>,
        io: Option<&Path>,
    ) -> origami_engine::Result<origami_machine::stores::FirmwareSet> {
        if let Some(words) = &*self.firmware.lock().unwrap() {
            no_firmware(words)?;
        }
        self.inner.firmware(o, boot, io)
    }
    fn validate(
        &self,
        m: &origami_machine::model::Machine,
        dir: &origami_machine::dir::MachineDir,
    ) -> origami_engine::Report {
        self.inner.validate(m, dir)
    }
    fn prepare_stores(
        &self,
        o: &origami_machine::Build,
        proms: &origami_machine::stores::FirmwareSet,
        state: &Path,
    ) -> origami_engine::Result<()> {
        self.inner.prepare_stores(o, proms, state)
    }
    fn create_disk(&self, stem: &Path, size_mib: u64) -> origami_engine::Result<PathBuf> {
        self.inner.create_disk(stem, size_mib)
    }
    fn plan(
        &self,
        m: &origami_machine::model::Machine,
        dir: &origami_machine::dir::MachineDir,
        w: &origami_engine::Wiring,
    ) -> origami_engine::Result<origami_engine::LaunchPlan> {
        if let Some(words) = &*self.plan.lock().unwrap() {
            no_firmware(words)?;
        }
        self.inner.plan(m, dir, w)
    }
    fn launch(
        &self,
        plan: origami_engine::LaunchPlan,
        wake: origami_engine::Wake,
    ) -> origami_engine::Result<Arc<dyn origami_engine::Session>> {
        self.inner.launch(plan, wake)
    }
}

#[test]
fn the_kind_the_library_sets_decides_the_error_not_its_words() {
    use origami_machine::error::{Kind, Kinded};
    let boxed = |kind, words: &str| -> origami_machine::Error { Kinded::new(kind, words).into() };
    let firmware = CoreError::machine(boxed(Kind::MissingFirmware, "nothing like the old words"));
    assert_eq!(firmware.fix, ErrorFix::ChooseFirmware);
    assert_eq!(
        CoreError::engine(boxed(Kind::MissingFirmware, "none of them")).fix,
        ErrorFix::ChooseFirmware
    );
    for (kind, want) in [
        (Kind::Busy, ErrorKind::Busy),
        (Kind::NotFound, ErrorKind::NotFound),
        (Kind::NeedsUpgrade, ErrorKind::NeedsUpgrade),
    ] {
        assert_eq!(CoreError::machine(boxed(kind, "reworded")).kind, want);
        assert_eq!(CoreError::engine(boxed(kind, "reworded")).kind, want);
    }
    let upgrade = plain_upgrade("old", firmware);
    assert_eq!(
        upgrade.message,
        "old can't be upgraded: it has no firmware files."
    );
    assert_eq!(upgrade.fix, ErrorFix::ChooseFirmware);
}

#[test]
fn a_machine_that_lacks_firmware_asks_for_it_whatever_the_engine_says() {
    let root = tempfile::tempdir().unwrap();
    let engine = Refusing::new();
    let core = Core::new(Config::new(root.path()), vec![engine.clone()], None).unwrap();
    let request = |name: &str| CreateRequest {
        name: name.into(),
        offering: "fake.1".into(),
        ..Default::default()
    };
    for words in ["no boot PROM was given", "the firmware is gone"] {
        *engine.firmware.lock().unwrap() = Some(words.into());
        let created = core.create_machine(request("fresh")).unwrap();
        let OperationState::Failed(error) = created.wait(Some(WAIT)) else {
            panic!("a create with no firmware succeeded");
        };
        assert_eq!(error.fix, ErrorFix::ChooseFirmware, "{words}");
    }
    *engine.firmware.lock().unwrap() = None;
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let made = core
        .create_machine(CreateRequest {
            boot_prom: Some(prom),
            ..request("made")
        })
        .unwrap();
    assert_eq!(made.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = core.open_machine(&made.result_machine().unwrap()).unwrap();
    for words in ["the PROM went missing", "no firmware to start with"] {
        *engine.plan.lock().unwrap() = Some(words.into());
        let started: CoreResult<()> = machine.start().and_then(|op| match op.wait(Some(WAIT)) {
            OperationState::Failed(error) => Err(error),
            other => panic!("a start with no firmware gave {other:?}"),
        });
        assert_eq!(
            started.unwrap_err().fix,
            ErrorFix::ChooseFirmware,
            "{words}"
        );
    }
}

#[test]
fn a_start_on_another_engine_is_remembered_only_when_it_succeeds() {
    let root = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeEngine::new());
    let other = Arc::new(FakeEngine::second("other", |_| ()));
    let engines: Vec<Arc<dyn origami_engine::Engine>> = vec![fake.clone(), other];
    let core = Core::new(Config::new(root.path()), engines, None).unwrap();
    let f = Fixture {
        root,
        engine: fake,
        core,
    };
    let key = f.create("indy", "fake.1");
    let machine = f.core.open_machine(&key).unwrap();
    let current = || {
        let file = origami_machine::read_machine(Path::new(&key)).unwrap();
        (file.engine.id, machine.view().engine)
    };

    let start = machine.start_on(Some("other"), &[]).unwrap();
    assert_eq!(start.wait(Some(WAIT)), OperationState::Succeeded);
    assert_eq!(current(), ("other".into(), "other".into()));
    let stop = machine.stop(StopKind::Clean).unwrap();
    assert_eq!(stop.wait(Some(WAIT)), OperationState::Succeeded);
    let rows = machine.engine_rows().unwrap();
    assert!(rows.iter().all(|row| row.selectable));

    let waiting = f.engine.wait_for_cancel_in_launch();
    let start = machine.start_on(Some("fake"), &[]).unwrap();
    waiting.recv_timeout(WAIT).unwrap();
    assert_eq!(current(), ("fake".into(), "fake".into()));
    machine.stop(StopKind::Clean).unwrap();
    assert_eq!(start.wait(Some(WAIT)), OperationState::Cancelled);
    assert_eq!(current(), ("other".into(), "other".into()));

    let start = machine.start_on(Some("third"), &[]).unwrap();
    assert!(matches!(start.wait(Some(WAIT)), OperationState::Failed(_)));
    assert_eq!(current(), ("other".into(), "other".into()));

    assert!(machine.set_engine("third").is_err());
    assert_eq!(current(), ("other".into(), "other".into()));

    // One that wrote to a disk keeps the machine, as only it sees the writes.
    let image = Path::new(&key).join("disk.img");
    std::fs::write(&image, [0; 512]).unwrap();
    let mut file = origami_machine::read_machine(Path::new(&key)).unwrap();
    let drive = serde_json::json!({
        "name": "system", "type": "disk", "image": "disk.img", "bus": 0, "target": 1,
    });
    file.drive.push(serde_json::from_value(drive).unwrap());
    origami_machine::write_machine(Path::new(&key), &file).unwrap();
    let waiting = f.engine.wait_for_cancel_in_launch();
    let start = machine.start_on(Some("fake"), &[]).unwrap();
    waiting.recv_timeout(WAIT).unwrap();
    let overlay = origami_machine::sha256_hex(b"0:1");
    let overlay = Path::new(&key).join("state/fake-overlays").join(overlay);
    std::fs::create_dir_all(&overlay).unwrap();
    machine.stop(StopKind::Clean).unwrap();
    assert_eq!(start.wait(Some(WAIT)), OperationState::Cancelled);
    assert_eq!(current(), ("fake".into(), "fake".into()));

    std::fs::remove_dir_all(overlay).unwrap();
    machine.set_engine("other").unwrap();
    assert_eq!(current(), ("other".into(), "other".into()));
}

#[test]
fn a_change_of_modules_is_refused_on_the_row_it_is_about() {
    let fixture = fixture_with(None, 1024);
    let key = fixture.create("rack", "fakerack.1");
    let machine = fixture.core.open_machine(&key).unwrap();
    let pane = machine.module_pane().unwrap().unwrap();
    let titles: Vec<_> = pane.modules.iter().map(|row| row.title.as_str()).collect();
    assert_eq!(titles, ["001c04 fake-node (1 CPU)", "001i14 fake-io"]);
    assert_eq!(pane.cables[0].title, "001c04/xio to 001i14/a");
    assert_eq!(pane.free_ports, ["001c04/link"]);
    assert!(!pane.can_add_cable);
    assert_eq!((pane.modules[0].processors, pane.modules[0].cables), (1, 1));
    assert!(pane.standard_cables && pane.problem.is_none());

    let save = |from: Option<&str>, kind: &str, at: &str, counts: &str| {
        machine.change_modules(ModuleAction::Save(ModuleEntry {
            from: from.map(str::to_string),
            kind: kind.into(),
            at: at.into(),
            counts: counts.into(),
        }))
    };
    let pane = save(None, "fake-node", " 001c07 ", "1").unwrap().unwrap();
    assert_eq!(pane.modules[1].at, "001c07");
    assert!(save(None, "fake-node", "001c10", "one").is_err());

    // Another module is there, and says so. The machine stays as it was.
    let pane = save(Some("001c07"), "fake-node", "001c04", "1");
    let pane = pane.unwrap().unwrap();
    let refused = |row: &ModuleRow| row.refused.then(|| row.detail.clone());
    let said = refused(&pane.modules[0]).unwrap();
    assert!(
        said.contains("there is a module at 001c04 already"),
        "{said}"
    );
    assert!(refused(&pane.modules[1]).is_none() && pane.problem.is_none());
    let pane = save(None, "fake-node", "001c04", "2").unwrap().unwrap();
    let said = refused(&pane.modules[0]).unwrap();
    assert_eq!(said, "there is a module at 001c04 already");
    let pane = machine.module_pane().unwrap().unwrap();
    assert_eq!(pane.modules[0].processors, 1);

    // No row is about a place where there is no module.
    let pane = save(None, "fake-io", "001c10", "").unwrap().unwrap();
    let said = pane.problem.unwrap();
    assert!(said.contains("not 001c10"), "{said}");
    assert_eq!(pane.modules.len(), 3);

    let remove = ModuleAction::Remove("001c07".into());
    let pane = machine.change_modules(remove).unwrap().unwrap();
    assert_eq!(pane.modules.len(), 2);
}
