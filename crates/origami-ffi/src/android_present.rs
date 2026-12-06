use origami_core::facade::Machine;
use origami_display::v4::session::android::{AndroidFrameLease, AndroidSlot};
use origami_engine::{Frame, FrameSource, GpuMemory, ImportedUpdate};
use origami_render::android_vulkan::{Imported, PresentOutcome, Renderer, WindowSurface};
use origami_render::{layout, ScaleMode};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_SLOTS: usize = 16;
const FRAME_DEADLINE: Duration = Duration::from_secs(2);
const DRAIN_DEADLINE: Duration = Duration::from_millis(500);
const CAPABILITY_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct CapabilityDeadline(Option<(u64, u32, Instant)>);

impl CapabilityDeadline {
    fn expired(&mut self, session: u64, mode: u32, now: Instant) -> bool {
        let since = self.0.get_or_insert((session, mode, now));
        if (since.0, since.1) != (session, mode) {
            *since = (session, mode, now);
        }
        now.duration_since(since.2) >= CAPABILITY_DEADLINE
    }

    fn clear(&mut self) {
        self.0 = None;
    }
}

struct PendingImport {
    memory: Arc<dyn GpuMemory>,
    image: Option<Imported>,
    since: Instant,
}

pub(super) struct HardwareView {
    source: Arc<dyn FrameSource>,
    head: usize,
    window: Option<NonNull<c_void>>,
    surface: Option<WindowSurface>,
    imports: HashMap<u64, (Arc<dyn GpuMemory>, Imported)>,
    pending_import: Option<PendingImport>,
    renderer: Renderer,
    retained: Option<ImportedUpdate>,
    redraw: bool,
    waiting: bool,
    capability_since: CapabilityDeadline,
    picture: Option<(f32, f32, f32)>,
    previous_picture: Option<(f32, f32, f32)>,
    session_active: bool,
    window_quarantined: bool,
}

impl HardwareView {
    pub(super) unsafe fn attach(
        machine: Machine,
        head: usize,
        window: NonNull<c_void>,
    ) -> io::Result<Self> {
        // SAFETY: the outer JNI view holds the native window until this drops.
        let (renderer, surface) = unsafe { Renderer::for_window(window.as_ptr()) }?;
        let source = machine.android_frame_source().map_err(io::Error::other)?;
        source.set_android_renderer_ready(true);
        Ok(Self {
            source,
            head,
            window: Some(window),
            surface: Some(surface),
            imports: HashMap::new(),
            pending_import: None,
            renderer,
            retained: None,
            redraw: false,
            waiting: false,
            capability_since: CapabilityDeadline::default(),
            picture: None,
            previous_picture: None,
            session_active: true,
            window_quarantined: false,
        })
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) -> io::Result<()> {
        self.drop_surface();
        if !self.session_active {
            return Err(io::Error::other("Android display unavailable"));
        }
        if width == 0 || height == 0 {
            return Ok(());
        }
        let window = self
            .window
            .ok_or_else(|| io::Error::other("Android window was destroyed"))?;
        // SAFETY: the JNI view owns the native window reference.
        self.surface = Some(unsafe { self.renderer.attach_window(window.as_ptr()) }?);
        self.redraw = true;
        Ok(())
    }

    pub(super) fn present(&mut self) -> io::Result<Option<PresentOutcome>> {
        if self.surface.is_none() {
            self.waiting = false;
            return Ok(None);
        }
        let result = self.present_latest(Instant::now() + FRAME_DEADLINE);
        if result
            .as_ref()
            .is_err_and(|error| error.kind() != io::ErrorKind::Unsupported)
        {
            if let Some(lease) = self
                .retained
                .as_ref()
                .and_then(|frame| frame.hold.as_deref())
                .and_then(|hold| hold.downcast_ref::<AndroidFrameLease>())
            {
                lease.fail();
            }
            self.retained = None;
            self.drop_surface();
            self.source.set_android_renderer_ready(false);
            self.session_active = false;
            self.pending_import = None;
            self.imports.clear();
        }
        result
    }

