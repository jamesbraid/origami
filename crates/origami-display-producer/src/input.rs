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
        let (x, y) = (x.clamp(0, hd.w as i32 - 1), y.clamp(0, hd.h as i32 - 1));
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
