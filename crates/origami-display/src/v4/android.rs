//! Inert stand-ins for what the old Android hardware presenter holds. The
//! session no longer produces them; they go with that presenter.

use super::super::wire::{Frame, Region};
use std::ffi::c_void;
use std::io;
use std::sync::Arc;

pub struct AndroidBuffer(*mut c_void);

// SAFETY: the pointer is never dereferenced here and nothing makes one.
unsafe impl Send for AndroidBuffer {}
// SAFETY: as for `Send`.
unsafe impl Sync for AndroidBuffer {}

impl AndroidBuffer {
    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

pub struct AndroidSlot {
    pub region: Region,
    pub buffer: Arc<AndroidBuffer>,
}

impl origami_engine::GpuMemory for AndroidSlot {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl AndroidSlot {
    pub fn session_id(&self) -> u64 {
        0
    }

    pub fn is_retired(&self) -> bool {
        true
    }

    pub fn allocation_id(&self) -> u64 {
        0
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (0, 0)
    }

    pub fn needs_initial_release(&self) -> bool {
        false
    }

    pub fn import_ready(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "Android slot retired",
        ))
    }

    pub fn import_ready_until(&self, _deadline: std::time::Instant) -> io::Result<bool> {
        Ok(false)
    }
}

pub struct AndroidFrameLease {
    pub frame: Frame,
    pub buffer: Arc<AndroidBuffer>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub fourcc: u32,
    pub stale_mode: bool,
}

impl AndroidFrameLease {
    pub fn fail(&self) {}
}
