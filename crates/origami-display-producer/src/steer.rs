//! The closed pointer-steering loop: an absolute position turned into relative
//! motion by watching the guest's cursor, one packet in flight at a time and a
//! gain measured afresh for every step. Runs on guest time, so a host with a
//! guest clock and `Config::closed_loop` has it; the viewer's `ABS` on a
//! steered head then ends in `STEER_DONE` rather than an absolute injection.

use crate::engine::*;
use origami_display_wire::wire;
use std::collections::HashMap;

/// Steps a target gets before the producer gives up on reaching it exactly.
const ABS_MAX_STEPS: u32 = 32;
/// A target not reached in this long of guest time is stale.
const ABS_TTL_MS: i64 = 2000;
/// A step the guest has not answered in this long moved nothing.
const ABS_ANSWER_MS: i64 = 250;
/// A cursor quiet this long after its first move has finished the step.
const ABS_SETTLE_MS: i64 = 40;
const ABS_HELD_STEPS: u32 = 2;
const GAIN_MIN: f64 = 1.0 / 16.0;
const GAIN_MAX: f64 = 16.0;
/// A PS/2 packet carries at most 127 counts; one step is one packet.
const STEP_MAX: i32 = 127;
const LEAD_QUIET_MS: i64 = 50;
const LEAD_MAX: f64 = 200.0;
/// How much of the distance the pointer covers in a step's time to aim ahead.
const LEAD_GAIN: f64 = 0.6;
/// A queued click waits no longer than this for a pointer that keeps moving.
const DEFER_MS: i64 = 150;
const QUEUE_MAX: usize = 64;

/// `STEER_DONE` reasons.
pub mod reason {
    pub const TARGET: u32 = 1;
    pub const CLOSE: u32 = 2;
    pub const LIMIT: u32 = 3;
    pub const CANCEL: u32 = 4;
}

#[derive(Clone, Copy, Default)]
struct Axis {
    target: i32,
    /// The cursor when the last step went out.
    from: i32,
    err: i32,
    /// This step, in counts.
    sent: i32,
    /// The last step that was not 0.
    last: i32,
    /// Pixels a count moved on the last step.
    gain: f64,
    /// Below every step that overshot.
    limit: i32,
    held: u32,
    moved_target: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Deferred {
    head: u32,
    key: bool,
    code: u32,
    down: u32,
}

#[derive(Default)]
pub(crate) struct Steer {
    pending: bool,
    answered: bool,
    /// The viewer whose move is in flight, by id.
    viewer: u32,
    head: u32,
    steps: u32,
    ax: [Axis; 2],
    deadline: i64,
    timer: Option<i64>,
    ev_ms: i64,
    ev_x: i32,
    ev_y: i32,
    vel: [f64; 2],
    step_ms: i64,
    cycle_ms: f64,
    cursor_head: Option<u32>,
    /// Where the pointer last was per head, for a cursor that is elsewhere.
    host_pos: HashMap<u32, (i32, i32)>,
    queue: Vec<Deferred>,
    queue_since: i64,
    queue_timer: Option<i64>,
    /// A test has stopped the clock here, in ms.
    clock: Option<i64>,
}

impl Engine {
    /// Blocks in the state region, one per head the producer has room for.
    pub(crate) fn steer_heads(&self) -> u32 {
        self.cfg.head_capacity.min(wire::FEEDBACK_HEADS as u32)
    }

    /// The pointer mode viewer `vi` is told for head `h`. With the closed loop
    /// it follows the viewer: an absolute head stays so, a head whose source
    /// reports the guest's cursor is steered for a viewer that took the
    /// extension, and any other is relative.
    pub(crate) fn pointer_mode_for(&self, vi: usize, h: u32) -> u32 {
        let hd = &self.heads[h as usize];
        if !self.cfg.closed_loop || hd.spec.pointer_mode == wire::POINTER_ABSOLUTE {
            return hd.spec.pointer_mode;
        }
        if self.viewers[vi].steers && hd.steerable {
            wire::POINTER_STEERED
        } else {
            wire::POINTER_RELATIVE
        }
    }

