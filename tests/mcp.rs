use origami_engine::InputEvent;
use origami_host::broker::{Broker, Config};
use origami_host::{DebugBackend, Host, Link, LinkSink, RgbFrame, ScreenSource, SerialLineSpec};
use origami_machine::control::{write as write_record, Record};
use origami_protocol::Server;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

struct MockDebug {
    putbuf_addr: u64,
    putbuf_bytes: Vec<u8>,
}

impl DebugBackend for MockDebug {
    fn status(&self) -> Result<Value, String> {
        Ok(json!({
            "running": true,
            "gdb_port": 12345,
            "arch": "mips64",
            "cpus": [{ "index": 0, "pc": "0x88001000", "halted": false }],
        }))
    }
    fn pause(&self) -> Result<Value, String> {
        Ok(json!({ "running": false }))
    }
    fn resume(&self) -> Result<Value, String> {
        Ok(json!({ "running": true }))
    }
    fn regs(&self, cpu: u32) -> Result<Value, String> {
        Ok(json!({ "arch": "mips64", "cpu": cpu, "groups": { "gpr": [], "special": [] } }))
    }
    fn mem(&self, _cpu: u32, _space: &str, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        if addr == self.putbuf_addr && len == self.putbuf_bytes.len() {
            return Ok(self.putbuf_bytes.clone());
        }
        Ok(vec![0x42; len])
    }
    fn translate(&self, cpu: u32, addr: u64) -> Result<Value, origami_host::DebugError> {
        Ok(json!({ "cpu": cpu, "addr": format!("0x{addr:x}"), "entries": [] }))
    }
    fn jit(&self) -> Result<Value, String> {
        Ok(json!({ "translations": 10, "one_insn_blocks": 1, "storm": false }))
    }
    fn raw(&self, command: &str, hmp: bool) -> Result<Value, String> {
        Ok(json!({ "command": command, "hmp": hmp, "output": "ok\n" }))
    }
}

struct MockScreen;

impl ScreenSource for MockScreen {
    fn capture_frame(&self, _head: u32) -> Result<RgbFrame, String> {
        Ok(RgbFrame {
            width: 2,
            height: 2,
            data: vec![
                0x20, 0x40, 0x80, 0x20, 0x40, 0x80, 0x20, 0x40, 0x80, 0x20, 0x40, 0x80,
            ],
        })
    }
    fn send_input(&self, _events: &[InputEvent]) -> Result<(), String> {
        Ok(())
    }
    fn cursor_pos(&self, _head: u32) -> Option<(i32, i32)> {
        Some((1, 1))
    }
}

