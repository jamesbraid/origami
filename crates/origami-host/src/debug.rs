//! Cross-engine debugging backends (QEMU QMP/HMP and Iris TCP monitor)
//! plus multi-sample hang and livelock triage.

use origami_machine::control::Record;
use origami_protocol::{ErrorKind, Reply};
use origami_qemu::control::RawQmp;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEBUG_TIMEOUT: Duration = Duration::from_secs(15);
const MEM_HMP_CHUNK: usize = 256;

/// Error returned by [`DebugBackend`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugError {
    Unsupported(String),
    Engine(String),
}

impl DebugError {
    pub fn into_reply(self) -> Reply {
        match self {
            Self::Unsupported(msg) => Reply::err(ErrorKind::Unsupported, msg),
            Self::Engine(msg) => Reply::err(ErrorKind::Engine, msg),
        }
    }
}

impl std::fmt::Display for DebugError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(msg) | Self::Engine(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DebugError {}

impl From<String> for DebugError {
    fn from(msg: String) -> Self {
        Self::Engine(msg)
    }
}

/// Live debugger backend attached to a running VM runner.
pub trait DebugBackend: Send + Sync {
    fn status(&self) -> Result<Value, String>;
    fn pause(&self) -> Result<Value, String>;
    fn resume(&self) -> Result<Value, String>;
    fn regs(&self, cpu: u32) -> Result<Value, String>;
    fn mem(&self, cpu: u32, space: &str, addr: u64, len: usize) -> Result<Vec<u8>, String>;
    fn translate(&self, cpu: u32, addr: u64) -> Result<Value, DebugError>;
    fn jit(&self) -> Result<Value, String>;
    fn raw(&self, command: &str, hmp: bool) -> Result<Value, String>;
    fn send_input(&self, _steps: &[Value]) -> Option<Result<Value, String>> {
        None
    }
}

/// QEMU debug backend talking over a fresh QMP connection per call so the
/// guest GDB stub stays uncontended.
pub struct QemuDebugBackend {
    record: Record,
    gdb_port: Option<u16>,
    arch: String,
    state_dir: Option<PathBuf>,
    qmp_lock: Mutex<()>,
}

impl QemuDebugBackend {
    pub fn new(
        record: Record,
        gdb_port: Option<u16>,
        arch: impl Into<String>,
        state_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            record,
            gdb_port,
            arch: arch.into(),
            state_dir,
            qmp_lock: Mutex::new(()),
        }
    }

    fn with_qmp<T>(&self, f: impl FnOnce(&mut RawQmp) -> Result<T, String>) -> Result<T, String> {
        let _guard = self.qmp_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut qmp = RawQmp::connect(&self.record, DEBUG_TIMEOUT).map_err(|e| e.to_string())?;
        f(&mut qmp)
    }

    fn mem_via_file(
        &self,
        qmp: &mut RawQmp,
        cpu: u32,
        space: &str,
        addr: u64,
        len: usize,
    ) -> Result<Vec<u8>, String> {
        let dir = self
            .state_dir
            .as_deref()
            .ok_or_else(|| "no state directory available for memory dump".to_owned())?;
        let path = dir.join(format!(
            ".dbg-mem-{}-{}.bin",
            std::process::id(),
            addr ^ (len as u64)
        ));
        let cmd = if space == "physical" {
            format!("pmemsave 0x{addr:x} {len} \"{}\"", path.display())
        } else {
            format!("memsave 0x{addr:x} {len} \"{}\"", path.display())
        };
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let _ = qmp.hmp_on_cpu(cpu, &cmd).map_err(|e| e.to_string())?;
        let bytes = std::fs::read(&path).map_err(|e| format!("read memory dump: {e}"))?;
        if bytes.len() != len {
            return Err(format!(
                "expected {len} bytes at 0x{addr:x}, got {}",
                bytes.len()
            ));
        }
        Ok(bytes)
    }
}

impl DebugBackend for QemuDebugBackend {
    fn status(&self) -> Result<Value, String> {
        self.with_qmp(|qmp| {
            let st = qmp
                .execute("query-status", None)
                .map_err(|e| e.to_string())?;
            let running = st.get("running").and_then(Value::as_bool).unwrap_or(false);
            let cpus_raw = qmp
                .execute("query-cpus-fast", None)
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let reg_text = qmp.hmp("info registers -a").unwrap_or_default();
            let pc_by_cpu = parse_all_pcs(&reg_text);
            let mut cpus = Vec::with_capacity(cpus_raw.len());
            for (idx, cpu) in cpus_raw.iter().enumerate() {
                let index = cpu
                    .get("cpu-index")
                    .and_then(Value::as_u64)
                    .unwrap_or(idx as u64) as u32;
                let thread_id = cpu.get("thread-id").and_then(Value::as_u64);
                let pc = pc_by_cpu
                    .get(index as usize)
                    .copied()
                    .flatten()
                    .map(|p| format!("0x{p:x}"));
                cpus.push(json!({
                    "index": index,
                    "pc": pc,
                    "halted": !running,
                    "thread_id": thread_id,
                }));
            }
            let gdb_port = self.gdb_port.or_else(|| {
                qmp.execute("query-chardev", None)
                    .ok()
                    .and_then(|v| origami_qemu::control::parse_gdb_port(&v))
            });
            Ok(json!({
                "running": running,
                "gdb_port": gdb_port,
                "arch": self.arch,
                "cpus": cpus,
            }))
        })
    }

    fn pause(&self) -> Result<Value, String> {
        self.with_qmp(|qmp| {
            let _ = qmp.execute("stop", None).map_err(|e| e.to_string())?;
            Ok(json!({ "running": false }))
        })
    }

    fn resume(&self) -> Result<Value, String> {
        self.with_qmp(|qmp| {
            let _ = qmp.execute("cont", None).map_err(|e| e.to_string())?;
            Ok(json!({ "running": true }))
        })
    }

    fn regs(&self, cpu: u32) -> Result<Value, String> {
        self.with_qmp(|qmp| {
            let text = qmp
                .hmp_on_cpu(cpu, "info registers")
                .map_err(|e| e.to_string())?;
            Ok(parse_registers_text(&self.arch, cpu, &text))
        })
    }

    fn mem(&self, cpu: u32, space: &str, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        self.with_qmp(|qmp| {
            if len > MEM_HMP_CHUNK && self.state_dir.is_some() {
                return self.mem_via_file(qmp, cpu, space, addr, len);
            }
            let verb = if space == "physical" { "xp" } else { "x" };
            let mut out = Vec::with_capacity(len);
            let mut offset = 0usize;
            while offset < len {
                let chunk = (len - offset).min(MEM_HMP_CHUNK);
                let cur = addr.wrapping_add(offset as u64);
                let text = qmp
                    .hmp_on_cpu(cpu, &format!("{verb} /{chunk}bx 0x{cur:x}"))
                    .map_err(|e| e.to_string())?;
                let parsed = parse_hex_dump(&text);
                if parsed.len() < chunk {
                    return Err(format!(
                        "short memory read at 0x{cur:x}: expected {chunk} bytes, got {}",
                        parsed.len()
                    ));
                }
                out.extend_from_slice(&parsed[..chunk]);
                offset += chunk;
            }
            Ok(out)
        })
    }