    /// The source reports where the guest drew its cursor, so `ABS` can steer.
    /// A viewer on steering version 2 is told again.
    pub fn set_steerable(&mut self, h: u32, steerable: bool) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if std::mem::replace(&mut hd.steerable, steerable) == steerable || !hd.present {
            return;
        }
        for vi in 0..self.viewers.len() {
            let v = &self.viewers[vi];
            if v.live && v.steers && v.steer_ver > 1 && v.heads.len() > h as usize {
                self.send_head(vi, h);
            }
        }
    }

    /// The guest's pointer device changed kind. Every viewer is told in a new `HEAD`, which is not
    /// a mode change, and a move that is no longer steered ends.
    pub fn set_pointer_mode(&mut self, h: u32, mode: u32) {
        let mode = if mode == 0 {
            wire::POINTER_ABSOLUTE
        } else {
            mode
        };
        if !(wire::POINTER_ABSOLUTE..=wire::POINTER_STEERED).contains(&mode) {
            return;
        }
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if !hd.present || hd.spec.pointer_mode == mode {
            return;
        }
        hd.spec.pointer_mode = mode;
        hd.steerable |= mode == wire::POINTER_STEERED;
        for vi in 0..self.viewers.len() {
            if self.viewers[vi].live && self.viewers[vi].heads.len() > h as usize {
                self.send_head(vi, h);
            }
        }
        let owner = self.owner.and_then(|id| self.viewer_index(id));
        if owner.is_some_and(|vi| self.pointer_mode_for(vi, h) != wire::POINTER_STEERED) {
            self.steer_head_changed(h);
        }
    }

    fn guest_ms(&mut self) -> i64 {
        if let Some(t) = self.steer.clock {
            return t;
        }
        (self.host.guest_ns().unwrap_or_else(now_ns) / 1_000_000) as i64
    }

    /// A steered move or a held click is waiting on guest time: the socket
    /// thread wakes the host often enough to notice it pass.
    pub(crate) fn has_guest_timers(&self) -> bool {
        self.steer.timer.is_some() || self.steer.queue_timer.is_some()
    }

    /// Test control: stop the steering clock where it is, or let it run again.
    pub(crate) fn freeze_clock(&mut self, stop: bool) -> u32 {
        if !self.cfg.closed_loop {
            return 1;
        }
        self.steer.clock = stop.then(|| self.guest_ms());
        0
    }

    /// Test control: move the stopped clock on by `ms` and run what is due.
    pub(crate) fn step_clock(&mut self, ms: u32) -> u32 {
        let Some(t) = self.steer.clock else {
            return 1;
        };
        self.steer.clock = Some(t + i64::from(ms));
        self.tick_guest();
        0
    }

    /// Run the steering timers that guest time has passed.
    pub fn tick_guest(&mut self) {
        if !self.cfg.closed_loop {
            return;
        }
        let now = self.guest_ms();
        if self.steer.timer.is_some_and(|t| t <= now) {
            self.steer.timer = None;
            self.abs_timer();
        }
        if self.steer.queue_timer.is_some_and(|t| t <= now) {
            self.queue_flush();
        }
    }

    /// The steering block: where the guest drew its cursor and whether a move is on.
    pub(crate) fn block_write(&self, h: u32) {
        let Some(hd) = self.heads.get(h as usize) else {
            return;
        };
        if !self.cfg.steering || h >= self.steer_heads() {
            return;
        }
        let b = self.steer_offset + h as usize * wire::STEER_BLOCK_BYTES;
        let moving = self.steer.pending && self.steer.head == h;
        let kind = if hd.steerable { hd.fb.0 } else { 0 };
        let (x, y) = (hd.fb.1, hd.fb.2);
        self.seqlock_write(b, |st| {
            let m = &st.map;
            m.store32(b + 4, kind, std::sync::atomic::Ordering::Relaxed);
            m.store32(b + 8, x as u32, std::sync::atomic::Ordering::Relaxed);
            m.store32(b + 12, y as u32, std::sync::atomic::Ordering::Relaxed);
            m.store32(b + 16, moving as u32, std::sync::atomic::Ordering::Relaxed);
        });
    }

