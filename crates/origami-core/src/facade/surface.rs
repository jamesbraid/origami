//! What a machine's stage shows, the screen or the console, and when it moves
//! from one to the other by itself. The apps follow; they decide nothing.

use super::commands::{display_keys, Platform};
use super::machine::{BootConsole, MachineInner};
use super::ui_text::UiString;
use origami_engine::RunState;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Screen,
    Console,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsoleUse {
    pub focused: bool,
    pub selected: bool,
    pub scrolled_back: bool,
    pub waiting: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct StageTiming {
    pub settle: Duration,
    /// How long a blank screen waits before it counts as no picture. `None`
    /// means at once, as on a desktop; Android waits for a slow first frame.
    pub no_picture_after: Option<Duration>,
    pub key_quiet: Duration,
    /// A stage read this soon after a step reuses it, so a UI's calls read no files.
    pub fresh: Duration,
}

impl Default for StageTiming {
    fn default() -> Self {
        StageTiming {
            settle: Duration::from_secs(2),
            no_picture_after: cfg!(target_os = "android").then_some(Duration::from_secs(90)),
            key_quiet: Duration::from_secs(5),
            fresh: Duration::from_millis(250),
        }
    }
}

/// How often the core looks at a running machine's stage: a picture that
/// appears or a reset that happens makes no event of its own.
const POLL: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageView {
    pub surface: Surface,
    pub has_screen: bool,
    pub screen_ready: bool,
    pub toggle: &'static str,
    pub tooltip: String,
}

#[derive(Default)]
pub(crate) struct Stage {
    start: Option<(u64, u32)>,
    no_picture_since: Option<Instant>,
    no_picture: bool,
    surface: Option<Surface>,
    undecided: bool,
    lit_since: Option<Instant>,
    key_at: Option<Instant>,
    in_use: ConsoleUse,
    screen_ready: bool,
    boot_screen: Option<(u64, bool)>,
}

impl Stage {
    pub(crate) fn surface(&self) -> Surface {
        self.surface.unwrap_or(Surface::Console)
    }

    pub(crate) fn watching(&self) -> bool {
        self.undecided
    }

    pub(crate) fn no_picture_for(&self, start: (u64, u32)) -> bool {
        self.start == Some(start) && self.no_picture
    }

    pub(crate) fn console_use(&self) -> ConsoleUse {
        self.in_use
    }

    pub(crate) fn set_use(&mut self, in_use: ConsoleUse) {
        self.in_use = in_use;
    }

    pub(crate) fn key(&mut self, now: Instant) {
        self.key_at = Some(now);
    }

    pub(crate) fn show(&mut self, surface: Surface) {
        self.surface = Some(surface);
        self.undecided = false;
        self.screen_ready = false;
    }

    pub(crate) fn screen_ready_shown(&mut self) {
        self.screen_ready = false;
    }

    pub(crate) fn screen_ready(&self) -> bool {
        self.screen_ready
    }

    fn quiet(&self, now: Instant, timing: StageTiming, waiting: bool) -> bool {
        let keyed = self
            .key_at
            .is_some_and(|at| now.duration_since(at) < timing.key_quiet);
        let u = self.in_use;
        !(u.focused || u.selected || u.scrolled_back || u.waiting || keyed || waiting)
    }

    pub(crate) fn step(&mut self, facts: &Facts, timing: StageTiming, now: Instant) -> bool {
        let before = (self.surface(), self.screen_ready, self.no_picture);
        if !facts.up {
            *self = Stage {
                in_use: self.in_use,
                boot_screen: self.boot_screen,
                ..Stage::default()
            };
            return before != (self.surface(), self.screen_ready, self.no_picture);
        }
        if self.start != Some(facts.start) {
            let reset = self
                .start
                .is_some_and(|(serial, _)| serial == facts.start.0);
            *self = Stage {
                start: Some(facts.start),
                no_picture_since: Some(if reset {
                    now
                } else {
                    facts.started_at.unwrap_or(now)
                }),
                surface: Some(if facts.has_screen && facts.boot_screen {
                    Surface::Screen
                } else {
                    Surface::Console
                }),
                undecided: facts.has_screen && !facts.boot_screen,
                in_use: self.in_use,
                boot_screen: self.boot_screen,
                ..Stage::default()
            };
        }
        if self.undecided {
            if facts.lit {
                let since = *self.lit_since.get_or_insert(now);
                if now.duration_since(since) >= timing.settle {
                    self.undecided = false;
                    if self.quiet(now, timing, facts.waiting) {
                        self.surface = Some(Surface::Screen);
                    } else {
                        self.screen_ready = true;
                    }
                }
            } else {
                self.lit_since = None;
            }
        }
        self.no_picture = facts.running
            && facts.has_screen
            && self.surface() == Surface::Screen
            && !facts.picture_active
            && self.no_picture_since.is_some_and(|since| {
                now.checked_duration_since(since)
                    .zip(timing.no_picture_after)
                    .is_some_and(|(elapsed, after)| elapsed >= after)
            });
        // A held-back switch is offered only while there is still a picture.
        if self.screen_ready && !facts.lit {
            self.screen_ready = false;
        }
        before != (self.surface(), self.screen_ready, self.no_picture)
    }
}

pub(crate) struct Facts {
    pub up: bool,
    pub running: bool,
    pub start: (u64, u32),
    pub started_at: Option<Instant>,
    pub has_screen: bool,
    pub boot_screen: bool,
    pub lit: bool,
    pub picture_active: bool,
    pub waiting: bool,
}

/// Console text that shows the guest is waiting for a person: the firmware's
/// menu and command monitor prompts, and the autoboot line that Esc stops.
pub(crate) fn waiting(tail: &[u8]) -> bool {
    let mut text = Vec::with_capacity(tail.len());
    let mut escape = false;
    for &b in tail {
        match (escape, b) {
            (false, 0x1b) => escape = true,
            (true, 0x40..=0x7e) if b != b'[' => escape = false,
            (true, _) => {}
            (false, b'\r') => {}
            (false, _) => text.push(b),
        }
    }
    let text = String::from_utf8_lossy(&text);
    let last = text.trim_end_matches('\n');
    let line = last.rsplit('\n').next().unwrap_or("");
    line.ends_with("Option? ")
        || line.ends_with(">> ")
        || line.trim_end().ends_with("Starting up the system...")
}

/// Menu and button words: Title Case on macOS by Apple's convention, sentence case elsewhere.
pub fn show_console(platform: Platform) -> &'static str {
    if platform == Platform::Macos {
        "Show Console"
    } else {
        UiString::ShowConsole.text()
    }
}

