//! Stand-in hardware buffers for hosts without the NDK, so the viewer's handling runs in tests
//! anywhere: the producer's own stand-in sends a memfd on one byte. A viewer never offers the kind
//! here, so no real producer sends them.

use super::{Description, FORMAT_RGBA8};
use crate::sys::{Passed, UnixStream};
use crate::wire::GpuRegion;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io;

/// The byte a buffer arrives on says how it describes itself: 0 as its region says, and the rest
/// each wrong in one way, for tests of the checks.
pub(super) struct Buffer {
    _fd: Passed,
    flaw: u8,
}

impl Buffer {
    #[cfg(unix)]
    pub(super) fn receive(side: &UnixStream) -> io::Result<Buffer> {
        use crate::sys::AsSock;
        let mut byte = [0u8; 1];
        let mut passed = VecDeque::new();
        let (n, cut) = crate::sys::recv(side.sock(), &mut byte, &mut passed)?;
        match (n, cut, passed.pop_front()) {
            (1, false, Some(fd)) if passed.is_empty() => Ok(Buffer {
                _fd: fd,
                flaw: byte[0],
            }),
            _ => Err(io::Error::other("not a stand-in buffer handle")),
        }
    }

    #[cfg(not(unix))]
    pub(super) fn receive(_: &UnixStream) -> io::Result<Buffer> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no NDK here"))
    }

    pub(super) fn as_ptr(&self) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn describe(&self, plane: &GpuRegion) -> Description {
        let mut d = Description {
            width: plane.width,
            height: plane.height,
            layers: 1,
            format: FORMAT_RGBA8,
            usage: 0x130,
            stride: plane.stride / 4,
        };
        match self.flaw {
            1 => d.width += 1,
            2 => d.layers = 2,
            3 => d.format = 2,
            4 => d.usage = 0x30,
            _ => {}
        }
        d
    }
}
