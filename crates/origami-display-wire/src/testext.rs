//! The `qemu.test` extension, version 1: the conformance suite's stimulus,
//! control, statistics and input echo, and the deterministic test pictures.

use super::wire::{ext_type, Out, Rd, WireError};

pub const NAME: &str = "qemu.test";
pub const VERSION: u16 = 1;

pub const STIMULUS: u8 = 0x01;
pub const INPUT_ECHO: u8 = 0x02;
pub const STATS_REQUEST: u8 = 0x03;
pub const STATS: u8 = 0x04;
pub const CONTROL: u8 = 0x05;
pub const CONTROL_DONE: u8 = 0x06;

pub mod kind {
    pub const PATTERN: u32 = 1;
    pub const CURSOR_MOVE: u32 = 2;
    pub const CURSOR_IMAGE: u32 = 3;
    pub const MODE: u32 = 4;
    pub const HEAD: u32 = 5;
    // 6 is unassigned in the pinned QEMU.
    /// `arg` 1: the board's GPU is still opening; 0: it opened.
    pub const GPU_WAIT: u32 = 7;
    /// `arg` 1: the head carries 10 bits per channel; 0: 8 again.
    pub const WIDE: u32 = 8;
    /// The producer learns its GPU's identity; `arg` 0 gives a full one.
    pub const GPU_ADAPTER: u32 = 9;
    /// `arg` 1: the head can lend GPU images; 0: it cannot.
    pub const LEND: u32 = 10;
    /// `arg`: the head's pointer mode as the guest's device now has it (1, 2 or 3).
    pub const POINTER_MODE: u32 = 11;
}

/// What a host offers beyond the base contract, as the accept's optional payload (a
/// `u32`). No payload means everything, as the pinned QEMU device sends.
pub mod offers {
    /// 10-bit pictures (`XB30`).
    pub const WIDE: u32 = 1;
    /// The closed pointer-steering loop: steering version 2.
    pub const STEERING_LOOP: u32 = 2;
    /// A board GPU the producer can compose into GPU images.
    pub const BOARD_GPU: u32 = 4;
    pub const ALL: u32 = WIDE | STEERING_LOOP | BOARD_GPU;

    /// A payload shorter than four bytes is malformed and offers nothing.
    pub fn decode(payload: &[u8]) -> u32 {
        if payload.is_empty() {
            return ALL;
        }
        payload
            .first_chunk::<4>()
            .map_or(0, |b| u32::from_le_bytes(*b))
    }
}

pub mod pattern {
    pub const SOLID: u32 = 1;
    pub const BAR: u32 = 2;
    pub const LINES: u32 = 3;
}

/// `CONTROL` operations.
pub mod op {
    pub const HOLD_SAMPLE: u32 = 1;
    pub const RELEASE_SAMPLE: u32 = 2;
    pub const RETIRE_QUEUED: u32 = 3;
    pub const DELAYED_MARK: u32 = 4;
    pub const HOLD_WRITES: u32 = 5;
    pub const RESUME_WRITES: u32 = 6;
    /// Android builds only: hold the threads that fill hardware buffers.
    pub const HOLD_AHB_WORKERS: u32 = 7;
    pub const RELEASE_AHB_WORKERS: u32 = 8;
    /// `arg` 1: apply the Android viewer rules on any host.
    pub const GPU_STRICT: u32 = 9;
    /// The head's GPU images could not be filled, as a worker reports.
    pub const GPU_FAILED: u32 = 10;
    /// `arg` 1: the next GPU buffer the producer makes fails; 0: it works again.
    pub const GPU_ALLOC_FAILS: u32 = 11;
    /// `arg` 1: a GPU kind's handle cannot be carried to the viewer; 0: it can.
    pub const GPU_CARRIAGE_FAILS: u32 = 12;
    /// `arg` 1: the steering clock stops where it is; 0: it follows guest time again.
    pub const FREEZE_CLOCK: u32 = 13;
    /// Move the stopped steering clock on by `arg` ms and run the timers it passes.
    /// Refused when the clock is not stopped.
    pub const STEP_CLOCK: u32 = 14;
}

