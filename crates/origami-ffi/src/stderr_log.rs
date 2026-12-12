//! Android sends an app's native stderr to /dev/null, which hid every
//! `eprintln!` from the core and the display; this copies its lines to logcat.

use std::io::{self, BufRead, BufReader, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};

/// logd keeps about 4 KiB of a message, so longer lines go in pieces.
const LINE_LIMIT: usize = 4096;

/// Point `fd` at a pipe whose lines a thread hands to `sink`.
pub(crate) fn forward(fd: RawFd, sink: impl Fn(&str) + Send + 'static) -> io::Result<()> {
    let mut ends = [0; 2];
    // SAFETY: ends has room for the two descriptors pipe writes.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are new and owned here; dup2 keeps fd open.
    let read = unsafe { std::fs::File::from_raw_fd(ends[0]) };
    let write = unsafe { std::fs::File::from_raw_fd(ends[1]) };
    // The reader starts first, so a failed spawn leaves fd as it was.
    std::thread::Builder::new()
        .name("origami-stderr".into())
        .spawn(move || {
            let mut reader = BufReader::new(read);
            let mut line = Vec::new();
            while (&mut reader)
                .take(LINE_LIMIT as u64)
                .read_until(b'\n', &mut line)
                .is_ok_and(|n| n > 0)
            {
                let text = String::from_utf8_lossy(&line);
                sink(text.trim_end_matches('\n'));
                line.clear();
            }
        })?;
    // SAFETY: both descriptors are open; dup2 replaces fd atomically.
    if unsafe { libc::dup2(write.as_raw_fd(), fd) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "android")]
#[link(name = "log")]
extern "C" {
    fn __android_log_write(
        priority: libc::c_int,
        tag: *const libc::c_char,
        text: *const libc::c_char,
    ) -> libc::c_int;
}

/// Copy this process's stderr to logcat under the tag `Origami`, once.
#[cfg(target_os = "android")]
pub(crate) fn install() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use std::io::Write as _;
        // The default hook prints a backtrace only when the environment asks, which an app cannot.
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            default(info);
            // A failed write must not panic inside the hook.
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                std::backtrace::Backtrace::force_capture()
            );
        }));
        let _ = forward(libc::STDERR_FILENO, |line| {
            const ANDROID_LOG_INFO: libc::c_int = 4;
            let text = std::ffi::CString::new(line.replace('\0', " ")).unwrap_or_default();
            // SAFETY: both arguments are live, NUL-terminated strings.
            unsafe { __android_log_write(ANDROID_LOG_INFO, c"Origami".as_ptr(), text.as_ptr()) };
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn lines_written_to_the_descriptor_reach_the_sink() {
        let target = std::fs::File::create("/dev/null").unwrap();
        let (tx, rx) = mpsc::channel();
        let sink = std::sync::Mutex::new(tx);
        forward(target.as_raw_fd(), move |line| {
            sink.lock().unwrap().send(line.to_owned()).unwrap();
        })
        .unwrap();
        let mut writer = &target;
        writer
            .write_all(b"origami: display: first\nsecond\n")
            .unwrap();
        let wait = Duration::from_secs(5);
        assert_eq!(rx.recv_timeout(wait).unwrap(), "origami: display: first");
        assert_eq!(rx.recv_timeout(wait).unwrap(), "second");
    }

    #[test]
    fn a_long_line_arrives_in_pieces_logcat_can_hold() {
        let target = std::fs::File::create("/dev/null").unwrap();
        let (tx, rx) = mpsc::channel();
        let sink = std::sync::Mutex::new(tx);
        forward(target.as_raw_fd(), move |line| {
            sink.lock().unwrap().send(line.len()).unwrap();
        })
        .unwrap();
        let mut writer = &target;
        writer.write_all(&[b'x'; 10_000]).unwrap();
        writer.write_all(b"\n").unwrap();
        let wait = Duration::from_secs(5);
        let pieces: Vec<_> = (0..3).map(|_| rx.recv_timeout(wait).unwrap()).collect();
        assert_eq!(pieces, [LINE_LIMIT, LINE_LIMIT, 10_000 - 2 * LINE_LIMIT]);
    }
}
