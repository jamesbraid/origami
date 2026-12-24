//! Synchronous pure-`std` MCP server over stdio JSON-RPC 2.0.
//!
//! Avoids pulling `rmcp`/`tokio` into `Cargo.lock` so offline builds stay
//! fast, license notices stay clean, and Android/FFI builds never link async.

use crate::disk;
use crate::guest_interact;
use origami_debug::{decode_crash, ElfImage};
use origami_host::client::{self, Patterns};
use origami_host::serial_xfer::encode_base64;
use origami_machine::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PROTOCOL_VERSION: &str = "2024-11-05";
const DEFAULT_SHOT_MAX_WIDTH: u32 = 1280;

pub struct McpServer {
    /// Automatic per-session byte offset keyed by `(control_dir, line)`.
    console_cursors: HashMap<(String, String), u64>,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self {
            console_cursors: HashMap::new(),
        }
    }

    pub fn serve_stdio(&mut self) -> Result<()> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    let err = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": format!("parse error: {e}") }
                    });
                    writeln!(writer, "{err}")?;
                    writer.flush()?;
                    continue;
                }
            };
            if let Some(reply) = self.handle_message(&msg) {
                writeln!(writer, "{reply}")?;
                writer.flush()?;
            }
        }
    }

    pub fn handle_message(&mut self, msg: &Value) -> Option<Value> {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let id = msg.get("id").cloned();
        // Notifications have no id and expect no reply.
        let id = id?;
        let params = msg.get("params").unwrap_or(&Value::Null);
        match method {
            "initialize" => Some(rpc_ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "origami",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )),
            "ping" => Some(rpc_ok(id, json!({}))),
            "tools/list" => Some(rpc_ok(id, json!({ "tools": tool_schemas() }))),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").unwrap_or(&Value::Null);
                match self.call_tool(name, args) {
                    Ok(result) => Some(rpc_ok(id, result)),
                    Err(err) => Some(rpc_ok(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": err.to_string() }],
                            "isError": true,
                        }),
                    )),
                }
            }
            _ => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            })),
        }
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> Result<Value> {
        match name {
            "origami_machine" => self.tool_machine(args),
            "origami_console" => self.tool_console(args),
            "origami_guest" => self.tool_guest(args),
            "origami_screen" => self.tool_screen(args),
            "origami_input" => self.tool_input(args),
            "origami_debug" => self.tool_debug(args),
            "origami_disk" => self.tool_disk(args),
            other => Err(format!("unknown tool '{other}'").into()),
        }
    }

    fn tool_machine(&mut self, args: &Value) -> Result<Value> {
        let action = req_str(args, "action")?;
        match action {
            "ps" => {
                let sessions = client::list_sessions()?;
                let rows: Vec<Value> = sessions
                    .iter()
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "engine": s.engine,
                            "preset": s.preset,
                            "state": s.state,
                            "ports": s.ports,
                            "dir": s.dir,
                            "pid": s.pid,
                            "ephemeral": s.ephemeral,
                            "state_dir": s.state_dir,
                        })
                    })
                    .collect();
                Ok(text_result(&Value::Array(rows)))
            }
            "info" => {
                let control_dir = resolve_control_dir(args)?;
                let status = client::status_json(&control_dir)?.unwrap_or_else(
                    || json!({ "state": "stopped", "dir": control_dir.display().to_string() }),
                );
                Ok(text_result(&status))
            }
            "create" => {
                let dir = PathBuf::from(req_str(args, "dir")?);
                let preset = req_str(args, "preset")?;
                let rt = origami_qemu::runtime::Runtime::locate()?;
                let engine = origami_qemu::QemuEngine::new(rt);
                let mut spec = origami_core::MachineSpec::new(&dir, preset);
                if let Some(mem) = args.get("memory_per_node_mib").and_then(Value::as_u64) {
                    spec.memory_per_node_mib = Some(mem as u32);
                }
                if let Some(proc_id) = opt_str(args, "processor") {
                    spec.processor = Some(proc_id.to_owned());
                }
                let report = origami_core::create(&engine, &spec)?;
                Ok(text_result(&serde_json::to_value(report)?))
            }
            "clone" => {
                let src = origami_core::directory(Path::new(req_str(args, "src")?))?;
                let dst = PathBuf::from(req_str(args, "dst")?);
                let keep_mac = args
                    .get("keep_mac")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let rt = origami_qemu::runtime::Runtime::locate()?;
                let engine = origami_qemu::QemuEngine::new(rt);
                let report = origami_core::clone_machine(&engine, &src, &dst, keep_mac)?;
                Ok(text_result(&serde_json::to_value(report)?))
            }
            "start" => {
                let dir = origami_core::directory(Path::new(req_str(args, "machine")?))?;
                let ephemeral = args
                    .get("ephemeral")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let hold = args.get("hold").and_then(Value::as_bool).unwrap_or(false);
                let prom_only = args
                    .get("prom_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let gdb = args.get("gdb").and_then(Value::as_u64).map(|p| p as u16);
                let display = if opt_str(args, "display") == Some("none") {
                    origami_qemu::runtime::Display::None
                } else {
                    origami_qemu::runtime::Display::Shm { gpu: None }
                };
                let start = origami_qemu::runtime::Start {
                    hold,
                    no_audio: args
                        .get("no_audio")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    ephemeral,
                    prom_only,
                    gdb_port: gdb,
                    started_by: "mcp",
                    ..Default::default()
                };
                let (pid, eph_dir) = origami_qemu::runtime::start_background_ephemeral(
                    &std::env::current_exe()?,
                    &dir,
                    display,
                    &[],
                    &start,
                    &|| false,
                )?;
                Ok(text_result(&json!({
                    "running": true,
                    "pid": pid,
                    "dir": dir.display().to_string(),
                    "ephemeral_dir": eph_dir.map(|p| p.display().to_string()),
                })))
            }
            "stop" => {
                let control_dir = resolve_control_dir(args)?;
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                let halt = args.get("halt").and_then(Value::as_bool).unwrap_or(false);
                if force && halt {
                    return Err("choose one of force and halt".into());
                } else if halt {
                    let ms = args.get("timeout_ms").and_then(Value::as_u64);
                    client::halt(&control_dir, Duration::from_millis(ms.unwrap_or(300_000)))?;
                } else if force {
                    client::force_stop(&control_dir)?;
                } else {
                    client::stop(&control_dir)?;
                }
                Ok(text_result(&json!({ "stopped": true })))
            }
            "reset" => {
                let control_dir = resolve_control_dir(args)?;
                client::reset(&control_dir)?;
                Ok(text_result(&json!({ "reset": true })))
            }
            "pause" => {
                let control_dir = resolve_control_dir(args)?;
                client::pause(&control_dir)?;
                Ok(text_result(&json!({ "paused": true })))
            }
            "resume" => {
                let control_dir = resolve_control_dir(args)?;
                client::resume(&control_dir)?;
                Ok(text_result(&json!({ "resumed": true })))
            }
            "drive_load" => {
                let control_dir = resolve_control_dir(args)?;
                let drive = opt_str(args, "drive");
                if let Some(from) = opt_str(args, "from") {
                    let res = client::drive_load_from(
                        &control_dir,
                        Path::new(from),
                        drive,
                        opt_str(args, "format"),
                        opt_str(args, "volume_id"),
                    )?;
                    Ok(text_result(&res))
                } else {
                    let path = PathBuf::from(req_str(args, "path")?);
                    client::drive_load(&control_dir, &path, drive)?;
                    Ok(text_result(
                        &json!({ "loaded": path.display().to_string() }),
                    ))
                }
            }
            "drive_eject" => {
                let control_dir = resolve_control_dir(args)?;
                let drive = opt_str(args, "drive");
                if let Some(extract) = opt_str(args, "extract") {
                    client::drive_eject_extract(&control_dir, drive, Path::new(extract))?;
                    Ok(text_result(
                        &json!({ "ejected": true, "extracted_to": extract }),
                    ))
                } else {
                    client::drive_eject(&control_dir, drive)?;
                    Ok(text_result(&json!({ "ejected": true })))
                }
            }
            "share" => {
                let dir = resolve_machine(args)?.dir;
                let sub = opt_str(args, "op").unwrap_or("ls");
                match sub {
                    "ls" => {
                        let file = origami_machine::read_machine(&dir)?;
                        let shares: Vec<Value> = file
                            .share
                            .iter()
                            .map(
                                |s| json!({ "name": s.name, "path": s.path.display().to_string() }),
                            )
                            .collect();
                        Ok(text_result(&json!({ "shares": shares })))
                    }
                    "add" => {
                        let rt = origami_qemu::runtime::Runtime::locate()?;
                        let engine = origami_qemu::QemuEngine::new(rt);
                        let name = req_str(args, "name")?.to_owned();
                        let host_dir = PathBuf::from(req_str(args, "path")?);
                        let report = origami_core::apply_change(
                            &engine,
                            &dir,
                            &origami_core::Change::AddShare { name, host_dir },
                        )?;
                        Ok(text_result(&serde_json::to_value(report)?))
                    }
                    "rm" => {
                        let rt = origami_qemu::runtime::Runtime::locate()?;
                        let engine = origami_qemu::QemuEngine::new(rt);
                        let name = req_str(args, "name")?.to_owned();
                        let report = origami_core::apply_change(
                            &engine,
                            &dir,
                            &origami_core::Change::RemoveShare(name),
                        )?;
                        Ok(text_result(&serde_json::to_value(report)?))
                    }
                    other => Err(format!("unknown share op '{other}'").into()),
                }
            }
            other => Err(format!("unknown origami_machine action '{other}'").into()),
        }
    }

    fn tool_console(&mut self, args: &Value) -> Result<Value> {
        let control_dir = resolve_control_dir(args)?;
        let action = req_str(args, "action")?;
        let line = opt_str(args, "line").unwrap_or("");
        let cursor_key = (control_dir.display().to_string(), line.to_owned());
        match action {
            "list" => {
                let data = client::serial_list(&control_dir)?;
                Ok(text_result(&data))
            }
            "read" => {
                let since = args
                    .get("since")
                    .and_then(Value::as_u64)
                    .or_else(|| self.console_cursors.get(&cursor_key).copied());
                let max = args.get("max").and_then(Value::as_u64).map(|n| n as usize);
                let data = client::serial_read_line(&control_dir, line, since, max)?;
                if let Some(next) = data.get("next").and_then(Value::as_u64) {
                    self.console_cursors.insert(cursor_key, next);
                }
                Ok(text_result(&data))
            }
            "send" => {
                let data = req_str(args, "data")?;
                client::serial_send_line(&control_dir, line, data)?;
                Ok(text_result(&json!({ "sent": data.len() })))
            }
            "wait" => {
                let pattern: Patterns = match args.get("pattern") {
                    Some(Value::Array(_)) => serde_json::from_value(args["pattern"].clone())?,
                    _ => req_str(args, "pattern")?.into(),
                };
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(10_000);
                let since = args
                    .get("since")
                    .and_then(Value::as_u64)
                    .or_else(|| self.console_cursors.get(&cursor_key).copied());
                let data = client::serial_wait_line(&control_dir, line, pattern, timeout_ms, since)
                    .map_err(|error| match error.downcast_ref() {
                        Some(failure) => crate::wait_failure_text(failure).into(),
                        None => error,
                    })?;
                if let Some(offset) = data.get("offset").and_then(Value::as_u64) {
                    self.console_cursors.insert(cursor_key, offset);
                }
                Ok(text_result(&data))
            }
            "logs" => {
                let stream = opt_str(args, "stream").unwrap_or("runner");
                let since = args.get("since").and_then(Value::as_u64);
                let lines = args
                    .get("lines")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                let data = client::logs_read(&control_dir, stream, since, lines)?
                    .ok_or_else(|| "machine is not running".to_owned())?;
                Ok(text_result(&data))
            }
            other => Err(format!("unknown origami_console action '{other}'").into()),
        }
    }

    fn tool_guest(&mut self, args: &Value) -> Result<Value> {
        let control_dir = resolve_control_dir(args)?;
        let action = req_str(args, "action")?;
        let line = opt_str(args, "line").unwrap_or("");
        let take_lease = args
            .get("take_lease")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match action {
            "state" => {
                let data = client::guest_state(&control_dir, line)?;
                Ok(text_result(&data))
            }
            "boot" => {
                let to = req_str(args, "to")?;
                let data = client::guest_boot(
                    &control_dir,
                    to,
                    opt_str(args, "user"),
                    opt_str(args, "password"),
                    line,
                    args.get("timeout_ms").and_then(Value::as_u64),
                    take_lease,
                )?;
                Ok(text_result(&data))
            }
            "exec" => {
                let command = req_str(args, "command")?;
                let data = client::guest_exec(
                    &control_dir,
                    command,
                    opt_str(args, "user"),
                    opt_str(args, "password"),
                    line,
                    args.get("timeout_ms").and_then(Value::as_u64),
                    take_lease,
                )?;
                Ok(text_result(&data))
            }
            "cp" => {
                let src = req_str(args, "src")?;
                let dst = req_str(args, "dst")?;
                let via = opt_str(args, "via").unwrap_or("auto");
                let data = match guest_interact::parse_guest_cp(src, dst)? {
                    guest_interact::GuestPathSpec::Push { local, remote } => client::guest_cp_put(
                        &control_dir,
                        Path::new(&local),
                        &remote,
                        via,
                        line,
                        take_lease,
                    )?,
                    guest_interact::GuestPathSpec::Pull { remote, local } => client::guest_cp_get(
                        &control_dir,
                        &remote,
                        Path::new(&local),
                        via,
                        line,
                        take_lease,
                    )?,
                };
                Ok(text_result(&data))
            }
            other => Err(format!("unknown origami_guest action '{other}'").into()),
        }
    }

    fn tool_screen(&mut self, args: &Value) -> Result<Value> {
        let control_dir = resolve_control_dir(args)?;
        let action = req_str(args, "action")?;
        let head = args.get("head").and_then(Value::as_u64).unwrap_or(0) as u32;
        match action {
            "shot" => {
                let crop = opt_str(args, "crop");
                let max_width = args
                    .get("max_width")
                    .and_then(Value::as_u64)
                    .map(|w| w as u32)
                    .or(Some(DEFAULT_SHOT_MAX_WIDTH));
                let png = client::screen_shot(&control_dir, head, crop, max_width)?;
                let b64 = encode_base64(&png);
                Ok(json!({
                    "content": [{
                        "type": "image",
                        "data": b64,
                        "mimeType": "image/png",
                    }]
                }))
            }
            "pixel" => {
                let x = args
                    .get("x")
                    .and_then(Value::as_u64)
                    .ok_or("missing integer 'x'")? as u32;
                let y = args
                    .get("y")
                    .and_then(Value::as_u64)
                    .ok_or("missing integer 'y'")? as u32;
                let data = client::screen_pixel(&control_dir, head, x, y)?;
                Ok(text_result(&data))
            }
            "wait" => {
                let quiet_ms = args.get("quiet_ms").and_then(Value::as_u64).unwrap_or(500);
                let timeout_ms = args
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(10_000);
                let golden = opt_str(args, "golden_png_base64");
                let max_diff = args.get("max_diff").and_then(Value::as_f64);
                let data = client::screen_wait(
                    &control_dir,
                    head,
                    quiet_ms,
                    timeout_ms,
                    golden,
                    max_diff,
                )?;
                Ok(text_result(&data))
            }
            other => Err(format!("unknown origami_screen action '{other}'").into()),
        }
    }

    fn tool_input(&mut self, args: &Value) -> Result<Value> {
        let control_dir = resolve_control_dir(args)?;
        let head = args.get("head").and_then(Value::as_u64).unwrap_or(0) as u32;
        let steps = args
            .get("steps")
            .and_then(Value::as_array)
            .ok_or("missing required array 'steps'")?;
        let data = client::input(&control_dir, head, steps)?;
        Ok(text_result(&data))
    }

    fn tool_debug(&mut self, args: &Value) -> Result<Value> {
        let action = req_str(args, "action")?;
        if action == "sym" {
            let elf_path = Path::new(req_str(args, "elf")?);
            let query = req_str(args, "target")?;
            let elf = ElfImage::from_path(elf_path)?;
            if let Some(addr) = parse_u64_radix(query) {
                let m = elf.lookup_addr(addr);
                return Ok(text_result(&json!({
                    "query": query,
                    "addr": format!("0x{addr:x}"),
                    "match": m.as_ref().map(ToString::to_string),
                    "symbol": m.as_ref().map(|s| &s.symbol.name),
                    "offset": m.as_ref().map(|s| s.offset),
                })));
            }
            let sym = elf.lookup_name(query);
            return Ok(text_result(&json!({
                "query": query,
                "name": sym.map(|s| &s.name),
                "addr": sym.map(|s| format!("0x{:x}", s.addr)),
                "size": sym.map(|s| s.size),
            })));
        }
        let control_dir = resolve_control_dir(args)?;
        match action {
            "status" => Ok(text_result(&client::debug_status(&control_dir)?)),
            "pause" => Ok(text_result(&client::debug_pause(&control_dir)?)),
            "resume" => Ok(text_result(&client::debug_resume(&control_dir)?)),
            "regs" => {
                let cpu = args.get("cpu").and_then(Value::as_u64).unwrap_or(0) as u32;
                Ok(text_result(&client::debug_regs(&control_dir, cpu)?))
            }
            "mem" => {
                let cpu = args.get("cpu").and_then(Value::as_u64).unwrap_or(0) as u32;
                let space = opt_str(args, "space").unwrap_or("virtual");
                let addr_str = req_str(args, "addr")?;
                let addr = parse_u64_radix(addr_str).ok_or("invalid 'addr'")?;
                let len = args.get("len").and_then(Value::as_u64).unwrap_or(64) as usize;
                let bytes = client::debug_mem(&control_dir, cpu, space, addr, len)?;
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                Ok(text_result(&json!({
                    "cpu": cpu,
                    "space": space,
                    "addr": format!("0x{addr:x}"),
                    "len": bytes.len(),
                    "hex": hex,
                })))
            }
            "tlb" => {
                let cpu = args.get("cpu").and_then(Value::as_u64).unwrap_or(0) as u32;
                let addr = opt_str(args, "addr").and_then(parse_u64_radix);
                let mut data = client::debug_translate(&control_dir, cpu, addr.unwrap_or(0))?;
                if let Some(addr) = addr {
                    origami_host::retain_tlb_entries_mapping(&mut data, addr);
                }
                Ok(text_result(&data))
            }
            "jit" => Ok(text_result(&client::debug_jit(&control_dir)?)),
            "hang" => {
                let samples = args.get("samples").and_then(Value::as_u64).unwrap_or(3) as u32;
                let interval_ms = args
                    .get("interval_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(250);
                Ok(text_result(&client::debug_hang(
                    &control_dir,
                    samples,
                    interval_ms,
                )?))
            }
            "crash" => {
                let elf_path = Path::new(req_str(args, "elf")?);
                let elf = ElfImage::from_path(elf_path)?;
                let eframe = opt_str(args, "eframe")
                    .map(|s| parse_u64_radix(s).ok_or("invalid 'eframe' address"))
                    .transpose()?;
                let cpu = args.get("cpu").and_then(Value::as_u64).unwrap_or(0) as u32;
                let report = decode_crash(&elf, eframe, |addr, len| {
                    client::debug_mem(&control_dir, cpu, "virtual", addr, len)
                        .map_err(|e| e.to_string())
                })?;
                Ok(text_result(&json!({
                    "os": format!("{:?}", report.os_hint),
                    "log_text": report.log_text,
                    "resolved_epc": report.resolved_epc.as_ref().map(ToString::to_string),
                    "frame": report.frame.as_ref().map(|f| json!({
                        "sr": format!("0x{:x}", f.sr),
                        "cause": format!("0x{:x}", f.cause),
                        "epc": format!("0x{:x}", f.epc),
                        "badvaddr": format!("0x{:x}", f.badvaddr),
                        "sp": format!("0x{:x}", f.sp()),
                        "ra": format!("0x{:x}", f.ra()),
                    })),
                })))
            }
            "gdb" => {
                let port = client::debug_gdb(&control_dir)?;
                Ok(text_result(&json!({
                    "gdb_port": port,
                    "connect": format!("target remote 127.0.0.1:{port}"),
                    "setup": crate::gdb_setup(opt_str(args, "elf").is_some()),
                })))
            }
            "raw" => {
                let command = req_str(args, "command")?;
                let hmp = args.get("hmp").and_then(Value::as_bool).unwrap_or(false);
                Ok(text_result(&client::debug_raw(&control_dir, command, hmp)?))
            }
            other => Err(format!("unknown origami_debug action '{other}'").into()),
        }
    }

    fn tool_disk(&mut self, args: &Value) -> Result<Value> {
        let action = req_str(args, "action")?;
        let target = Path::new(req_str(args, "target")?);
        match action {
            "info" => {
                let (val, _) = disk::info(target)?;
                Ok(text_result(&val))
            }
            "ls" => {
                let path = opt_str(args, "path").unwrap_or("/");
                let (val, _) = disk::ls(target, path)?;
                Ok(text_result(&val))
            }
            "read" => {
                let path = req_str(args, "path")?;
                if let Some(dest) = opt_str(args, "dest") {
                    let (val, _) = disk::get(target, path, Path::new(dest))?;
                    Ok(text_result(&val))
                } else {
                    let img = disk::resolve_image(target)?;
                    let (dev, size) = disk_detect::image::open(&img)?;
                    let (vols, _) = disk_detect::mount_any(&dev, size)?;
                    let mut buf = Vec::new();
                    vols.copy_file(path, &mut buf)?;
                    let is_utf8 = std::str::from_utf8(&buf).is_ok();
                    if is_utf8 {
                        Ok(text_result(&json!({
                            "path": path,
                            "bytes": buf.len(),
                            "text": String::from_utf8_lossy(&buf),
                        })))
                    } else {
                        Ok(text_result(&json!({
                            "path": path,
                            "bytes": buf.len(),
                            "base64": encode_base64(&buf),
                        })))
                    }
                }
            }
            other => Err(format!("unknown origami_disk action '{other}'").into()),
        }
    }
}