    fn translate(&self, cpu: u32, addr: u64) -> Result<Value, DebugError> {
        self.with_qmp(|qmp| {
            if let Ok(val) = qmp.execute("x-query-mips-tlb", Some(json!({ "cpu-index": cpu }))) {
                return Ok(Ok(json!({
                    "cpu": cpu,
                    "addr": format!("0x{addr:x}"),
                    "source": "qmp:x-query-mips-tlb",
                    "entries": val,
                })));
            }
            let text = qmp
                .hmp_on_cpu(cpu, "info tlb")
                .or_else(|_| qmp.hmp_on_cpu(cpu, "info mem"))
                .map_err(|e| e.to_string())?;
            Ok(parse_hmp_tlb(cpu, addr, &text))
        })
        .map_err(DebugError::Engine)?
    }

    fn jit(&self) -> Result<Value, String> {
        self.with_qmp(|qmp| {
            if let Ok(val) = qmp.execute("x-query-jit", None) {
                return Ok(parse_qmp_jit(&val));
            }
            let text = qmp.hmp("info jit").map_err(|e| e.to_string())?;
            Ok(parse_jit_stats(&text))
        })
    }

    fn raw(&self, command: &str, hmp: bool) -> Result<Value, String> {
        self.with_qmp(|qmp| {
            if hmp {
                let out = qmp.hmp(command).map_err(|e| e.to_string())?;
                return Ok(json!({ "hmp": true, "command": command, "output": out }));
            }
            let trimmed = command.trim();
            let (exec, args) = if trimmed.starts_with('{') {
                let v: Value =
                    serde_json::from_str(trimmed).map_err(|e| format!("bad QMP JSON: {e}"))?;
                let exec = v
                    .get("execute")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "QMP JSON missing 'execute' field".to_owned())?
                    .to_owned();
                let args = v.get("arguments").cloned();
                (exec, args)
            } else {
                (trimmed.to_owned(), None)
            };
            let ret = qmp.execute(&exec, args).map_err(|e| e.to_string())?;
            Ok(json!({ "hmp": false, "execute": exec, "return": ret }))
        })
    }
}

/// Iris debug backend talking over Iris's passive telnet monitor port
/// and, when enabled, its MIPS64 GDB RSP stub for registers and memory.
pub struct IrisDebugBackend {
    monitor_port: Arc<AtomicU16>,
    gdb_port: Option<u16>,
    arch: String,
    lock: Mutex<()>,
}

impl IrisDebugBackend {
    pub fn new(monitor_port: u16, gdb_port: Option<u16>, arch: impl Into<String>) -> Self {
        Self::new_shared(Arc::new(AtomicU16::new(monitor_port)), gdb_port, arch)
    }

    pub fn new_shared(
        monitor_port: Arc<AtomicU16>,
        gdb_port: Option<u16>,
        arch: impl Into<String>,
    ) -> Self {
        Self {
            monitor_port,
            gdb_port,
            arch: arch.into(),
            lock: Mutex::new(()),
        }
    }

    fn current_monitor_port(&self) -> u16 {
        self.monitor_port.load(Ordering::Acquire)
    }

    fn read_until_prompt(stream: &mut TcpStream) -> Result<String, String> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // Strip telnet IAC triplets while scanning for the monitor's `> ` prompt.
        let mut iac = 0u8;
        loop {
            let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            for &b in &chunk[..n] {
                match iac {
                    1 => {
                        iac = if matches!(b, 251..=254) { 2 } else { 0 };
                    }
                    2 => {
                        iac = 0;
                    }
                    _ if b == 255 => {
                        iac = 1;
                    }
                    _ => buf.push(b),
                }
            }
            if buf.ends_with(b"> ") {
                buf.truncate(buf.len() - 2);
                break;
            }
        }
        Ok(String::from_utf8_lossy(&buf).replace("\r\n", "\n"))
    }

    fn send(&self, cmd: &str) -> Result<String, String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.send_unlocked(cmd)
    }

    fn send_unlocked(&self, cmd: &str) -> Result<String, String> {
        let port = self.current_monitor_port();
        if port == 0 {
            return Err("Iris monitor port is not enabled for this session".into());
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream =
            TcpStream::connect_timeout(&addr, DEBUG_TIMEOUT).map_err(|e| e.to_string())?;
        let _ = stream.set_read_timeout(Some(DEBUG_TIMEOUT));
        let _ = stream.set_write_timeout(Some(DEBUG_TIMEOUT));
        // Drain ASCII banner and initial prompt.
        let _ = Self::read_until_prompt(&mut stream)?;
        writeln!(stream, "{cmd}").map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        let out = Self::read_until_prompt(&mut stream)?;
        let _ = writeln!(stream, "quit");
        let _ = stream.flush();
        Ok(out)
    }

    fn gdb_packet(stream: &mut TcpStream, payload: &str) -> Result<String, String> {
        let sum = payload.bytes().fold(0u8, u8::wrapping_add);
        write!(stream, "${payload}#{sum:02x}").map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let mut b = [0u8; 1];
        loop {
            reader.read_exact(&mut b).map_err(|e| e.to_string())?;
            if b[0] == b'$' {
                break;
            }
        }
        let mut resp = Vec::new();
        loop {
            reader.read_exact(&mut b).map_err(|e| e.to_string())?;
            if b[0] == b'#' {
                break;
            }
            resp.push(b[0]);
        }
        let mut csum = [0u8; 2];
        let _ = reader.read_exact(&mut csum);
        let _ = stream.write_all(b"+");
        let _ = stream.flush();
        Ok(decode_gdb_rle(&resp))
    }

    fn gdb_registers(stream: &mut TcpStream) -> Result<String, String> {
        let hex = Self::gdb_packet(stream, "g")?;
        if hex.starts_with('E') {
            return Err(format!("GDB register read failed: {hex}"));
        }
        Ok(hex)
    }

    fn with_gdb<T>(
        &self,
        f: impl FnOnce(&mut TcpStream) -> Result<T, String>,
    ) -> Result<T, String> {
        let port = self
            .gdb_port
            .ok_or_else(|| "Iris GDB stub is not enabled (pass --gdb)".to_owned())?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let was_running = self
            .current_monitor_port()
            .ne(&0)
            .then(|| {
                self.send_unlocked("machine-status json")
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(s.trim()).ok())
                    .and_then(|v| {
                        v.get("state")
                            .and_then(Value::as_str)
                            .map(|s| s == "running")
                    })
            })
            .flatten()
            .unwrap_or(false);
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream =
            TcpStream::connect_timeout(&addr, DEBUG_TIMEOUT).map_err(|e| e.to_string())?;
        let _ = stream.set_read_timeout(Some(DEBUG_TIMEOUT));
        let _ = stream.set_write_timeout(Some(DEBUG_TIMEOUT));
        let _ = stream.set_nodelay(true);
        let result = f(&mut stream);
        let _ = Self::gdb_packet(&mut stream, "D");
        drop(stream);
        // Iris's GDB stub leaves the CPU halted on disconnect; restore run state.
        if was_running {
            let _ = self.send_unlocked("machine-start");
        }
        result
    }
}

