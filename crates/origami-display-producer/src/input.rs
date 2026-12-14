//! Input reports, ownership and bounds (section 13).

use crate::engine::*;
use origami_display_wire::testext::{echo, InputEcho};
use origami_display_wire::wire::{self, ToProducer};

const MAX_REPORT: u32 = 256;
const REL_LIMIT: i64 = 32_767;
/// Motion forwarded per axis, and wheel notches, per window of guest time.
const MOTION_WINDOW_NS: u64 = 10_000_000;
const MOTION_BUDGET: i64 = 4096;
const WHEEL_BUDGET: u32 = 64;

/// What the guest has been sent in the current window. Only a host with a
/// guest clock has limits: without one there is no time to measure them on.
#[derive(Default)]
pub(crate) struct Limits {
    window_ns: u64,
    rel_used: [i64; 2],
    wheel_used: u32,
}

fn is_wheel(button: u32) -> bool {
    matches!(button, 3 | 4 | 7 | 8)
}

impl Engine {
    pub(crate) fn on_input(&mut self, vi: usize, msg: ToProducer) {
        use ToProducer as M;
        match msg {
            M::InputClaim { claim } => return self.claim(vi, claim),
            M::InputReset => {
                if self.owner == Some(self.viewers[vi].id) {
                    self.release_input(vi);
                }
                return;
            }
            _ => {}
        }
        if self.owner != Some(self.viewers[vi].id)
            || self.viewers[vi].features & wire::feat::INPUT == 0
        {
            return;
        }
        match msg {
            M::Key { head, code, down } => {
                if !self.valid_head(head) || !(1..=0x2ff).contains(&code) || down > 1 {
                    return;
                }
                if !self.steer_defer(head, true, code, down) {
                    self.key_apply(vi, head, code, down);
                }
            }
            M::Button { head, button, down } => {
                if !self.valid_head(head) || button > 8 || down > 1 {
                    return;
                }
                if !self.steer_defer(head, false, button, down) {
                    self.button_apply(vi, head, button, down);
                }
            }
            M::Rel { head, dx, dy } => {
                if !self.valid_head(head) {
                    return;
                }
                // Motion that follows a steered move is the user's: the move ends.
                self.steer_cancel(false);
                let v = &mut self.viewers[vi];
                match &mut v.pending_rel {
                    Some((h, x, y)) if *h == head => {
                        *x += dx as i64;
                        *y += dy as i64;
                    }
                    _ => {
                        self.flush_rel(vi);
                        self.viewers[vi].pending_rel = Some((head, dx as i64, dy as i64));
                    }
                }
            }
            M::Abs { head, x, y } => {
                if !self.valid_head(head) {
                    return;
                }
                let hd = &self.heads[head as usize];
                if hd.w == 0 || hd.spec.pointer_mode == wire::POINTER_RELATIVE {
                    return;
                }
                if self.cfg.closed_loop {
                    match self.pointer_mode_for(vi, head) {
                        wire::POINTER_ABSOLUTE => {
                            self.steer_cancel(false);
                            self.abs_apply(vi, head, x, y);
                        }
                        wire::POINTER_STEERED => {
                            self.flush_rel(vi);
                            self.steer_abs(vi, head, x, y);
                        }
                        _ => {}
                    }
                    return;
                }
                self.abs_apply(vi, head, x, y);
            }
            M::Sync { flags, serial } => {
                self.flush_rel(vi);
                self.end_report(vi);
                if flags & 1 != 0 {
                    self.plain(vi, wire::input_ack(serial));
                }
            }
            _ => {}
        }
    }

    fn key_apply(&mut self, vi: usize, head: u32, code: u32, down: u32) {
        self.flush_rel(vi);
        let v = &mut self.viewers[vi];
        if down == 1 {
            v.held_keys.insert((head, code));
        } else {
            v.held_keys.remove(&(head, code));
        }
        self.inject(vi, InputEvent::Key { head, code, down });
        self.counted(vi);
    }