fn resolve_machine(args: &Value) -> Result<crate::Target> {
    let named = opt_str(args, "machine").map(str::to_owned);
    match named.or_else(|| std::env::var("ORIGAMI_MACHINE").ok()) {
        Some(value) if !value.is_empty() => crate::resolve_value(&value),
        _ => Err(
            "missing 'machine' parameter (directory, session id, or unique running name)".into(),
        ),
    }
}

/// Where the machine's runner keeps its state: outside `dir` for an ephemeral run.
fn resolve_control_dir(args: &Value) -> Result<PathBuf> {
    Ok(resolve_machine(args)?.control_dir)
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string '{key}'").into())
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

pub(crate) fn parse_u64_radix(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn text_result(data: &Value) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(data).unwrap_or_else(|_| data.to_string()),
        }]
    })
}

pub fn tool_schemas() -> Value {
    json!([
        {
            "name": "origami_machine",
            "description": "Manage VM lifecycle, creation, cloning, removable media, and shares.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["ps", "info", "create", "clone", "start", "stop", "reset", "pause", "resume", "drive_load", "drive_eject", "share"] },
                    "machine": { "type": "string" },
                    "dir": { "type": "string" },
                    "preset": { "type": "string" },
                    "src": { "type": "string" },
                    "dst": { "type": "string" },
                    "keep_mac": { "type": "boolean" },
                    "ephemeral": { "type": "boolean" },
                    "hold": { "type": "boolean" },
                    "prom_only": { "type": "boolean" },
                    "gdb": { "type": "integer" },
                    "force": { "type": "boolean" },
                    "halt": { "type": "boolean", "description": "stop: run `halt -p` in IRIX first and wait for power-off; plain stop does not halt the guest" },
                    "timeout_ms": { "type": "integer" },
                    "drive": { "type": "string" },
                    "path": { "type": "string" },
                    "from": { "type": "string" },
                    "format": { "type": "string", "enum": ["iso", "tap"] },
                    "extract": { "type": "string" },
                    "op": { "type": "string", "enum": ["ls", "add", "rm"] },
                    "name": { "type": "string" }
                }
            }
        },
        {
            "name": "origami_console",
            "description": "List UARTs, read/send/wait with automatic per-session byte cursors, and read logs.",
            "inputSchema": {
                "type": "object",
                "required": ["action", "machine"],
                "properties": {
                    "action": { "type": "string", "enum": ["list", "read", "send", "wait", "logs"] },
                    "machine": { "type": "string" },
                    "line": { "type": "string" },
                    "data": { "type": "string" },
                    "pattern": {
                        "description": "wait: literal text, or a list of which the first to appear wins",
                        "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }]
                    },
                    "since": { "type": "integer" },
                    "max": { "type": "integer" },
                    "timeout_ms": { "type": "integer" },
                    "stream": { "type": "string" },
                    "lines": { "type": "integer" }
                }
            }
        },
        {
            "name": "origami_guest",
            "description": "Classify prompts, boot to prom/login/shell/desktop, execute shell commands, and copy files.",
            "inputSchema": {
                "type": "object",
                "required": ["action", "machine"],
                "properties": {
                    "action": { "type": "string", "enum": ["state", "boot", "exec", "cp"] },
                    "machine": { "type": "string" },
                    "line": { "type": "string" },
                    "to": { "type": "string", "enum": ["prom", "login", "shell", "desktop"] },
                    "command": { "type": "string" },
                    "src": { "type": "string" },
                    "dst": { "type": "string" },
                    "via": { "type": "string", "enum": ["auto", "nfs", "ssh", "tape", "cdrom", "serial"] },
                    "user": { "type": "string" },
                    "password": { "type": "string" },
                    "timeout_ms": { "type": "integer" },
                    "take_lease": { "type": "boolean" }
                }
            }
        },
        {
            "name": "origami_screen",
            "description": "Capture PNG screenshots (inline image, default max_width 1280), sample pixels, or wait for frame stability.",
            "inputSchema": {
                "type": "object",
                "required": ["action", "machine"],
                "properties": {
                    "action": { "type": "string", "enum": ["shot", "pixel", "wait"] },
                    "machine": { "type": "string" },
                    "head": { "type": "integer", "default": 0 },
                    "crop": { "type": "string" },
                    "max_width": { "type": "integer", "default": 1280 },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "quiet_ms": { "type": "integer" },
                    "timeout_ms": { "type": "integer" },
                    "golden_png_base64": { "type": "string" },
                    "max_diff": { "type": "number" }
                }
            }
        },
        {
            "name": "origami_input",
            "description": "Run a multi-step keyboard/mouse/wait sequence over a running shm VM. Steps by action: key {key, hold_ms?, down?}, type {text}, move {x, y} or {dx, dy} (relative motion), button {button?, down} (held until sent with down false), click {x?, y?, button?, hold_ms?}, drag {from_x, from_y, to_x, to_y, button?}, wait_ms {ms}, wait_quiet {quiet_ms?, timeout_ms?}.",
            "inputSchema": {
                "type": "object",
                "required": ["machine", "steps"],
                "properties": {
                    "machine": { "type": "string" },
                    "head": { "type": "integer", "default": 0 },
                    "steps": { "type": "array", "items": { "type": "object" } }
                }
            }
        },
        {
            "name": "origami_debug",
            "description": "Inspect CPU state, registers, memory, TLB, JIT health, hang verdicts, ELF symbols, kernel crash buffers, raw QMP/HMP, and the target line that attaches gdb.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["status", "pause", "resume", "regs", "mem", "tlb", "jit", "hang", "sym", "crash", "raw", "gdb"] },
                    "machine": { "type": "string" },
                    "cpu": { "type": "integer", "default": 0 },
                    "space": { "type": "string", "enum": ["virtual", "physical"], "default": "virtual" },
                    "addr": { "type": "string" },
                    "len": { "type": "integer", "default": 64 },
                    "samples": { "type": "integer", "default": 3 },
                    "interval_ms": { "type": "integer", "default": 250 },
                    "elf": { "type": "string" },
                    "target": { "type": "string" },
                    "eframe": { "type": "string" },
                    "command": { "type": "string" },
                    "hmp": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "origami_disk",
            "description": "Inspect stopped raw, CHD, and qcow2 disk images without booting a VM.",
            "inputSchema": {
                "type": "object",
                "required": ["action", "target"],
                "properties": {
                    "action": { "type": "string", "enum": ["info", "ls", "read"] },
                    "target": { "type": "string" },
                    "path": { "type": "string", "default": "/" },
                    "dest": { "type": "string" }
                }
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_handshake_and_tool_list_expose_exact_seven_tools() {
        let mut srv = McpServer::new();
        let init = srv
            .handle_message(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }))
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert!(srv
            .handle_message(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .is_none());
        let list = srv
            .handle_message(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }))
            .unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "origami_machine",
                "origami_console",
                "origami_guest",
                "origami_screen",
                "origami_input",
                "origami_debug",
                "origami_disk",
            ]
        );
    }
}