    /// Where the guest drew its cursor on `head`: kind 1 a hot spot, 2 the
    /// glyph's corner, 0 none. With the closed loop it also answers a step.
    pub fn guest_cursor(&mut self, head: u32, kind: u32, x: i32, y: i32) {
        if !self.cfg.closed_loop {
            return self.steer(head, kind, x, y);
        }
        let Some(hd) = self.heads.get_mut(head as usize) else {
            return;
        };
        hd.fb = (kind, x, y);
        if hd.present {
            self.steer_cursor_moved(head);
        }
    }

    /// A step is answered when the cursor leaves its place, done once still.
    pub(crate) fn steer_cursor_moved(&mut self, h: u32) {
        let hd = &self.heads[h as usize];
        if hd.cursor.flags != 0 || hd.fb.0 == 2 {
            self.steer.cursor_head = Some(h);
        }
        let (fx, fy) = (hd.fb.1, hd.fb.2);
        self.block_write(h);
        if !self.steer.pending || h != self.steer.head {
            return;
        }
        if !self.steer.answered {
            if fx == self.steer.ax[0].from && fy == self.steer.ax[1].from {
                return;
            }
            self.steer.answered = true;
        }
        let at = (self.guest_ms() + ABS_SETTLE_MS).min(self.steer.deadline);
        self.steer.timer = Some(at);
    }

    fn done_send(&mut self, reason: u32) {
        let Some(vi) = self.viewer_index(self.steer.viewer) else {
            return;
        };
        let v = &self.viewers[vi];
        if v.closing.is_some() || !v.steers {
            return;
        }
        let Some(hd) = self.heads.get(self.steer.head as usize) else {
            return;
        };
        let msg = wire::steer_done(v.steer_idx, self.steer.head, reason, hd.fb.1, hd.fb.2);
        self.plain(vi, msg);
    }

    fn abs_stop(&mut self, reason: u32, flush: bool) {
        if !self.steer.pending {
            return;
        }
        self.steer.pending = false;
        self.steer.timer = None;
        self.block_write(self.steer.head);
        self.done_send(reason);
        if flush {
            self.queue_flush();
        } else {
            self.queue_drop();
        }
    }

    /// Cancel a move (reason 4). What waited goes in order, or is dropped.
    pub(crate) fn steer_cancel(&mut self, drop_queue: bool) {
        if !self.cfg.closed_loop {
            return;
        }
        self.abs_stop(reason::CANCEL, !drop_queue);
        if drop_queue {
            self.queue_drop();
        }
    }

    /// The head's mode changed or the head went: a move on it ends.
    pub(crate) fn steer_head_changed(&mut self, h: u32) {
        if self.steer.pending && self.steer.head == h {
            self.abs_stop(reason::CANCEL, true);
        }
    }

    // --- the click queue ---

    fn queue_flush(&mut self) {
        let queued = std::mem::take(&mut self.steer.queue);
        self.steer.queue_timer = None;
        let Some(vi) = self.owner.and_then(|id| self.viewer_index(id)) else {
            return;
        };
        for d in queued {
            self.apply_deferred(vi, d.head, d.key, d.code, d.down);
        }
    }

    fn queue_drop(&mut self) {
        self.steer.queue.clear();
        self.steer.queue_timer = None;
    }

    /// A button during a move waits, and everything after it: order is kept.
    pub(crate) fn steer_defer(&mut self, head: u32, key: bool, code: u32, down: u32) -> bool {
        if !self.cfg.closed_loop {
            return false;
        }
        if self.steer.queue.is_empty() && (key || !self.steer.pending) {
            return false;
        }
        if self.steer.queue.len() == QUEUE_MAX {
            self.queue_flush();
        }
        if self.steer.queue.is_empty() {
            self.steer.queue_since = self.guest_ms();
            self.steer.queue_timer = Some(self.steer.queue_since + DEFER_MS);
        }
        self.steer.queue.push(Deferred {
            head,
            key,
            code,
            down,
        });
        true
    }

    // --- the loop ---

    fn axis_aim(&mut self, i: usize, lead_on: bool) -> i32 {
        let s = &self.steer;
        let a = &s.ax[i];
        let (held, target, ev_ms, vel, cycle) = (a.held, a.target, s.ev_ms, s.vel[i], s.cycle_ms);
        if !lead_on || held != 0 || self.guest_ms() - ev_ms > LEAD_QUIET_MS {
            return target;
        }
        let lead = (vel * cycle * LEAD_GAIN).clamp(-LEAD_MAX, LEAD_MAX);
        target + lead.round() as i32
    }

