//! The NDK's hardware buffers on the receiving end.

use super::Description;
use crate::sys::UnixStream;
use crate::wire::GpuRegion;
use std::ffi::c_void;
use std::io;
use std::os::fd::AsRawFd;
use std::ptr::NonNull;

#[repr(C)]
#[derive(Default)]
struct Desc {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    rfu0: u32,
    rfu1: u64,
}

#[link(name = "android")]
extern "C" {
    fn AHardwareBuffer_recvHandleFromUnixSocket(
        fd: libc::c_int,
        buffer: *mut *mut c_void,
    ) -> libc::c_int;
    fn AHardwareBuffer_describe(buffer: *const c_void, desc: *mut Desc);
    fn AHardwareBuffer_release(buffer: *mut c_void);
}

/// One reference to an `AHardwareBuffer`. A pointer is only checked for null: on 64-bit Arm
/// heap pointers carry a tag in their top byte.
pub(super) struct Buffer(NonNull<c_void>);

// SAFETY: a hardware buffer has no thread affinity; the frame lease orders CPU and GPU access.
unsafe impl Send for Buffer {}
// SAFETY: as for `Send`.
unsafe impl Sync for Buffer {}

impl Buffer {
    /// Block until the producer sends the next handle on `side`.
    pub(super) fn receive(side: &UnixStream) -> io::Result<Buffer> {
        let mut buffer = std::ptr::null_mut();
        // SAFETY: `side` is a connected Unix stream and `buffer` is valid storage.
        let code =
            unsafe { AHardwareBuffer_recvHandleFromUnixSocket(side.as_raw_fd(), &mut buffer) };
        if code != 0 {
            return Err(io::Error::other(format!(
                "AHardwareBuffer_recvHandleFromUnixSocket returned {code}"
            )));
        }
        NonNull::new(buffer)
            .map(Buffer)
            .ok_or_else(|| io::Error::other("the handle receive returned a null buffer"))
    }

    pub(super) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    pub(super) fn describe(&self, _plane: &GpuRegion) -> Description {
        let mut d = Desc::default();
        // SAFETY: a live buffer and a writable descriptor.
        unsafe { AHardwareBuffer_describe(self.0.as_ptr(), &mut d) };
        Description {
            width: d.width,
            height: d.height,
            layers: d.layers,
            format: d.format,
            usage: d.usage,
            stride: d.stride,
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the receive handed this value its own reference.
        unsafe { AHardwareBuffer_release(self.0.as_ptr()) };
    }
}
