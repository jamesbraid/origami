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
        fn odpt_prefixes(path: *const c_char) -> c_int;
        fn odpt_extras(path: *const c_char, stage: *const i32, live: *mut u32) -> c_int;
        fn odpt_mode_change(path: *const c_char, stage: *const i32, out: *mut u32) -> c_int;
        fn odpt_conformance_host(path: *const c_char, stop: *const i32) -> c_int;
        #[cfg(target_os = "linux")]
        fn odpt_board(path: *const c_char, stage: *const i32, out: *mut u32) -> c_int;
        #[cfg(target_os = "linux")]
        fn odpt_board_cpu(path: *const c_char, stage: *const i32, out: *mut u32) -> c_int;
        #[cfg(target_os = "linux")]
        fn odpt_board_refuse(path: *const c_char, stage: *const i32, out: *mut u32) -> c_int;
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
        assert_eq!(size(8), std::mem::size_of::<OdpImage>());
        assert_eq!(size(9), std::mem::size_of::<OdpAdapter>());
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
    /// QEMU's glue is: its test head is driven by the stimulus callback, and its board makes
    /// memfd images for the GPU rows.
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
        for (name, _) in CHECKS.iter() {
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
    fn a_shared_memory_prefix_is_checked_at_the_start() {
        let (path, c_path) = socket("prefix");
        assert_eq!(unsafe { odpt_prefixes(c_path.as_ptr()) }, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// LEDs reach every viewer, a head says its cursor is in the pixels, and a
    /// sample the marks call for waits for the retrace its host armed.
    #[test]
    fn leds_embedded_cursor_and_retrace_reach_a_viewer() {
        use origami_display::v4::session::{Event, HelloParams, Session};
        use origami_display::v4::wire::{feat, FRAME_CURSOR_EMBEDDED};
        use std::sync::atomic::AtomicU32;

        let (path, c_path) = socket("extras");
        let stage = Arc::new(AtomicI32::new(0));
        let live = Arc::new(AtomicU32::new(0));
        let host = {
            let (c_path, stage, live) = (c_path.clone(), stage.clone(), live.clone());
            std::thread::spawn(move || unsafe {
                odpt_extras(c_path.as_ptr(), stage.as_ptr(), live.as_ptr())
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
        let hello = HelloParams {
            features: feat::INPUT,
            ..Default::default()
        };
        let mut s = Session::connect(stream, &hello).unwrap();
        let (mut leds, mut frames) = (vec![], 0);
        let want_frame = |s: &mut Session, leds: &mut Vec<u32>, frames: &mut u32| {
            s.request(0, false).unwrap();
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end {
                match s.recv(Some(Duration::from_millis(50))).unwrap() {
                    Some(Event::Frame(f)) => {
                        assert!(
                            f.frame.frame_flags & FRAME_CURSOR_EMBEDDED != 0,
                            "the head draws its cursor into its pixels"
                        );
                        *frames += 1;
                        f.release_quiet();
                        return true;
                    }
                    Some(Event::InputState { leds: l, .. }) => leds.push(l),
                    _ => {}
                }
            }
            false
        };
        assert!(want_frame(&mut s, &mut leds, &mut frames), "no first frame");
        stage.store(1, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        while !leds.contains(&6) && Instant::now() < end {
            if let Ok(Some(Event::InputState { leds: l, .. })) =
                s.recv(Some(Duration::from_millis(50)))
            {
                leds.push(l);
            }
        }
        assert!(
            leds.contains(&6),
            "a change of LEDs reaches the viewer: {leds:?}"
        );

        // A frame is wanted, a line changes, and the retrace has not come.
        let asked = live.load(Ordering::SeqCst);
        s.request(0, false).unwrap();
        stage.store(2, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_millis(400);
        while Instant::now() < end {
            if let Ok(Some(Event::Frame(_))) = s.recv(Some(Duration::from_millis(50))) {
                panic!("a frame before the retrace");
            }
        }
        assert_eq!(live.load(Ordering::SeqCst), asked, "the sample waited");
        stage.store(3, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        let mut got = false;
        while !got && Instant::now() < end {
            if let Ok(Some(Event::Frame(f))) = s.recv(Some(Duration::from_millis(50))) {
                f.release_quiet();
                got = true;
            }
        }
        assert!(got, "the retrace let the sample go");
        assert_eq!(live.load(Ordering::SeqCst), asked + 1);
        // The head was made relative; a guest device that turns absolute is told to the viewer.
        assert_eq!(s.head(0).unwrap().pointer_mode, 2);
        stage.store(4, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        let mut told = false;
        while !told && Instant::now() < end {
            if let Ok(Some(Event::Head(h))) = s.recv(Some(Duration::from_millis(50))) {
                told = h.pointer_mode == 1;
            }
        }
        assert!(told, "the viewer learned the head's pointer mode changed");
        stage.store(5, Ordering::SeqCst);
        drop(s);
        assert_eq!(host.join().unwrap(), 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A viewer's SAMPLE_NOW bound to a sample the host deferred survives a mode change, and a
    /// line the source marks while it reads back is in that sample, not a second one. The head
    /// is on a running machine: its marks wait for a retrace that never comes, so only a
    /// SAMPLE_NOW can get a sample.
    #[test]
    fn a_deferred_sample_now_survives_a_mode_change_and_takes_the_marks_made_meanwhile() {
        use origami_display::v4::session::{Event, HelloParams, Session};

        let (path, c_path) = socket("modes");
        let stage = Arc::new(AtomicI32::new(0));
        let host = {
            let (c_path, stage) = (c_path.clone(), stage.clone());
            std::thread::spawn(move || {
                let mut out = [0u32; 2];
                let rc =
                    unsafe { odpt_mode_change(c_path.as_ptr(), stage.as_ptr(), out.as_mut_ptr()) };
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
        let mut s = Session::connect(stream, &HelloParams::default()).unwrap();
        // The next frame's size, within `secs`, or none.
        let frame = |s: &mut Session, secs: u64| -> Option<(u32, u32)> {
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                if let Some(Event::Frame(f)) = s.recv(Some(Duration::from_millis(50))).unwrap() {
                    let size = (f.width, f.height);
                    f.release_quiet();
                    return Some(size);
                }
            }
            None
        };
        s.request(0, true).unwrap();
        assert_eq!(frame(&mut s, 5), Some((32, 8)), "no first frame");

        // Old enough that the request is not given the last sample.
        std::thread::sleep(Duration::from_millis(100));
        stage.store(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        s.request(0, true).unwrap();
        assert_eq!(
            frame(&mut s, 5),
            Some((48, 12)),
            "the SAMPLE_NOW was lost with the old mode"
        );

        std::thread::sleep(Duration::from_millis(100));
        stage.store(2, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        s.request(0, true).unwrap();
        assert_eq!(frame(&mut s, 5), Some((48, 12)));
        // The change was in the deferred sample: nothing is left for a second one.
        s.request(0, false).unwrap();
        assert_eq!(frame(&mut s, 1), None, "a second frame for one change");
        stage.store(3, Ordering::SeqCst);
        let (rc, [asked, sampled]) = host.join().unwrap();
        drop(s);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(rc, 0, "the host did not finish");
        assert_eq!((asked, sampled), (1, 1), "samples for one change");
    }

    /// A viewer on lent dma-bufs: the board's adapter, then what it is lent.
    #[cfg(target_os = "linux")]
    fn lent_params() -> origami_display::v4::session::HelloParams {
        use origami_display::v4::gpu_buffers::{self as gb, KindOffer};
        use origami_display::v4::wire::{self, Offer};

        let mut offer = KindOffer::new(gb::KIND_DMABUF, &[wire::FOURCC_XR24]);
        offer.modifier = vec![0];
        for i in 0..16 {
            offer.adapter[i] = 0x10 + i as u8;
            offer.adapter[16 + i] = 0xa0 + i as u8;
        }
        origami_display::v4::session::HelloParams {
            storage: vec![wire::STORAGE_DMABUF, wire::STORAGE_SHM],
            offers: vec![Offer {
                name: gb::NAME.into(),
                version_min: 1,
                version_max: 1,
                payload: gb::encode_offer(&[offer]),
            }],
            ..Default::default()
        }
    }

    #[cfg(target_os = "linux")]
    fn connect(
        path: &std::path::Path,
        params: &origami_display::v4::session::HelloParams,
    ) -> origami_display::v4::session::Session {
        let t = Instant::now();
        let stream = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(_) => {
                    assert!(t.elapsed() < Duration::from_secs(10), "no socket");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        origami_display::v4::session::Session::connect(stream, params).unwrap()
    }

    /// The next lent frame's slot and its row 3, or none within `wait`.
    #[cfg(target_os = "linux")]
    fn lent_frame(
        s: &mut origami_display::v4::session::Session,
        wait: Duration,
    ) -> Result<Option<(u32, u32)>, origami_display::v4::session::SessionError> {
        use origami_display::v4::regions::{Expect, Mapping};
        use origami_display::v4::session::{Backing, Event};

        let end = Instant::now() + wait;
        while Instant::now() < end {
            if let Some(Event::Frame(f)) = s.recv(Some(Duration::from_millis(50)))? {
                let Backing::Gpu(slot) = &f.backing else {
                    panic!("a frame on shared memory, not a dma-buf");
                };
                let fd = slot.handle.as_ref().unwrap().try_clone().unwrap();
                let len = u64::from(f.stride) * u64::from(f.height);
                let map = Mapping::map(fd, len, false, Expect::Nothing).unwrap();
                let mut px = [0u8; 4];
                map.copy_out((3 * f.stride) as usize, &mut px);
                let got = (f.frame.region, u32::from_le_bytes(px) & 0xFF_FFFF);
                f.release();
                return Ok(Some(got));
            }
        }
        Ok(None)
    }

    /// A head is read on the CPU only while a shared-memory viewer is on it.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_board_host_asks_who_reads_the_cpu_frame() {
        use origami_display::v4::session::{Event, HelloParams};

        let (path, c_path) = socket("cpu");
        let stage = Arc::new(AtomicI32::new(0));
        let host = {
            let (c_path, stage) = (c_path.clone(), stage.clone());
            std::thread::spawn(move || {
                let mut out = [9u32; 3];
                let rc =
                    unsafe { odpt_board_cpu(c_path.as_ptr(), stage.as_ptr(), out.as_mut_ptr()) };
                (rc, out)
            })
        };
        let pause = || std::thread::sleep(Duration::from_millis(150));
        let long = Duration::from_secs(5);
        let mut s = connect(&path, &lent_params());
        s.request(0, true).unwrap();
        assert!(
            lent_frame(&mut s, long).unwrap().is_some(),
            "no first frame"
        );
        stage.store(1, Ordering::SeqCst);
        pause();
        let mut shm = connect(&path, &HelloParams::default());
        shm.request(0, true).unwrap();
        let end = Instant::now() + long;
        let mut got = false;
        while !got && Instant::now() < end {
            if let Some(Event::Frame(f)) = shm.recv(Some(Duration::from_millis(50))).unwrap() {
                f.release_quiet();
                got = true;
            }
        }
        assert!(got, "the shared-memory viewer got no frame");
        stage.store(2, Ordering::SeqCst);
        pause();
        drop(shm);
        std::thread::sleep(Duration::from_millis(400));
        stage.store(3, Ordering::SeqCst);
        pause();
        stage.store(4, Ordering::SeqCst);
        let (rc, wanted) = host.join().unwrap();
        drop(s);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(rc, 0, "the host did not finish");
        assert_eq!(
            wanted,
            [0, 1, 0],
            "wanted: lent only, with a shared-memory viewer, after it left"
        );
    }

    /// A board that refuses a compose (as during a mode change) costs no connection and its
    /// picture follows by itself; one that fails it ends the connection with reason 5.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_compose_is_sampled_again_and_a_failed_one_ends_the_connection() {
        use origami_display::v4::session::SessionError;

        let (path, c_path) = socket("refuse");
        let stage = Arc::new(AtomicI32::new(0));
        let host = {
            let (c_path, stage) = (c_path.clone(), stage.clone());
            std::thread::spawn(move || {
                let mut out = [0u32; 1];
                let rc =
                    unsafe { odpt_board_refuse(c_path.as_ptr(), stage.as_ptr(), out.as_mut_ptr()) };
                (rc, out)
            })
        };
        let pause = || std::thread::sleep(Duration::from_millis(150));
        let long = Duration::from_secs(5);
        let mut s = connect(&path, &lent_params());
        s.request(0, true).unwrap();
        assert!(
            lent_frame(&mut s, long).unwrap().is_some(),
            "no first frame"
        );

        // Refused: no error, and the producer samples again by itself, with no new request or
        // draw, so the picture of that generation arrives.
        stage.store(1, Ordering::SeqCst);
        pause();
        s.request(0, false).unwrap();
        let (_, pixel) = lent_frame(&mut s, long)
            .unwrap()
            .expect("no picture after a refusal");
        assert_eq!(pixel, unsafe { odpt_pixel(1, 0, 3) } & 0xFF_FFFF);
        // A later change composes as usual.
        stage.store(2, Ordering::SeqCst);
        s.request(0, false).unwrap();
        let (_, pixel) = lent_frame(&mut s, long)
            .unwrap()
            .expect("no picture after the next change");
        assert_eq!(pixel, unsafe { odpt_pixel(2, 0, 3) } & 0xFF_FFFF);
        // Failed: the connection ends with reason 5.
        stage.store(3, Ordering::SeqCst);
        pause();
        s.request(0, false).unwrap();
        let end = Instant::now() + long;
        let err = loop {
            match s.recv(Some(Duration::from_millis(50))) {
                Err(e) => break e,
                Ok(_) => assert!(Instant::now() < end, "a failed compose ended nothing"),
            }
        };
        assert!(
            matches!(err, SessionError::GpuBuffers { reason: 5, .. }),
            "{err}"
        );
        stage.store(4, Ordering::SeqCst);
        let (rc, [composed]) = host.join().unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(rc, 0, "the host did not finish");
        assert!(composed >= 3, "composes: {composed}");
    }

    #[test]
    fn bad_configs_come_back_as_a_null_producer_and_a_reason() {
        let (path, c_path) = socket("bad");
        assert_eq!(unsafe { odpt_bad_configs(c_path.as_ptr()) }, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A board host that makes memfd "dma-bufs" and composes `odpt_pixel` into them: a viewer
    /// that matches its adapter is lent them, reads the composed picture through the handle, and
    /// sees the one marked line change.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_c_board_host_lends_images_composed_through_the_c_interface() {
        use origami_display::v4::gpu_buffers::{self as gb, KindOffer};
        use origami_display::v4::regions::{Expect, Mapping};
        use origami_display::v4::session::{Backing, Event, HelloParams, Session};
        use origami_display::v4::wire::{self, Offer};

        let (path, c_path) = socket("board");
        let stage = Arc::new(AtomicI32::new(0));
        let host = {
            let (c_path, stage) = (c_path.clone(), stage.clone());
            std::thread::spawn(move || {
                let mut out = [0u32; 3];
                let rc = unsafe { odpt_board(c_path.as_ptr(), stage.as_ptr(), out.as_mut_ptr()) };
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
        let mut offer = KindOffer::new(gb::KIND_DMABUF, &[wire::FOURCC_XR24]);
        offer.modifier = vec![0];
        for i in 0..16 {
            offer.adapter[i] = 0x10 + i as u8;
            offer.adapter[16 + i] = 0xa0 + i as u8;
        }
        let params = HelloParams {
            storage: vec![wire::STORAGE_DMABUF, wire::STORAGE_SHM],
            offers: vec![Offer {
                name: gb::NAME.into(),
                version_min: 1,
                version_max: 1,
                payload: gb::encode_offer(&[offer]),
            }],
            ..HelloParams::default()
        };
        let mut session = Session::connect(stream, &params).unwrap();
        session.request(0, true).unwrap();
        let picture = |session: &mut Session| -> Vec<u32> {
            let t = Instant::now();
            loop {
                let ev = session.recv(Some(Duration::from_millis(100))).unwrap();
                if let Some(Event::Frame(f)) = ev {
                    let Backing::Gpu(slot) = &f.backing else {
                        panic!("a frame on shared memory, not a dma-buf");
                    };
                    let fd = slot.handle.as_ref().unwrap().try_clone().unwrap();
                    let len = u64::from(f.stride) * u64::from(f.height);
                    let map = Mapping::map(fd, len, false, Expect::Nothing).unwrap();
                    let mut words = vec![0u32; (W * H) as usize];
                    for y in 0..H {
                        let mut row = [0u8; (W * 4) as usize];
                        map.copy_out((y * f.stride) as usize, &mut row);
                        for x in 0..W {
                            let o = (x * 4) as usize;
                            words[(y * W + x) as usize] =
                                u32::from_le_bytes(row[o..o + 4].try_into().unwrap()) & 0xFF_FFFF;
                        }
                    }
                    f.release();
                    return words;
                }
                assert!(t.elapsed() < Duration::from_secs(10), "no frame");
            }
        };
        let first = picture(&mut session);
        for y in 0..H {
            for x in 0..W {
                assert_eq!(
                    first[(y * W + x) as usize],
                    unsafe { odpt_pixel(0, x, y) } & 0xFF_FFFF,
                    "first picture, pixel {x},{y}"
                );
            }
        }
        stage.store(1, Ordering::SeqCst);
        session.request(0, false).unwrap();
        let second = picture(&mut session);
        for x in 0..W {
            assert_eq!(
                second[(3 * W + x) as usize],
                unsafe { odpt_pixel(1, x, 3) } & 0xFF_FFFF,
                "marked line, pixel {x}"
            );
        }
        stage.store(2, Ordering::SeqCst);
        let (rc, [made, freed, composed]) = host.join().unwrap();
        drop(session);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        assert_eq!(rc, 0, "the host did not reach step 2");
        assert!(made >= 2, "images made: {made}");
        assert!(composed >= 2, "composes: {composed}");
        let _ = freed;
    }
}
