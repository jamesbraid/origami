//! The NDK's hardware buffers: allocate, lock for the CPU, and send the
//! handle over a unix socket.

use crate::engine::Config;
use crate::handle::AhbBuffer;
use origami_display_wire::sys::UnixStream;
use std::ffi::c_void;
use std::io;
use std::os::fd::AsRawFd;
use std::ptr;

const CPU_WRITE_OFTEN: u64 = 3 << 4;
const GPU_SAMPLED_IMAGE: u64 = 1 << 8;
const RGBA8: u32 = 1;

/// The usage bits a buffer made here carries.
pub(crate) const USAGE: u64 = CPU_WRITE_OFTEN | GPU_SAMPLED_IMAGE;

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
    fn AHardwareBuffer_allocate(desc: *const Desc, out: *mut *mut c_void) -> libc::c_int;
    fn AHardwareBuffer_describe(buffer: *const c_void, desc: *mut Desc);
    fn AHardwareBuffer_release(buffer: *mut c_void);
    fn AHardwareBuffer_sendHandleToUnixSocket(
        buffer: *const c_void,
        fd: libc::c_int,
    ) -> libc::c_int;
    fn AHardwareBuffer_lock(
        buffer: *mut c_void,
        usage: u64,
        fence: libc::c_int,
        rect: *const c_void,
        address: *mut *mut c_void,
    ) -> libc::c_int;
    fn AHardwareBuffer_unlock(buffer: *mut c_void, fence: *mut libc::c_int) -> libc::c_int;
}

unsafe fn release_buffer(buffer: *mut c_void) {
    // SAFETY: the caller owns one reference to `buffer`.
    unsafe { AHardwareBuffer_release(buffer) }
}

fn ndk(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result.saturating_abs()))
    }
}

pub(crate) fn available(_: &Config) -> Result<(), String> {
    Ok(())
}

pub(crate) struct Native {
    ahb: AhbBuffer,
    locked: bool,
}

impl Native {
    /// A `width` by `height` RGBA8 buffer and its row stride in pixels.
    pub(crate) fn allocate(width: u32, height: u32) -> io::Result<(Native, u32)> {
        let mut desc = Desc {
            width,
            height,
            layers: 1,
            format: RGBA8,
            usage: USAGE,
            ..Desc::default()
        };
        let mut ptr = ptr::null_mut();
        // SAFETY: the C descriptor and out pointer have the NDK layout.
        ndk(unsafe { AHardwareBuffer_allocate(&desc, &mut ptr) })?;
        // SAFETY: the allocation call gave us one reference to a live buffer.
        let ahb = unsafe { AhbBuffer::from_raw_with(ptr, release_buffer) }?;
        // SAFETY: the buffer is live and desc is writable for the descriptor.
        unsafe { AHardwareBuffer_describe(ahb.as_ptr(), &mut desc) };
        if desc.width != width || desc.height != height || desc.layers != 1 || desc.format != RGBA8
        {
            return Err(io::Error::other("the buffer is not the one asked for"));
        }
        Ok((Native { ahb, locked: false }, desc.stride))
    }

    /// The CPU address of the whole buffer; `unlock` ends it.
    pub(crate) fn lock(&mut self) -> io::Result<*mut u8> {
        let mut address = ptr::null_mut();
        // SAFETY: a lent slot is never filled, so no GPU read or CPU lock is outstanding.
        ndk(unsafe {
            AHardwareBuffer_lock(
                self.ahb.as_ptr(),
                CPU_WRITE_OFTEN,
                -1,
                ptr::null(),
                &mut address,
            )
        })?;
        self.locked = true;
        if address.is_null() {
            self.unlock()?;
            return Err(io::Error::other("lock returned no CPU address"));
        }
        Ok(address.cast())
    }

    pub(crate) fn unlock(&mut self) -> io::Result<()> {
        if !std::mem::replace(&mut self.locked, false) {
            return Ok(());
        }
        // SAFETY: this lock is held; a null fence out-pointer waits for completion.
        ndk(unsafe { AHardwareBuffer_unlock(self.ahb.as_ptr(), ptr::null_mut()) })
    }

    /// Send the buffer's handle on `side`.
    pub(crate) fn send_handle(&self, side: &UnixStream) -> io::Result<()> {
        // SAFETY: the native buffer and the connected stream are live.
        ndk(unsafe { AHardwareBuffer_sendHandleToUnixSocket(self.ahb.as_ptr(), side.as_raw_fd()) })
    }
}
