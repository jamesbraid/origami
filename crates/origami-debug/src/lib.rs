//! Pure-Rust ELF symbol resolver and OS kernel crash decoder.

pub mod crash;
pub mod elf;

use std::fmt;

pub use crash::{
    decode_crash, decode_eframe_s, decode_irix_putbuf, decode_linux_log_buf, eframe_byte_len,
    CrashReport, ExceptionFrame, OsHint, EFRAME_WORD_COUNT,
};
pub use elf::{ElfImage, LoadSegment, Symbol, SymbolKind, SymbolMatch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugError {
    Io(String),
    InvalidElf(&'static str),
    Truncated(&'static str),
    Unsupported(&'static str),
    MemoryRead(String),
    MissingSymbol(&'static str),
    InvalidBuffer(String),
}

impl fmt::Display for DebugError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DebugError::Io(msg) => write!(f, "i/o error: {msg}"),
            DebugError::InvalidElf(msg) => write!(f, "invalid ELF: {msg}"),
            DebugError::Truncated(msg) => write!(f, "truncated input: {msg}"),
            DebugError::Unsupported(msg) => write!(f, "unsupported format: {msg}"),
            DebugError::MemoryRead(msg) => write!(f, "memory read failed: {msg}"),
            DebugError::MissingSymbol(sym) => write!(f, "missing symbol: {sym}"),
            DebugError::InvalidBuffer(msg) => write!(f, "invalid buffer: {msg}"),
        }
    }
}

impl std::error::Error for DebugError {}

pub(crate) fn read_u16(bytes: &[u8], offset: usize, big_endian: bool) -> Result<u16, DebugError> {
    let slice = bytes
        .get(
            offset
                ..offset
                    .checked_add(2)
                    .ok_or(DebugError::Truncated("u16 offset overflow"))?,
        )
        .ok_or(DebugError::Truncated("u16 past end"))?;
    let arr: [u8; 2] = slice.try_into().map_err(|_| DebugError::Truncated("u16"))?;
    Ok(if big_endian {
        u16::from_be_bytes(arr)
    } else {
        u16::from_le_bytes(arr)
    })
}

pub(crate) fn read_u32(bytes: &[u8], offset: usize, big_endian: bool) -> Result<u32, DebugError> {
    let slice = bytes
        .get(
            offset
                ..offset
                    .checked_add(4)
                    .ok_or(DebugError::Truncated("u32 offset overflow"))?,
        )
        .ok_or(DebugError::Truncated("u32 past end"))?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| DebugError::Truncated("u32"))?;
    Ok(if big_endian {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    })
}

pub(crate) fn read_u64(bytes: &[u8], offset: usize, big_endian: bool) -> Result<u64, DebugError> {
    let slice = bytes
        .get(
            offset
                ..offset
                    .checked_add(8)
                    .ok_or(DebugError::Truncated("u64 offset overflow"))?,
        )
        .ok_or(DebugError::Truncated("u64 past end"))?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| DebugError::Truncated("u64"))?;
    Ok(if big_endian {
        u64::from_be_bytes(arr)
    } else {
        u64::from_le_bytes(arr)
    })
}

pub(crate) fn read_word(
    bytes: &[u8],
    offset: usize,
    is_64bit: bool,
    big_endian: bool,
) -> Result<u64, DebugError> {
    if is_64bit {
        read_u64(bytes, offset, big_endian)
    } else {
        Ok(u64::from(read_u32(bytes, offset, big_endian)?))
    }
}
