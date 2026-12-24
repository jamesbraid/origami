//! Pure-Rust framebuffer ops, screen-wait stability checks, key/keysym mapping,
//! PS/2 FIFO pacing, screen-saver wake, and closed-loop hardware-cursor steering.

use origami_engine::{InputEvent, Key, PointerButton};
use serde_json::{json, Value};
use std::io::Cursor;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A press and release is 3 scan-code bytes and the PS/2 FIFO holds 16, so it
/// drops the sixth key IRIX has not read. IRIX can stop reading for over 60 ms.
pub const PS2_KEYS_PER_BURST: usize = 2;
pub const PS2_BURST_PAUSE: Duration = Duration::from_millis(40);
pub const PS2_PRESS_HOLD: Duration = Duration::from_millis(5);
pub const MAX_HOLD_MS: u64 = 30_000;
/// A move the guest has not shown in this long moved nothing.
const MOVE_LOST: Duration = Duration::from_millis(500);
/// Moves into the corner before giving up on finding a hot spot.
const HOME_MAX: usize = 60;
const HOT_MAX: i32 = 64;

/// Tight RGB8 pixel buffer (`data.len() == width * height * 3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbFrame {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or("frame dimensions overflow")?;
        if data.len() != expected {
            return Err(format!(
                "expected {expected} RGB bytes for {width}x{height}, got {}",
                data.len()
            ));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn from_bgra(width: u32, height: u32, bgra: &[u8]) -> Result<Self, String> {
        let pixels = (width as usize)
            .checked_mul(height as usize)
            .ok_or("frame dimensions overflow")?;
        let needed = pixels.checked_mul(4).ok_or("frame dimensions overflow")?;
        if bgra.len() < needed {
            return Err(format!(
                "truncated BGRA buffer: need {needed}, got {}",
                bgra.len()
            ));
        }
        let mut data = Vec::with_capacity(pixels * 3);
        for px in bgra[..needed].as_chunks::<4>().0 {
            data.push(px[2]);
            data.push(px[1]);
            data.push(px[0]);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn from_ppm(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let magic = next_ppm_token(data, &mut pos).ok_or("empty screendump")?;
        if magic != b"P6" {
            return Err(format!(
                "unsupported screendump format {:?}",
                String::from_utf8_lossy(magic)
            ));
        }
        let parse_u32 = |pos: &mut usize, name: &str| -> Result<u32, String> {
            let tok = next_ppm_token(data, pos).ok_or_else(|| format!("missing PPM {name}"))?;
            std::str::from_utf8(tok)
                .map_err(|_| format!("invalid PPM {name}"))?
                .parse::<u32>()
                .map_err(|_| format!("invalid PPM {name}"))
        };
        let width = parse_u32(&mut pos, "width")?;
        let height = parse_u32(&mut pos, "height")?;
        let maxval = parse_u32(&mut pos, "maxval")?;
        if maxval == 0 || maxval > 255 {
            return Err(format!("unsupported PPM maxval {maxval}"));
        }
        if pos < data.len() && data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let pixels_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or("PPM dimensions overflow")?;
        let rgb = data
            .get(pos..pos + pixels_len)
            .ok_or("truncated PPM pixel data")?;
        let out = if maxval == 255 {
            rgb.to_vec()
        } else {
            rgb.iter()
                .map(|&v| ((u32::from(v) * 255 + maxval / 2) / maxval) as u8)
                .collect()
        };
        Ok(Self {
            width,
            height,
            data: out,
        })
    }

    pub fn from_png(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| format!("PNG decode header: {e}"))?;
        let info_len = reader
            .output_buffer_size()
            .ok_or("PNG output buffer overflow")?;
        let mut buf = vec![0u8; info_len];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("PNG decode frame: {e}"))?;
        let src = &buf[..info.buffer_size()];
        let rgb = match info.color_type {
            png::ColorType::Rgb => src.to_vec(),
            png::ColorType::Rgba => src
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect(),
            png::ColorType::Grayscale => src.iter().flat_map(|&v| [v, v, v]).collect(),
            png::ColorType::GrayscaleAlpha => src
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[0], p[0]])
                .collect(),
            other => return Err(format!("unsupported PNG color type {other:?}")),
        };
        Self::new(info.width, info.height, rgb)
    }

    pub fn from_screendump(raw: &[u8]) -> Result<Self, String> {
        if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
            Self::from_png(raw)
        } else {
            Self::from_ppm(raw)
        }
    }

    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| format!("PNG header: {e}"))?;
            writer
                .write_image_data(&self.data)
                .map_err(|e| format!("PNG encode: {e}"))?;
        }
        Ok(out)
    }

    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Result<Self, String> {
        if w == 0 || h == 0 {
            return Err("crop width and height must be positive".into());
        }
        let x_end = x.checked_add(w).ok_or("crop x+w overflow")?;
        let y_end = y.checked_add(h).ok_or("crop y+h overflow")?;
        if x_end > self.width || y_end > self.height {
            return Err(format!(
                "crop {x},{y},{w},{h} exceeds frame bounds {}x{}",
                self.width, self.height
            ));
        }
        let src_stride = self.width as usize * 3;
        let dst_row = w as usize * 3;
        let mut out = Vec::with_capacity(dst_row * h as usize);
        for row in y..y_end {
            let start = row as usize * src_stride + x as usize * 3;
            out.extend_from_slice(&self.data[start..start + dst_row]);
        }
        Ok(Self {
            width: w,
            height: h,
            data: out,
        })
    }

    pub fn resize_max_width(&self, max_width: u32) -> Self {
        if max_width == 0 || self.width <= max_width || self.width == 0 || self.height == 0 {
            return self.clone();
        }
        let dst_w = max_width;
        let dst_h = ((u64::from(self.height) * u64::from(dst_w) + u64::from(self.width) / 2)
            / u64::from(self.width))
        .max(1) as u32;
        let mut out = Vec::with_capacity(dst_w as usize * dst_h as usize * 3);
        let src_w = self.width as usize;
        let src_h = self.height as usize;
        for dy in 0..dst_h as usize {
            let sy = (dy * src_h / dst_h as usize).min(src_h - 1);
            for dx in 0..dst_w as usize {
                let sx = (dx * src_w / dst_w as usize).min(src_w - 1);
                let i = (sy * src_w + sx) * 3;
                out.extend_from_slice(&self.data[i..i + 3]);
            }
        }
        Self {
            width: dst_w,
            height: dst_h,
            data: out,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> Result<(u8, u8, u8), String> {
        if x >= self.width || y >= self.height {
            return Err(format!(
                "pixel ({x}, {y}) outside frame bounds {}x{}",
                self.width, self.height
            ));
        }
        let i = (y as usize * self.width as usize + x as usize) * 3;
        Ok((self.data[i], self.data[i + 1], self.data[i + 2]))
    }

    /// 64-bit FNV-1a digest over dimensions and RGB bytes.
    pub fn hash_hex(&self) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        feed(&self.width.to_le_bytes());
        feed(&self.height.to_le_bytes());
        feed(&self.data);
        format!("{h:016x}")
    }

    /// Mean absolute per-channel difference normalized to `[0.0, 1.0]`.
    pub fn mean_abs_diff(&self, other: &Self) -> Result<f64, String> {
        if self.width != other.width || self.height != other.height {
            return Err(format!(
                "golden dimensions {}x{} do not match frame {}x{}",
                other.width, other.height, self.width, self.height
            ));
        }
        if self.data.is_empty() {
            return Ok(0.0);
        }
        let sum: u64 = self
            .data
            .iter()
            .zip(&other.data)
            .map(|(&a, &b)| u64::from(a.abs_diff(b)))
            .sum();
        Ok(sum as f64 / (self.data.len() as f64 * 255.0))
    }
}

