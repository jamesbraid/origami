//! Alt+Esc on Windows. The system takes it for itself (it cycles the windows)
//! before any window sees it, so a guest that uses it never gets it. A
//! low-level keyboard hook sees it first: while the guest holds Alt for a
//! machine, the Esc that goes with it is the guest's and goes no further.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const VK_ESCAPE: u32 = 0x1B;
static HOOK: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if k.vkCode == VK_ESCAPE {
            let down = match wparam as u32 {
                WM_SYSKEYDOWN | WM_KEYDOWN => Some(true),
                WM_SYSKEYUP | WM_KEYUP => Some(false),
                _ => None,
            };
            if let Some(down) = down {
                let mut taken = false;
                super::ui::with_ui_now(|u| taken = u.guest_alt_escape(down));
                if taken {
                    return 1;
                }
            }
        }
    }
    // SAFETY: passing the hook's own arguments on.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Install the hook on this (the event loop's) thread.
pub fn install() {
    // SAFETY: `hook` has the signature the system calls it with; a null
    // module handle is allowed for a hook on the calling thread's own code
    // with thread id 0 only for DLLs, so the exe's own handle is used.
    unsafe {
        let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
        let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), module, 0);
        if h.is_null() {
            eprintln!("origami-gui: Alt+Esc will not reach the guest: the keyboard hook failed");
        }
        HOOK.store(h as isize, Ordering::Relaxed);
    }
}

/// Take the hook out, before this thread stops serving messages: a hook whose
/// thread is not answering holds up every key in every program.
pub fn uninstall() {
    let h = HOOK.swap(0, Ordering::Relaxed);
    if h != 0 {
        // SAFETY: `h` came from SetWindowsHookExW and is unhooked once.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(h as _) };
    }
}
