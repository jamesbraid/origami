use origami_host::broker::{Broker, Config};
use origami_host::{DebugBackend, Host, Link, LinkSink, RgbFrame, ScreenSource, SerialLineSpec};
use origami_protocol::{Client, Server};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

struct LoopDebugBackend {
    pcs: Vec<u64>,
    idx: AtomicUsize,
    gdb_port: u16,
}

impl DebugBackend for LoopDebugBackend {
    fn status(&self) -> Result<Value, String> {
        let i = self.idx.fetch_add(1, Ordering::Relaxed);
        let pc = self.pcs[i.min(self.pcs.len() - 1)];
        Ok(json!({
            "running": true,
            "gdb_port": self.gdb_port,
            "arch": "mips64",
            "cpus": [{ "index": 0, "pc": format!("0x{pc:x}"), "halted": false, "thread_id": 100 }],
        }))
    }

    fn pause(&self) -> Result<Value, String> {
        Ok(json!({ "running": false }))
    }

    fn resume(&self) -> Result<Value, String> {
        Ok(json!({ "running": true }))
    }

    fn regs(&self, cpu: u32) -> Result<Value, String> {
        Ok(json!({
            "arch": "mips64",
            "cpu": cpu,
            "groups": {
                "gpr": [{ "reg": "r29", "bits": 64, "value": "0xffffffff88100000" }],
                "special": [{ "reg": "pc", "bits": 64, "value": "0x88001234" }],
            }
        }))
    }

    fn mem(&self, _cpu: u32, space: &str, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        let fill = if space == "physical" {
            0x55
        } else {
            (addr & 0xff) as u8
        };
        Ok(vec![fill; len])
    }

    fn translate(&self, cpu: u32, addr: u64) -> Result<Value, origami_host::DebugError> {
        Ok(json!({
            "cpu": cpu,
            "addr": format!("0x{addr:x}"),
            "entries": [{ "vaddr": format!("0x{addr:x}"), "paddr": "0x1000" }],
        }))
    }

    fn jit(&self) -> Result<Value, String> {
        Ok(json!({ "translations": 64, "one_insn_blocks": 4, "storm": false }))
    }

    fn raw(&self, command: &str, hmp: bool) -> Result<Value, String> {
        Ok(json!({ "command": command, "hmp": hmp, "output": "ok\n" }))
    }
}

struct StaticScreen;

impl ScreenSource for StaticScreen {
    fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
        Ok(RgbFrame {
            width: 4,
            height: 4,
            data: vec![0x11; 4 * 4 * 3],
        })
    }

    fn send_input(&self, _events: &[origami_engine::InputEvent]) -> Result<(), String> {
        Ok(())
    }

    fn cursor_pos(&self, _head: u32) -> Option<(i32, i32)> {
        Some((2, 2))
    }
}