    fn button_apply(&mut self, vi: usize, head: u32, button: u32, down: u32) {
        self.flush_rel(vi);
        // Each button change is a report of its own.
        self.end_report(vi);
        if is_wheel(button) && self.limits_on() {
            self.limits_refill();
            let bit = 1u32 << button;
            let v = &mut self.viewers[vi];
            if down == 1 && self.limits.wheel_used >= WHEEL_BUDGET {
                v.wheel_dropped |= bit;
                return;
            }
            // A press that was dropped takes its release with it.
            if down == 0 && v.wheel_dropped & bit != 0 {
                v.wheel_dropped &= !bit;
                return;
            }
            if down == 1 {
                v.wheel_dropped &= !bit;
                self.limits.wheel_used += 1;
            }
        }
        let v = &mut self.viewers[vi];
        if down == 1 {
            v.held_buttons.insert((head, button));
        } else {
            v.held_buttons.remove(&(head, button));
        }
        self.inject(vi, InputEvent::Button { head, button, down });
        self.viewers[vi].report_events = 1;
        self.end_report(vi);
    }

    fn abs_apply(&mut self, vi: usize, head: u32, x: i32, y: i32) {
        let hd = &self.heads[head as usize];
        let (x, y) = clamp_to_mode(hd.w, hd.h, x, y);
        self.flush_rel(vi);
        self.inject(vi, InputEvent::Abs { head, x, y });
        self.counted(vi);
    }

    /// A key or button the steering queue held back, now let go.
    pub(crate) fn apply_deferred(&mut self, vi: usize, head: u32, key: bool, code: u32, down: u32) {
        if !self.valid_head(head) {
            return;
        }
        if key {
            self.key_apply(vi, head, code, down);
        } else {
            self.button_apply(vi, head, code, down);
        }
    }

    fn limits_on(&mut self) -> bool {
        self.host.guest_ns().is_some()
    }

    fn limits_refill(&mut self) {
        let Some(now) = self.host.guest_ns() else {
            return;
        };
        let l = &mut self.limits;
        if now.wrapping_sub(l.window_ns) >= MOTION_WINDOW_NS || now < l.window_ns {
            *l = Limits {
                window_ns: now,
                ..Default::default()
            };
        }
    }

    /// What of a relative move the window still has room for.
    pub(crate) fn limit_rel(&mut self, dx: i32, dy: i32) -> (i32, i32) {
        if !self.limits_on() {
            return (dx, dy);
        }
        self.limits_refill();
        let mut out = [dx, dy];
        for (axis, v) in out.iter_mut().enumerate() {
            let room = (MOTION_BUDGET - self.limits.rel_used[axis]).max(0);
            let take = i64::from(v.unsigned_abs()).min(room);
            self.limits.rel_used[axis] += take;
            *v = if *v < 0 { -(take as i32) } else { take as i32 };
        }
        (out[0], out[1])
    }

    /// A steering packet: relative motion the loop chose, echoed as kind 6.
    pub(crate) fn inject_steer(&mut self, head: u32, dx: i32, dy: i32) {
        let (dx, dy) = self.limit_rel(dx, dy);
        if dx == 0 && dy == 0 {
            return;
        }
        self.host.inject(&InputEvent::Rel { head, dx, dy });
        self.echo_event(InputEcho {
            head,
            kind: echo::STEERING,
            a: dx,
            b: dy,
            ..Default::default()
        });
    }

    /// The end of a steering packet's report.
    pub(crate) fn inject_sync(&mut self) {
        self.host.inject(&InputEvent::ReportEnd);
        self.echo_event(InputEcho {
            kind: echo::REPORT_END,
            ..Default::default()
        });
    }

