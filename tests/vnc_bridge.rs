//! End-to-end integration test: `origami-display-producer` (v4 `display.sock`) ->
//! `origami_host::DisplayBridge` -> `origami_vnc::Server` -> RFB 3.8 client.

#[cfg(unix)]
#[test]
fn vnc_bridge_serves_display_sock_frames_and_input_without_stopping_producer() {
    use origami_display_producer::{Config, HeadSpec, Host, InputEvent, Marks, Producer};
    use origami_host::DisplayBridge;
    use origami_vnc::{Frame, FramebufferSource, Server};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct TestHost {
        width: u32,
        events: Arc<Mutex<Vec<InputEvent>>>,
        marks: Option<Arc<Marks>>,
    }

    impl Host for TestHost {
        fn attach(&mut self, _head: u32, marks: Arc<Marks>) {
            marks.mark_all();
            self.marks = Some(marks);
        }

        fn resolve_line(&mut self, _head: u32, y: u32, row: &mut [u32]) {
            for (x, px) in row.iter_mut().enumerate().take(self.width as usize) {
                // XR24 little-endian: 0x00_RR_GG_BB -> bytes [B, G, R, X].
                let r = (x * 40) as u32;
                let g = (y * 60) as u32;
                let b = 0x80u32;
                *px = (r << 16) | (g << 8) | b;
            }
        }

        fn inject(&mut self, ev: &InputEvent) {
            self.events.lock().unwrap().push(ev.clone());
        }
    }

    struct BridgeAdapter(Arc<DisplayBridge>);
    impl FramebufferSource for BridgeAdapter {
        fn latest_frame(&self) -> Option<Frame> {
            let (w, h, bgra) = self.0.latest_bgra_frame(0)?;
            Some(Frame::bgra(w as u16, h as u16, bgra))
        }
        fn on_key_event(&self, keysym: u32, down: bool) {
            self.0.send_rfb_key(keysym, down);
        }
        fn on_pointer_event(&self, x: u16, y: u16, button_mask: u8) {
            self.0.send_rfb_pointer(0, x, y, button_mask);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let sock = dir.path().join("display.sock");

    let events = Arc::new(Mutex::new(Vec::new()));
    let waker = Producer::waker().unwrap();
    let cfg = Config {
        name: "vnc-test".into(),
        test_head: HeadSpec {
            width: 4,
            height: 2,
            ..HeadSpec::default()
        },
        ..Config::default()
    };
    let producer = Producer::start_at(
        cfg,
        &sock,
        Box::new(TestHost {
            width: 4,
            events: events.clone(),
            marks: None,
        }),
        waker,
    )
    .unwrap();
    let handle = producer.handle();
    handle.with(|e| {
        e.add_head(HeadSpec {
            width: 4,
            height: 2,
            ..HeadSpec::default()
        })
        .unwrap();
    });

    let bridge = DisplayBridge::connect(sock.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while bridge.latest_bgra_frame(0).is_none() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for first shm frame"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let mut server = Server::bind("127.0.0.1:0", Arc::new(BridgeAdapter(bridge)), "test").unwrap();
    let mut s = TcpStream::connect(server.local_addr()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();

    // RFB 3.8 handshake (SecurityType None = 1).
    let mut ver = [0u8; 12];
    s.read_exact(&mut ver).unwrap();
    assert_eq!(&ver, b"RFB 003.008\n");
    s.write_all(b"RFB 003.008\n").unwrap();
    let mut sec = [0u8; 2];
    s.read_exact(&mut sec).unwrap();
    assert_eq!(sec, [1, 1]);
    s.write_all(&[1]).unwrap();
    let mut sec_res = [0u8; 4];
    s.read_exact(&mut sec_res).unwrap();
    assert_eq!(u32::from_be_bytes(sec_res), 0);
    // ClientInit (shared=1).
    s.write_all(&[1]).unwrap();
    let mut init = [0u8; 24];
    s.read_exact(&mut init).unwrap();
    let name_len = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
    let mut name = vec![0u8; name_len];
    s.read_exact(&mut name).unwrap();
    assert_eq!(u16::from_be_bytes([init[0], init[1]]), 4);
    assert_eq!(u16::from_be_bytes([init[2], init[3]]), 2);

    // Request non-incremental 4x2 update.
    s.write_all(&[3, 0, 0, 0, 0, 0, 0, 4, 0, 2]).unwrap();
    let mut hdr = [0u8; 16];
    s.read_exact(&mut hdr).unwrap();
    assert_eq!(hdr[0], 0); // FramebufferUpdate
    assert_eq!(u16::from_be_bytes([hdr[2], hdr[3]]), 1); // 1 rect
    let mut pixels = vec![0u8; 4 * 2 * 4];
    s.read_exact(&mut pixels).unwrap();
    // Default RFB pixel format is RGBA8888_LE: pixel (1, 1) has r=40, g=60, b=128.
    let i = (4 + 1) * 4;
    assert_eq!(&pixels[i..i + 3], &[40, 60, 128]);

    // Send KeyEvent ('a' down) and PointerEvent (left button at 2,1).
    s.write_all(&[4, 1, 0, 0, 0, 0, 0, b'a']).unwrap();
    s.write_all(&[5, 1, 0, 2, 0, 1]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while events.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "no RFB input reached producer");
        std::thread::sleep(Duration::from_millis(10));
    }

    // Detach VNC server and verify the producer is still running cleanly.
    drop(s);
    server.shutdown();
    assert!(!handle.stopped());
    drop(producer);
}

#[cfg(unix)]
#[test]
fn display_bridge_negotiates_v4_steering_and_steers_cursor() {
    use origami_display::v4::wire;
    use origami_display_producer::{Config, HeadSpec, Host, InputEvent, Marks, Producer};
    use origami_host::input::{steer_cursor, ScreenSource, SteerOpts};
    use origami_host::DisplayBridge;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    struct SteerHost {
        pos: Arc<Mutex<(i32, i32)>>,
        tx: std::sync::mpsc::Sender<(i32, i32)>,
    }

    impl Host for SteerHost {
        fn attach(&mut self, _head: u32, marks: Arc<Marks>) {
            marks.mark_all();
        }
        fn resolve_line(&mut self, _head: u32, _y: u32, row: &mut [u32]) {
            row.fill(0x0020_4080);
        }
        fn inject(&mut self, ev: &InputEvent) {
            if let InputEvent::Rel { dx, dy, .. } = *ev {
                let mut p = self.pos.lock().unwrap();
                p.0 = (p.0 + dx).clamp(0, 639);
                p.1 = (p.1 + dy).clamp(0, 479);
                let _ = self.tx.send(*p);
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let sock = dir.path().join("display.sock");

    let pos = Arc::new(Mutex::new((20, 30)));
    let (tx, rx) = std::sync::mpsc::channel();
    let cfg = Config {
        name: "steer-test".into(),
        steering: true,
        test_head: HeadSpec {
            width: 640,
            height: 480,
            pointer_mode: wire::POINTER_STEERED,
            ..HeadSpec::default()
        },
        ..Config::default()
    };
    let producer = Producer::start_at(
        cfg,
        &sock,
        Box::new(SteerHost {
            pos: pos.clone(),
            tx,
        }),
        Producer::waker().unwrap(),
    )
    .unwrap();
    let handle = producer.handle();
    let steer_handle = handle.clone();
    // Apply steer updates off the engine thread since Handle::steer locks the engine mutex.
    let steer_thread = std::thread::spawn(move || {
        while !steer_handle.stopped() {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok((x, y)) => steer_handle.steer(0, 1, x, y),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    handle.with(|e| {
        e.add_head(HeadSpec {
            width: 640,
            height: 480,
            pointer_mode: wire::POINTER_STEERED,
            ..HeadSpec::default()
        })
        .unwrap();
    });
    handle.steer(0, 1, 20, 30);

    let bridge = DisplayBridge::connect(sock).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !bridge.cursor_follow_active() || bridge.cursor_pos(0) != Some((20, 30)) {
        assert!(
            Instant::now() < deadline,
            "v4 steering did not become active"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let (steps, end) = steer_cursor(
        bridge.as_ref(),
        0,
        120,
        90,
        SteerOpts {
            tolerance: 1,
            max_iters: 16,
            settle: Duration::from_millis(20),
        },
    )
    .unwrap();
    assert!(steps >= 1);
    assert_eq!(end, Some((120, 90)));
    assert_eq!(*pos.lock().unwrap(), (120, 90));
    drop(bridge);
    drop(handle);
    drop(producer);
    let _ = steer_thread.join();
}
