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
        assert!(Instant::now() < deadline, "timed out waiting for first shm frame");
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
