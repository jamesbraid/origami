//! A machine's display attached in this process over a version 4 socket: the
//! frame source and input an engine hands its front end when the producer
//! is another process.

use super::serve;
use super::viewer::Viewer;
use crate::{Importer, Interrupt, Taken};
use origami_engine::{
    CursorInfo, Frame, FrameSource, FrameStats, HeadInfo, InputEvent, MachineId, Result, Wake,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub struct Attached {
    viewer: Arc<Viewer>,
    id: MachineId,
    wake: Wake,
    stop: Arc<AtomicBool>,
    interrupt: Arc<Mutex<Option<Interrupt>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Attached {
    /// Serve the socket at `socket` until dropped, reconnecting while
    /// `alive` says the producer exists. `wake` is called when a head has
    /// something new and the view is shown.
    pub fn connect(
        socket: PathBuf,
        importer: Option<Arc<dyn Importer>>,
        id: MachineId,
        wake: Wake,
        alive: impl Fn() -> bool + Send + 'static,
    ) -> std::io::Result<Arc<Attached>> {
        let viewer = Arc::new(Viewer::new());
        if let Some(importer) = importer {
            viewer.set_importer(importer);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let interrupt: Arc<Mutex<Option<Interrupt>>> = Arc::default();
        let thread = {
            let (viewer, wake, stop, interrupt) = (
                viewer.clone(),
                wake.clone(),
                stop.clone(),
                interrupt.clone(),
            );
            std::thread::Builder::new()
                .name("v4-display".into())
                .spawn(move || {
                    let host = Hosted {
                        id,
                        wake: &wake,
                        stop: &stop,
                        interrupt: &interrupt,
                        alive,
                    };
                    serve::serve(&socket, &viewer, &host);
                })?
        };
        Ok(Arc::new(Attached {
            viewer,
            id,
            wake,
            stop,
            interrupt,
            thread: Mutex::new(Some(thread)),
        }))
    }

    /// The viewer this connection serves.
    pub fn viewer(&self) -> &Arc<Viewer> {
        &self.viewer
    }

    /// Typed input as one report.
    pub fn send_input(&self, events: &[InputEvent]) -> Result<()> {
        self.viewer.send_input(events)
    }
}

/// `Attached`'s side of the reconnect loop: stopped by its flag, and alive
/// while the engine says the producer exists.
struct Hosted<'a, F: Fn() -> bool> {
    id: MachineId,
    wake: &'a Wake,
    stop: &'a AtomicBool,
    interrupt: &'a Mutex<Option<Interrupt>>,
    alive: F,
}

impl<F: Fn() -> bool> serve::Host for Hosted<'_, F> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn set_interrupt(&self, interrupt: Interrupt) {
        *lock(self.interrupt) = Some(interrupt);
    }

    fn wake(&self) {
        (self.wake)(self.id);
    }

    fn alive(&self, _: u32) -> bool {
        (self.alive)()
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.viewer.close();
        if let Some(interrupt) = lock(&self.interrupt).as_ref() {
            interrupt();
        }
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }
}

impl FrameSource for Attached {
    fn heads(&self) -> Vec<HeadInfo> {
        self.viewer.heads()
    }

    fn take_frame(&self, head: usize, pixels: &mut Vec<u8>) -> Option<Frame> {
        match self.viewer.take(head, pixels) {
            Taken::Frame(update) => Some(Frame::Rows(update)),
            Taken::Imported(imported) => Some(Frame::Imported(imported)),
            _ => None,
        }
    }

    fn take_pending_import(&self) -> Option<Arc<dyn origami_engine::GpuMemory>> {
        self.viewer.take_pending_import()
    }

    fn display_device_lost(&self, why: &str) {
        self.viewer.device_lost(why);
    }

    fn cursor(&self, head: usize, known_gen: u32) -> Option<CursorInfo> {
        self.viewer.cursor(head, known_gen)
    }

    fn set_visible(&self, visible: bool) {
        if self.viewer.set_visible(visible) {
            (self.wake)(self.id);
        }
    }

    fn stats(&self) -> Option<FrameStats> {
        let s = self.viewer.stats();
        Some(FrameStats {
            frames: s.frames,
            lines: s.lines,
            imported_lines: s.imported_lines,
            copied_bytes: s.copied_bytes,
        })
    }
}
