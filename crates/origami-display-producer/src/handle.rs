//! A native buffer the producer owns, held from the moment it enters the crate as a type that
//! releases it and cannot be mistaken for a number. A pointer is only ever checked for null: on
//! 64-bit Arm Android heap pointers carry a tag in their top byte, so one that looks negative as
//! an integer is still a good buffer.

use std::ffi::c_void;
use std::io;
use std::ptr::NonNull;

/// A reference to an `AHardwareBuffer`, released on drop by the function it was given.
pub struct AhbBuffer {
    ptr: NonNull<c_void>,
    release: unsafe fn(*mut c_void),
}

// SAFETY: a hardware buffer has no thread affinity; callers serialize their own use of it.
unsafe impl Send for AhbBuffer {}

impl AhbBuffer {
    /// Take ownership of one reference to `ptr`, to be given back with `release`.
    ///
    /// # Safety
    /// `ptr` is a live buffer and the caller owns the reference being handed over.
    pub unsafe fn from_raw_with(
        ptr: *mut c_void,
        release: unsafe fn(*mut c_void),
    ) -> io::Result<AhbBuffer> {
        let ptr = NonNull::new(ptr)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "null hardware buffer"))?;
        Ok(AhbBuffer { ptr, release })
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.ptr.as_ptr()
    }
}

impl Drop for AhbBuffer {
    fn drop(&mut self) {
        // SAFETY: this value owns one reference, handed over in `from_raw_with`.
        unsafe { (self.release)(self.ptr.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RELEASED: AtomicUsize = AtomicUsize::new(0);
    static CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe fn note(p: *mut c_void) {
        RELEASED.store(p as usize, Ordering::SeqCst);
        CALLS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn a_pointer_with_its_top_byte_set_is_kept_and_released_whole() {
        // The shape of a tagged heap pointer, negative as a signed integer.
        let tagged = 0xb400_0071_2345_6000_usize;
        assert!((tagged as isize) < 0);
        let buffer = unsafe { AhbBuffer::from_raw_with(tagged as *mut c_void, note) }.unwrap();
        assert_eq!(buffer.as_ptr() as usize, tagged);
        drop(buffer);
        assert_eq!(RELEASED.load(Ordering::SeqCst), tagged);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_null_pointer_is_refused_and_released_never() {
        // Its own counter: the other test releases through `note` in parallel.
        static NULL_CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe fn count(_: *mut c_void) {
            NULL_CALLS.fetch_add(1, Ordering::SeqCst);
        }
        assert!(unsafe { AhbBuffer::from_raw_with(std::ptr::null_mut(), count) }.is_err());
        assert_eq!(NULL_CALLS.load(Ordering::SeqCst), 0);
    }
}