fn parse_gdb_mips64_regs(arch: &str, cpu: u32, hex: &str) -> Result<Value, String> {
    let bytes = decode_hex_bytes(hex.trim())?;
    let (words, _) = bytes.as_chunks::<8>();
    let values = words
        .first_chunk::<38>()
        .ok_or_else(|| format!("short GDB register packet: {} bytes", bytes.len()))?
        .map(u64::from_be_bytes);
    Ok(mips64_regs(arch, cpu, "iris:gdb", &values))
}

/// The `regs` reply for a MIPS64 processor. `values` is in GDB's order: r0 to
/// r31, status, lo, hi, badvaddr, cause, pc.
pub fn mips64_regs(arch: &str, cpu: u32, source: &str, values: &[u64; 38]) -> Value {
    const NAMES: [&str; 38] = [
        "r0", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6",
        "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp",
        "s8", "ra", "status", "lo", "hi", "badvaddr", "cause", "pc",
    ];
    let named: Vec<_> = NAMES.iter().zip(values).collect();
    let entries = |regs: &[(&&str, &u64)]| -> Vec<Value> {
        regs.iter()
            .map(|(name, val)| json!({ "reg": name, "bits": 64, "value": format!("0x{val:x}") }))
            .collect()
    };
    let table: Vec<String> = named
        .chunks(4)
        .map(|row| {
            let cells: Vec<_> = row
                .iter()
                .map(|(name, val)| format!("{name:>8} {val:016x}"))
                .collect();
            cells.join(" ")
        })
        .collect();
    json!({
        "arch": arch,
        "cpu": cpu,
        "source": source,
        "groups": { "gpr": entries(&named[..32]), "special": entries(&named[32..]) },
        "raw": table.join("\n"),
    })
}

/// The unmapped, cached kernel address that reads physical address `addr` on a
/// processor whose Status register is `status`.
pub fn mips64_physical_address(addr: u64, status: u64) -> Result<u64, String> {
    const KSEG0: u64 = 0xffff_ffff_8000_0000;
    const XKPHYS_CACHED: u64 = 0x9800_0000_0000_0000;
    if addr < 0x2000_0000 {
        return Ok(KSEG0 | addr);
    }
    // EXL or ERL means kernel mode whatever KSU says. KX, SX and UX turn on
    // 64-bit addresses in kernel, supervisor and user mode.
    let ksu = if status & 0x6 != 0 {
        0
    } else {
        status >> 3 & 3
    };
    let wide = match ksu {
        0 => status & 0x80,
        1 => status & 0x40,
        _ => status & 0x20,
    };
    if wide == 0 {
        return Err(format!(
            "physical address 0x{addr:x} is above 512 MB, which iris can read only while the processor uses 64-bit addresses, and it does not now"
        ));
    }
    if addr >> 59 != 0 {
        return Err(format!("0x{addr:x} is not a physical address"));
    }
    Ok(XKPHYS_CACHED | addr)
}

/// iris's debugger reaches one processor.
pub fn iris_cpu(cpu: u32) -> Result<(), String> {
    match cpu {
        0 => Ok(()),
        _ => Err(format!("iris can inspect only processor 0, not {cpu}")),
    }
}