    /// The keyboard LEDs the guest shows, sent to every viewer.
    pub fn set_leds(&mut self, leds: u32) {
        if std::mem::replace(&mut self.leds, leds) == leds {
            return;
        }
        for vj in 0..self.viewers.len() {
            if self.viewers[vj].live {
                let owner = self.owner == Some(self.viewers[vj].id);
                self.plain(vj, wire::input_state(owner as u32, leds));
            }
        }
    }

    fn valid_head(&self, head: u32) -> bool {
        self.heads.get(head as usize).is_some_and(|h| h.present)
    }

    fn counted(&mut self, vi: usize) {
        self.viewers[vi].report_events += 1;
        if self.viewers[vi].report_events >= MAX_REPORT {
            self.end_report(vi);
        }
    }

    fn flush_rel(&mut self, vi: usize) {
        if let Some((head, x, y)) = self.viewers[vi].pending_rel.take() {
            let (dx, dy) = (
                x.clamp(-REL_LIMIT, REL_LIMIT) as i32,
                y.clamp(-REL_LIMIT, REL_LIMIT) as i32,
            );
            let (lx, ly) = self.limit_rel(dx, dy);
            if (lx, ly) == (0, 0) && (dx, dy) != (0, 0) {
                return;
            }
            self.inject(
                vi,
                InputEvent::Rel {
                    head,
                    dx: lx,
                    dy: ly,
                },
            );
            self.counted(vi);
        }
    }

    fn end_report(&mut self, vi: usize) {
        if std::mem::take(&mut self.viewers[vi].report_events) > 0 {
            self.inject(vi, InputEvent::ReportEnd);
        }
    }

    /// Hand one event to the host and echo it to test viewers.
    fn inject(&mut self, _from: usize, ev: InputEvent) {
        self.host.inject(&ev);
        let mut e = InputEcho::default();
        match ev {
            InputEvent::Key { head, code, down } => {
                (e.head, e.kind, e.code, e.a) = (head, echo::KEY, code, down as i32)
            }
            InputEvent::Button { head, button, down } => {
                (e.head, e.kind, e.code, e.a) = (head, echo::BUTTON, button, down as i32)
            }
            InputEvent::Rel { head, dx, dy } => {
                (e.head, e.kind, e.a, e.b) = (head, echo::REL, dx, dy)
            }
            InputEvent::Abs { head, x, y } => (e.head, e.kind, e.a, e.b) = (head, echo::ABS, x, y),
            InputEvent::ReportEnd => e.kind = echo::REPORT_END,
        }
        self.echo_event(e);
    }

    /// Number an input echo and send it to test viewers.
    fn echo_event(&mut self, mut e: InputEcho) {
        self.echo_seq += 1;
        e.seq = self.echo_seq;
        for vj in 0..self.viewers.len() {
            if let Some(ix) = self.viewers[vj]
                .test_index
                .filter(|_| self.viewers[vj].live)
            {
                self.plain(vj, e.encode(ix));
            }
        }
    }

    /// End the viewer's reports and release everything it holds down.
    pub(crate) fn release_input(&mut self, vi: usize) {
        self.viewers[vi].wheel_dropped = 0;
        if self.owner == Some(self.viewers[vi].id) {
            self.steer_cancel(true);
        }
        self.flush_rel(vi);
        let keys: Vec<(u32, u32)> = std::mem::take(&mut self.viewers[vi].held_keys)
            .into_iter()
            .collect();
        let buttons: Vec<(u32, u32)> = std::mem::take(&mut self.viewers[vi].held_buttons)
            .into_iter()
            .collect();
        for (head, code) in keys {
            self.inject(
                vi,
                InputEvent::Key {
                    head,
                    code,
                    down: 0,
                },
            );
            self.viewers[vi].report_events += 1;
        }
        for (head, button) in buttons {
            self.inject(
                vi,
                InputEvent::Button {
                    head,
                    button,
                    down: 0,
                },
            );
            self.viewers[vi].report_events += 1;
        }
        self.end_report(vi);
    }