pub fn show_screen(platform: Platform) -> &'static str {
    if platform == Platform::Macos {
        "Show Screen"
    } else {
        UiString::ShowScreen.text()
    }
}

pub fn console_in_new_window(platform: Platform) -> &'static str {
    if platform == Platform::Macos {
        "Console in New Window"
    } else {
        UiString::ConsoleInNewWindow.text()
    }
}

fn words(surface: Surface, has_screen: bool, platform: Platform) -> (&'static str, String) {
    if !has_screen {
        return (
            show_screen(platform),
            UiString::ThisMachineHasNoScreen.text().into(),
        );
    }
    let (title, help) = match surface {
        Surface::Screen => (show_console(platform), "Show the console"),
        Surface::Console => (show_screen(platform), "Show the screen"),
    };
    let keys = match platform {
        Platform::Macos => "Alt+Cmd+C",
        _ => "Ctrl+Shift+O",
    };
    (title, format!("{help} ({})", display_keys(platform, keys)))
}

pub fn console_panel_title(shown: bool, platform: Platform) -> &'static str {
    match (platform == Platform::Macos, shown) {
        (true, false) => "Show Console Panel",
        (true, true) => "Hide Console Panel",
        (false, false) => "Show console panel",
        (false, true) => "Hide console panel",
    }
}