fn decode_gdb_rle(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'*' && i + 1 < raw.len() && !out.is_empty() {
            let count = raw[i + 1].saturating_sub(29) as usize;
            let prev = *out.last().unwrap();
            out.extend(std::iter::repeat_n(prev, count));
            i += 2;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_hex_bytes(hex: &str) -> Result<Vec<u8>, String> {
    if !hex.len().is_multiple_of(2) {
        return Err(format!("odd hex length: {}", hex.len()));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).map_err(|_| "invalid hex utf8".to_owned())?;
        let b = u8::from_str_radix(s, 16).map_err(|e| format!("invalid hex '{s}': {e}"))?;
        out.push(b);
    }
    Ok(out)
}

impl DebugBackend for IrisDebugBackend {
    fn status(&self) -> Result<Value, String> {
        if self.current_monitor_port() == 0 {
            return Ok(json!({
                "running": true,
                "gdb_port": self.gdb_port,
                "arch": self.arch,
                "cpus": [],
            }));
        }
        let out = self.send("machine-status json")?;
        let parsed = serde_json::from_str::<Value>(out.trim()).ok();
        let running = parsed
            .as_ref()
            .and_then(|v| v.get("state").and_then(Value::as_str))
            .map(|s| s == "running")
            .unwrap_or_else(|| !out.to_ascii_lowercase().contains("paused"));
        Ok(json!({
            "running": running,
            "gdb_port": self.gdb_port,
            "arch": self.arch,
            "cpus": [],
            "raw": out.trim_end(),
        }))
    }

    fn pause(&self) -> Result<Value, String> {
        let _ = self.send("machine-stop")?;
        Ok(json!({ "running": false }))
    }

    fn resume(&self) -> Result<Value, String> {
        let _ = self.send("machine-start")?;
        Ok(json!({ "running": true }))
    }

    fn regs(&self, cpu: u32) -> Result<Value, String> {
        iris_cpu(cpu)?;
        let hex = self.with_gdb(Self::gdb_registers)?;
        parse_gdb_mips64_regs(&self.arch, cpu, &hex)
    }

    fn mem(&self, cpu: u32, space: &str, addr: u64, len: usize) -> Result<Vec<u8>, String> {
        iris_cpu(cpu)?;
        let hex = self.with_gdb(|s| {
            let mut from = addr;
            if space == "physical" {
                const STATUS: usize = 32;
                let regs = decode_hex_bytes(Self::gdb_registers(s)?.trim())?;
                let (words, _) = regs.as_chunks::<8>();
                let status = words.get(STATUS).ok_or("short GDB register packet")?;
                from = mips64_physical_address(addr, u64::from_be_bytes(*status))?;
            }
            Self::gdb_packet(s, &format!("m{from:x},{len:x}"))
        })?;
        if hex.starts_with('E') {
            return Err(format!("GDB memory read at 0x{addr:x} failed: {hex}"));
        }
        let bytes = decode_hex_bytes(hex.trim())?;
        if bytes.len() < len {
            return Err(format!(
                "short GDB memory read at 0x{addr:x}: expected {len}, got {}",
                bytes.len()
            ));
        }
        Ok(bytes[..len].to_vec())
    }

    fn translate(&self, cpu: u32, addr: u64) -> Result<Value, DebugError> {
        iris_cpu(cpu)?;
        // Address 0 asks for every entry.
        let command = match addr {
            0 => "tlb dump".to_owned(),
            _ => format!("translate 0x{addr:x}"),
        };
        // The monitor answers these only while the processor is stopped.
        let running = self.status()?["running"] == true;
        if running {
            self.monitor_ok("machine-stop")?;
        }
        let out = self.monitor_ok(&command);
        if running {
            self.monitor_ok("machine-start")?;
        }
        Ok(json!({
            "cpu": cpu,
            "addr": format!("0x{addr:x}"),
            "source": "iris:monitor",
            "raw": out?.trim_end(),
        }))
    }

    fn jit(&self) -> Result<Value, String> {
        Err("Iris does not expose JIT statistics over monitor".into())
    }

    fn raw(&self, command: &str, _hmp: bool) -> Result<Value, String> {
        let out = self.monitor_ok(command)?;
        Ok(json!({ "command": command, "output": out }))
    }

    fn send_input(&self, steps: &[Value]) -> Option<Result<Value, String>> {
        if self.current_monitor_port() == 0 {
            return None;
        }
        Some(self.send_monitor_input(steps))
    }
}

impl IrisDebugBackend {
    fn monitor_ok(&self, cmd: &str) -> Result<String, String> {
        let out = self.send(cmd)?;
        let said = out.trim();
        let error = said.strip_prefix("Error:");
        // The one failure iris reports without that prefix.
        match error.or_else(|| said.starts_with("Unknown command").then_some(said)) {
            Some(error) => Err(format!("iris monitor '{cmd}': {}", error.trim())),
            None => Ok(out),
        }
    }

    fn send_monitor_input(&self, steps: &[Value]) -> Result<Value, String> {
        let mut events_sent = 0usize;
        for (idx, step) in steps.iter().enumerate() {
            let kind = step
                .get("action")
                .or_else(|| step.get("type"))
                .or_else(|| step.get("kind"))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("step {idx}: missing 'action' field"))?;
            let req_i = |k: &str| -> Result<i64, String> {
                step.get(k)
                    .and_then(Value::as_i64)
                    .ok_or_else(|| format!("step {idx}: missing integer '{k}'"))
            };
            match kind {
                "move" => {
                    self.monitor_ok(&format!("ptr move {} {}", req_i("x")?, req_i("y")?))?;
                    events_sent += 1;
                }
                "click" => {
                    let btn = step.get("button").and_then(Value::as_str).unwrap_or("left");
                    let hold = crate::input::hold_time(step);
                    match (
                        step.get("x").and_then(Value::as_i64),
                        step.get("y").and_then(Value::as_i64),
                    ) {
                        (Some(x), Some(y)) if hold.is_some() => {
                            self.monitor_ok(&format!("ptr move {x} {y}"))?;
                            self.monitor_ok(&format!("ptr down {btn}"))?;
                            std::thread::sleep(hold.unwrap_or_default());
                            self.monitor_ok(&format!("ptr up {btn}"))?;
                            events_sent += 3;
                        }
                        (Some(x), Some(y)) => {
                            self.monitor_ok(&format!("ptr click {x} {y} {btn}"))?;
                            events_sent += 1;
                        }
                        (None, None) => {
                            self.monitor_ok(&format!("ptr down {btn}"))?;
                            std::thread::sleep(hold.unwrap_or(crate::input::PS2_PRESS_HOLD));
                            self.monitor_ok(&format!("ptr up {btn}"))?;
                            events_sent += 2;
                        }
                        _ => {
                            return Err(format!("step {idx}: click needs both x and y, or neither"))
                        }
                    }
                }
                "drag" => {
                    let (fx, fy) = (req_i("from_x")?, req_i("from_y")?);
                    let (tx, ty) = (req_i("to_x")?, req_i("to_y")?);
                    let btn = step.get("button").and_then(Value::as_str).unwrap_or("left");
                    self.monitor_ok(&format!("ptr drag {fx} {fy} {tx} {ty} {btn}"))?;
                    events_sent += 1;
                }
                "key" => {
                    let name = step
                        .get("key")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("step {idx}: missing 'key'"))?;
                    if let Some(hold) = crate::input::hold_time(step) {
                        self.monitor_ok(&format!("key {name} down"))?;
                        std::thread::sleep(hold);
                        self.monitor_ok(&format!("key {name} up"))?;
                        events_sent += 2;
                        continue;
                    }
                    let cmd = match step.get("down").and_then(Value::as_bool) {
                        Some(true) => format!("key {name} down"),
                        Some(false) => format!("key {name} up"),
                        None => format!("key {name}"),
                    };
                    self.monitor_ok(&cmd)?;
                    events_sent += 1;
                }
                "type" => {
                    let text = step
                        .get("text")
                        .and_then(Value::as_str)
                        .ok_or_else(|| format!("step {idx}: missing 'text'"))?;
                    for (li, line) in text.split('\n').enumerate() {
                        if li > 0 {
                            self.monitor_ok("key enter")?;
                            events_sent += 1;
                        }
                        if !line.is_empty() {
                            self.monitor_ok(&format!("key type {line}"))?;
                            events_sent += line.chars().count();
                        }
                    }
                }
                "wait_ms" => {
                    let ms = step
                        .get("ms")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| format!("step {idx}: missing 'ms'"))?;
                    std::thread::sleep(Duration::from_millis(ms.min(60_000)));
                }
                "wait_quiet" => {
                    let quiet = step.get("quiet_ms").and_then(Value::as_u64).unwrap_or(500);
                    let timeout = step
                        .get("timeout_ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(10_000);
                    let out = self.monitor_ok(&format!("screen wait {quiet} {timeout}"))?;
                    if out.contains("still changing") {
                        return Err(format!("iris screen wait timed out: {}", out.trim()));
                    }
                }
                other => return Err(format!("step {idx}: unknown input action '{other}'")),
            }
        }
        Ok(json!({
            "steps_executed": steps.len(),
            "events_sent": events_sent,
            "source": "iris:monitor",
        }))
    }
}

