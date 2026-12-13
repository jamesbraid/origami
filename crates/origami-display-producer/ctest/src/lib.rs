//! The producer's C interface, driven the way QEMU will: `tests/c/first_frame.c`
//! is compiled against `include/origami_display_producer.h` and runs a fake
//! host, while a Rust viewer on its socket checks what arrives.

#![cfg(unix)]

use origami_display_producer as _;

#[cfg(test)]
mod tests {
    use origami_display::v4::sys::UnixStream;
    use origami_display::v4::viewer::Viewer;
    use origami_display::Taken;
    use origami_display_producer::capi::*;
    use origami_engine::{InputEvent, Key};
    use std::ffi::{c_char, c_int, CString};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const W: u32 = 64;
    const H: u32 = 16;

    extern "C" {
        fn odpt_pixel(gen: u32, x: u32, y: u32) -> u32;
        fn odpt_sizeof(which: c_int) -> usize;
        fn odpt_run(path: *const c_char, stage: *const i32, out: *mut u32) -> c_int;
        fn odpt_bad_configs(path: *const c_char) -> c_int;
        fn odpt_conformance_host(path: *const c_char, stop: *const i32) -> c_int;
    }

    fn socket(name: &str) -> (PathBuf, CString) {
        let dir = std::env::temp_dir().join(format!("odp-ctest-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("d.sock");
        let c = CString::new(path.to_str().unwrap()).unwrap();
        (path, c)
    }

    /// The first picture the viewer takes, as 24-bit pixels, and its changed rows.
    fn take(viewer: &Viewer, picture: &mut [u32]) -> Option<Vec<(u32, u32)>> {
        let mut px = vec![];
        let Taken::Frame(u) = viewer.take(0, &mut px) else {
            return None;
        };
        assert_eq!((u.width, u.height), (W, H));
        let mut at = 0;
        for &(a, b) in &u.runs {
            for y in a..b {
                for x in 0..W {
                    let p = &px[at..at + 4];
                    picture[(y * W + x) as usize] =
                        u32::from_le_bytes([p[0], p[1], p[2], p[3]]) & 0xFF_FFFF;
                    at += 4;
                }
            }
        }
        assert_eq!(at, px.len());
        Some(u.runs)
    }

    fn wait_frame(viewer: &Viewer, picture: &mut [u32]) -> Vec<(u32, u32)> {
        let t = Instant::now();
        loop {
            if let Some(runs) = take(viewer, picture) {
                return runs;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "no frame");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_header_and_the_crate_agree_on_every_size() {
        let size = |w| unsafe { odpt_sizeof(w) };
        assert_eq!(size(0), std::mem::size_of::<OdpConfig>());
        assert_eq!(size(1), std::mem::size_of::<OdpHostOps>());
        assert_eq!(size(2), std::mem::size_of::<OdpHeadSpec>());
        assert_eq!(size(3), std::mem::size_of::<OdpHeadOps>());
        assert_eq!(size(4), std::mem::size_of::<OdpInputEvent>());
        assert_eq!(size(5), std::mem::size_of::<OdpCounters>());
        assert_eq!(size(6), std::mem::size_of::<OdpHandle>());
        assert_eq!(size(7), std::mem::offset_of!(OdpConfig, listen_fd));
    }

    #[test]
    fn a_c_host_gets_a_first_frame_then_one_changed_line() {
        let (path, c_path) = socket("frame");
        let stage = Arc::new(AtomicI32::new(0));
        let host = {
            let (c_path, stage) = (c_path.clone(), stage.clone());
            std::thread::spawn(move || {
                let mut out = [0u32; 9];
                let rc = unsafe { odpt_run(c_path.as_ptr(), stage.as_ptr(), out.as_mut_ptr()) };
                (rc, out)
            })
        };
        let t = Instant::now();
        let stream = loop {
            match UnixStream::connect(&path) {
                Ok(s) => break s,
                Err(_) => {
                    assert!(t.elapsed() < Duration::from_secs(10), "no socket");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let viewer = Arc::new(Viewer::new());
        let runner = {
            let viewer = viewer.clone();
            std::thread::spawn(move || {
                let _ = viewer.run(stream, &|| {});
            })
        };

        let mut picture = vec![0u32; (W * H) as usize];
        let runs = wait_frame(&viewer, &mut picture);
        assert_eq!(runs, vec![(0, H)], "the first frame carries every line");
        for y in 0..H {
            for x in 0..W {
                assert_eq!(
                    picture[(y * W + x) as usize],
                    unsafe { odpt_pixel(0, x, y) } & 0xFF_FFFF,
                    "pixel {x},{y}"
                );
            }
        }

        viewer
            .send_input(&[InputEvent::Key {
                key: Key::A,
                down: true,
            }])
            .unwrap();
        stage.store(1, Ordering::SeqCst);
        let runs = wait_frame(&viewer, &mut picture);
        assert_eq!(runs, vec![(3, 4)], "only the marked line is resent");
        for x in 0..W {
            assert_eq!(
                picture[(3 * W + x) as usize],
                unsafe { odpt_pixel(1, x, 3) } & 0xFF_FFFF
            );
        }
        stage.store(2, Ordering::SeqCst);

        let (rc, out) = host.join().unwrap();
        viewer.close();
        let _ = runner.join();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(rc, 0, "the host did not reach step 2");
        let [asked, rows, inputs, kind, code, down, frames, warnings, syncs] = out;
        assert!(asked >= 2, "samples asked: {asked}");
        assert_eq!(rows, H + 1, "every line once, then the marked one");
        assert_eq!((inputs, kind, down), (1, ODP_INPUT_KEY, 1));
        assert_eq!(code, 30, "evdev KEY_A");
        assert!(frames >= 2, "frames sent: {frames}");
        assert_eq!(warnings, 0);
        assert_eq!(syncs, 1, "one report, one end");
    }

    /// The suite QEMU's device runs against, against a C host built the way
    /// QEMU's glue is: its test head is driven by the stimulus callback. The
    /// GPU rows need board images, which the C interface does not have yet.
    #[test]
    fn a_c_host_passes_the_conformance_suite() {
        use display_conformance::client::Target;
        use display_conformance::{checks::CHECKS, run, Outcome};

        let (path, c_path) = socket("conformance");
        let stop = Arc::new(AtomicI32::new(0));
        let host = {
            let (c_path, stop) = (c_path.clone(), stop.clone());
            std::thread::spawn(move || unsafe {
                odpt_conformance_host(c_path.as_ptr(), stop.as_ptr())
            })
        };
        let t = Instant::now();
        while UnixStream::connect(&path).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "no socket");
            std::thread::sleep(Duration::from_millis(5));
        }
        let target = Target { path: path.clone() };
        let mut failed = vec![];
        for (name, _) in CHECKS.iter().filter(|(n, _)| !n.starts_with("gpu/")) {
            let report = run(&target, name, false, |_, _, _| {}).unwrap();
            for (n, outcome, _) in report.results {
                match outcome {
                    Outcome::Pass => {}
                    Outcome::Fail(e) => failed.push(format!("FAIL {n}: {e}")),
                    Outcome::Skip(e) => failed.push(format!("SKIP {n}: {e}")),
                }
            }
        }
        stop.store(1, Ordering::SeqCst);
        assert_eq!(host.join().unwrap(), 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    #[test]
    fn bad_configs_come_back_as_a_null_producer_and_a_reason() {
        let (path, c_path) = socket("bad");
        assert_eq!(unsafe { odpt_bad_configs(c_path.as_ptr()) }, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
