//! A reference to an Android `ANativeWindow` held for as long as a view or cube draws into it,
//! so the caller can release its own as soon as the attach call returns.

use crate::frame::{origami_surface, ORIGAMI_SURFACE_ANDROID_NATIVE_WINDOW};

#[cfg(target_os = "android")]
#[link(name = "android")]
extern "C" {
    fn ANativeWindow_acquire(window: *mut std::ffi::c_void);
    fn ANativeWindow_release(window: *mut std::ffi::c_void);
}

/// Releases the window it took on drop. Declare it after the renderer in a struct, so the
/// renderer stops drawing first.
pub(crate) struct WindowHold(
    // Only Android's drop reads it; elsewhere the value is never a window.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))] *mut std::ffi::c_void,
);

// SAFETY: an ANativeWindow reference may be released from any thread.
unsafe impl Send for WindowHold {}

impl WindowHold {
    /// Takes a reference when `surface` is an Android window. Other kinds hold nothing.
    pub(crate) fn of(surface: &origami_surface) -> WindowHold {
        if surface.kind == ORIGAMI_SURFACE_ANDROID_NATIVE_WINDOW && !surface.window.is_null() {
            #[cfg(target_os = "android")]
            // SAFETY: the caller's window is live for the attach call.
            unsafe {
                ANativeWindow_acquire(surface.window)
            };
            return WindowHold(surface.window);
        }
        WindowHold(std::ptr::null_mut())
    }
}

impl Drop for WindowHold {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        if !self.0.is_null() {
            // SAFETY: balances the acquire in `of`.
            unsafe { ANativeWindow_release(self.0) };
        }
    }
}
