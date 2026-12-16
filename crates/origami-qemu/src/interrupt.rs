//! Ctrl-C as the cancel of a start that is waiting for QEMU. The binary that
//! owns the process installs it; the library only reads it.

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::Mutex;

static RAISED: AtomicBool = AtomicBool::new(false);

/// The handlers to put back, and how many guards hold the signals.
#[cfg(unix)]
static HELD: Mutex<(usize, Vec<libc::sigaction>)> = Mutex::new((0, Vec::new()));

#[cfg(unix)]
const SIGNALS: [libc::c_int; 2] = [libc::SIGINT, libc::SIGTERM];

#[cfg(unix)]
extern "C" fn raise(_: libc::c_int) {
    RAISED.store(true, Ordering::SeqCst);
}

/// Holds SIGINT and SIGTERM, raising a flag instead of ending the process,
/// until dropped. Elsewhere than Unix the signals keep their effect.
pub struct Interrupt(());

impl Interrupt {
    /// Hold the signals. Guards nest: the first saves the handlers, the last puts them back.
    pub fn catch() -> Self {
        #[cfg(unix)]
        {
            let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
            if held.0 == 0 {
                RAISED.store(false, Ordering::SeqCst);
                held.1 = SIGNALS
                    .iter()
                    .map(|&signal| {
                        // SAFETY: the handler only stores to an atomic.
                        unsafe {
                            let mut new: libc::sigaction = std::mem::zeroed();
                            new.sa_sigaction = raise as *const () as libc::sighandler_t;
                            libc::sigemptyset(&mut new.sa_mask);
                            // What signal() did, so a read or wait the signal hits goes on.
                            new.sa_flags = libc::SA_RESTART;
                            let mut old: libc::sigaction = std::mem::zeroed();
                            libc::sigaction(signal, &new, &mut old);
                            old
                        }
                    })
                    .collect();
            }
            held.0 += 1;
        }
        Self(())
    }
}

#[cfg(unix)]
impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.0 -= 1;
        if held.0 == 0 {
            for (&signal, old) in SIGNALS.iter().zip(&held.1) {
                // SAFETY: puts back the action `catch` replaced, flags included.
                unsafe { libc::sigaction(signal, old, std::ptr::null_mut()) };
            }
        }
    }
}

/// Whether a signal arrived since the first guard was taken. It stays true
/// after the guards drop, so a signal that came with QEMU's greeting is not lost.
pub fn raised() -> bool {
    RAISED.load(Ordering::SeqCst)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn action(signal: libc::c_int) -> libc::sigaction {
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(signal, std::ptr::null(), &mut old) };
        old
    }

    /// One test, because the signals and the flag belong to the process.
    #[test]
    fn a_caught_signal_is_kept_and_the_old_action_comes_back_whole() {
        // An action with flags that signal() would lose.
        let mut mine: libc::sigaction = unsafe { std::mem::zeroed() };
        mine.sa_sigaction = libc::SIG_IGN;
        mine.sa_flags = libc::SA_RESTART | libc::SA_NODEFER;
        unsafe { libc::sigaction(libc::SIGTERM, &mine, std::ptr::null_mut()) };

        let outer = Interrupt::catch();
        assert_ne!(action(libc::SIGTERM).sa_flags & libc::SA_RESTART, 0);
        let inner = Interrupt::catch();
        assert!(!raised());
        unsafe { libc::raise(libc::SIGTERM) };
        assert!(raised());
        // A second guard going away does not put the handlers back under the first.
        drop(inner);
        assert_eq!(
            action(libc::SIGTERM).sa_sigaction,
            raise as *const () as libc::sighandler_t
        );
        drop(outer);
        let back = action(libc::SIGTERM);
        assert_eq!(back.sa_sigaction, libc::SIG_IGN);
        assert_ne!(back.sa_flags & libc::SA_NODEFER, 0);
        // The signal caught in the last round is still known.
        assert!(raised());
        let default: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(libc::SIGTERM, &default, std::ptr::null_mut()) };
    }
}