fn next_ppm_token<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    while *pos < data.len() {
        let b = data[*pos];
        if b.is_ascii_whitespace() {
            *pos += 1;
        } else if b == b'#' {
            while *pos < data.len() && data[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
    let start = *pos;
    while *pos < data.len() && !data[*pos].is_ascii_whitespace() && data[*pos] != b'#' {
        *pos += 1;
    }
    (*pos > start).then_some(&data[start..*pos])
}

pub fn parse_crop(raw: &str) -> Result<(u32, u32, u32, u32), String> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 4 {
        return Err("crop must be formatted as x,y,w,h".into());
    }
    let parse = |i: usize| {
        parts[i]
            .trim()
            .parse::<u32>()
            .map_err(|_| format!("invalid crop component {:?}", parts[i]))
    };
    let (x, y, w, h) = (parse(0)?, parse(1)?, parse(2)?, parse(3)?);
    if w == 0 || h == 0 {
        return Err("crop width and height must be positive".into());
    }
    Ok((x, y, w, h))
}

/// Pluggable framebuffer and HID input backend (live `display.sock` or test mock).
pub trait ScreenSource: Send + Sync + 'static {
    fn capture_frame(&self, head: u32) -> Result<RgbFrame, String>;
    fn cursor_pos(&self, _head: u32) -> Option<(i32, i32)> {
        None
    }
    fn send_input(&self, _events: &[InputEvent]) -> Result<(), String> {
        Err("display input is not connected".into())
    }
}

#[derive(Clone, Debug)]
pub struct WaitOutcome {
    pub stable: bool,
    pub matched: bool,
    pub frame_hash: String,
    pub elapsed_ms: u64,
    pub diff: Option<f64>,
}

impl WaitOutcome {
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "stable": self.stable,
            "matched": self.matched,
            "frame_hash": self.frame_hash,
            "elapsed_ms": self.elapsed_ms,
        });
        if let Some(d) = self.diff {
            v["diff"] = json!(d);
        }
        v
    }
}

pub fn wait_screen(
    capture: impl FnMut() -> Result<RgbFrame, String>,
    quiet_ms: u64,
    timeout_ms: u64,
    poll_ms: u64,
    golden: Option<&RgbFrame>,
    max_diff: Option<f64>,
) -> Result<WaitOutcome, String> {
    wait_screen_inner(capture, quiet_ms, timeout_ms, poll_ms, golden, max_diff)
}