impl MachineInner {
    fn stage_facts(&self) -> Facts {
        let (phase_allows_picture, session, frames, serial, started_at) = {
            let run = self.run.lock().unwrap();
            (
                run.phase == super::machine::Phase::Idle,
                run.session.clone(),
                run.frames.clone(),
                run.serial,
                run.start_requested_at,
            )
        };
        let state = session.as_ref().map(|s| s.status().state);
        let up = state
            .as_ref()
            .is_some_and(|state| !matches!(state, RunState::Exited { .. }));
        let running = phase_allows_picture && matches!(state, Some(RunState::Running));
        if !up {
            return Facts {
                up,
                running,
                start: (0, 0),
                started_at,
                has_screen: false,
                boot_screen: false,
                lit: false,
                picture_active: false,
                waiting: false,
            };
        }
        let resets =
            session.as_ref().map_or(0, |s| s.resets()) + self.asked_resets.load(Ordering::Acquire);
        let heads = frames
            .as_ref()
            .map_or_else(Vec::new, |frames| frames.heads());
        let picture_active = heads.iter().any(|head| head.active);
        let has_screen = !self.model.lock().unwrap().graphics.is_empty() || !heads.is_empty();
        let boot_screen = has_screen && {
            let stage = self.stage.lock().unwrap();
            match stage.boot_screen {
                Some((run, screen)) if run == serial => screen,
                _ => {
                    drop(stage);
                    let screen = self.boot_console().ok() == Some(BootConsole::Screen);
                    self.stage.lock().unwrap().boot_screen = Some((serial, screen));
                    screen
                }
            }
        };
        // The picture and the console are read only while a decision hangs on them.
        // A start the stage has not seen needs it too, or its first look is blind.
        let start = (serial, resets);
        let need = {
            let stage = self.stage.lock().unwrap();
            stage.undecided || stage.screen_ready || stage.start != Some(start)
        };
        let lit = need
            && frames.is_some_and(|frames| {
                heads
                    .iter()
                    .enumerate()
                    .any(|(i, h)| frames.lit(i).unwrap_or(h.active))
            });
        let waiting = lit && {
            let (_, _, total) = self.console.status();
            waiting(&self.console.read(total.saturating_sub(256), 256).bytes)
        };
        Facts {
            up,
            running,
            start,
            started_at,
            has_screen,
            boot_screen,
            lit,
            picture_active,
            waiting,
        }
    }

    /// The machine file has a graphics pipe, or the engine shows a head.
    fn has_screen(&self) -> bool {
        let piped = !self.model.lock().unwrap().graphics.is_empty();
        piped
            || self
                .run
                .lock()
                .unwrap()
                .frames
                .as_ref()
                .is_some_and(|f| !f.heads().is_empty())
    }

    pub(crate) fn stage_step(&self) -> Surface {
        let _ordered = self.step.lock().unwrap();
        self.step_locked()
    }

    /// A stage step with the `step` lock already held.
    pub(crate) fn step_locked(&self) -> Surface {
        let facts = self.stage_facts();
        let (changed, surface, watching) = {
            let mut stage = self.stage.lock().unwrap();
            let changed = stage.step(&facts, self.shared.timing, Instant::now());
            (changed, stage.surface(), stage.watching())
        };
        self.watch_frames(watching);
        *self.stepped.lock().unwrap() = Some((Instant::now(), surface));
        if changed {
            self.shared.slot.raise(&[super::event::EventKind::State]);
        }
        surface
    }

    /// Keep the picture coming while the stage waits to see it, even with no view.
    fn watch_frames(&self, watching: bool) {
        self.watching.store(watching, Ordering::Release);
        self.apply_visible();
    }

    pub(crate) fn apply_visible(&self) {
        let frames = self.run.lock().unwrap().frames.clone();
        if let Some(frames) = frames {
            frames.set_visible(
                self.app_visible.load(Ordering::Acquire) || self.watching.load(Ordering::Acquire),
            );
        }
    }
}

pub(crate) fn prepare_watch(
    inner: &Arc<MachineInner>,
) -> std::io::Result<std::sync::mpsc::Sender<u64>> {
    #[cfg(test)]
    if inner
        .shared
        .fail_watch_handoff
        .swap(false, Ordering::AcqRel)
    {
        let (send, receive) = std::sync::mpsc::channel();
        drop(receive);
        return Ok(send);
    }
    #[cfg(test)]
    if inner.shared.fail_watch_spawn.swap(false, Ordering::AcqRel) {
        return Err(std::io::Error::other("watcher could not start"));
    }
    let (ready, start) = std::sync::mpsc::channel();
    let weak: Weak<MachineInner> = Arc::downgrade(inner);
    std::thread::Builder::new()
        .name("origami-stage".into())
        .spawn(move || {
            let Ok(serial) = start.recv() else { return };
            loop {
                std::thread::sleep(POLL);
                let Some(inner) = weak.upgrade() else { return };
                if inner.run.lock().unwrap().serial != serial {
                    return;
                }
                inner.stage_step();
                let mut run = inner.run.lock().unwrap();
                if !inner.live(&run) {
                    run.reservation.take();
                    return;
                }
            }
        })?;
    Ok(ready)
}

