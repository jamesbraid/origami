//! Stand-in hardware buffers for hosts without the NDK: a shared-memory
//! region sent the way the NDK sends a handle, so the kind runs under
//! `x-test` anywhere. It is never offered to real viewers.

use crate::engine::Config;
use crate::storage::{self, Shm};
use origami_display_wire::sys::UnixStream;
use std::io;

/// The usage bits a buffer made here claims, as the NDK's would.
pub(crate) const USAGE: u64 = 3 << 4 | 1 << 8;

pub(crate) fn available(cfg: &Config) -> Result<(), String> {
    if cfg.test {
        Ok(())
    } else {
        Err("hardware buffers need an Android host".into())
    }
}

pub(crate) struct Native {
    shm: Shm,
}

impl Native {
    /// A `width` by `height` RGBA8 buffer and its row stride in pixels, which
    /// differs from the width so a viewer that assumes otherwise is caught.
    pub(crate) fn allocate(width: u32, height: u32) -> io::Result<(Native, u32)> {
        let stride = width.div_ceil(64) * 64;
        let bytes = u64::from(stride) * u64::from(height) * 4;
        let size = bytes.div_ceil(65_536) * 65_536;
        Ok((
            Native {
                shm: storage::create(size, false)?,
            },
            stride,
        ))
    }

    pub(crate) fn lock(&mut self) -> io::Result<*mut u8> {
        Ok(self.shm.map.as_ptr())
    }

    pub(crate) fn unlock(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Send the region's descriptor on `side`, on one byte.
    #[cfg(unix)]
    pub(crate) fn send_handle(&self, side: &UnixStream) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        origami_display_wire::transport::send_all(side, &[0], Some(self.shm.fd.as_raw_fd()))
    }

    #[cfg(not(unix))]
    pub(crate) fn send_handle(&self, _side: &UnixStream) -> io::Result<()> {
        Err(io::Error::other("no hardware-buffer stand-in on this host"))
    }
}
