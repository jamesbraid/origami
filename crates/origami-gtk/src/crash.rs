//! With `ORIGAMI_STOP_ON_CRASH` set, a fatal signal stops the process so the scenario driver can
//! read every thread's stack, then ends it with the same signal.

use libc::{c_int, sighandler_t};

pub fn stop_on_crash() {
    if std::env::var_os("ORIGAMI_STOP_ON_CRASH").is_none() {
        return;
    }
    for signal in [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
    ] {
        // SAFETY: the handler makes only async-signal-safe calls.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = crashed as *const () as sighandler_t;
            action.sa_flags = libc::SA_ONSTACK;
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

extern "C" fn crashed(signal: c_int) {
    // SAFETY: async-signal-safe calls; the raised signal is delivered when this returns.
    unsafe {
        // Where Yama lets only a parent trace, the driver's gdb is a sibling.
        libc::prctl(libc::PR_SET_PTRACER, libc::PR_SET_PTRACER_ANY);
        libc::kill(libc::getpid(), libc::SIGSTOP);
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}