#[test]
fn debug_endpoints_and_concurrent_requests_work_with_open_gdb_port() {
    // Hold a real loopback listener to represent an active, uncontended GDB stub.
    let gdb_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gdb_port = gdb_listener.local_addr().unwrap().port();
    let gdb_accept = thread::spawn(move || {
        let (mut sock, _) = gdb_listener.accept().unwrap();
        let mut buf = [0u8; 4];
        let _ = sock.read(&mut buf);
        let _ = sock.write_all(b"+");
        thread::sleep(Duration::from_millis(200));
    });

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    let fake = origami_engine::fake::FakeEngine::new();
    let plan = origami_engine::LaunchPlan::new("fake", dir.path().to_path_buf(), json!({}));
    let session = origami_engine::Engine::launch(&fake, plan, Arc::new(|_| {})).unwrap();
    let (link, tail) = Link::new(dir.path());
    let (broker, writer) = Broker::new(Config::default(), &tail, LinkSink(link.clone()));
    link.set_writer(writer);
    let host = Host::with_lines(
        "fake",
        dir.path(),
        dir.path(),
        false,
        session,
        vec![SerialLineSpec {
            name: "console".into(),
            primary: true,
            broker,
            link,
        }],
        Vec::new(),
    );
    host.set_gdb_port(Some(gdb_port));
    host.set_debug_backend(Some(Arc::new(LoopDebugBackend {
        pcs: vec![0x8800_1234, 0x8800_1234, 0x8800_1234],
        idx: AtomicUsize::new(0),
        gdb_port,
    })));
    host.set_screen_source(Arc::new(StaticScreen));
    let mut server = Server::bind("127.0.0.1:0", host).unwrap();
    let port = server.local_addr().port();

    // Hold a simulated GDB client open concurrently.
    let mut gdb_client = std::net::TcpStream::connect(("127.0.0.1", gdb_port)).unwrap();
    gdb_client.write_all(b"$q").unwrap();
    let mut ack = [0u8; 1];
    gdb_client.read_exact(&mut ack).unwrap();
    assert_eq!(&ack, b"+");

    // Verify debug endpoints + concurrent screen shot + status work while GDB is connected.
    let mut c = Client::connect(port, Duration::from_secs(5)).unwrap();
    let st = c.debug_status().unwrap();
    assert_eq!(st["gdb_port"], gdb_port);
    assert_eq!(st["cpus"][0]["pc"], "0x88001234");
    assert_eq!(c.debug_pause().unwrap()["running"], false);
    assert_eq!(c.debug_resume().unwrap()["running"], true);
    assert_eq!(
        c.debug_regs(0).unwrap()["groups"]["special"][0]["reg"],
        "pc"
    );
    let mem = c.debug_mem(0, "virtual", 0x8800_12ab, 16).unwrap();
    assert_eq!(mem, vec![0xab; 16]);
    let pmem = c.debug_mem(0, "physical", 0x1000, 8).unwrap();
    assert_eq!(pmem, vec![0x55; 8]);
    assert_eq!(c.debug_translate(0, 0x8800_1234).unwrap()["cpu"], 0);
    assert_eq!(c.debug_jit().unwrap()["storm"], false);
    assert_eq!(c.debug_raw("info version", true).unwrap()["hmp"], true);

    let hang = c.debug_hang(3, 0, Duration::from_secs(5)).unwrap();
    assert_eq!(hang["verdict"], "hung");
    assert_eq!(hang["distinct_pcs"], 1);
    assert_eq!(hang["pcs"][0], "0x88001234");

    // Run concurrent debug regs + screen shot + guest state requests.
    let t_regs = thread::spawn(move || {
        let mut client = Client::connect(port, Duration::from_secs(5)).unwrap();
        client.debug_regs(0).unwrap()
    });
    let t_shot = thread::spawn(move || {
        let mut client = Client::connect(port, Duration::from_secs(5)).unwrap();
        client.screenshot_png(0).unwrap()
    });
    let t_status = thread::spawn(move || {
        let mut client = Client::connect(port, Duration::from_secs(5)).unwrap();
        client
            .call_data(&origami_protocol::Request::Status {})
            .unwrap()
    });
    assert_eq!(t_regs.join().unwrap()["cpu"], 0);
    let png = t_shot.join().unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(t_status.join().unwrap()["gdb_port"], gdb_port);

    // Confirm OpenAPI advertises the debug routes.
    let api = c.openapi().unwrap();
    for path in [
        "/v1/debug/status",
        "/v1/debug/pause",
        "/v1/debug/resume",
        "/v1/debug/regs",
        "/v1/debug/mem",
        "/v1/debug/translate",
        "/v1/debug/jit",
        "/v1/debug/hang",
        "/v1/debug/raw",
    ] {
        assert!(
            api["paths"][path].is_object(),
            "missing {path} in openapi.json"
        );
    }

    drop(gdb_client);
    gdb_accept.join().unwrap();
    server.shutdown();
}
