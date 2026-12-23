//! OS kernel ring-buffer and MIPS exception-frame decoders.

use crate::elf::{ElfImage, Symbol, SymbolMatch};
use crate::{read_u32, read_u64, read_word, DebugError};

/// Number of machine-word slots in an `eframe_s` decoded by [`decode_eframe_s`].
/// Layout (IRIX `sys/reg.h`): `at`..`ra` (31 words), `sr`, `lo`, `hi`, `badvaddr`, `cause`, `epc`.
pub const EFRAME_WORD_COUNT: usize = 37;

const MAX_RING_BUF_LEN: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsHint {
    Irix,
    Linux,
    OpenBsd,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionFrame {
    pub regs: [u64; 32],
    pub sr: u64,
    pub cause: u64,
    pub epc: u64,
    pub badvaddr: u64,
    pub hi: u64,
    pub lo: u64,
}

impl ExceptionFrame {
    pub fn at(&self) -> u64 {
        self.regs[1]
    }
    pub fn v0(&self) -> u64 {
        self.regs[2]
    }
    pub fn v1(&self) -> u64 {
        self.regs[3]
    }
    pub fn a0(&self) -> u64 {
        self.regs[4]
    }
    pub fn a1(&self) -> u64 {
        self.regs[5]
    }
    pub fn a2(&self) -> u64 {
        self.regs[6]
    }
    pub fn a3(&self) -> u64 {
        self.regs[7]
    }
    pub fn gp(&self) -> u64 {
        self.regs[28]
    }
    pub fn sp(&self) -> u64 {
        self.regs[29]
    }
    pub fn fp(&self) -> u64 {
        self.regs[30]
    }
    pub fn ra(&self) -> u64 {
        self.regs[31]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReport {
    pub os_hint: OsHint,
    pub log_text: String,
    pub frame: Option<ExceptionFrame>,
    pub resolved_epc: Option<SymbolMatch>,
}

pub fn eframe_byte_len(is_64bit: bool) -> usize {
    EFRAME_WORD_COUNT * if is_64bit { 8 } else { 4 }
}

/// Decodes a MIPS `eframe_s` laid out as 37 consecutive machine words (IRIX `sys/reg.h`):
/// `at`..`ra` (regs 1..=31), `sr`, `lo`, `hi`, `badvaddr`, `cause`, `epc`.
pub fn decode_eframe_s(
    bytes: &[u8],
    is_64bit: bool,
    big_endian: bool,
) -> Result<ExceptionFrame, DebugError> {
    let word_size = if is_64bit { 8 } else { 4 };
    let need = eframe_byte_len(is_64bit);
    if bytes.len() < need {
        return Err(DebugError::Truncated("eframe_s shorter than 37 words"));
    }

    let mut regs = [0u64; 32];
    for slot in 0..31 {
        regs[slot + 1] = read_word(bytes, slot * word_size, is_64bit, big_endian)?;
    }
    let sr = read_word(bytes, 31 * word_size, is_64bit, big_endian)?;
    let lo = read_word(bytes, 32 * word_size, is_64bit, big_endian)?;
    let hi = read_word(bytes, 33 * word_size, is_64bit, big_endian)?;
    let badvaddr = read_word(bytes, 34 * word_size, is_64bit, big_endian)?;
    let cause = read_word(bytes, 35 * word_size, is_64bit, big_endian)?;
    let epc = read_word(bytes, 36 * word_size, is_64bit, big_endian)?;

    Ok(ExceptionFrame {
        regs,
        sr,
        cause,
        epc,
        badvaddr,
        hi,
        lo,
    })
}

pub fn decode_irix_putbuf<F>(elf: &ElfImage, read_mem: F) -> Result<String, DebugError>
where
    F: Fn(u64, usize) -> Result<Vec<u8>, String>,
{
    let buf_sym = elf
        .lookup_name("putbuf")
        .ok_or(DebugError::MissingSymbol("putbuf"))?;
    let buf_len = resolve_ring_len(elf, &read_mem, buf_sym, &["putbufsz"])?;
    let word_size = if elf.is_64bit() { 8 } else { 4 };
    // Real IRIX 6.5 kernels declare `putbuf` as a `char *` pointer rather than an inline array.
    let buf_addr = if buf_sym.size == word_size as u64 {
        let ptr_bytes = read_exact(&read_mem, buf_sym.addr, word_size)?;
        read_word(&ptr_bytes, 0, elf.is_64bit(), elf.is_big_endian())?
    } else {
        buf_sym.addr
    };
    let raw = read_exact(&read_mem, buf_addr, buf_len)?;

    let cursor_sym = elf
        .lookup_name("putbufndx")
        .or_else(|| elf.lookup_name("putbufwpos"))
        .or_else(|| elf.lookup_name("putbuf_w"))
        .or_else(|| elf.lookup_name("putbufrpos"));

    let ordered = if let Some(sym) = cursor_sym {
        let pos = read_int_sym(elf, &read_mem, sym)?;
        unwrap_from_write_pos(&raw, pos)
    } else {
        raw
    };

    Ok(bytes_to_clean_string(&ordered, true))
}

pub fn decode_linux_log_buf<F>(elf: &ElfImage, read_mem: F) -> Result<String, DebugError>
where
    F: Fn(u64, usize) -> Result<Vec<u8>, String>,
{
    let buf_sym = elf
        .lookup_name("__log_buf")
        .ok_or(DebugError::MissingSymbol("__log_buf"))?;
    let buf_len = resolve_ring_len(elf, &read_mem, buf_sym, &["__log_buf_len", "log_buf_len"])?;
    let raw = read_exact(&read_mem, buf_sym.addr, buf_len)?;

    let ordered = match (
        elf.lookup_name("log_first_idx"),
        elf.lookup_name("log_next_idx"),
    ) {
        (Some(first_sym), Some(next_sym)) => {
            let first = read_int_sym(elf, &read_mem, first_sym)?;
            let next = read_int_sym(elf, &read_mem, next_sym)?;
            unwrap_range(&raw, first, next)
        }
        _ => {
            if let Some(end_sym) = elf.lookup_name("log_end") {
                let end = read_int_sym(elf, &read_mem, end_sym)?;
                unwrap_from_write_pos(&raw, end)
            } else {
                raw
            }
        }
    };

    Ok(bytes_to_clean_string(&ordered, false))
}

pub fn decode_crash<F>(
    elf: &ElfImage,
    eframe_addr: Option<u64>,
    read_mem: F,
) -> Result<CrashReport, DebugError>
where
    F: Fn(u64, usize) -> Result<Vec<u8>, String>,
{
    let os_hint = if elf.lookup_name("putbuf").is_some() {
        OsHint::Irix
    } else if elf.lookup_name("__log_buf").is_some() {
        OsHint::Linux
    } else if elf.lookup_name("msgbufp").is_some() {
        OsHint::OpenBsd
    } else {
        OsHint::Unknown
    };

    let log_text = match os_hint {
        OsHint::Irix => decode_irix_putbuf(elf, &read_mem)?,
        OsHint::Linux => decode_linux_log_buf(elf, &read_mem)?,
        OsHint::OpenBsd | OsHint::Unknown => String::new(),
    };

    let (frame, resolved_epc) = if let Some(addr) = eframe_addr {
        let len = eframe_byte_len(elf.is_64bit());
        let raw = read_exact(&read_mem, addr, len)?;
        let frame = decode_eframe_s(&raw, elf.is_64bit(), elf.is_big_endian())?;
        let epc_sym = elf.lookup_addr(frame.epc);
        (Some(frame), epc_sym)
    } else {
        (None, None)
    };

    Ok(CrashReport {
        os_hint,
        log_text,
        frame,
        resolved_epc,
    })
}

fn read_exact<F>(read_mem: &F, addr: u64, len: usize) -> Result<Vec<u8>, DebugError>
where
    F: Fn(u64, usize) -> Result<Vec<u8>, String>,
{
    let data = read_mem(addr, len).map_err(DebugError::MemoryRead)?;
    if data.len() != len {
        return Err(DebugError::InvalidBuffer(format!(
            "expected {len} bytes at 0x{addr:x}, got {}",
            data.len()
        )));
    }
    Ok(data)
}

fn read_int_sym<F>(elf: &ElfImage, read_mem: &F, sym: &Symbol) -> Result<u64, DebugError>
where
    F: Fn(u64, usize) -> Result<Vec<u8>, String>,
{
    // Respect st_size for 32-bit `int` globals inside 64-bit kernels.
    let width = match sym.size {
        4 => 4,
        8 => 8,
        _ if elf.is_64bit() => 8,
        _ => 4,
    };
    let raw = read_exact(read_mem, sym.addr, width)?;
    if width == 8 {
        read_u64(&raw, 0, elf.is_big_endian())
    } else {
        Ok(u64::from(read_u32(&raw, 0, elf.is_big_endian())?))
    }
}

fn resolve_ring_len<F>(
    elf: &ElfImage,
    read_mem: &F,
    buf_sym: &Symbol,
    len_syms: &[&str],
) -> Result<usize, DebugError>
where
    F: Fn(u64, usize) -> Result<Vec<u8>, String>,
{
    let raw_len = if let Some(sym) = len_syms.iter().find_map(|name| elf.lookup_name(name)) {
        read_int_sym(elf, read_mem, sym)?
    } else {
        buf_sym.size
    };
    let len = usize::try_from(raw_len).map_err(|_| {
        DebugError::InvalidBuffer(format!("ring buffer length overflow: {raw_len}"))
    })?;
    if len == 0 || len > MAX_RING_BUF_LEN {
        return Err(DebugError::InvalidBuffer(format!(
            "invalid ring buffer length: {len}"
        )));
    }
    Ok(len)
}

fn unwrap_from_write_pos(raw: &[u8], pos: u64) -> Vec<u8> {
    if raw.is_empty() {
        return Vec::new();
    }
    let idx = (pos % raw.len() as u64) as usize;
    // Non-NUL bytes past the write cursor mean the buffer has wrapped around.
    if raw[idx..].iter().any(|&b| b != 0) {
        let mut out = Vec::with_capacity(raw.len());
        out.extend_from_slice(&raw[idx..]);
        out.extend_from_slice(&raw[..idx]);
        out
    } else {
        raw[..idx].to_vec()
    }
}

fn unwrap_range(raw: &[u8], first: u64, next: u64) -> Vec<u8> {
    if raw.is_empty() {
        return Vec::new();
    }
    let len = raw.len() as u64;
    let start = (first % len) as usize;
    let end = (next % len) as usize;
    if start < end {
        raw[start..end].to_vec()
    } else if start > end {
        let mut out = Vec::with_capacity(raw.len() - (start - end));
        out.extend_from_slice(&raw[start..]);
        out.extend_from_slice(&raw[..end]);
        out
    } else if first != next && raw.iter().any(|&b| b != 0) {
        let mut out = Vec::with_capacity(raw.len());
        out.extend_from_slice(&raw[start..]);
        out.extend_from_slice(&raw[..start]);
        out
    } else {
        Vec::new()
    }
}

fn bytes_to_clean_string(raw: &[u8], strip_all_nuls: bool) -> String {
    if strip_all_nuls {
        let filtered: Vec<u8> = raw.iter().copied().filter(|&b| b != 0).collect();
        String::from_utf8_lossy(&filtered).into_owned()
    } else {
        let trimmed_end = raw.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        String::from_utf8_lossy(&raw[..trimmed_end]).into_owned()
    }
}
