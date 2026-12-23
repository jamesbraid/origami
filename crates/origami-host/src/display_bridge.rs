//! Shared-memory `display.sock` bridge implementing [`ScreenSource`] and RFB input helpers.

use crate::input::{keysym_to_key, RgbFrame, ScreenSource};
use origami_display::v4::attach::Attached;
use origami_display::Taken;
use origami_engine::{InputEvent, MachineId, PointerButton};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a producer with something newer to show takes to send it.
const NEXT_FRAME_TIMEOUT: Duration = Duration::from_millis(150);

#[derive(Default)]
struct HeadBuf {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// Connects to a running v4 `display.sock` without owning or stopping the guest.
pub struct DisplayBridge {
    attached: Arc<Attached>,
    heads: Mutex<HashMap<u32, HeadBuf>>,
    buttons: Mutex<u8>,
    frame_notify: Arc<(Mutex<u64>, Condvar)>,
}

impl DisplayBridge {
    pub fn connect(socket: PathBuf) -> std::io::Result<Arc<Self>> {
        let frame_notify = Arc::new((Mutex::new(0u64), Condvar::new()));
        let wake_notify = frame_notify.clone();
        let wake = Arc::new(move |_| {
            let mut gen = wake_notify.0.lock().unwrap_or_else(|e| e.into_inner());
            *gen = gen.wrapping_add(1);
            wake_notify.1.notify_all();
        });
        let attached = Attached::connect(socket, None, MachineId(0), wake, || true)?;
        Ok(Arc::new(Self {
            attached,
            heads: Mutex::default(),
            buttons: Mutex::new(0),
            frame_notify,
        }))
    }

    pub fn refresh_head(&self, head: u32) -> Option<(u32, u32, Vec<u8>)> {
        self.take_pending(head);
        let heads = self.heads.lock().unwrap_or_else(|e| e.into_inner());
        heads
            .get(&head)
            .filter(|b| {
                b.width > 0 && b.height > 0 && b.bgra.len() == (b.width * b.height * 4) as usize
            })
            .map(|b| (b.width, b.height, b.bgra.clone()))
    }

    /// Copy the frame waiting for `head`, if any, and ask for the next one.
    fn take_pending(&self, head: u32) -> bool {
        let mut taken = false;
        let mut scratch = Vec::new();
        let mut heads = self.heads.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match self.attached.viewer().take(head as usize, &mut scratch) {
                Taken::Frame(update) => {
                    taken = true;
                    let buf = heads.entry(head).or_default();
                    let w = update.width;
                    let h = update.height;
                    let row_bytes = w as usize * 4;
                    let total = row_bytes * h as usize;
                    if update.resized
                        || buf.width != w
                        || buf.height != h
                        || buf.bgra.len() != total
                    {
                        buf.width = w;
                        buf.height = h;
                        buf.bgra.resize(total, 0);
                    }
                    let mut src_off = 0usize;
                    for &(y0, y1) in &update.runs {
                        let start = y0 as usize * row_bytes;
                        let len = (y1.saturating_sub(y0)) as usize * row_bytes;
                        if src_off + len <= scratch.len() && start + len <= buf.bgra.len() {
                            buf.bgra[start..start + len]
                                .copy_from_slice(&scratch[src_off..src_off + len]);
                        }
                        src_off += len;
                    }
                }
                Taken::Retry => continue,
                Taken::Nothing | Taken::Imported(_) => return taken,
            }
        }
    }

    /// The producer draws a frame when the last one is taken, so one that was
    /// already waiting can be as old as the last capture. Wait for its successor.
    fn catch_up(&self, head: u32) {
        if !self.take_pending(head) {
            return;
        }
        let deadline = Instant::now() + NEXT_FRAME_TIMEOUT;
        while !self.take_pending(head) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// True when the v4 producer accepted cursor-follow steering (`STEERING_EXT`).
    pub fn cursor_follow_active(&self) -> bool {
        self.attached
            .viewer()
            .extension(origami_display::v4::wire::STEERING_EXT)
            .is_some()
    }

    /// Return the latest cached BGRA frame for `head`, pulling any pending damage first.
    pub fn latest_bgra_frame(&self, head: u32) -> Option<(u32, u32, Vec<u8>)> {
        self.refresh_head(head)
    }

    /// Forward an RFB X11 keysym event to the guest.
    pub fn send_rfb_key(&self, keysym: u32, down: bool) {
        if let Some(key) = keysym_to_key(keysym) {
            let _ = self.attached.send_input(&[InputEvent::Key { key, down }]);
        }
    }

    /// Forward an RFB pointer event (`button_mask`: bits 0..2 L/M/R, bits 3..4 wheel).
    pub fn send_rfb_pointer(&self, head: u32, x: u16, y: u16, button_mask: u8) {
        let prev = {
            let mut m = self.buttons.lock().unwrap_or_else(|e| e.into_inner());
            let old = *m;
            *m = button_mask;
            old
        };
        let mut events = vec![InputEvent::PointerAt {
            head,
            x: i32::from(x),
            y: i32::from(y),
        }];
        let map = [
            (0x01u8, PointerButton::Left),
            (0x02u8, PointerButton::Middle),
            (0x04u8, PointerButton::Right),
        ];
        for (bit, button) in map {
            let was = prev & bit != 0;
            let now = button_mask & bit != 0;
            if was != now {
                events.push(InputEvent::Button { button, down: now });
            }
        }
        // Wheel clicks arrive as press bits in RFB; emit notches on rising edge.
        if (prev & 0x08 == 0) && (button_mask & 0x08 != 0) {
            events.push(InputEvent::Wheel { notches: 1 });
        }
        if (prev & 0x10 == 0) && (button_mask & 0x10 != 0) {
            events.push(InputEvent::Wheel { notches: -1 });
        }
        let _ = self.attached.send_input(&events);
    }

    fn wait_frame(&self, head: u32, timeout: Duration) -> Result<(u32, u32, Vec<u8>), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = self.refresh_head(head) {
                return Ok(frame);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("no frame received from display head {head}"));
            }
            let wait = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(25));
            let gen = self
                .frame_notify
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let _ = self.frame_notify.1.wait_timeout(gen, wait);
        }
    }
}

impl ScreenSource for DisplayBridge {
    fn capture_frame(&self, head: u32) -> Result<RgbFrame, String> {
        self.catch_up(head);
        let (w, h, bgra) = self.wait_frame(head, FIRST_FRAME_TIMEOUT)?;
        RgbFrame::from_bgra(w, h, &bgra)
    }

    fn cursor_pos(&self, head: u32) -> Option<(i32, i32)> {
        if let Some((_, x, y)) = self.attached.viewer().followed_cursor() {
            return Some((x, y));
        }
        let c = self.attached.viewer().cursor(head as usize, u32::MAX)?;
        c.on.then_some((c.x, c.y))
    }

    fn send_input(&self, events: &[InputEvent]) -> Result<(), String> {
        for event in events {
            let InputEvent::PointerAt { head, .. } = event else {
                continue;
            };
            if let Some(why) = self.attached.viewer().refuses_position(*head) {
                return Err(why.into());
            }
        }
        self.attached.send_input(events).map_err(|e| e.to_string())
    }
}