/// Sample `status`, `regs(0)`, and `jit` multiple times to distinguish
/// a hung PC, a livelock/translation storm, and normal progress.
pub fn analyze_hang(
    backend: &dyn DebugBackend,
    samples: u32,
    interval_ms: u64,
) -> Result<Value, String> {
    let count = samples.clamp(1, 20) as usize;
    let interval = Duration::from_millis(interval_ms.min(5_000));
    let start = Instant::now();
    let mut records = Vec::with_capacity(count);
    let mut distinct_pcs = BTreeSet::new();
    let mut storm = false;
    let mut any_running = false;
    let mut arch = "unknown".to_owned();
    let mut last_pc: Option<u64> = None;

    for idx in 0..count {
        if idx > 0 && !interval.is_zero() {
            thread::sleep(interval);
        }
        let st = backend.status()?;
        let regs = backend.regs(0).ok();
        let jit = backend.jit().ok();
        if let Some(a) = st.get("arch").and_then(Value::as_str) {
            arch = a.to_owned();
        }
        let running = st.get("running").and_then(Value::as_bool).unwrap_or(false);
        any_running |= running;
        let pc_str = st
            .get("cpus")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("pc"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| regs.as_ref().and_then(extract_pc_from_regs));
        if let Some(pc) = pc_str.as_deref().and_then(parse_hex_u64) {
            distinct_pcs.insert(pc);
            last_pc = Some(pc);
        }
        let sample_storm = jit
            .as_ref()
            .and_then(|j| j.get("storm"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        storm |= sample_storm;
        records.push(json!({
            "index": idx,
            "elapsed_ms": start.elapsed().as_millis() as u64,
            "running": running,
            "pc": pc_str,
            "storm": sample_storm,
            "jit": jit,
            "regs": regs,
        }));
    }

    let verdict = if !any_running {
        "paused"
    } else if storm {
        "livelock"
    } else if distinct_pcs.len() <= 1 && count >= 2 {
        "hung"
    } else if distinct_pcs.len() == 2 && count >= 3 {
        "livelock"
    } else {
        "progressing"
    };

    let tlb = if matches!(verdict, "hung" | "livelock") {
        last_pc.and_then(|pc| backend.translate(0, pc).ok())
    } else {
        None
    };

    Ok(json!({
        "verdict": verdict,
        "arch": arch,
        "running": any_running,
        "distinct_pcs": distinct_pcs.len(),
        "pcs": distinct_pcs.iter().map(|p| format!("0x{p:x}")).collect::<Vec<_>>(),
        "storm": storm,
        "tlb": tlb,
        "samples": records,
    }))
}

fn extract_pc_from_regs(regs: &Value) -> Option<String> {
    let groups = regs.get("groups")?.as_object()?;
    for items in groups.values() {
        let Some(arr) = items.as_array() else {
            continue;
        };
        for entry in arr {
            let name = entry
                .get("reg")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(name.as_str(), "pc" | "epc" | "rip" | "eip") {
                if let Some(v) = entry.get("value").and_then(Value::as_str) {
                    return Some(v.to_owned());
                }
            }
        }
    }
    None
}

fn parse_hex_u64(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if s.chars().all(|c| c.is_ascii_hexdigit()) && !s.is_empty() {
        u64::from_str_radix(s, 16).ok()
    } else {
        None
    }
}

fn parse_all_pcs(text: &str) -> Vec<Option<u64>> {
    let mut pcs = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pc=") {
            let tok = rest.split_whitespace().next().unwrap_or("");
            pcs.push(parse_hex_u64(tok));
        } else if let Some(pos) = trimmed.find("PC=") {
            let tok = trimmed[pos + 3..].split_whitespace().next().unwrap_or("");
            pcs.push(parse_hex_u64(tok));
        }
    }
    pcs
}

fn is_gpr_name(lower: &str) -> bool {
    (lower.starts_with('r') && lower.len() > 1 && lower[1..].chars().all(|c| c.is_ascii_digit()))
        || matches!(
            lower,
            "zero"
                | "at"
                | "v0"
                | "v1"
                | "a0"
                | "a1"
                | "a2"
                | "a3"
                | "a4"
                | "a5"
                | "a6"
                | "a7"
                | "t0"
                | "t1"
                | "t2"
                | "t3"
                | "t4"
                | "t5"
                | "t6"
                | "t7"
                | "t8"
                | "t9"
                | "s0"
                | "s1"
                | "s2"
                | "s3"
                | "s4"
                | "s5"
                | "s6"
                | "s7"
                | "s8"
                | "k0"
                | "k1"
                | "gp"
                | "sp"
                | "fp"
                | "ra"
        )
}

fn push_reg_entry(
    gpr: &mut Vec<Value>,
    special: &mut Vec<Value>,
    name: &str,
    val_raw: &str,
    force_gpr: bool,
) {
    let cleaned =
        val_raw.trim_end_matches(|c: char| !c.is_ascii_hexdigit() && c != 'x' && c != 'X');
    if cleaned.is_empty() {
        return;
    }
    let Some(num) = parse_hex_u64(cleaned) else {
        return;
    };
    let digits = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
        .unwrap_or(cleaned)
        .len();
    let bits = if digits > 8 { 64 } else { 32 };
    let lower = name.to_ascii_lowercase();
    let entry = json!({
        "reg": lower,
        "bits": bits,
        "value": format!("0x{num:x}"),
    });
    if force_gpr || is_gpr_name(&lower) {
        gpr.push(entry);
    } else {
        special.push(entry);
    }
}