fn wait_screen_inner(
    mut capture: impl FnMut() -> Result<RgbFrame, String>,
    quiet_ms: u64,
    timeout_ms: u64,
    poll_ms: u64,
    golden: Option<&RgbFrame>,
    max_diff: Option<f64>,
) -> Result<WaitOutcome, String> {
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout_ms);
    let quiet = Duration::from_millis(quiet_ms);
    let poll = Duration::from_millis(poll_ms.max(1));
    let threshold = max_diff.unwrap_or(0.0);

    let mut last_hash: Option<String> = None;
    let mut stable_since = start;
    let mut last_diff: Option<f64> = None;

    loop {
        let frame = capture()?;
        let now = Instant::now();
        let hash = frame.hash_hex();
        if last_hash.as_deref() != Some(hash.as_str()) {
            last_hash = Some(hash.clone());
            stable_since = now;
        }
        let stable = now.duration_since(stable_since) >= quiet;

        if let Some(gold) = golden {
            let diff = frame.mean_abs_diff(gold)?;
            last_diff = Some(diff);
            if diff <= threshold {
                return Ok(WaitOutcome {
                    stable,
                    matched: true,
                    frame_hash: hash,
                    elapsed_ms: now.duration_since(start).as_millis() as u64,
                    diff: Some(diff),
                });
            }
        } else if stable {
            return Ok(WaitOutcome {
                stable: true,
                matched: false,
                frame_hash: hash,
                elapsed_ms: now.duration_since(start).as_millis() as u64,
                diff: None,
            });
        }

        if now >= deadline {
            return Ok(WaitOutcome {
                stable,
                matched: false,
                frame_hash: hash,
                elapsed_ms: now.duration_since(start).as_millis() as u64,
                diff: last_diff,
            });
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(poll.min(remaining));
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PacingPolicy {
    pub max_keys_per_burst: usize,
    pub burst_pause: Duration,
    pub press_hold: Duration,
}

impl Default for PacingPolicy {
    fn default() -> Self {
        Self {
            max_keys_per_burst: PS2_KEYS_PER_BURST,
            burst_pause: PS2_BURST_PAUSE,
            press_hold: PS2_PRESS_HOLD,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SteerOpts {
    pub tolerance: i32,
    pub max_iters: usize,
    pub settle: Duration,
}

impl Default for SteerOpts {
    fn default() -> Self {
        Self {
            tolerance: 1,
            max_iters: 24,
            settle: Duration::from_millis(15),
        }
    }
}

/// Move the guest cursor to `(target_x, target_y)`, using closed-loop relative
/// PS/2 deltas whenever hardware cursor coordinates are exposed.
pub fn steer_cursor(
    source: &dyn ScreenSource,
    head: u32,
    target_x: i32,
    target_y: i32,
    opts: SteerOpts,
) -> Result<(usize, Option<(i32, i32)>), String> {
    let Some(mut cur) = source.cursor_pos(head) else {
        source.send_input(&[InputEvent::PointerAt {
            head,
            x: target_x,
            y: target_y,
        }])?;
        return Ok((1, None));
    };
    let mut events_sent = 0usize;
    let mut prev_err = (target_x - cur.0, target_y - cur.1);
    for _ in 0..opts.max_iters {
        let ex = target_x - cur.0;
        let ey = target_y - cur.1;
        if ex.abs() <= opts.tolerance && ey.abs() <= opts.tolerance {
            break;
        }
        // Damp step after an overshoot sign flip (e.g. X11 2/1 acceleration).
        let step_axis = |err: i32, prev: i32| -> i32 {
            if err == 0 {
                return 0;
            }
            let damped = if (err > 0 && prev < 0) || (err < 0 && prev > 0) {
                (err / 2).clamp(-127, 127)
            } else {
                err.clamp(-127, 127)
            };
            if damped == 0 {
                err.signum()
            } else {
                damped
            }
        };
        let dx = step_axis(ex, prev_err.0);
        let dy = step_axis(ey, prev_err.1);
        source.send_input(&[InputEvent::PointerMove { dx, dy }])?;
        events_sent += 1;
        prev_err = (ex, ey);
        match moved_from(source, head, cur) {
            Some(next) => cur = next,
            None => break,
        }
    }
    Ok((events_sent, Some(cur)))
}

/// The cursor's position once the guest has acted on a move from `from`. A busy
/// guest takes hundreds of ms, and moves sent meanwhile would all land later.
fn moved_from(source: &dyn ScreenSource, head: u32, from: (i32, i32)) -> Option<(i32, i32)> {
    let deadline = Instant::now() + MOVE_LOST;
    loop {
        let at = source.cursor_pos(head)?;
        if at != from || Instant::now() >= deadline {
            return Some(at);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The hot spot of the cursor image showing: the guest gives only the image's
/// corner, and in the screen's corner that sits exactly the hot spot outside.
fn find_hot_spot(
    source: &dyn ScreenSource,
    head: u32,
    mut at: (i32, i32),
) -> Result<(usize, Option<(i32, i32)>), String> {
    for sent in 1..=HOME_MAX {
        source.send_input(&[InputEvent::PointerMove { dx: -127, dy: -127 }])?;
        let Some(next) = moved_from(source, head, at) else {
            return Ok((sent, None));
        };
        let (x, y) = next;
        if next == at && (-HOT_MAX..=0).contains(&x) && (-HOT_MAX..=0).contains(&y) {
            return Ok((sent, Some((-x, -y))));
        }
        at = next;
    }
    Ok((HOME_MAX, None))
}

/// Where the last move left the cursor image, and its hot spot then.
#[derive(Clone, Copy)]
struct Pointer {
    at: (i32, i32),
    hot: (i32, i32),
}

pub struct InputExecutor {
    pub pacing: PacingPolicy,
    pub steer: SteerOpts,
    pub wake_idle_after: Duration,
    last_input: Mutex<Option<Instant>>,
    pointer: Mutex<Option<Pointer>>,
    /// Buttons left down by `button` steps, one bit each.
    held: AtomicU8,
}

impl Default for InputExecutor {
    fn default() -> Self {
        Self {
            pacing: PacingPolicy::default(),
            steer: SteerOpts::default(),
            wake_idle_after: Duration::from_secs(60),
            last_input: Mutex::new(None),
            pointer: Mutex::default(),
            held: AtomicU8::new(0),
        }
    }
}

impl InputExecutor {
    fn note_button(&self, button: PointerButton, down: bool) {
        let bit = 1 << button as u8;
        if down {
            self.held.fetch_or(bit, Ordering::Relaxed);
        } else {
            self.held.fetch_and(!bit, Ordering::Relaxed);
        }
    }

    fn maybe_wake(&self, source: &dyn ScreenSource, for_pointer: bool) -> Result<bool, String> {
        let now = Instant::now();
        let should_wake = {
            let mut last = self.last_input.lock().unwrap_or_else(|e| e.into_inner());
            let idle = last.is_none_or(|t| now.duration_since(t) >= self.wake_idle_after);
            *last = Some(now);
            idle
        };
        if !should_wake {
            return Ok(false);
        }
        if for_pointer {
            source.send_input(&[
                InputEvent::PointerMove { dx: 1, dy: 0 },
                InputEvent::PointerMove { dx: -1, dy: 0 },
            ])?;
        } else {
            source.send_input(&[
                InputEvent::Key {
                    key: Key::ShiftLeft,
                    down: true,
                },
                InputEvent::Key {
                    key: Key::ShiftLeft,
                    down: false,
                },
            ])?;
        }
        Ok(true)
    }

    /// Point at `(x, y)`, allowing for the cursor's hot spot. `measure` may first
    /// visit the screen's corner, which a drag must not.
    fn point(
        &self,
        source: &dyn ScreenSource,
        head: u32,
        (x, y): (i32, i32),
        measure: bool,
    ) -> Result<(usize, Option<(i32, i32)>), String> {
        let mut known = self.pointer.lock().unwrap_or_else(|e| e.into_inner());
        let at = source.cursor_pos(head);
        let mut sent = 0;
        let mut hot = known.map_or((0, 0), |p| p.hot);
        // A cursor that moved by itself has changed shape, and hot spot with it.
        if let Some(at) = at.filter(|at| measure && known.is_none_or(|p| p.at != *at)) {
            let (n, spot) = find_hot_spot(source, head, at)?;
            sent += n;
            hot = spot.unwrap_or_default();
        }
        let target = (x - hot.0, y - hot.1);
        let (n, _) = steer_cursor(source, head, target.0, target.1, self.steer)?;
        // Let a packet the guest has yet to act on land before remembering where it is.
        std::thread::sleep(self.steer.settle);
        let at = source.cursor_pos(head);
        *known = at.map(|at| Pointer { at, hot });
        Ok((sent + n, at.map(|(x, y)| (x + hot.0, y + hot.1))))
    }

    /// Wait for the guest to empty the keyboard FIFO when `keys` more would not fit the burst.
    fn pace(&self, burst: &mut usize, keys: usize) {
        if *burst > 0 && *burst + keys > self.pacing.max_keys_per_burst {
            std::thread::sleep(self.pacing.burst_pause);
            *burst = 0;
        }
        *burst += keys;
    }

    pub fn execute(
        &self,
        source: &dyn ScreenSource,
        head: u32,
        steps: &[Value],
    ) -> Result<Value, String> {
        let mut events_sent = 0usize;
        let mut woken = false;
        let mut cursor = source.cursor_pos(head);
        let mut burst_count = 0usize;

        for (idx, step) in steps.iter().enumerate() {
            let kind = step
                .get("action")
                .or_else(|| step.get("type"))
                .or_else(|| step.get("kind"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("step {idx}: missing 'action' field"))?;
            match kind {
                "move" if step.get("dx").is_some() => {
                    let dx = req_i32(step, "dx", idx)?;
                    let dy = req_i32(step, "dy", idx)?;
                    source.send_input(&[InputEvent::PointerMove { dx, dy }])?;
                    events_sent += 1;
                    cursor = source.cursor_pos(head);
                    *self.last_input.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                }
                "button" => {
                    let down = step
                        .get("down")
                        .and_then(|v| v.as_bool())
                        .ok_or_else(|| format!("step {idx}: missing 'down'"))?;
                    let button = step
                        .get("button")
                        .and_then(|v| v.as_str())
                        .map(|b| parse_button(b).ok_or_else(|| format!("unknown button '{b}'")))
                        .transpose()?
                        .unwrap_or(PointerButton::Left);
                    if down && self.maybe_wake(source, true)? {
                        woken = true;
                        events_sent += 2;
                    }
                    source.send_input(&[InputEvent::Button { button, down }])?;
                    self.note_button(button, down);
                    events_sent += 1;
                }
                "move" => {
                    let x = req_i32(step, "x", idx)?;
                    let y = req_i32(step, "y", idx)?;
                    // The trip to the corner would drag whatever a held button holds.
                    let free = self.held.load(Ordering::Relaxed) == 0;
                    let (n, c) = self.point(source, head, (x, y), free)?;
                    events_sent += n;
                    cursor = c;
                    *self.last_input.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                }
                "click" => {
                    if self.maybe_wake(source, true)? {
                        woken = true;
                        events_sent += 2;
                    }
                    if let (Some(x), Some(y)) = (
                        step.get("x").and_then(|v| v.as_i64()),
                        step.get("y").and_then(|v| v.as_i64()),
                    ) {
                        let (n, c) = self.point(source, head, (x as i32, y as i32), true)?;
                        events_sent += n;
                        cursor = c;
                    }
                    let button = step
                        .get("button")
                        .and_then(|v| v.as_str())
                        .map(|b| parse_button(b).ok_or_else(|| format!("unknown button '{b}'")))
                        .transpose()?
                        .unwrap_or(PointerButton::Left);
                    source.send_input(&[InputEvent::Button { button, down: true }])?;
                    std::thread::sleep(hold_time(step).unwrap_or(self.pacing.press_hold));
                    source.send_input(&[InputEvent::Button {
                        button,
                        down: false,
                    }])?;
                    self.note_button(button, false);
                    events_sent += 2;
                }
                "drag" => {
                    if self.maybe_wake(source, true)? {
                        woken = true;
                        events_sent += 2;
                    }
                    let fx = req_i32(step, "from_x", idx)?;
                    let fy = req_i32(step, "from_y", idx)?;
                    let tx = req_i32(step, "to_x", idx)?;
                    let ty = req_i32(step, "to_y", idx)?;
                    let segs = step
                        .get("steps")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(8)
                        .clamp(1, 100) as i32;
                    let button = step
                        .get("button")
                        .and_then(|v| v.as_str())
                        .map(|b| parse_button(b).ok_or_else(|| format!("unknown button '{b}'")))
                        .transpose()?
                        .unwrap_or(PointerButton::Left);
                    let (n, c) = self.point(source, head, (fx, fy), true)?;
                    events_sent += n;
                    cursor = c;
                    source.send_input(&[InputEvent::Button { button, down: true }])?;
                    events_sent += 1;
                    for s in 1..=segs {
                        let ix = fx + (tx - fx) * s / segs;
                        let iy = fy + (ty - fy) * s / segs;
                        let (n, c) = self.point(source, head, (ix, iy), false)?;
                        events_sent += n;
                        cursor = c;
                    }
                    source.send_input(&[InputEvent::Button {
                        button,
                        down: false,
                    }])?;
                    self.note_button(button, false);
                    events_sent += 1;
                }
                "key" => {
                    let key_name = step
                        .get("key")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| format!("step {idx}: missing 'key'"))?;
                    let keys = parse_key_combination(key_name)
                        .ok_or_else(|| format!("step {idx}: unknown key '{key_name}'"))?;
                    let down = step.get("down").and_then(|v| v.as_bool());
                    match down {
                        Some(d) => {
                            let events = key_events(&keys, d);
                            source.send_input(&events)?;
                            events_sent += events.len();
                        }
                        None => {
                            self.pace(&mut burst_count, keys.len());
                            source.send_input(&key_events(&keys, true))?;
                            std::thread::sleep(hold_time(step).unwrap_or(self.pacing.press_hold));
                            source.send_input(&key_events(&keys, false))?;
                            events_sent += keys.len() * 2;
                        }
                    }
                    *self.last_input.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                }
                "type" => {
                    let text = step
                        .get("text")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| format!("step {idx}: missing 'text'"))?;
                    if self.maybe_wake(source, false)? {
                        woken = true;
                        events_sent += 2;
                    }
                    for ch in text.chars() {
                        let (key, shift) = char_to_key_chord(ch)
                            .ok_or_else(|| format!("step {idx}: untypable char {ch:?}"))?;
                        self.pace(&mut burst_count, 1 + usize::from(shift));
                        let keys = with_shift(key, shift);
                        let mut evs = key_events(&keys, true);
                        evs.extend(key_events(&keys, false));
                        events_sent += evs.len();
                        source.send_input(&evs)?;
                    }
                }
                "wait_ms" => {
                    let ms = step
                        .get("ms")
                        .and_then(|v| v.as_u64())
                        .ok_or_else(|| format!("step {idx}: missing 'ms'"))?;
                    std::thread::sleep(Duration::from_millis(ms.min(60_000)));
                }
                "wait_quiet" => {
                    let quiet_ms = step.get("quiet_ms").and_then(|v| v.as_u64()).unwrap_or(500);
                    let timeout_ms = step
                        .get("timeout_ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(10_000);
                    let _ = wait_screen(
                        || source.capture_frame(head),
                        quiet_ms,
                        timeout_ms,
                        25,
                        None,
                        None,
                    )?;
                }
                other => return Err(format!("step {idx}: unknown input action '{other}'")),
            }
        }

        // The next request starts a new count, so leave it an empty FIFO.
        if burst_count > 0 {
            std::thread::sleep(self.pacing.burst_pause);
        }

        let mut resp = json!({
            "steps_executed": steps.len(),
            "events_sent": events_sent,
            "woken": woken,
        });
        if let Some((cx, cy)) = cursor {
            resp["cursor"] = json!({ "x": cx, "y": cy });
        }
        Ok(resp)
    }
}

fn with_shift(key: Key, shift: bool) -> Vec<Key> {
    if shift {
        vec![Key::ShiftLeft, key]
    } else {
        vec![key]
    }
}

/// Press `keys` in order, or release them in the reverse order.
fn key_events(keys: &[Key], down: bool) -> Vec<InputEvent> {
    let mut events: Vec<_> = keys
        .iter()
        .map(|&key| InputEvent::Key { key, down })
        .collect();
    if !down {
        events.reverse();
    }
    events
}

/// The keys of `a`, `F1` or `ctrl+alt+delete`, in the order they go down.
fn parse_key_combination(name: &str) -> Option<Vec<Key>> {
    let mut chars = name.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        return char_to_key_chord(ch).map(|(key, shift)| with_shift(key, shift));
    }
    name.split('+').map(parse_key_name).collect()
}

/// How long a `key` or `click` step asks to stay pressed.
pub fn hold_time(step: &Value) -> Option<Duration> {
    let ms = step.get("hold_ms")?.as_u64()?;
    Some(Duration::from_millis(ms.min(MAX_HOLD_MS)))
}

fn req_i32(step: &Value, field: &str, idx: usize) -> Result<i32, String> {
    step.get(field)
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok())
        .ok_or_else(|| format!("step {idx}: missing or invalid '{field}'"))
}

pub fn parse_button(name: &str) -> Option<PointerButton> {
    match name.to_ascii_lowercase().as_str() {
        "left" | "l" | "1" => Some(PointerButton::Left),
        "middle" | "m" | "2" => Some(PointerButton::Middle),
        "right" | "r" | "3" => Some(PointerButton::Right),
        _ => None,
    }
}

pub fn parse_key_name(name: &str) -> Option<Key> {
    if name.chars().count() == 1 {
        let ch = name.chars().next()?;
        return char_to_key_chord(ch).map(|(k, _)| k);
    }
    Some(match name.to_ascii_lowercase().as_str() {
        "esc" | "escape" => Key::Escape,
        "enter" | "return" | "ret" => Key::Enter,
        "tab" => Key::Tab,
        "space" | "spc" => Key::Space,
        "backspace" | "bs" | "bksp" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" | "page_up" => Key::PageUp,
        "pagedown" | "pgdn" | "page_down" => Key::PageDown,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "shift" | "shiftleft" | "lshift" | "shift_l" => Key::ShiftLeft,
        "shiftright" | "rshift" | "shift_r" => Key::ShiftRight,
        "ctrl" | "control" | "controlleft" | "lctrl" | "ctrl_l" | "control_l" => Key::ControlLeft,
        "controlright" | "rctrl" | "ctrl_r" | "control_r" => Key::ControlRight,
        "alt" | "altleft" | "lalt" | "alt_l" => Key::AltLeft,
        "altright" | "ralt" | "alt_r" | "altgr" => Key::AltRight,
        "meta" | "super" | "metaleft" | "lmeta" | "meta_l" | "super_l" => Key::MetaLeft,
        "metaright" | "rmeta" | "meta_r" | "super_r" => Key::MetaRight,
        "capslock" | "caps_lock" => Key::CapsLock,
        "numlock" | "num_lock" => Key::NumLock,
        "scrolllock" | "scroll_lock" => Key::ScrollLock,
        "printscreen" | "print" | "sysreq" => Key::PrintScreen,
        "pause" | "break" => Key::Pause,
        "menu" => Key::Menu,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

/// US keyboard chord `(key, needs_shift)` for an ASCII character.
pub fn char_to_key_chord(c: char) -> Option<(Key, bool)> {
    use Key::*;
    let letters = [
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    ];
    let digits = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    Some(match c {
        'a'..='z' => (letters[(c as u8 - b'a') as usize], false),
        'A'..='Z' => (letters[(c as u8 - b'A') as usize], true),
        '0'..='9' => (digits[(c as u8 - b'0') as usize], false),
        ')' => (Digit0, true),
        '!' => (Digit1, true),
        '@' => (Digit2, true),
        '#' => (Digit3, true),
        '$' => (Digit4, true),
        '%' => (Digit5, true),
        '^' => (Digit6, true),
        '&' => (Digit7, true),
        '*' => (Digit8, true),
        '(' => (Digit9, true),
        ' ' => (Space, false),
        '\n' | '\r' => (Enter, false),
        '\t' => (Tab, false),
        '\u{8}' => (Backspace, false),
        '\u{1b}' => (Escape, false),
        '\u{7f}' => (Delete, false),
        '-' => (Minus, false),
        '_' => (Minus, true),
        '=' => (Equal, false),
        '+' => (Equal, true),
        '[' => (BracketLeft, false),
        '{' => (BracketLeft, true),
        ']' => (BracketRight, false),
        '}' => (BracketRight, true),
        '\\' => (Backslash, false),
        '|' => (Backslash, true),
        ';' => (Semicolon, false),
        ':' => (Semicolon, true),
        '\'' => (Apostrophe, false),
        '"' => (Apostrophe, true),
        '`' => (Grave, false),
        '~' => (Grave, true),
        ',' => (Comma, false),
        '<' => (Comma, true),
        '.' => (Period, false),
        '>' => (Period, true),
        '/' => (Slash, false),
        '?' => (Slash, true),
        _ => return None,
    })
}

/// Map an X11/RFB keysym to a US-layout [`Key`].
pub fn keysym_to_key(keysym: u32) -> Option<Key> {
    if (0x20..=0x7e).contains(&keysym) {
        let ch = char::from_u32(keysym)?;
        return char_to_key_chord(ch).map(|(k, _)| k);
    }
    Some(match keysym {
        0xff08 => Key::Backspace,
        0xff09 => Key::Tab,
        0xff0d => Key::Enter,
        0xff13 => Key::Pause,
        0xff14 => Key::ScrollLock,
        0xff1b => Key::Escape,
        0xff50 => Key::Home,
        0xff51 => Key::Left,
        0xff52 => Key::Up,
        0xff53 => Key::Right,
        0xff54 => Key::Down,
        0xff55 => Key::PageUp,
        0xff56 => Key::PageDown,
        0xff57 => Key::End,
        0xff61 => Key::PrintScreen,
        0xff63 => Key::Insert,
        0xff67 => Key::Menu,
        0xff7f => Key::NumLock,
        0xff8d => Key::NumpadEnter,
        0xffaa => Key::NumpadMultiply,
        0xffab => Key::NumpadAdd,
        0xffad => Key::NumpadSubtract,
        0xffae => Key::NumpadDecimal,
        0xffaf => Key::NumpadDivide,
        0xffb0 => Key::Numpad0,
        0xffb1 => Key::Numpad1,
        0xffb2 => Key::Numpad2,
        0xffb3 => Key::Numpad3,
        0xffb4 => Key::Numpad4,
        0xffb5 => Key::Numpad5,
        0xffb6 => Key::Numpad6,
        0xffb7 => Key::Numpad7,
        0xffb8 => Key::Numpad8,
        0xffb9 => Key::Numpad9,
        0xffbe => Key::F1,
        0xffbf => Key::F2,
        0xffc0 => Key::F3,
        0xffc1 => Key::F4,
        0xffc2 => Key::F5,
        0xffc3 => Key::F6,
        0xffc4 => Key::F7,
        0xffc5 => Key::F8,
        0xffc6 => Key::F9,
        0xffc7 => Key::F10,
        0xffc8 => Key::F11,
        0xffc9 => Key::F12,
        0xffe1 => Key::ShiftLeft,
        0xffe2 => Key::ShiftRight,
        0xffe3 => Key::ControlLeft,
        0xffe4 => Key::ControlRight,
        0xffe5 => Key::CapsLock,
        0xffe7 | 0xffeb => Key::MetaLeft,
        0xffe8 | 0xffec => Key::MetaRight,
        0xffe9 => Key::AltLeft,
        0xffea | 0xfe03 => Key::AltRight,
        0xffff => Key::Delete,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    struct MockScreen {
        frames: Mutex<Vec<RgbFrame>>,
        cursor: Mutex<Option<(i32, i32)>>,
        events: Mutex<Vec<(Instant, InputEvent)>>,
        calls: AtomicUsize,
    }

    impl MockScreen {
        fn new(frames: Vec<RgbFrame>, cursor: Option<(i32, i32)>) -> Self {
            Self {
                frames: Mutex::new(frames),
                cursor: Mutex::new(cursor),
                events: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl ScreenSource for MockScreen {
        fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
            let frames = self.frames.lock().unwrap();
            let i = self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(frames[i.min(frames.len() - 1)].clone())
        }

        fn cursor_pos(&self, _head: u32) -> Option<(i32, i32)> {
            *self.cursor.lock().unwrap()
        }

        fn send_input(&self, events: &[InputEvent]) -> Result<(), String> {
            let now = Instant::now();
            let mut log = self.events.lock().unwrap();
            let mut cur = self.cursor.lock().unwrap();
            for &ev in events {
                if let (InputEvent::PointerMove { dx, dy }, Some((cx, cy))) = (ev, cur.as_mut()) {
                    *cx = (*cx + dx).max(0);
                    *cy = (*cy + dy).max(0);
                }
                log.push((now, ev));
            }
            Ok(())
        }
    }

    fn solid_frame(w: u32, h: u32, rgb: (u8, u8, u8)) -> RgbFrame {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..w * h {
            data.extend_from_slice(&[rgb.0, rgb.1, rgb.2]);
        }
        RgbFrame::new(w, h, data).unwrap()
    }

    fn sent(source: &MockScreen) -> Vec<InputEvent> {
        source.events.lock().unwrap().iter().map(|e| e.1).collect()
    }

    #[test]
    fn a_relative_move_sends_the_motion_as_given() {
        let source = MockScreen::new(vec![solid_frame(2, 2, (0, 0, 0))], Some((100, 100)));
        let step = serde_json::json!({ "action": "move", "dx": -5, "dy": 7 });
        InputExecutor::default()
            .execute(&source, 0, &[step])
            .unwrap();
        assert_eq!(sent(&source), [InputEvent::PointerMove { dx: -5, dy: 7 }]);
    }

    #[test]
    fn a_held_button_is_not_dragged_to_the_corner_and_releases() {
        let source = MockScreen::new(vec![solid_frame(2, 2, (0, 0, 0))], Some((100, 100)));
        let executor = InputExecutor::default();
        // Separate requests, as separate commands send them.
        for step in [
            serde_json::json!({ "action": "button", "down": true }),
            serde_json::json!({ "action": "move", "x": 300, "y": 200 }),
            serde_json::json!({ "action": "button", "down": false }),
        ] {
            executor.execute(&source, 0, &[step]).unwrap();
        }
        let events = sent(&source);
        assert!(!events.contains(&InputEvent::PointerMove { dx: -127, dy: -127 }));
        let button = |down| InputEvent::Button {
            button: PointerButton::Left,
            down,
        };
        assert!(events.contains(&button(true)));
        assert_eq!(events.last(), Some(&button(false)));
        assert_eq!(*source.cursor.lock().unwrap(), Some((300, 200)));
    }

    #[test]
    fn crop_resize_pixel_and_hash_round_trip() {
        let mut data = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                data.extend_from_slice(&[x * 50, y * 50, x + y]);
            }
        }
        let frame = RgbFrame::new(4, 4, data).unwrap();
        let cropped = frame.crop(1, 2, 2, 2).unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(cropped.pixel(0, 0).unwrap(), (50, 100, 3));
        assert_eq!(cropped.pixel(1, 1).unwrap(), (100, 150, 5));

        let resized = frame.resize_max_width(2);
        assert_eq!((resized.width, resized.height), (2, 2));
        let png = resized.to_png().unwrap();
        let decoded = RgbFrame::from_png(&png).unwrap();
        assert_eq!(decoded, resized);
        assert_eq!(decoded.hash_hex(), resized.hash_hex());
    }

    #[test]
    fn wait_screen_detects_stability_and_golden_match() {
        let a = solid_frame(2, 2, (10, 20, 30));
        let b = solid_frame(2, 2, (40, 50, 60));
        let mock = MockScreen::new(vec![a.clone(), b.clone(), b.clone(), b.clone()], None);
        let outcome = wait_screen(|| mock.capture_frame(0), 20, 500, 5, None, None).unwrap();
        assert!(outcome.stable);
        assert!(!outcome.matched);
        assert_eq!(outcome.frame_hash, b.hash_hex());

        let matched = wait_screen(|| Ok(b.clone()), 0, 200, 5, Some(&b), Some(0.0)).unwrap();
        assert!(matched.matched);
        assert_eq!(matched.diff, Some(0.0));

        let missed = wait_screen(|| Ok(a.clone()), 0, 25, 5, Some(&b), Some(0.01)).unwrap();
        assert!(!missed.matched);
        assert!(missed.diff.unwrap() > 0.05);
    }

    #[test]
    fn input_executor_paces_keys_wakes_and_steers_cursor() {
        let frame = solid_frame(200, 200, (0, 0, 0));
        let mock = Arc::new(MockScreen::new(vec![frame], Some((10, 10))));
        let exec = InputExecutor {
            pacing: PacingPolicy {
                max_keys_per_burst: 4,
                burst_pause: Duration::from_millis(20),
                press_hold: Duration::ZERO,
            },
            steer: SteerOpts {
                tolerance: 1,
                max_iters: 16,
                settle: Duration::ZERO,
            },
            wake_idle_after: Duration::from_secs(60),
            last_input: Mutex::new(None),
            pointer: Mutex::default(),
            held: AtomicU8::new(0),
        };

        let res = exec
            .execute(
                mock.as_ref(),
                0,
                &[
                    json!({ "action": "type", "text": "abcdefgh" }),
                    json!({ "action": "move", "x": 120, "y": 85 }),
                ],
            )
            .unwrap();
        assert_eq!(res["woken"], true);
        assert_eq!(res["cursor"]["x"], 120);
        assert_eq!(res["cursor"]["y"], 85);

        let log = mock.events.lock().unwrap();
        // First two events are the ShiftLeft screen-saver wake tap.
        assert_eq!(
            log[0].1,
            InputEvent::Key {
                key: Key::ShiftLeft,
                down: true
            }
        );
        // Gap between key 'd' (burst 1) and 'e' (burst 2) must reflect burst_pause.
        let key_downs: Vec<_> = log
            .iter()
            .filter(
                |(_, e)| matches!(e, InputEvent::Key { down: true, key } if *key != Key::ShiftLeft),
            )
            .collect();
        assert_eq!(key_downs.len(), 8);
        assert!(key_downs[4].0.duration_since(key_downs[3].0) >= Duration::from_millis(15));
    }

    #[test]
    fn default_pacing_never_overfills_the_keyboard_fifo() {
        let screen = MockScreen::new(vec![solid_frame(1, 1, (0, 0, 0))], None);
        let exec = InputExecutor::default();
        for text in ["abcdefgh", "ABCD"] {
            exec.execute(&screen, 0, &[json!({"action": "type", "text": text})])
                .unwrap();
        }
        let log = screen.events.lock().unwrap();
        let bytes = |down| if down { 1 } else { 2 };
        for (start, _) in log.iter() {
            let unread: usize = log
                .iter()
                .filter(|(at, _)| at >= start && *at < *start + Duration::from_millis(60))
                .map(|(_, ev)| match ev {
                    InputEvent::Key { down, .. } => bytes(*down),
                    _ => 0,
                })
                .sum();
            assert!(unread <= 16, "{unread} bytes within 60 ms");
        }
    }

    /// A guest whose cursor image sits up and left of where it points.
    struct Crosshair(Mutex<(i32, i32)>);

    impl ScreenSource for Crosshair {
        fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
            Err("no picture".into())
        }
        fn cursor_pos(&self, _head: u32) -> Option<(i32, i32)> {
            let (x, y) = *self.0.lock().unwrap();
            Some((x - 15, y - 16))
        }
        fn send_input(&self, events: &[InputEvent]) -> Result<(), String> {
            let mut at = self.0.lock().unwrap();
            for ev in events {
                if let InputEvent::PointerMove { dx, dy } = ev {
                    *at = ((at.0 + dx).clamp(0, 1279), (at.1 + dy).clamp(0, 1023));
                }
            }
            Ok(())
        }
    }

    #[test]
    fn a_move_puts_the_hot_spot_on_the_target() {
        let screen = Crosshair(Mutex::new((640, 512)));
        let mut exec = InputExecutor::default();
        exec.steer.settle = Duration::ZERO;
        exec.steer.tolerance = 0;
        let out = exec
            .execute(&screen, 0, &[json!({"action": "move", "x": 462, "y": 931})])
            .unwrap();
        assert_eq!(*screen.0.lock().unwrap(), (462, 931));
        assert_eq!(out["cursor"], json!({ "x": 462, "y": 931 }));
    }

    #[test]
    fn a_key_step_shifts_and_holds() {
        let screen = MockScreen::new(vec![solid_frame(1, 1, (0, 0, 0))], None);
        InputExecutor::default()
            .execute(
                &screen,
                0,
                &[json!({"action": "key", "key": "Y", "hold_ms": 50})],
            )
            .unwrap();
        let log = screen.events.lock().unwrap();
        let events: Vec<_> = log.iter().map(|(_, ev)| *ev).collect();
        let key = |key, down| InputEvent::Key { key, down };
        assert_eq!(
            events,
            [
                key(Key::ShiftLeft, true),
                key(Key::Y, true),
                key(Key::Y, false),
                key(Key::ShiftLeft, false),
            ]
        );
        assert!(log[2].0 - log[1].0 >= Duration::from_millis(50));
    }

    #[test]
    fn a_key_combination_is_released_in_reverse() {
        assert_eq!(
            parse_key_combination("ctrl+Shift+c"),
            Some(vec![Key::ControlLeft, Key::ShiftLeft, Key::C])
        );
        assert_eq!(
            parse_key_combination("+"),
            Some(vec![Key::ShiftLeft, Key::Equal])
        );
        assert_eq!(parse_key_combination("ctrl+nosuch"), None);
        let key = |key, down| InputEvent::Key { key, down };
        assert_eq!(
            key_events(&[Key::ControlLeft, Key::C], false),
            [key(Key::C, false), key(Key::ControlLeft, false)]
        );
    }

    #[test]
    fn immediate_second_input_does_not_rewake() {
        let frame = solid_frame(16, 16, (0, 0, 0));
        let mock = Arc::new(MockScreen::new(vec![frame], Some((5, 5))));
        let exec = InputExecutor {
            pacing: PacingPolicy {
                press_hold: Duration::ZERO,
                ..PacingPolicy::default()
            },
            steer: SteerOpts {
                settle: Duration::ZERO,
                ..SteerOpts::default()
            },
            ..InputExecutor::default()
        };
        let first = exec
            .execute(mock.as_ref(), 0, &[json!({ "action": "click" })])
            .unwrap();
        let second = exec
            .execute(mock.as_ref(), 0, &[json!({ "action": "click" })])
            .unwrap();
        assert_eq!(first["woken"], true);
        assert_eq!(second["woken"], false);
    }

    #[test]
    fn keysym_mapping_covers_ascii_and_specials() {
        assert_eq!(keysym_to_key(u32::from(b'a')), Some(Key::A));
        assert_eq!(keysym_to_key(u32::from(b'A')), Some(Key::A));
        assert_eq!(keysym_to_key(0xff0d), Some(Key::Enter));
        assert_eq!(keysym_to_key(0xff52), Some(Key::Up));
        assert_eq!(keysym_to_key(0xffbe), Some(Key::F1));
        assert_eq!(keysym_to_key(0xffe1), Some(Key::ShiftLeft));
    }
}