    fn present_latest(&mut self, deadline: Instant) -> io::Result<Option<PresentOutcome>> {
        self.waiting = false;
        if let Some(error) = self.source.android_terminal_error() {
            return Err(io::Error::other(error));
        }
        self.imports.retain(|_, (slot, _)| {
            slot.as_any()
                .downcast_ref::<AndroidSlot>()
                .is_some_and(|slot| !slot.is_retired())
        });
        for _ in 0..MAX_SLOTS {
            let Some(mut pending) = self.pending_import.take().or_else(|| {
                self.source
                    .take_pending_import()
                    .map(|memory| PendingImport {
                        memory,
                        image: None,
                        since: Instant::now(),
                    })
            }) else {
                break;
            };
            let slot = pending
                .memory
                .as_any()
                .downcast_ref::<AndroidSlot>()
                .ok_or_else(|| io::Error::other("unexpected Android display slot"))?;
            if slot.is_retired() {
                continue;
            }
            let id = slot.allocation_id();
            if self.imports.len() >= MAX_SLOTS || self.imports.contains_key(&id) {
                return Err(io::Error::other(
                    "Android display slot pool is full or repeated",
                ));
            }
            if Instant::now() >= deadline {
                return self.defer_import(pending);
            }
            if pending.image.is_none() {
                let (width, height) = slot.dimensions();
                // SAFETY: pending holds a validated AHB with an exclusive Vulkan import.
                let result = unsafe {
                    self.renderer.prepare_import_until(
                        slot.buffer.as_ptr(),
                        width,
                        height,
                        deadline,
                    )
                };
                match result {
                    Ok(image) => pending.image = Some(image),
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                        return self.defer_import(pending);
                    }
                    Err(error) => return Err(error),
                }
            }
            if slot.needs_initial_release() {
                // SAFETY: the Iris producer waits for the readiness acknowledgement.
                let result = unsafe {
                    pending
                        .image
                        .as_mut()
                        .unwrap()
                        .release_initial_until(deadline)
                };
                if let Err(error) = result {
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) {
                        return self.defer_import(pending);
                    }
                    return Err(error);
                }
            }
            if Instant::now() >= deadline {
                return self.defer_import(pending);
            }
            if slot.import_ready_until(deadline)? {
                self.imports
                    .insert(id, (pending.memory, pending.image.unwrap()));
            }
        }

        if Instant::now() >= deadline {
            self.waiting = true;
            return Ok(None);
        }

        if self
            .retained
            .as_ref()
            .is_some_and(|frame| !self.can_retain(frame))
        {
            self.retained = None;
        }
        let Some(head) = self.source.android_display_head(self.head) else {
            self.capability_since.clear();
            return Ok(None);
        };
        if !head.active {
            self.capability_since.clear();
            return Ok(None);
        }
        if head.credit < 2 {
            return Err(io::Error::other(
                "Android picture zoom requires two frame credits",
            ));
        }
        let ready = self
            .imports
            .values()
            .filter(|(memory, _)| {
                memory
                    .as_any()
                    .downcast_ref::<AndroidSlot>()
                    .is_some_and(|slot| {
                        slot.session_id() == head.session_id
                            && !slot.is_retired()
                            && head.slots.contains(&slot.region.id)
                    })
            })
            .count();
        if ready < 2 {
            if self
                .capability_since
                .expired(head.session_id, head.mode_serial, Instant::now())
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Android display needs two ready frame slots",
                ));
            }
            self.waiting = true;
            return Ok(None);
        }
        self.capability_since.clear();
        let fresh = match self.source.take_frame(self.head, &mut Vec::new()) {
            Some(Frame::Imported(frame)) => Some(frame),
            Some(_) => {
                return Err(io::Error::other(
                    "Android hardware renderer needs imported frames",
                ))
            }
            None => None,
        };
        if fresh.is_none() && !self.redraw {
            return Ok(None);
        }
        let Some(frame) = fresh.as_ref().or(self.retained.as_ref()) else {
            return Ok(None);
        };
        let slot = frame
            .memory
            .as_any()
            .downcast_ref::<AndroidSlot>()
            .ok_or_else(|| io::Error::other("unexpected Android display frame"))?;
        if slot.is_retired() {
            self.retained = None;
            return Ok(None);
        }
        let lease = frame
            .hold
            .as_deref()
            .and_then(|hold| hold.downcast_ref::<AndroidFrameLease>())
            .ok_or_else(|| io::Error::other("Android frame is missing its lease"))?;
        let (_, imported) = self.imports.get(&slot.allocation_id()).ok_or_else(|| {
            io::Error::other("Android frame arrived before its buffer was imported")
        })?;
        let surface = self.surface.as_mut().expect("attached surface");
        let (mode, viewport) = if let Some((scale, x, y)) = self.picture {
            let (width, height) = slot.dimensions();
            let mode = if scale >= 1.0 && scale.fract() == 0.0 {
                ScaleMode::Integer
            } else {
                ScaleMode::Fit
            };
            (
                mode,
                origami_render::Layout {
                    x,
                    y,
                    width: width as f32 * scale,
                    height: height as f32 * scale,
                    scale,
                },
            )
        } else {
            (
                ScaleMode::Fit,
                layout(surface.extent(), slot.dimensions(), ScaleMode::Fit),
            )
        };
        let outcome = match surface.present_with_layout_until(
            imported,
            viewport,
            frame.swap_rb,
            mode,
            deadline,
        ) {
            Ok(outcome) => outcome,
            Err(error) => {
                if error.kind() == io::ErrorKind::Unsupported {
                    self.picture = self.previous_picture;
                    self.redraw = true;
                    if let Some(frame) = fresh {
                        if self.can_retain(&frame) {
                            self.retained = Some(frame);
                        }
                    }
                } else {
                    lease.fail();
                }
                return Err(error);
            }
        };
        self.redraw = outcome != PresentOutcome::Presented;
        if outcome != PresentOutcome::SurfaceInvalidated {
            self.previous_picture = self.picture;
        }
        if let Some(frame) = fresh {
            self.retained = if self.can_retain(&frame) {
                Some(frame)
            } else {
                None
            };
        } else if self
            .retained
            .as_ref()
            .is_some_and(|frame| !self.can_retain(frame))
        {
            self.retained = None;
        }
        if self.redraw {
            self.drop_surface();
        }
        Ok(Some(outcome))
    }

    fn defer_import(&mut self, pending: PendingImport) -> io::Result<Option<PresentOutcome>> {
        if pending.since.elapsed() >= CAPABILITY_DEADLINE {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Android hardware buffer did not become ready",
            ));
        }
        self.pending_import = Some(pending);
        self.waiting = true;
        Ok(None)
    }

    pub(super) fn waiting_capabilities(&self) -> bool {
        self.waiting
    }

    pub(super) fn set_picture(&mut self, scale: f32, x: f32, y: f32) -> io::Result<()> {
        if !scale.is_finite() || scale <= 0.0 || !x.is_finite() || !y.is_finite() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid picture viewport",
            ));
        }
        let dimensions = self
            .retained
            .as_ref()
            .and_then(|frame| {
                frame
                    .memory
                    .as_any()
                    .downcast_ref::<AndroidSlot>()
                    .map(AndroidSlot::dimensions)
            })
            .or_else(|| {
                self.source
                    .heads()
                    .get(self.head)
                    .map(|head| (head.width, head.height))
            });
        if let (Some(surface), Some((width, height))) = (self.surface.as_ref(), dimensions) {
            if width > 0 && height > 0 {
                surface.validate_layout(origami_render::Layout {
                    x,
                    y,
                    width: width as f32 * scale,
                    height: height as f32 * scale,
                    scale,
                })?;
            }
        }
        self.picture = Some((scale, x, y));
        self.redraw = true;
        Ok(())
    }

    fn can_retain(&self, frame: &ImportedUpdate) -> bool {
        let Some(head) = self.source.android_display_head(self.head) else {
            return false;
        };
        let Some(slot) = frame.memory.as_any().downcast_ref::<AndroidSlot>() else {
            return false;
        };
        let Some(lease) = frame
            .hold
            .as_deref()
            .and_then(|hold| hold.downcast_ref::<AndroidFrameLease>())
        else {
            return false;
        };
        if !head.active
            || head.session_id != slot.session_id()
            || head.credit < 2
            || head.mode_serial != lease.frame.mode_serial
            || slot.is_retired()
            || !head.slots.contains(&slot.region.id)
        {
            return false;
        }
        self.imports
            .values()
            .filter(|(memory, _)| {
                memory
                    .as_any()
                    .downcast_ref::<AndroidSlot>()
                    .is_some_and(|slot| {
                        slot.session_id() == head.session_id
                            && !slot.is_retired()
                            && head.slots.contains(&slot.region.id)
                    })
            })
            .count()
            >= 2
    }

    fn drop_surface(&mut self) {
        if let Some(surface) = self.surface.take() {
            self.window_quarantined |= surface.is_quarantined();
        }
    }

    pub(super) fn close_window(&mut self) -> bool {
        self.pending_import = None;
        self.retained = None;
        self.drop_surface();
        self.window = None;
        self.window_quarantined
    }
}

impl Drop for HardwareView {
    fn drop(&mut self) {
        self.close_window();
        if self.session_active {
            let drained = self
                .source
                .begin_android_display_drain()
                .and_then(|()| self.source.finish_android_display_drain(DRAIN_DEADLINE));
            self.source.set_android_renderer_ready(false);
            if let Err(error) = drained {
                eprintln!("Origami Android display drain: {error}");
            }
        }
        self.imports.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_deadline_resets_for_new_session_and_mode() {
        let start = Instant::now();
        let mut deadline = CapabilityDeadline::default();
        assert!(!deadline.expired(1, 1, start));
        assert!(!deadline.expired(1, 1, start + Duration::from_secs(9)));
        assert!(!deadline.expired(2, 1, start + Duration::from_secs(9)));
        assert!(!deadline.expired(2, 2, start + Duration::from_secs(18)));
        assert!(deadline.expired(2, 2, start + Duration::from_secs(28)));
        deadline.clear();
        assert!(!deadline.expired(2, 2, start + Duration::from_secs(30)));
    }
}