fn is_reg_ident(tok: &str) -> bool {
    let mut chars = tok.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Parse HMP `info registers` output into grouped register records, handling both
/// `name=value` and QEMU MIPS64 space-separated `GPRxx:` / `CP0` formats.
pub fn parse_registers_text(arch: &str, cpu: u32, text: &str) -> Value {
    let mut gpr = Vec::new();
    let mut special = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("GPR") {
            if let Some((_, rest)) = line.split_once(':') {
                let mut iter = rest.split_whitespace();
                while let (Some(name), Some(val)) = (iter.next(), iter.next()) {
                    if is_reg_ident(name) {
                        push_reg_entry(&mut gpr, &mut special, name, val, true);
                    }
                }
                continue;
            }
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let is_cp0 = tokens.first() == Some(&"CP0");
        let mut i = usize::from(is_cp0);
        while i < tokens.len() {
            let tok = tokens[i];
            if let Some((name, val_raw)) = tok.split_once('=') {
                push_reg_entry(&mut gpr, &mut special, name, val_raw, false);
                i += 1;
            } else if i + 1 < tokens.len() && is_reg_ident(tok) {
                let val_tok = tokens[i + 1];
                let has_0x = val_tok.starts_with("0x") || val_tok.starts_with("0X");
                if is_cp0 || has_0x {
                    push_reg_entry(&mut gpr, &mut special, tok, val_tok, false);
                    i += 2;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }
    json!({
        "arch": arch,
        "cpu": cpu,
        "groups": {
            "gpr": gpr,
            "special": special,
        },
        "raw": text.trim_end(),
    })
}

/// Convert HMP `info tlb` text into a structured reply, turning QEMU's unavailable
/// messages into [`DebugError::Unsupported`] instead of a fake success.
pub fn parse_hmp_tlb(cpu: u32, addr: u64, text: &str) -> Result<Value, DebugError> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("not available until machine initialization has completed")
        || lower.contains("unknown command")
        || lower.contains("not supported")
    {
        return Err(DebugError::Unsupported(format!(
            "TLB translation unavailable: {trimmed}"
        )));
    }
    Ok(json!({
        "cpu": cpu,
        "addr": format!("0x{addr:x}"),
        "source": "hmp:info tlb",
        "raw": text.trim_end(),
    }))
}

/// Keep only the entries of a `x-query-mips-tlb` reply that translate `addr`
/// under the current ASID. Other replies are left as they are.
pub fn retain_tlb_entries_mapping(reply: &mut Value, addr: u64) {
    // A 32-bit kernel address stands for its sign extension.
    let addr = match u32::try_from(addr) {
        Ok(low) => i64::from(low as i32) as u64,
        Err(_) => addr,
    };
    let asid = reply["entries"]["asid"].as_u64();
    let Some(entries) = reply["entries"]["entries"].as_array_mut() else {
        return;
    };
    // Bits 40-43 are zero in the entries of a CPU with 40 address bits.
    const HIGH: u64 = 0x0000_0f00_0000_0000;
    const COMPARED: u64 = 0xc000_00ff_ffff_ffff;
    entries.retain(|entry| {
        let vpn2 = entry["vpn2"].as_u64().unwrap_or(0);
        let span = entry["page-mask"].as_u64().unwrap_or(0) | 0x1fff;
        ((addr ^ vpn2) & COMPARED & !span) == 0
            && (vpn2 & HIGH == addr & HIGH || (vpn2 & HIGH == 0 && addr & HIGH == HIGH))
            && (entry["global"] == true || entry["asid"].as_u64() == asid)
    });
}

/// Parse QMP `x-query-jit` JSON, delegating `human-readable-text` to [`parse_jit_stats`].
pub fn parse_qmp_jit(val: &Value) -> Value {
    if let Some(text) = val.get("human-readable-text").and_then(Value::as_str) {
        let mut parsed = parse_jit_stats(text);
        if let Some(obj) = parsed.as_object_mut() {
            obj.insert("source".into(), json!("qmp:x-query-jit"));
            obj.insert("metrics".into(), val.clone());
        }
        return parsed;
    }
    let storm = val.get("storm").and_then(Value::as_bool).unwrap_or(false);
    json!({
        "source": "qmp:x-query-jit",
        "storm": storm,
        "metrics": val,
    })
}

/// Parse HMP `x`/`xp` byte dumps (`0xaddr: 0x01 0x02 ...`) into raw bytes.
pub fn parse_hex_dump(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        for tok in rest.split_whitespace() {
            let hex = tok
                .strip_prefix("0x")
                .or_else(|| tok.strip_prefix("0X"))
                .unwrap_or(tok);
            if hex.len() == 2 {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                }
            }
        }
    }
    out
}

/// Parse HMP `info jit` output into structured health metrics.
pub fn parse_jit_stats(text: &str) -> Value {
    let mut translations: Option<u64> = None;
    let mut one_insn_blocks: Option<u64> = None;
    let mut host_cpu_pct: Option<f64> = None;
    let mut one_insn_per_tb = false;
    for line in text.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("one-insn-per-tb:") {
            one_insn_per_tb = matches!(rest.trim(), "on" | "true" | "yes" | "1");
            continue;
        }
        let trimmed = lower.trim();
        let num = line
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .rfind(|s| !s.is_empty());
        if trimmed.starts_with("translation count") || trimmed.starts_with("tb count") {
            if let Some(n) = num.and_then(|s| s.parse::<u64>().ok()) {
                translations = Some(n);
            }
        } else if lower.contains("1-insn") || lower.contains("single-insn") {
            if let Some(n) = num.and_then(|s| s.parse::<u64>().ok()) {
                one_insn_blocks = Some(n);
            }
        } else if lower.contains("host cpu") {
            if let Some(n) = num.and_then(|s| s.parse::<f64>().ok()) {
                host_cpu_pct = Some(n);
            }
        }
    }
    let storm = one_insn_per_tb
        || match (translations, one_insn_blocks) {
            (Some(total), Some(single)) if total > 0 => (single as f64) / (total as f64) > 0.5,
            _ => false,
        };
    json!({
        "source": "hmp:info jit",
        "translations": translations,
        "one_insn_blocks": one_insn_blocks,
        "host_cpu_pct": host_cpu_pct,
        "one_insn_per_tb": one_insn_per_tb,
        "storm": storm,
        "raw": text.trim_end(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SyntheticBackend {
        pcs: Vec<u64>,
        storm: bool,
        idx: AtomicUsize,
    }

    impl DebugBackend for SyntheticBackend {
        fn status(&self) -> Result<Value, String> {
            let i = self.idx.fetch_add(1, Ordering::Relaxed);
            let pc = self.pcs[i.min(self.pcs.len() - 1)];
            Ok(json!({
                "running": true,
                "gdb_port": 4444,
                "arch": "mips64",
                "cpus": [{ "index": 0, "pc": format!("0x{pc:x}"), "halted": false }],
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

        fn mem(&self, _cpu: u32, _space: &str, _addr: u64, len: usize) -> Result<Vec<u8>, String> {
            Ok(vec![0xaa; len])
        }

        fn translate(&self, cpu: u32, addr: u64) -> Result<Value, DebugError> {
            Ok(json!({ "cpu": cpu, "addr": format!("0x{addr:x}"), "entries": [] }))
        }

        fn jit(&self) -> Result<Value, String> {
            Ok(
                json!({ "translations": 100, "one_insn_blocks": if self.storm { 90 } else { 5 }, "storm": self.storm }),
            )
        }

        fn raw(&self, command: &str, hmp: bool) -> Result<Value, String> {
            Ok(json!({ "command": command, "hmp": hmp }))
        }
    }

    #[test]
    fn hang_analyzer_classifies_stuck_livelock_and_progressing_guests() {
        let stuck = SyntheticBackend {
            pcs: vec![0x8800_1234, 0x8800_1234, 0x8800_1234],
            storm: false,
            idx: AtomicUsize::new(0),
        };
        let report = analyze_hang(&stuck, 3, 0).unwrap();
        assert_eq!(report["verdict"], "hung");
        assert_eq!(report["distinct_pcs"], 1);
        assert_eq!(report["pcs"][0], "0x88001234");
        assert!(report["tlb"].is_object());

        let storm = SyntheticBackend {
            pcs: vec![0x8800_1000, 0x8800_1004, 0x8800_1008],
            storm: true,
            idx: AtomicUsize::new(0),
        };
        assert_eq!(analyze_hang(&storm, 3, 0).unwrap()["verdict"], "livelock");

        let ok = SyntheticBackend {
            pcs: vec![0x8800_1000, 0x8800_1200, 0x8800_1800],
            storm: false,
            idx: AtomicUsize::new(0),
        };
        assert_eq!(analyze_hang(&ok, 3, 0).unwrap()["verdict"], "progressing");
    }

    #[test]
    #[cfg(unix)]
    fn registers_are_asked_of_the_cpu_named() {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let record = Record {
            qmp_port: listener.local_addr().unwrap().port(),
            ..Default::default()
        };
        let server = std::thread::spawn(move || {
            let (mut out, _) = listener.accept().unwrap();
            writeln!(out, r#"{{"QMP":{{"version":{{}},"capabilities":[]}}}}"#).unwrap();
            let mut asked = Vec::new();
            for line in BufReader::new(out.try_clone().unwrap()).lines() {
                let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let answer = match request["execute"].as_str() {
                    Some("query-name") => json!({ "return": { "name": "" } }),
                    _ => json!({ "return": "" }),
                };
                writeln!(out, "{answer}").unwrap();
                if request["execute"] == "human-monitor-command" {
                    asked.push(request["arguments"].clone());
                    break;
                }
            }
            asked
        });
        QemuDebugBackend::new(record, None, "mips64", None)
            .regs(3)
            .unwrap();
        assert_eq!(
            server.join().unwrap(),
            [json!({ "command-line": "info registers", "cpu-index": 3 })]
        );
    }

    #[test]
    fn register_and_hex_dump_parsers_handle_hmp_text() {
        let regs = parse_registers_text(
            "mips64",
            0,
            "pc=0x88001000 r0=0x00000000 r29=0xffffffff88100000 sr=0x20000083",
        );
        assert_eq!(regs["groups"]["gpr"].as_array().unwrap().len(), 2);
        assert_eq!(regs["groups"]["special"].as_array().unwrap().len(), 2);
        assert_eq!(
            parse_hex_dump("0000000088001000: 0xde 0xad 0xbe 0xef\n"),
            vec![0xde, 0xad, 0xbe, 0xef]
        );
        let jit = parse_jit_stats("translation count 100\n1-insn blocks 75\nhost cpu 98.5%\n");
        assert_eq!(jit["storm"], true);
        assert_eq!(jit["translations"], 100);
        assert_eq!(jit["one_insn_blocks"], 75);
    }

    #[test]
    fn register_parser_handles_real_qemu_mips64_space_separated_output() {
        let sample = "\
GPR00: r0 0000000000000000 at 000000000000000f v0 0000000053435241 v1 000000000000003d
GPR28: gp ffffffff80100000 sp ffffffff80200000 s8 ffffffff80200010 ra ffffffff80001234
CP0 Status  0x000000a0 Cause   0x0000801c EPC    0xc00000001fc4045c
    BadVAddr 0x0000000000000000 Count 0x00001234 Compare 0x00000000
";
        let regs = parse_registers_text("mips64", 0, sample);
        let gpr = regs["groups"]["gpr"].as_array().unwrap();
        let special = regs["groups"]["special"].as_array().unwrap();
        assert_eq!(gpr.len(), 8);
        assert!(gpr.iter().any(|e| e["reg"] == "at" && e["value"] == "0xf"));
        assert!(gpr
            .iter()
            .any(|e| e["reg"] == "v0" && e["value"] == "0x53435241"));
        assert!(gpr
            .iter()
            .any(|e| e["reg"] == "ra" && e["value"] == "0xffffffff80001234"));
        assert!(special
            .iter()
            .any(|e| e["reg"] == "status" && e["value"] == "0xa0"));
        assert!(special
            .iter()
            .any(|e| e["reg"] == "cause" && e["value"] == "0x801c"));
        assert!(special
            .iter()
            .any(|e| e["reg"] == "epc" && e["value"] == "0xc00000001fc4045c"));
        assert!(special
            .iter()
            .any(|e| e["reg"] == "badvaddr" && e["value"] == "0x0"));
    }

    #[test]
    fn qmp_jit_parses_human_readable_text_and_one_insn_storm() {
        let off = parse_qmp_jit(&json!({
            "human-readable-text": "Accelerator settings:\none-insn-per-tb: off\n\nTranslation buffer state:\nTB count            176511\ncross page TB count 0 (0%)\n"
        }));
        assert_eq!(off["source"], "qmp:x-query-jit");
        assert_eq!(off["storm"], false);
        assert_eq!(off["one_insn_per_tb"], false);
        assert_eq!(off["translations"], 176511);

        let on = parse_qmp_jit(&json!({
            "human-readable-text": "Accelerator settings:\none-insn-per-tb: on\n"
        }));
        assert_eq!(on["source"], "qmp:x-query-jit");
        assert_eq!(on["storm"], true);
        assert_eq!(on["one_insn_per_tb"], true);
    }

    #[test]
    fn only_tlb_entries_that_map_the_address_are_kept() {
        let entry = |index: u32, vpn2: u64, page_mask: u64, asid: u32, global: bool| json!({ "index": index, "vpn2": vpn2, "page-mask": page_mask, "asid": asid, "global": global });
        let dump = json!({ "entries": { "asid": 54, "entries": [
            entry(0, 0xc000_0fff_ffff_a000, 0, 0, true),
            entry(1, 0x0fb4_e000, 0, 54, false),
            entry(2, 0x0fb4_e000, 0, 21, false),
            entry(3, 0xc000_00ff_c000_0000, 0x007f_e000, 0, true),
        ]}});
        for (addr, found) in [
            (0x0fb4_f004, vec![1]),
            (0x0fb5_0000, vec![]),
            (0xffff_ffff_ffff_b000, vec![0]),
            (0xc03f_0000, vec![3]),
        ] {
            let mut reply = dump.clone();
            retain_tlb_entries_mapping(&mut reply, addr);
            let kept: Vec<_> = reply["entries"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["index"].as_u64().unwrap())
                .collect();
            assert_eq!(kept, found, "{addr:#x}");
        }
    }

    #[test]
    fn hmp_tlb_turns_unavailable_messages_into_unsupported_error() {
        for msg in [
            "TLB dump not available until machine initialization has completed\n",
            "unknown command: 'info tlb'\n",
            "info tlb is not supported on this target\n",
        ] {
            let err = parse_hmp_tlb(0, 0x8800_1000, msg).unwrap_err();
            assert!(
                matches!(err, DebugError::Unsupported(_)),
                "msg={msg:?} err={err:?}"
            );
            assert_eq!(err.into_reply().kind, Some(ErrorKind::Unsupported));
        }
        let ok = parse_hmp_tlb(0, 0x8800_1000, "00: 0xffffffff88000000 -> 0x08000000\n").unwrap();
        assert_eq!(ok["source"], "hmp:info tlb");
    }

    #[test]
    fn iris_monitor_client_handles_telnet_banner_and_prompt() {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"\xff\xfb\x01banner\r\niris Monitor\r\n> ")
                .unwrap();
            s.flush().unwrap();
            let mut line = String::new();
            BufReader::new(s.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            assert_eq!(line.trim(), "machine-status json");
            s.write_all(b"{\"state\":\"running\"}\r\n> ").unwrap();
            s.flush().unwrap();
        });
        let backend = IrisDebugBackend::new(port, Some(12345), "mips64");
        let st = backend.status().unwrap();
        assert_eq!(st["running"], true);
        assert_eq!(st["gdb_port"], 12345);
        server.join().unwrap();
    }

    #[test]
    fn iris_gdb_parser_decodes_big_endian_mips64_packet() {
        let mut raw = vec![0u8; 72 * 8];
        raw[16..24].copy_from_slice(&0x1234u64.to_be_bytes()); // v0
        raw[37 * 8..38 * 8].copy_from_slice(&0xffffffff_bfc00000u64.to_be_bytes()); // pc
        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let regs = parse_gdb_mips64_regs("mips64", 0, &hex).unwrap();
        let gpr = regs["groups"]["gpr"].as_array().unwrap();
        let special = regs["groups"]["special"].as_array().unwrap();
        assert!(gpr
            .iter()
            .any(|r| r["reg"] == "v0" && r["value"] == "0x1234"));
        assert!(special
            .iter()
            .any(|r| r["reg"] == "pc" && r["value"] == "0xffffffffbfc00000"));
        let table = regs["raw"].as_str().unwrap();
        assert!(table.contains("pc ffffffffbfc00000"), "{table}");
    }

    #[test]
    fn a_physical_address_is_read_through_a_segment_the_processor_can_use() {
        let at = mips64_physical_address;
        assert_eq!(at(0x0800_1000, 0), Ok(0xffff_ffff_8800_1000));
        // KX in kernel mode, and in user mode after an exception.
        assert_eq!(at(0x2000_0000, 0x80), Ok(0x9800_0000_2000_0000));
        assert_eq!(at(0x2000_0000, 0x92), Ok(0x9800_0000_2000_0000));
        // User mode looks at UX.
        assert!(at(0x2000_0000, 0x90).is_err());
        assert_eq!(at(0x2000_0000, 0x30), Ok(0x9800_0000_2000_0000));
        assert!(at(0x9000_0000_0000_0000, 0x80).is_err());
    }

    /// A monitor that answers each command with the reply listed for it.
    fn monitor(replies: &'static [(&'static str, &'static str)]) -> (u16, thread::JoinHandle<()>) {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            for (command, reply) in replies {
                let (mut s, _) = listener.accept().unwrap();
                s.write_all(b"iris Monitor\r\n> ").unwrap();
                let mut line = String::new();
                BufReader::new(s.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                assert_eq!(line.trim(), *command);
                write!(s, "{reply}\r\n> ").unwrap();
            }
        });
        (port, server)
    }

    #[test]
    fn iris_translates_an_address_with_the_processor_stopped() {
        let (port, server) = monitor(&[
            ("machine-status json", "{\"state\":\"running\"}"),
            ("machine-stop", "ok"),
            (
                "translate 0x88001000",
                "Translated { phys_addr: 0x08001000 }",
            ),
            ("machine-start", "ok"),
        ]);
        let backend = IrisDebugBackend::new(port, None, "mips64");
        let reply = backend.translate(0, 0x8800_1000).unwrap();
        assert_eq!(reply["raw"], "Translated { phys_addr: 0x08001000 }");
        server.join().unwrap();
    }

    #[test]
    fn iris_refuses_an_unknown_command_and_another_processor() {
        let (port, server) = monitor(&[("nonsense", "Unknown command. Type 'help' for list.")]);
        let backend = IrisDebugBackend::new(port, None, "mips64");
        let error = backend.raw("nonsense", false).unwrap_err();
        assert!(error.contains("Unknown command"), "{error}");
        server.join().unwrap();
        for error in [
            backend.regs(1).unwrap_err(),
            backend.mem(1, "virtual", 0, 4).unwrap_err(),
            backend.translate(1, 0).unwrap_err().to_string(),
        ] {
            assert!(error.contains("processor 0"), "{error}");
        }
    }

    #[test]
    fn gdb_rle_expands_repeated_hex_digits() {
        assert_eq!(decode_gdb_rle(b"0* 12"), "000012");
    }

    #[test]
    fn iris_monitor_forwards_input_steps_and_surfaces_errors() {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let expected = [
                ("ptr move 10 20", "ok\r\n> "),
                ("ptr down left", "ok\r\n> "),
                ("ptr up left", "ok\r\n> "),
                ("key type hi", "ok\r\n> "),
                ("key enter", "ok\r\n> "),
                ("key bad", "Error: unknown key\r\n> "),
                ("screen wait 50 100", "still changing after 100 ms\r\n> "),
            ];
            for (exp, reply) in expected {
                let (mut s, _) = listener.accept().unwrap();
                s.write_all(b"iris Monitor\r\n> ").unwrap();
                s.flush().unwrap();
                let mut line = String::new();
                BufReader::new(s.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                assert_eq!(line.trim(), exp);
                s.write_all(reply.as_bytes()).unwrap();
                s.flush().unwrap();
            }
        });
        let backend = IrisDebugBackend::new(port, None, "mips64");
        let ok = backend
            .send_input(&[
                json!({ "action": "move", "x": 10, "y": 20 }),
                json!({ "action": "click" }),
                json!({ "action": "type", "text": "hi\n" }),
            ])
            .unwrap()
            .unwrap();
        assert_eq!(ok["source"], "iris:monitor");
        assert_eq!(ok["events_sent"], 6);
        let err = backend
            .send_input(&[json!({ "action": "key", "key": "bad" })])
            .unwrap()
            .unwrap_err();
        assert!(err.contains("unknown key"), "{err}");
        let wait_err = backend
            .send_input(&[json!({ "action": "wait_quiet", "quiet_ms": 50, "timeout_ms": 100 })])
            .unwrap()
            .unwrap_err();
        assert!(wait_err.contains("timed out"), "{wait_err}");
        server.join().unwrap();
    }
}
