//! The native half of `SpawnBenchTest`: busy threads running cold arm64 code while children
//! start through the product's spawn path.

use origami_machine::supervisor::{ChildIo, Io, ManagedChild};
use std::ffi::c_void;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The OS error behind the last failed start, 0 if it had none: an app's stderr goes nowhere.
static FAILED_WITH: AtomicI32 = AtomicI32::new(0);

static STOP: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicI32 = AtomicI32::new(0);
static BUSY: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

/// Functions per generated region; each is two instructions the translator meets for the first time.
const FUNCTIONS: usize = 16384;

/// Run a freshly generated region of distinct functions, then drop it and make another, so
/// the translator never settles.
#[cfg(all(unix, target_arch = "aarch64"))]
fn run_cold_code() {
    const MOVZ_W0: u32 = 0x5280_0000;
    const RET: u32 = 0xd65f_03c0;
    let bytes = FUNCTIONS * 8;
    while !STOP.load(Ordering::Relaxed) {
        // SAFETY: an anonymous private mapping this thread owns, written before it is made executable.
        unsafe {
            let map = libc::mmap(
                std::ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            assert_ne!(map, libc::MAP_FAILED, "mmap");
            let code = map as *mut u32;
            for i in 0..FUNCTIONS {
                code.add(2 * i)
                    .write(MOVZ_W0 | (((i as u32) & 0xffff) << 5));
                code.add(2 * i + 1).write(RET);
            }
            assert_eq!(
                libc::mprotect(map, bytes, libc::PROT_READ | libc::PROT_EXEC),
                0,
                "mprotect"
            );
            let mut at = map as usize;
            while at < map as usize + bytes {
                std::arch::asm!(
                    "dc cvau, {0}", "dsb ish", "ic ivau, {0}", "dsb ish", "isb",
                    in(reg) at, options(nostack)
                );
                at += 16;
            }
            for i in 0..FUNCTIONS {
                let function: extern "C" fn() -> u32 = std::mem::transmute(code.add(2 * i));
                function();
            }
            libc::munmap(map, bytes);
        }
    }
}

#[cfg(not(all(unix, target_arch = "aarch64")))]
fn run_cold_code() {
    // Nothing is translated here, so there is nothing to make cold.
    let _ = FUNCTIONS;
    while !STOP.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[no_mangle]
pub extern "system" fn Java_fans_irix_origami_SpawnBench_startBusy(
    _: *mut c_void,
    _: *mut c_void,
    threads: i32,
) {
    STOP.store(false, Ordering::Relaxed);
    let mut busy = BUSY.lock().unwrap();
    for _ in 0..threads {
        busy.push(std::thread::spawn(run_cold_code));
    }
}

#[no_mangle]
pub extern "system" fn Java_fans_irix_origami_SpawnBench_stopBusy(_: *mut c_void, _: *mut c_void) {
    STOP.store(true, Ordering::Relaxed);
    for thread in BUSY.lock().unwrap().drain(..) {
        let _ = thread.join();
    }
}

/// How many starts have finished, for the test to see progress while a start is stuck.
#[no_mangle]
pub extern "system" fn Java_fans_irix_origami_SpawnBench_started(
    _: *mut c_void,
    _: *mut c_void,
) -> i32 {
    STARTED.load(Ordering::Acquire)
}

#[no_mangle]
pub extern "system" fn Java_fans_irix_origami_SpawnBench_failedWith(
    _: *mut c_void,
    _: *mut c_void,
) -> i32 {
    FAILED_WITH.load(Ordering::Acquire)
}

/// Start `/system/bin/true` `count` times and see each one exit. Returns the number that did, or
/// -1 when a start failed, -2 when `true` failed and -3 when it did not end (see `failedWith`).
#[no_mangle]
pub extern "system" fn Java_fans_irix_origami_SpawnBench_spawnTrue(
    _: *mut c_void,
    _: *mut c_void,
    count: i32,
) -> i32 {
    STARTED.store(0, Ordering::Release);
    // The app's service sits in its cache directory, which this process names by its package.
    if let Ok(cmdline) = std::fs::read("/proc/self/cmdline") {
        let package = String::from_utf8_lossy(cmdline.split(|&b| b == 0).next().unwrap_or(&[]));
        origami_machine::spawn_backend::set_service(
            format!("/data/data/{package}/cache/s/spawn").into(),
        );
    }
    for _ in 0..count {
        let io = ChildIo::new(Io::Null, Io::Null, Io::Null);
        let mut child = match ManagedChild::spawn(Command::new("/system/bin/true"), io, true) {
            Ok(child) => child,
            Err(error) => {
                FAILED_WITH.store(error.raw_os_error().unwrap_or(0), Ordering::Release);
                return -1;
            }
        };
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(status)) => {
                    FAILED_WITH.store(status.code().unwrap_or(0), Ordering::Release);
                    return -2;
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                _ => return -3,
            }
        }
        STARTED.fetch_add(1, Ordering::AcqRel);
    }
    STARTED.load(Ordering::Acquire)
}