fn build_test_elf32_be(sym_name: &str, sym_addr: u32, sym_size: u32) -> Vec<u8> {
    let mut strtab = vec![0u8];
    let name_off = strtab.len() as u32;
    strtab.extend_from_slice(sym_name.as_bytes());
    strtab.push(0);

    let mut symtab = vec![0u8; 16];
    symtab.extend_from_slice(&name_off.to_be_bytes());
    symtab.extend_from_slice(&sym_addr.to_be_bytes());
    symtab.extend_from_slice(&sym_size.to_be_bytes());
    symtab.push(1); // STT_OBJECT
    symtab.push(0);
    symtab.extend_from_slice(&1u16.to_be_bytes());

    let symtab_off = 52u32;
    let strtab_off = symtab_off + symtab.len() as u32;
    let shoff = strtab_off + strtab.len() as u32;

    let mut out = Vec::new();
    out.extend_from_slice(&[0x7f, b'E', b'L', b'F', 1, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&2u16.to_be_bytes()); // ET_EXEC
    out.extend_from_slice(&8u16.to_be_bytes()); // EM_MIPS
    out.extend_from_slice(&1u32.to_be_bytes()); // EV_CURRENT
    out.extend_from_slice(&sym_addr.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // phoff
    out.extend_from_slice(&shoff.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // flags
    out.extend_from_slice(&52u16.to_be_bytes()); // ehsize
    out.extend_from_slice(&32u16.to_be_bytes()); // phentsize
    out.extend_from_slice(&0u16.to_be_bytes()); // phnum
    out.extend_from_slice(&40u16.to_be_bytes()); // shentsize
    out.extend_from_slice(&3u16.to_be_bytes()); // shnum
    out.extend_from_slice(&2u16.to_be_bytes()); // shstrndx
    out.extend_from_slice(&symtab);
    out.extend_from_slice(&strtab);

    out.extend_from_slice(&[0u8; 40]); // SHT_NULL
                                       // SHT_SYMTAB
    for v in [0u32, 2, 0, 0, symtab_off, symtab.len() as u32, 2, 0, 0, 16] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    // SHT_STRTAB
    for v in [0u32, 3, 0, 0, strtab_off, strtab.len() as u32, 0, 0, 0, 0] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

fn decode_b64_simple(input: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let a = val(chunk[0]).unwrap();
        let b = val(chunk[1]).unwrap();
        out.push((a << 2) | (b >> 4));
        if chunk.len() > 2 && chunk[2] != b'=' {
            let c = val(chunk[2]).unwrap();
            out.push((b << 4) | (c >> 2));
            if chunk.len() > 3 && chunk[3] != b'=' {
                let d = val(chunk[3]).unwrap();
                out.push((c << 6) | d);
            }
        }
    }
    out
}

#[test]
fn mcp_stdio_exercises_all_seven_tools_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    std::fs::write(
        dir.path().join("machine.toml"),
        "format = 5\n[engine]\nid = \"qemu\"\n[machine]\nmodel = \"origin200\"\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"64MiB\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("logs/runner.log"),
        "boot line 1\nboot line 2\n",
    )
    .unwrap();

    let putbuf_msg = b"IRIX panic test\n";
    let elf_path = dir.path().join("unix");
    std::fs::write(
        &elf_path,
        build_test_elf32_be("putbuf", 0x8800_2000, putbuf_msg.len() as u32),
    )
    .unwrap();

    let fake = origami_engine::fake::FakeEngine::new();
    let plan = origami_engine::LaunchPlan::new("fake", dir.path().to_path_buf(), json!({}));
    let session = origami_engine::Engine::launch(&fake, plan, Arc::new(|_| {})).unwrap();
    let console_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let console_port = console_listener.local_addr().unwrap().port();
    let _console_accept = std::thread::spawn(move || {
        if let Ok((_sock, _)) = console_listener.accept() {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    });
    let (link, _) = Link::new(dir.path());
    let (broker, writer) = Broker::new(
        Config::default(),
        b"Hello\nORIGAMIsh> ",
        LinkSink(link.clone()),
    );
    link.set_writer(writer);
    link.set_port(console_port);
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
    host.set_screen_source(Arc::new(MockScreen));
    host.set_debug_backend(Some(Arc::new(MockDebug {
        putbuf_addr: 0x8800_2000,
        putbuf_bytes: putbuf_msg.to_vec(),
    })));
    let mut server = Server::bind("127.0.0.1:0", host).unwrap();
    let port = server.local_addr().port();
    write_record(
        dir.path(),
        &Record {
            pid: std::process::id(),
            control_port: port,
            name: "mcp-test".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_origami"))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let mut next_id = 1u64;
    let mut rpc = |method: &str, params: Value| -> Value {
        let id = next_id;
        next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    let init = rpc("initialize", json!({}));
    assert_eq!(init["result"]["serverInfo"]["name"], "origami");

    let list = rpc("tools/list", json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 7);

    let m = dir.path().display().to_string();

    // 1. origami_machine
    let res = rpc(
        "tools/call",
        json!({ "name": "origami_machine", "arguments": { "action": "info", "machine": m } }),
    );
    assert!(res["result"]["isError"].is_null());

    // 2. origami_console (with auto-advancing cursor)
    let c1 = rpc(
        "tools/call",
        json!({ "name": "origami_console", "arguments": { "action": "read", "machine": m, "since": 0 } }),
    );
    let c1_text = c1["result"]["content"][0]["text"].as_str().unwrap();
    assert!(c1_text.contains("Hello"), "got {c1_text}");
    let c2 = rpc(
        "tools/call",
        json!({ "name": "origami_console", "arguments": { "action": "read", "machine": m } }),
    );
    let c2_json: Value =
        serde_json::from_str(c2["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        c2_json["data"], "",
        "cursor should have advanced past Hello"
    );
    let logs = rpc(
        "tools/call",
        json!({ "name": "origami_console", "arguments": { "action": "logs", "machine": m, "stream": "runner" } }),
    );
    assert!(logs["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("boot line 2"));

    // 3. origami_guest
    let gs = rpc(
        "tools/call",
        json!({ "name": "origami_guest", "arguments": { "action": "state", "machine": m } }),
    );
    assert!(gs["result"]["isError"].is_null());

    // 4. origami_screen (inline PNG Image block!)
    let shot = rpc(
        "tools/call",
        json!({ "name": "origami_screen", "arguments": { "action": "shot", "machine": m } }),
    );
    let img_block = &shot["result"]["content"][0];
    assert_eq!(img_block["type"], "image");
    assert_eq!(img_block["mimeType"], "image/png");
    let png = decode_b64_simple(img_block["data"].as_str().unwrap());
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let px = rpc(
        "tools/call",
        json!({ "name": "origami_screen", "arguments": { "action": "pixel", "machine": m, "x": 0, "y": 0 } }),
    );
    assert!(px["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("\"r\": 32"));

    // 5. origami_input
    let inp = rpc(
        "tools/call",
        json!({ "name": "origami_input", "arguments": { "machine": m, "steps": [{ "action": "wait_ms", "ms": 1 }] } }),
    );
    assert!(inp["result"]["isError"].is_null());

    // 6. origami_debug (sym + crash + hang + status)
    let sym = rpc(
        "tools/call",
        json!({ "name": "origami_debug", "arguments": { "action": "sym", "elf": elf_path.display().to_string(), "target": "0x88002004" } }),
    );
    assert!(sym["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("putbuf+0x4"));
    let crash = rpc(
        "tools/call",
        json!({ "name": "origami_debug", "arguments": { "action": "crash", "machine": m, "elf": elf_path.display().to_string() } }),
    );
    assert!(crash["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("IRIX panic test"));
    let hang = rpc(
        "tools/call",
        json!({ "name": "origami_debug", "arguments": { "action": "hang", "machine": m, "samples": 3, "interval_ms": 0 } }),
    );
    assert!(hang["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("\"verdict\": \"hung\""));

    let gdb = rpc(
        "tools/call",
        json!({ "name": "origami_debug", "arguments": { "action": "gdb", "machine": m } }),
    );
    let gdb: Value =
        serde_json::from_str(gdb["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(gdb["connect"], "target remote 127.0.0.1:12345", "{gdb}");
    assert_eq!(gdb["setup"][0], "set architecture mips:isa64", "{gdb}");

    // 7. origami_disk (offline fixture)
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/machines/disk-irix-6.5.30.img");
    if fixture.is_file() {
        let dinfo = rpc(
            "tools/call",
            json!({ "name": "origami_disk", "arguments": { "action": "info", "target": fixture.display().to_string() } }),
        );
        assert!(dinfo["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("IRIX"));
        let dls = rpc(
            "tools/call",
            json!({ "name": "origami_disk", "arguments": { "action": "ls", "target": fixture.display().to_string(), "path": "/" } }),
        );
        assert!(dls["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unix"));
    }

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    server.shutdown();
}