    fn claim(&mut self, vi: usize, claim: bool) {
        let id = self.viewers[vi].id;
        if self.viewers[vi].features & wire::feat::INPUT == 0 {
            return;
        }
        let prev = self.owner;
        if claim && prev != Some(id) {
            if let Some(pi) = prev.and_then(|p| self.viewer_index(p)) {
                self.release_input(pi);
            }
            self.owner = Some(id);
        } else if !claim && prev == Some(id) {
            self.release_input(vi);
            self.owner = None;
        } else {
            return;
        }
        for vj in [
            prev.and_then(|p| self.viewer_index(p)),
            self.viewer_index(id),
        ]
        .into_iter()
        .flatten()
        {
            let owner = self.owner == Some(self.viewers[vj].id);
            self.plain(vj, wire::input_state(owner as u32, self.leds));
        }
    }
}

/// `(x, y)` clamped into a `w` by `h` mode; a side of zero pins to 0 instead of panicking.
pub(crate) fn clamp_to_mode(w: u32, h: u32, x: i32, y: i32) -> (i32, i32) {
    let top = |side: u32| (side as i32 - 1).max(0);
    (x.clamp(0, top(w)), y.clamp(0, top(h)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, HeadSpec, Producer};
    use origami_display_wire::sys::{AsSock, UnixStream};
    use origami_display_wire::transport::Reader;
    use origami_display_wire::wire::{Hello, ToViewer};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_mode_with_a_zero_side_clamps_without_panicking() {
        assert_eq!(clamp_to_mode(100, 0, 50, 7), (50, 0));
        assert_eq!(clamp_to_mode(0, 100, 50, 7), (0, 7));
        assert_eq!(clamp_to_mode(100, 50, -3, 99), (0, 49));
    }

    /// A host with a guest clock the test sets, recording what reaches the guest.
    struct Guest {
        ns: Arc<AtomicU64>,
        events: Arc<Mutex<Vec<InputEvent>>>,
    }

    impl Host for Guest {
        fn guest_ns(&mut self) -> Option<u64> {
            Some(self.ns.load(Ordering::SeqCst))
        }
        fn inject(&mut self, ev: &InputEvent) {
            self.events.lock().unwrap().push(ev.clone());
        }
    }

    struct Rig {
        e: Engine,
        ns: Arc<AtomicU64>,
        events: Arc<Mutex<Vec<InputEvent>>>,
        viewer: UnixStream,
        reader: Reader,
    }

    impl Rig {
        fn new(features: u32) -> Rig {
            let ns = Arc::new(AtomicU64::new(1_000_000_000));
            let events: Arc<Mutex<Vec<InputEvent>>> = Arc::default();
            let host = Guest {
                ns: ns.clone(),
                events: events.clone(),
            };
            let mut e = Engine::new(
                Config::default(),
                Box::new(host),
                Producer::waker().unwrap(),
            )
            .unwrap();
            e.add_head(HeadSpec {
                width: 64,
                height: 8,
                pull: false,
                ..HeadSpec::default()
            })
            .unwrap();
            let (viewer, producer) = UnixStream::pair().unwrap();
            e.accept(producer);
            let hello = Hello {
                major: wire::MAJOR,
                minor: wire::MINOR,
                features,
                name: "unit".into(),
                storage: [wire::STORAGE_SHM, 0, 0, 0, 0, 0, 0, 0],
                credit: 1,
                max_width: 4096,
                max_height: 4096,
                prev_viewer_id: 0,
                max_slot_bytes: 0,
                prev_handles_taken: 0,
                prev_session_id: 0,
                offers: vec![],
            };
            let mut r = Rig {
                e,
                ns,
                events,
                viewer,
                reader: Reader::new(),
            };
            r.send(&hello.encode());
            r
        }

        fn send(&mut self, m: &[u8]) {
            (&self.viewer).write_all(m).unwrap();
            self.e.on_readable(0);
        }

        fn injected(&self) -> Vec<InputEvent> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| !matches!(e, InputEvent::ReportEnd))
                .cloned()
                .collect()
        }

        /// What the producer has sent so far, decoded.
        fn received(&mut self) -> Vec<ToViewer> {
            self.e.flush(0);
            self.viewer.set_nonblocking(true).unwrap();
            while self.reader.fill(self.viewer.sock()).is_ok_and(|n| n > 0) {}
            let mut out = vec![];
            while let Ok(Some((m, _))) = self
                .reader
                .next_with(|h, m, fd| (ToViewer::decode(h, m).unwrap(), fd))
            {
                out.push(m);
            }
            out
        }
    }

    #[test]
    fn motion_past_4096_counts_in_10_ms_of_guest_time_is_cut_and_comes_back_with_the_clock() {
        let mut r = Rig::new(wire::feat::INPUT);
        r.send(&wire::rel(0, 10_000, -10_000));
        r.send(&wire::key(0, 30, 1));
        r.send(&wire::rel(0, 5, 5));
        r.send(&wire::key(0, 30, 0));
        let rel: Vec<_> = r
            .injected()
            .into_iter()
            .filter_map(|e| match e {
                InputEvent::Rel { dx, dy, .. } => Some((dx, dy)),
                _ => None,
            })
            .collect();
        assert_eq!(
            rel,
            vec![(4096, -4096)],
            "the second move found the window spent"
        );
        r.ns.fetch_add(11_000_000, Ordering::SeqCst);
        r.send(&wire::rel(0, 7, 0));
        r.send(&wire::key(0, 31, 1));
        assert!(r.injected().contains(&InputEvent::Rel {
            head: 0,
            dx: 7,
            dy: 0
        }));
    }

    #[test]
    fn a_wheel_press_past_64_in_a_window_is_dropped_with_its_release() {
        let mut r = Rig::new(wire::feat::INPUT);
        for _ in 0..66 {
            r.send(&wire::button(0, 3, 1));
            r.send(&wire::button(0, 3, 0));
        }
        let presses = r
            .injected()
            .iter()
            .filter(|e| matches!(e, InputEvent::Button { down: 1, .. }))
            .count();
        let releases = r
            .injected()
            .iter()
            .filter(|e| matches!(e, InputEvent::Button { down: 0, .. }))
            .count();
        assert_eq!((presses, releases), (64, 64));
    }

    #[test]
    fn a_host_without_a_guest_clock_has_no_limits() {
        struct NoClock(Arc<Mutex<Vec<InputEvent>>>);
        impl Host for NoClock {
            fn inject(&mut self, ev: &InputEvent) {
                self.0.lock().unwrap().push(ev.clone());
            }
        }
        let events: Arc<Mutex<Vec<InputEvent>>> = Arc::default();
        let mut e = Engine::new(
            Config::default(),
            Box::new(NoClock(events.clone())),
            Producer::waker().unwrap(),
        )
        .unwrap();
        e.add_head(HeadSpec::default()).unwrap();
        assert_eq!(e.limit_rel(30_000, -30_000), (30_000, -30_000));
        assert_eq!(e.limit_rel(30_000, -30_000), (30_000, -30_000));
    }

    #[test]
    fn a_change_of_leds_goes_to_every_viewer_once() {
        let mut r = Rig::new(wire::feat::INPUT | wire::feat::LEDS);
        r.e.set_leds(5);
        let leds: Vec<u32> = r
            .received()
            .into_iter()
            .filter_map(|m| match m {
                ToViewer::InputState { leds, .. } => Some(leds),
                _ => None,
            })
            .collect();
        assert_eq!(leds, vec![0, 5], "the join, then the change");
        r.e.set_leds(5);
        assert!(
            !r.received()
                .iter()
                .any(|m| matches!(m, ToViewer::InputState { .. })),
            "an unchanged state is not sent again"
        );
    }
}