pub(crate) fn spawn_watch(inner: &Arc<MachineInner>, serial: u64) {
    let weak: Weak<MachineInner> = Arc::downgrade(inner);
    let _ = std::thread::Builder::new()
        .name("origami-stage".into())
        .spawn(move || loop {
            std::thread::sleep(POLL);
            let Some(inner) = weak.upgrade() else { return };
            if inner.run.lock().unwrap().serial != serial {
                return;
            }
            inner.stage_step();
            let run = inner.run.lock().unwrap();
            if !inner.live(&run) {
                return;
            }
        });
}

impl MachineInner {
    pub(crate) fn stage_view(&self, platform: Platform) -> StageView {
        let fresh = self
            .stepped
            .lock()
            .unwrap()
            .filter(|(at, _)| at.elapsed() < self.shared.timing.fresh)
            .map(|(_, surface)| surface);
        let surface = fresh.unwrap_or_else(|| self.stage_step());
        let (screen_ready, has_screen) = {
            let stage = self.stage.lock().unwrap();
            (stage.screen_ready(), self.has_screen())
        };
        let (toggle, tooltip) = words(surface, has_screen, platform);
        StageView {
            surface,
            has_screen,
            screen_ready,
            toggle,
            tooltip,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: StageTiming = StageTiming {
        settle: Duration::from_secs(2),
        no_picture_after: Some(Duration::from_secs(10)),
        key_quiet: Duration::from_secs(5),
        fresh: Duration::ZERO,
    };

    fn facts(lit: bool) -> Facts {
        Facts {
            up: true,
            running: true,
            start: (1, 0),
            started_at: None,
            has_screen: true,
            boot_screen: false,
            lit,
            picture_active: lit,
            waiting: false,
        }
    }

    fn screen_facts(
        start: (u64, u32),
        started_at: Option<Instant>,
        running: bool,
        has_screen: bool,
        picture_active: bool,
    ) -> Facts {
        Facts {
            up: true,
            running,
            start,
            started_at,
            has_screen,
            boot_screen: true,
            lit: picture_active,
            picture_active,
            waiting: false,
        }
    }

    fn no_picture(stage: &Stage) -> bool {
        stage.start.is_some_and(|start| stage.no_picture_for(start))
    }

    fn secs(base: Instant, n: u64) -> Instant {
        base + Duration::from_secs(n)
    }

    #[test]
    fn the_console_comes_first_and_the_screen_follows_two_seconds_of_picture() {
        let t0 = Instant::now();
        let mut stage = Stage::default();
        stage.step(&facts(false), T, t0);
        assert_eq!(stage.surface(), Surface::Console);
        stage.step(&facts(true), T, secs(t0, 1));
        stage.step(&facts(true), T, secs(t0, 2));
        assert_eq!(stage.surface(), Surface::Console, "one second of picture");
        assert!(stage.step(&facts(true), T, secs(t0, 3)));
        assert_eq!(stage.surface(), Surface::Screen);
    }

    #[test]
    fn a_picture_that_goes_dark_starts_the_count_again() {
        let t0 = Instant::now();
        let mut stage = Stage::default();
        stage.step(&facts(true), T, t0);
        stage.step(&facts(false), T, secs(t0, 1));
        stage.step(&facts(true), T, secs(t0, 2));
        stage.step(&facts(true), T, secs(t0, 3));
        assert_eq!(stage.surface(), Surface::Console);
        stage.step(&facts(true), T, secs(t0, 4));
        assert_eq!(stage.surface(), Surface::Screen);
    }

    #[test]
    fn a_console_in_use_holds_the_switch_back_for_good() {
        for hold in [
            ConsoleUse {
                focused: true,
                ..Default::default()
            },
            ConsoleUse {
                selected: true,
                ..Default::default()
            },
            ConsoleUse {
                scrolled_back: true,
                ..Default::default()
            },
            ConsoleUse {
                waiting: true,
                ..Default::default()
            },
        ] {
            let t0 = Instant::now();
            let mut stage = Stage::default();
            stage.set_use(hold);
            stage.step(&facts(true), T, t0);
            stage.step(&facts(true), T, secs(t0, 2));
            assert_eq!(stage.surface(), Surface::Console, "{hold:?}");
            assert!(stage.screen_ready());
            // Released later, it still does not switch by itself.
            stage.set_use(ConsoleUse::default());
            stage.step(&facts(true), T, secs(t0, 30));
            assert_eq!(stage.surface(), Surface::Console);
        }
    }

    #[test]
    fn a_recent_key_holds_the_switch_back_and_an_old_one_does_not() {
        let t0 = Instant::now();
        let mut stage = Stage::default();
        stage.step(&facts(true), T, t0);
        stage.key(secs(t0, 1));
        stage.step(&facts(true), T, secs(t0, 2));
        assert!(stage.screen_ready());

        let mut stage = Stage::default();
        stage.step(&facts(true), T, t0);
        stage.key(t0);
        stage.step(&facts(true), T, secs(t0, 6));
        assert_eq!(stage.surface(), Surface::Screen);
    }

    #[test]
    fn a_held_back_toast_goes_when_the_picture_does_and_a_choice_ends_the_watch() {
        let t0 = Instant::now();
        let mut stage = Stage::default();
        stage.set_use(ConsoleUse {
            focused: true,
            ..Default::default()
        });
        stage.step(&facts(true), T, t0);
        stage.step(&facts(true), T, secs(t0, 2));
        assert!(stage.screen_ready());
        stage.step(&facts(false), T, secs(t0, 3));
        assert!(!stage.screen_ready());

        let mut stage = Stage::default();
        stage.step(&facts(false), T, t0);
        stage.show(Surface::Console);
        stage.step(&facts(true), T, secs(t0, 1));
        stage.step(&facts(true), T, secs(t0, 9));
        assert_eq!(stage.surface(), Surface::Console, "a chosen console stays");
    }

    #[test]
    fn a_new_start_or_a_reset_begins_again_at_the_console() {
        let t0 = Instant::now();
        let mut stage = Stage::default();
        stage.step(&facts(true), T, t0);
        stage.step(&facts(true), T, secs(t0, 3));
        assert_eq!(stage.surface(), Surface::Screen);
        let mut reset = facts(true);
        reset.start = (1, 1);
        stage.step(&reset, T, secs(t0, 4));
        assert_eq!(stage.surface(), Surface::Console);
        let mut screen_first = facts(false);
        screen_first.start = (2, 0);
        screen_first.boot_screen = true;
        stage.step(&screen_first, T, secs(t0, 5));
        assert_eq!(stage.surface(), Surface::Screen);
        let mut blind = facts(false);
        blind.start = (3, 0);
        blind.has_screen = false;
        stage.step(&blind, T, secs(t0, 6));
        assert_eq!(stage.surface(), Surface::Console);
        stage.step(&Facts { up: false, ..blind }, T, secs(t0, 7));
        assert_eq!(stage.start, None);
    }

    #[test]
    fn a_blank_screen_waits_until_the_core_deadline_and_emits_one_transition() {
        let start = Instant::now();
        let facts = screen_facts((1, 0), Some(start), true, true, false);
        let mut stage = Stage::default();

        stage.step(&facts, T, start);
        assert!(!no_picture(&stage));
        stage.step(&facts, T, secs(start, 9));
        assert!(!no_picture(&stage));
        assert!(stage.step(&facts, T, secs(start, 10)));
        assert!(no_picture(&stage));
        assert!(!stage.step(&facts, T, secs(start, 11)));
    }

    #[test]
    fn a_picture_arrival_counts_even_when_its_pixels_are_uniform() {
        let start = Instant::now();
        let mut facts = screen_facts((1, 0), Some(start), true, true, true);
        facts.lit = false;
        let mut stage = Stage::default();

        stage.step(&facts, T, start);
        stage.step(&facts, T, secs(start, 10));
        assert!(!no_picture(&stage));
    }

    #[test]
    fn a_reset_or_new_run_restarts_the_deadline() {
        let start = Instant::now();
        let mut stage = Stage::default();
        let mut facts = screen_facts((1, 0), Some(start), true, true, false);
        stage.step(&facts, T, start);
        stage.step(&facts, T, secs(start, 10));
        assert!(no_picture(&stage));

        let reset = secs(start, 11);
        facts.start = (1, 1);
        stage.step(&facts, T, reset);
        assert!(!no_picture(&stage));
        stage.step(&facts, T, secs(reset, 9));
        assert!(!no_picture(&stage));
        stage.step(&facts, T, secs(reset, 10));
        assert!(no_picture(&stage));

        let next_start = secs(reset, 11);
        facts.start = (2, 0);
        facts.started_at = Some(next_start);
        stage.step(&facts, T, next_start);
        assert!(!no_picture(&stage));
    }

    #[test]
    fn an_unknown_start_time_uses_a_fresh_deadline_and_same_generation_keeps_it() {
        let attached = Instant::now();
        let facts = screen_facts((7, 0), None, true, true, false);
        let mut stage = Stage::default();

        stage.step(&facts, T, attached);
        stage.step(&facts, T, secs(attached, 9));
        assert!(!no_picture(&stage));
        stage.step(&facts, T, secs(attached, 10));
        assert!(no_picture(&stage));
        stage.step(&facts, T, secs(attached, 20));
        assert!(no_picture(&stage));
    }

    #[test]
    fn a_picture_clears_no_picture_and_console_selection_suppresses_it() {
        let start = Instant::now();
        let mut facts = screen_facts((1, 0), Some(start), true, true, false);
        let mut stage = Stage::default();
        stage.step(&facts, T, start);
        stage.step(&facts, T, secs(start, 10));
        assert!(no_picture(&stage));

        facts.picture_active = true;
        facts.lit = true;
        stage.step(&facts, T, secs(start, 11));
        assert!(!no_picture(&stage));

        facts.picture_active = false;
        facts.lit = false;
        stage.show(Surface::Console);
        stage.step(&facts, T, secs(start, 12));
        assert!(!no_picture(&stage));
        stage.show(Surface::Screen);
        stage.step(&facts, T, secs(start, 13));
        assert!(no_picture(&stage));
    }

    #[test]
    fn headless_paused_stopping_and_exited_states_never_show_no_picture() {
        let start = Instant::now();
        let mut facts = screen_facts((1, 0), Some(start), true, false, false);
        let mut stage = Stage::default();
        stage.step(&facts, T, start);
        stage.step(&facts, T, secs(start, 10));
        assert!(!no_picture(&stage));

        facts.has_screen = true;
        facts.running = true;
        stage.show(Surface::Screen);
        stage.step(&facts, T, secs(start, 11));
        assert!(no_picture(&stage));
        facts.running = false;
        stage.step(&facts, T, secs(start, 12));
        assert!(!no_picture(&stage));
        facts.up = false;
        stage.step(&facts, T, secs(start, 13));
        assert!(!no_picture(&stage));
    }

    #[test]
    fn the_firmware_prompts_are_waiting_and_other_output_is_not() {
        assert!(waiting(b"\r\nSystem Maintenance Menu\r\n\r\nOption? "));
        assert!(waiting(b"Command Monitor.\r\n>> "));
        assert!(waiting(
            b"\x1b[0m                           Starting up the system...\r\n"
        ));
        assert!(!waiting(b"Option? 2\r\n\r\nInstalling System Software..."));
        assert!(!waiting(b"IRIX Release 6.5\r\nlogin: "));
    }

    #[test]
    fn the_panel_is_title_case_on_a_mac_and_sentence_case_elsewhere() {
        assert_eq!(
            console_panel_title(false, Platform::Macos),
            "Show Console Panel"
        );
        assert_eq!(
            console_panel_title(true, Platform::Windows),
            "Hide console panel"
        );
        assert_eq!(
            console_panel_title(false, Platform::Linux),
            "Show console panel"
        );
    }

    #[test]
    fn the_toggle_names_what_it_shows_and_a_machine_without_a_screen_says_so() {
        let (title, tip) = words(Surface::Screen, true, Platform::Macos);
        assert_eq!(
            (title, tip.as_str()),
            ("Show Console", "Show the console (⌥⌘C)")
        );
        let (title, tip) = words(Surface::Console, true, Platform::Linux);
        assert_eq!(
            (title, tip.as_str()),
            ("Show screen", "Show the screen (Ctrl+Shift+O)")
        );
        assert_eq!(
            words(Surface::Console, false, Platform::Linux).1,
            "This machine has no screen."
        );
    }
}