    fn note_target(&mut self, x: i32, y: i32, first: bool) {
        let now = self.guest_ms();
        let st = &mut self.steer;
        let dt = now - st.ev_ms;
        let (t, p) = ([x, y], [st.ev_x, st.ev_y]);
        if first || dt > LEAD_QUIET_MS {
            st.vel = [0.0; 2];
        } else if dt >= 4 {
            for i in 0..2 {
                st.vel[i] = 0.5 * st.vel[i] + 0.5 * f64::from(t[i] - p[i]) / dt as f64;
            }
        } else {
            return;
        }
        st.ev_ms = now;
        st.ev_x = x;
        st.ev_y = y;
    }

    fn axis_step(a: &Axis) -> i32 {
        if a.err == 0 || a.held >= ABS_HELD_STEPS {
            return 0;
        }
        let mut v = (f64::from(a.err.abs()) / a.gain - 0.5).ceil() as i32;
        if v < 1 {
            if a.last.abs() == 1 {
                // One count moves over twice the error: as close as it gets.
                return 0;
            }
            v = 1;
        }
        v = v.min(a.limit);
        if a.err > 0 {
            v
        } else {
            -v
        }
    }

    fn axis_learn(a: &mut Axis, moved: i32) {
        // A move of nothing or against the step teaches nothing.
        if a.sent == 0 {
            return;
        }
        a.held = if moved != 0 { 0 } else { a.held + 1 };
        if moved == 0 || (moved > 0) != (a.sent > 0) {
            return;
        }
        a.gain = (f64::from(moved) / f64::from(a.sent)).clamp(GAIN_MIN, GAIN_MAX);
        if !a.moved_target && moved.abs() > a.err.abs() {
            // Past the target: never send that many counts again.
            a.limit = 1.max(a.limit.min(a.sent.abs() - 1));
        }
    }

    /// One step toward the target; false once the move has ended.
    fn abs_step(&mut self) -> bool {
        let h = self.steer.head;
        let Some(hd) = self.heads.get(h as usize).filter(|x| x.present) else {
            self.abs_stop(reason::LIMIT, true);
            return false;
        };
        let c = [hd.fb.1, hd.fb.2];
        if self.steer.steps >= ABS_MAX_STEPS || self.guest_ms() >= self.steer.deadline {
            self.abs_stop(reason::LIMIT, true);
            return false;
        }
        let mut dx = [0i32; 2];
        let mut queued = false;
        // A step with nowhere to go ahead of the pointer is tried at the target.
        for pass in 0..2 {
            if queued {
                break;
            }
            for i in 0..2 {
                let aim = self.axis_aim(i, pass == 0);
                let a = &mut self.steer.ax[i];
                a.from = c[i];
                a.err = aim - c[i];
                a.sent = Self::axis_step(a);
                if a.sent != 0 {
                    a.last = a.sent;
                    dx[i] = a.sent;
                    queued = true;
                }
            }
        }
        for a in &mut self.steer.ax {
            a.moved_target = false;
        }
        if !queued {
            let r = if self.steer.ax[0].err != 0 || self.steer.ax[1].err != 0 {
                reason::CLOSE
            } else {
                reason::TARGET
            };
            self.abs_stop(r, true);
            return false;
        }
        self.inject_steer(h, dx[0], dx[1]);
        self.steer.steps += 1;
        self.steer.answered = false;
        let now = self.guest_ms();
        if self.steer.step_ms != 0 {
            let took = (now - self.steer.step_ms) as f64;
            self.steer.cycle_ms = 0.7 * self.steer.cycle_ms + 0.3 * took.min(150.0);
        }
        self.steer.step_ms = now;
        self.steer.timer = Some(now + ABS_ANSWER_MS);
        true
    }