pub mod echo {
    pub const KEY: u32 = 1;
    pub const BUTTON: u32 = 2;
    pub const REL: u32 = 3;
    pub const ABS: u32 = 4;
    pub const REPORT_END: u32 = 5;
    pub const STEERING: u32 = 6;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stimulus {
    pub head: u32,
    pub kind: u32,
    pub seed: u64,
    pub step: u32,
    pub arg: u32,
}

impl Stimulus {
    pub fn encode(&self, index: u8) -> Vec<u8> {
        let mut o = Out::new(ext_type(index, STIMULUS), 0);
        o.u32(self.head)
            .u32(self.kind)
            .u64(self.seed)
            .u32(self.step)
            .u32(self.arg);
        o.finish()
    }
    pub fn decode(m: &[u8]) -> Result<Stimulus, WireError> {
        if m.len() < 32 {
            return Err(WireError("STIMULUS too short"));
        }
        let mut r = Rd::new(m);
        Ok(Stimulus {
            head: r.u32()?,
            kind: r.u32()?,
            seed: r.u64()?,
            step: r.u32()?,
            arg: r.u32()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Control {
    pub op: u32,
    pub head: u32,
    pub target_viewer: u32,
    pub arg: u32,
}

impl Control {
    pub fn encode(&self, index: u8) -> Vec<u8> {
        let mut o = Out::new(ext_type(index, CONTROL), 0);
        o.u32(self.op)
            .u32(self.head)
            .u32(self.target_viewer)
            .u32(self.arg);
        o.finish()
    }
    pub fn decode(m: &[u8]) -> Result<Control, WireError> {
        if m.len() < 24 {
            return Err(WireError("CONTROL too short"));
        }
        let mut r = Rd::new(m);
        Ok(Control {
            op: r.u32()?,
            head: r.u32()?,
            target_viewer: r.u32()?,
            arg: r.u32()?,
        })
    }
}

pub fn control_done(index: u8, op: u32, result: u32) -> Vec<u8> {
    let mut o = Out::new(ext_type(index, CONTROL_DONE), 0);
    o.u32(op).u32(result);
    o.finish()
}

pub fn stats_request(index: u8) -> Vec<u8> {
    Out::new(ext_type(index, STATS_REQUEST), 0).finish()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputEcho {
    pub head: u32,
    pub kind: u32,
    pub code: u32,
    pub a: i32,
    pub b: i32,
    pub seq: u32,
}

impl InputEcho {
    pub fn encode(&self, index: u8) -> Vec<u8> {
        let mut o = Out::new(ext_type(index, INPUT_ECHO), 0);
        o.u32(self.head)
            .u32(self.kind)
            .u32(self.code)
            .i32(self.a)
            .i32(self.b);
        o.u32(self.seq).u64(0);
        o.finish()
    }
    pub fn decode(m: &[u8]) -> Result<InputEcho, WireError> {
        if m.len() < 40 {
            return Err(WireError("INPUT_ECHO too short"));
        }
        let mut r = Rd::new(m);
        Ok(InputEcho {
            head: r.u32()?,
            kind: r.u32()?,
            code: r.u32()?,
            a: r.i32()?,
            b: r.i32()?,
            seq: r.u32()?,
        })
    }
}

/// Counters since the producer started. 128 bytes: ten u64, u32 `sets` and
/// u32 `max_queued`, then `frames_acked`, `frames_replaced`,
/// `gpu_buffer_failures` and `path_fallbacks`. A shorter message decodes with
/// zero for the counters it lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub samples: u64,
    pub fills: u64,
    pub lines_produced: u64,
    pub lines_stored: u64,
    pub lines_copied: u64,
    pub bytes_copied: u64,
    pub publishes: u64,
    pub frames_sent: u64,
    pub wakeups: u64,
    pub sets: u32,
    pub max_queued: u32,
    pub retained_bytes: u64,
    /// `FRAME`s whose lease the viewer released.
    pub frames_acked: u64,
    /// Unsent `FRAME`s a newer one took the place of.
    pub frames_replaced: u64,
    /// Times a GPU kind failed: at a start point or mid-stream.
    pub gpu_buffer_failures: u64,
    /// Heads put on shared memory though the viewer listed a GPU kind first.
    pub path_fallbacks: u64,
}

impl Stats {
    pub fn encode(&self, index: u8) -> Vec<u8> {
        let mut o = Out::new(ext_type(index, STATS), 0);
        o.u64(self.samples)
            .u64(self.fills)
            .u64(self.lines_produced)
            .u64(self.lines_stored);
        o.u64(self.lines_copied)
            .u64(self.bytes_copied)
            .u64(self.publishes);
        o.u64(self.frames_sent).u64(self.wakeups);
        o.u64(self.retained_bytes)
            .u32(self.sets)
            .u32(self.max_queued);
        o.u64(self.frames_acked).u64(self.frames_replaced);
        o.u64(self.gpu_buffer_failures).u64(self.path_fallbacks);
        o.finish()
    }
    pub fn decode(m: &[u8]) -> Result<Stats, WireError> {
        if m.len() < 96 {
            return Err(WireError("STATS too short"));
        }
        let mut r = Rd::new(m);
        let mut s = Stats {
            samples: r.u64()?,
            fills: r.u64()?,
            lines_produced: r.u64()?,
            lines_stored: r.u64()?,
            lines_copied: r.u64()?,
            bytes_copied: r.u64()?,
            publishes: r.u64()?,
            frames_sent: r.u64()?,
            wakeups: r.u64()?,
            retained_bytes: r.u64()?,
            sets: r.u32()?,
            max_queued: r.u32()?,
            ..Default::default()
        };
        if m.len() >= 112 {
            s.frames_acked = r.u64()?;
            s.frames_replaced = r.u64()?;
        }
        if m.len() >= 128 {
            s.gpu_buffer_failures = r.u64()?;
            s.path_fallbacks = r.u64()?;
        }
        Ok(s)
    }
}

fn fnv(seed: u64, y: u32, s: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut put = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    put(&seed.to_le_bytes());
    put(&y.to_le_bytes());
    put(&s.to_le_bytes());
    h
}

/// Line `y` of a test picture, as `XR24` words (`0x00RRGGBB`). A pure
/// function of its arguments; `row` is one line, `h` the head height.
pub fn pattern_line(pat: u32, seed: u64, step: u32, h: u32, y: u32, row: &mut [u32]) {
    match pat {
        pattern::SOLID => {
            let v = (seed.wrapping_mul(2_654_435_761).wrapping_add(step as u64) & 0xFF_FFFF) as u32;
            row.fill(v);
        }
        pattern::BAR => {
            let white = h != 0 && (y as u64 + step as u64 * 8) % h as u64 <= 7;
            row.fill(if white { 0xFF_FFFF } else { 0 });
        }
        pattern::LINES => {
            let m = y % 7;
            if step >= m {
                let s = step - (step - m) % 7;
                row.fill((fnv(seed, y, s) & 0xFF_FFFF) as u32);
            } else {
                row.fill(0);
            }
        }
        _ => row.fill(0),
    }
    if y == 0 {
        for (i, px) in row.iter_mut().take(8).enumerate() {
            *px = (step >> (4 * i)) & 0xF;
        }
    }
}

/// An `XR24` test pixel as `XB30` (red low): each channel's 8 bits, then two
/// set bits, so the 8-bit picture is the 10-bit one's top bits. Black stays 0.
pub fn widen(p: u32) -> u32 {
    if p == 0 {
        return 0;
    }
    let ch = |v: u32| ((v & 0xFF) << 2) | 3;
    (ch(p) << 20) | (ch(p >> 8) << 10) | ch(p >> 16)
}

/// Line `y` of a test picture as `XB30` words: [`pattern_line`] widened.
pub fn pattern_line10(pat: u32, seed: u64, step: u32, h: u32, y: u32, row: &mut [u32]) {
    pattern_line(pat, seed, step, h, y, row);
    row.iter_mut().for_each(|p| *p = widen(*p));
}

/// The whole picture, `w` by `h`, tightly packed.
pub fn pattern_picture(pat: u32, seed: u64, step: u32, w: u32, h: u32) -> Vec<u32> {
    let mut v = vec![0; (w * h) as usize];
    for y in 0..h {
        pattern_line(
            pat,
            seed,
            step,
            h,
            y,
            &mut v[(y * w) as usize..((y + 1) * w) as usize],
        );
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values the pinned QEMU's `ui/display-shm-test.c` switches on.
    #[test]
    fn stimulus_kinds_and_control_ops_are_qemus() {
        assert_eq!(
            [kind::GPU_WAIT, kind::WIDE, kind::GPU_ADAPTER, kind::LEND],
            [7, 8, 9, 10]
        );
        assert_eq!(
            [
                op::HOLD_AHB_WORKERS,
                op::RELEASE_AHB_WORKERS,
                op::GPU_STRICT,
                op::GPU_FAILED
            ],
            [7, 8, 9, 10]
        );
    }

    #[test]
    fn a_widened_pixel_keeps_its_channels_in_the_top_eight_bits() {
        assert_eq!(widen(0), 0);
        let p = 0x12_34_56;
        let w = widen(p);
        assert_eq!(w & 0x3FF, (0x12 << 2) | 3, "red low");
        assert_eq!(w >> 10 & 0x3FF, (0x34 << 2) | 3);
        assert_eq!(w >> 20 & 0x3FF, (0x56 << 2) | 3);
    }

    #[test]
    fn only_an_empty_offer_payload_means_everything() {
        assert_eq!(offers::decode(&[]), offers::ALL);
        assert_eq!(offers::decode(&1u32.to_le_bytes()), offers::WIDE);
        assert_eq!(offers::decode(&[7, 0, 0]), 0);
    }

    #[test]
    fn stats_carry_the_ack_and_replace_counters_at_96_and_104() {
        let s = Stats {
            frames_sent: 3,
            frames_acked: 2,
            frames_replaced: 1,
            ..Default::default()
        };
        let m = s.encode(2);
        assert_eq!(m.len(), 128);
        assert_eq!(u64::from_le_bytes(m[96..104].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(m[104..112].try_into().unwrap()), 1);
        assert_eq!(Stats::decode(&m).unwrap(), s);
        assert_eq!(Stats::decode(&m[..112]).unwrap(), s);
    }

    #[test]
    fn stats_carry_the_gpu_counters_at_112_and_120() {
        let s = Stats {
            gpu_buffer_failures: 4,
            path_fallbacks: 5,
            ..Default::default()
        };
        let m = s.encode(2);
        assert_eq!(u64::from_le_bytes(m[112..120].try_into().unwrap()), 4);
        assert_eq!(u64::from_le_bytes(m[120..128].try_into().unwrap()), 5);
        assert_eq!(Stats::decode(&m).unwrap(), s);
    }

    /// `STATS` only grows by appending: a shorter one has zero for what it lacks.
    #[test]
    fn a_96_byte_stats_decodes_with_zero_ack_and_replace_counters() {
        let s = Stats {
            samples: 9,
            max_queued: 4,
            ..Default::default()
        };
        let m = s.encode(2);
        assert_eq!(Stats::decode(&m[..96]).unwrap(), s);
        assert!(Stats::decode(&m[..95]).is_err());
    }
}