    fn abs_timer(&mut self) {
        if !self.steer.pending {
            return;
        }
        let h = self.steer.head;
        let present = self.heads.get(h as usize).is_some_and(|x| x.present);
        if !self.steer.answered || !present {
            self.abs_stop(reason::LIMIT, true);
            return;
        }
        let fb = self.heads[h as usize].fb;
        let (from0, from1) = (self.steer.ax[0].from, self.steer.ax[1].from);
        Self::axis_learn(&mut self.steer.ax[0], fb.1 - from0);
        Self::axis_learn(&mut self.steer.ax[1], fb.2 - from1);
        let now = self.guest_ms();
        if !self.steer.queue.is_empty() && now - self.steer.queue_since >= DEFER_MS {
            self.queue_flush();
        }
        if self.abs_step() {
            self.inject_sync();
        }
    }

    fn retarget(&mut self, x: i32, y: i32) {
        let now = self.guest_ms();
        for (a, t) in self.steer.ax.iter_mut().zip([x, y]) {
            if a.target != t {
                a.target = t;
                a.limit = STEP_MAX;
                a.held = 0;
                a.moved_target = true;
            }
        }
        self.steer.steps = 0;
        self.steer.deadline = now + ABS_TTL_MS;
    }

    /// The viewer `vi` wants the pointer at `(x, y)` on head `h`.
    pub(crate) fn steer_abs(&mut self, vi: usize, h: u32, x: i32, y: i32) {
        let hd = &self.heads[h as usize];
        let (x, y) = crate::input::clamp_to_mode(hd.w, hd.h, x, y);
        self.steer.viewer = self.viewers[vi].id;
        if self.steer.cursor_head.is_some_and(|c| c != h) {
            // Cursor on another head: no target to close on, move by delta.
            if self.steer.pending {
                self.abs_stop(reason::CANCEL, true);
            }
            let mut queued = false;
            if let Some(&(px, py)) = self.steer.host_pos.get(&h) {
                let (dx, dy) = (x - px, y - py);
                if dx != 0 || dy != 0 {
                    self.inject_steer(h, dx, dy);
                    queued = true;
                }
            }
            self.steer.host_pos.insert(h, (x, y));
            if queued {
                self.inject_sync();
            }
            return;
        }
        if self.steer.pending && self.steer.head != h {
            self.abs_stop(reason::CANCEL, true);
        }
        if self.steer.pending {
            self.note_target(x, y, false);
            self.retarget(x, y);
        } else {
            self.note_target(x, y, true);
            let now = self.guest_ms();
            let st = &mut self.steer;
            st.step_ms = 0;
            if st.cycle_ms < 20.0 {
                st.cycle_ms = 60.0;
            }
            st.pending = true;
            st.answered = false;
            st.head = h;
            st.steps = 0;
            let fresh = |target| Axis {
                target,
                gain: 1.0,
                limit: STEP_MAX,
                ..Default::default()
            };
            st.ax = [fresh(x), fresh(y)];
            st.deadline = now + ABS_TTL_MS;
            self.block_write(h);
            if self.abs_step() {
                self.inject_sync();
            }
        }
        self.steer.host_pos.insert(h, (x, y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis(err: i32, gain: f64) -> Axis {
        Axis {
            err,
            gain,
            limit: STEP_MAX,
            ..Default::default()
        }
    }

    #[test]
    fn a_step_is_the_error_over_the_gain_rounded_and_capped() {
        assert_eq!(Engine::axis_step(&axis(10, 1.0)), 10);
        assert_eq!(Engine::axis_step(&axis(-10, 2.0)), -5);
        assert_eq!(Engine::axis_step(&axis(1000, 1.0)), STEP_MAX);
        assert_eq!(Engine::axis_step(&axis(0, 1.0)), 0);
    }

    #[test]
    fn an_axis_stops_when_one_count_overshoots() {
        let mut a = axis(1, 4.0);
        a.last = 1;
        assert_eq!(Engine::axis_step(&a), 0);
    }

    #[test]
    fn a_step_that_overshot_lowers_the_limit_and_a_stuck_axis_gives_up() {
        let mut a = axis(5, 1.0);
        a.sent = 20;
        Engine::axis_learn(&mut a, 20);
        assert_eq!(a.limit, 19);
        assert!((a.gain - 1.0).abs() < f64::EPSILON);
        let mut b = axis(5, 1.0);
        b.sent = 5;
        Engine::axis_learn(&mut b, 0);
        Engine::axis_learn(&mut b, 0);
        assert_eq!(Engine::axis_step(&b), 0, "two steps that moved nothing");
    }
}
