//! Pure-Rust ELF32/ELF64 parser and symbol table resolver (BE and LE).

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;

use crate::{read_u16, read_u32, read_u64, DebugError};

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const ELFCLASS32: u8 = 1;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ELFDATA2MSB: u8 = 2;
const EV_CURRENT: u8 = 1;

const PT_LOAD: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_NOBITS: u32 = 8;
const SHT_DYNSYM: u32 = 11;
const SHN_UNDEF: u16 = 0;

const ELF32_EHDR_SIZE: usize = 52;
const ELF64_EHDR_SIZE: usize = 64;
const ELF32_PHDR_SIZE: usize = 32;
const ELF64_PHDR_SIZE: usize = 56;
const ELF32_SHDR_SIZE: usize = 40;
const ELF64_SHDR_SIZE: usize = 64;
const ELF32_SYM_SIZE: usize = 16;
const ELF64_SYM_SIZE: usize = 24;

const PN_XNUM: u16 = 0xffff;
const SHN_XINDEX: u16 = 0xffff;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    NoType,
    Object,
    Func,
    Section,
    File,
    Other(u8),
}

impl SymbolKind {
    fn from_st_info(st_info: u8) -> Self {
        match st_info & 0x0f {
            0 => SymbolKind::NoType,
            1 => SymbolKind::Object,
            2 => SymbolKind::Func,
            3 => SymbolKind::Section,
            4 => SymbolKind::File,
            other => SymbolKind::Other(other),
        }
    }

    // Higher rank wins when multiple symbols share an address.
    fn lookup_rank(self) -> u8 {
        match self {
            SymbolKind::File => 0,
            SymbolKind::Section => 1,
            SymbolKind::NoType => 2,
            SymbolKind::Other(_) => 3,
            SymbolKind::Object => 4,
            SymbolKind::Func => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub addr: u64,
    pub size: u64,
    pub kind: SymbolKind,
    pub section: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolMatch {
    pub symbol: Symbol,
    pub offset: u64,
}

impl fmt::Display for SymbolMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.offset == 0 {
            write!(f, "{}", self.symbol.name)
        } else {
            write!(f, "{}+0x{:x}", self.symbol.name, self.offset)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub vaddr: u64,
    pub paddr: u64,
    pub offset: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub flags: u32,
}

#[derive(Debug, Clone)]
pub struct ElfImage {
    is_64bit: bool,
    big_endian: bool,
    machine: u16,
    entry: u64,
    load_segments: Vec<LoadSegment>,
    symbols: Vec<Symbol>,
    name_index: HashMap<String, usize>,
}

struct SectionHeader {
    sh_type: u32,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_entsize: u64,
}

impl ElfImage {
    pub fn from_path(path: &Path) -> Result<Self, DebugError> {
        let bytes = fs::read(path).map_err(|err| DebugError::Io(err.to_string()))?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, DebugError> {
        if bytes.len() < 16 {
            return Err(DebugError::Truncated("ELF identification header"));
        }
        if bytes[..4] != ELF_MAGIC {
            return Err(DebugError::InvalidElf("bad ELF magic"));
        }

        let is_64bit = match bytes[4] {
            ELFCLASS32 => false,
            ELFCLASS64 => true,
            _ => return Err(DebugError::Unsupported("ELF class")),
        };
        let big_endian = match bytes[5] {
            ELFDATA2LSB => false,
            ELFDATA2MSB => true,
            _ => return Err(DebugError::Unsupported("ELF endianness")),
        };
        if bytes[6] != EV_CURRENT {
            return Err(DebugError::Unsupported("ELF version"));
        }

        let min_ehdr = if is_64bit {
            ELF64_EHDR_SIZE
        } else {
            ELF32_EHDR_SIZE
        };
        if bytes.len() < min_ehdr {
            return Err(DebugError::Truncated("ELF header"));
        }

        let machine = read_u16(bytes, 18, big_endian)?;
        let (entry, phoff, shoff, ehsize, phentsize, raw_phnum, shentsize, raw_shnum, raw_shstrndx) =
            if is_64bit {
                (
                    read_u64(bytes, 24, big_endian)?,
                    read_u64(bytes, 32, big_endian)?,
                    read_u64(bytes, 40, big_endian)?,
                    read_u16(bytes, 52, big_endian)?,
                    read_u16(bytes, 54, big_endian)?,
                    read_u16(bytes, 56, big_endian)?,
                    read_u16(bytes, 58, big_endian)?,
                    read_u16(bytes, 60, big_endian)?,
                    read_u16(bytes, 62, big_endian)?,
                )
            } else {
                (
                    u64::from(read_u32(bytes, 24, big_endian)?),
                    u64::from(read_u32(bytes, 28, big_endian)?),
                    u64::from(read_u32(bytes, 32, big_endian)?),
                    read_u16(bytes, 40, big_endian)?,
                    read_u16(bytes, 42, big_endian)?,
                    read_u16(bytes, 44, big_endian)?,
                    read_u16(bytes, 46, big_endian)?,
                    read_u16(bytes, 48, big_endian)?,
                    read_u16(bytes, 50, big_endian)?,
                )
            };

        if ehsize != 0 && usize::from(ehsize) < min_ehdr {
            return Err(DebugError::InvalidElf("e_ehsize smaller than header"));
        }

        let sections = parse_sections(bytes, is_64bit, big_endian, shoff, shentsize, raw_shnum)?;
        let phnum = if raw_phnum == PN_XNUM {
            // Extended phnum is stored in section 0's sh_info in ELF; avoid guessing if absent.
            if shoff == 0 || sections.is_empty() {
                return Err(DebugError::InvalidElf("PN_XNUM without section 0"));
            }
            let sh0 = read_section_header(bytes, is_64bit, big_endian, shoff, 0, shentsize)?;
            let info = sh0.sh_info;
            usize::try_from(info).map_err(|_| DebugError::InvalidElf("phnum overflow"))?
        } else {
            usize::from(raw_phnum)
        };
        let _shstrndx = if raw_shstrndx == SHN_XINDEX && !sections.is_empty() {
            sections[0].sh_link
        } else {
            u32::from(raw_shstrndx)
        };

        let load_segments =
            parse_load_segments(bytes, is_64bit, big_endian, phoff, phentsize, phnum)?;
        let symbols = parse_symbols(bytes, is_64bit, big_endian, &sections)?;

        let mut name_index: HashMap<String, usize> = HashMap::with_capacity(symbols.len());
        for (idx, sym) in symbols.iter().enumerate() {
            match name_index.get(&sym.name) {
                None => {
                    name_index.insert(sym.name.clone(), idx);
                }
                Some(&prev_idx) => {
                    let prev = &symbols[prev_idx];
                    if (sym.kind.lookup_rank(), sym.size > 0)
                        > (prev.kind.lookup_rank(), prev.size > 0)
                    {
                        name_index.insert(sym.name.clone(), idx);
                    }
                }
            }
        }

        Ok(ElfImage {
            is_64bit,
            big_endian,
            machine,
            entry,
            load_segments,
            symbols,
            name_index,
        })
    }

    pub fn is_64bit(&self) -> bool {
        self.is_64bit
    }

    pub fn is_big_endian(&self) -> bool {
        self.big_endian
    }

    pub fn machine(&self) -> u16 {
        self.machine
    }

    pub fn entry(&self) -> u64 {
        self.entry
    }

    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    pub fn load_segments(&self) -> &[LoadSegment] {
        &self.load_segments
    }

    pub fn lookup_addr(&self, addr: u64) -> Option<SymbolMatch> {
        let pos = self.symbols.partition_point(|s| s.addr <= addr);
        let sym = self.symbols.get(pos.checked_sub(1)?)?;
        Some(SymbolMatch {
            symbol: sym.clone(),
            offset: addr - sym.addr,
        })
    }

    pub fn lookup_name(&self, name: &str) -> Option<&Symbol> {
        let &idx = self.name_index.get(name)?;
        self.symbols.get(idx)
    }

    pub fn symbols_matching(&self, substring: &str) -> Vec<&Symbol> {
        self.symbols
            .iter()
            .filter(|s| s.name.contains(substring))
            .collect()
    }

    pub fn vaddr_to_offset(&self, addr: u64) -> Option<u64> {
        for seg in &self.load_segments {
            if addr >= seg.vaddr {
                let delta = addr - seg.vaddr;
                if delta < seg.filesz {
                    return seg.offset.checked_add(delta);
                }
            }
        }
        None
    }
}

struct RawSectionHeader {
    sh_type: u32,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_info: u32,
    sh_entsize: u64,
}

fn read_section_header(
    bytes: &[u8],
    is_64bit: bool,
    big_endian: bool,
    shoff: u64,
    index: usize,
    shentsize: u16,
) -> Result<RawSectionHeader, DebugError> {
    let min_size = if is_64bit {
        ELF64_SHDR_SIZE
    } else {
        ELF32_SHDR_SIZE
    };
    let entry_size = usize::from(shentsize);
    if entry_size < min_size {
        return Err(DebugError::InvalidElf("e_shentsize too small"));
    }
    let rel = index
        .checked_mul(entry_size)
        .ok_or(DebugError::InvalidElf("section table offset overflow"))?;
    let base_u64 = shoff
        .checked_add(rel as u64)
        .ok_or(DebugError::InvalidElf("section table offset overflow"))?;
    let base =
        usize::try_from(base_u64).map_err(|_| DebugError::Truncated("section header offset"))?;
    let end = base
        .checked_add(entry_size)
        .ok_or(DebugError::Truncated("section header overflow"))?;
    if end > bytes.len() {
        return Err(DebugError::Truncated("section header table"));
    }

    if is_64bit {
        Ok(RawSectionHeader {
            sh_type: read_u32(bytes, base + 4, big_endian)?,
            sh_offset: read_u64(bytes, base + 24, big_endian)?,
            sh_size: read_u64(bytes, base + 32, big_endian)?,
            sh_link: read_u32(bytes, base + 40, big_endian)?,
            sh_info: read_u32(bytes, base + 44, big_endian)?,
            sh_entsize: read_u64(bytes, base + 56, big_endian)?,
        })
    } else {
        Ok(RawSectionHeader {
            sh_type: read_u32(bytes, base + 4, big_endian)?,
            sh_offset: u64::from(read_u32(bytes, base + 16, big_endian)?),
            sh_size: u64::from(read_u32(bytes, base + 20, big_endian)?),
            sh_link: read_u32(bytes, base + 24, big_endian)?,
            sh_info: read_u32(bytes, base + 28, big_endian)?,
            sh_entsize: u64::from(read_u32(bytes, base + 36, big_endian)?),
        })
    }
}

fn parse_sections(
    bytes: &[u8],
    is_64bit: bool,
    big_endian: bool,
    shoff: u64,
    shentsize: u16,
    raw_shnum: u16,
) -> Result<Vec<SectionHeader>, DebugError> {
    if shoff == 0 && raw_shnum == 0 {
        return Ok(Vec::new());
    }
    if shoff == 0 {
        return Err(DebugError::InvalidElf("nonzero e_shnum with zero e_shoff"));
    }

    let shnum = if raw_shnum == 0 {
        let sh0 = read_section_header(bytes, is_64bit, big_endian, shoff, 0, shentsize)?;
        usize::try_from(sh0.sh_size).map_err(|_| DebugError::InvalidElf("e_shnum overflow"))?
    } else {
        usize::from(raw_shnum)
    };

    let min_size = if is_64bit {
        ELF64_SHDR_SIZE
    } else {
        ELF32_SHDR_SIZE
    };
    let entry_size = usize::from(shentsize);
    if entry_size < min_size {
        return Err(DebugError::InvalidElf("e_shentsize too small"));
    }
    let table_len = shnum
        .checked_mul(entry_size)
        .ok_or(DebugError::InvalidElf("section table size overflow"))?;
    let table_end = shoff
        .checked_add(table_len as u64)
        .ok_or(DebugError::InvalidElf("section table end overflow"))?;
    if table_end > bytes.len() as u64 {
        return Err(DebugError::Truncated("section header table"));
    }

    let mut out = Vec::with_capacity(shnum);
    for idx in 0..shnum {
        let sh = read_section_header(bytes, is_64bit, big_endian, shoff, idx, shentsize)?;
        if sh.sh_type != SHT_NOBITS && sh.sh_size > 0 {
            let sec_end = sh
                .sh_offset
                .checked_add(sh.sh_size)
                .ok_or(DebugError::InvalidElf("section bounds overflow"))?;
            if sec_end > bytes.len() as u64 {
                return Err(DebugError::Truncated("section data past end of file"));
            }
        }
        out.push(SectionHeader {
            sh_type: sh.sh_type,
            sh_offset: sh.sh_offset,
            sh_size: sh.sh_size,
            sh_link: sh.sh_link,
            sh_entsize: sh.sh_entsize,
        });
    }
    Ok(out)
}

fn parse_load_segments(
    bytes: &[u8],
    is_64bit: bool,
    big_endian: bool,
    phoff: u64,
    phentsize: u16,
    phnum: usize,
) -> Result<Vec<LoadSegment>, DebugError> {
    if phnum == 0 {
        return Ok(Vec::new());
    }
    if phoff == 0 {
        return Err(DebugError::InvalidElf("nonzero e_phnum with zero e_phoff"));
    }
    let min_size = if is_64bit {
        ELF64_PHDR_SIZE
    } else {
        ELF32_PHDR_SIZE
    };
    let entry_size = usize::from(phentsize);
    if entry_size < min_size {
        return Err(DebugError::InvalidElf("e_phentsize too small"));
    }
    let table_len = phnum
        .checked_mul(entry_size)
        .ok_or(DebugError::InvalidElf("program table size overflow"))?;
    let table_end = phoff
        .checked_add(table_len as u64)
        .ok_or(DebugError::InvalidElf("program table end overflow"))?;
    if table_end > bytes.len() as u64 {
        return Err(DebugError::Truncated("program header table"));
    }

    let mut out = Vec::new();
    for idx in 0..phnum {
        let base_u64 = phoff
            .checked_add((idx * entry_size) as u64)
            .ok_or(DebugError::InvalidElf("program header offset overflow"))?;
        let base =
            usize::try_from(base_u64).map_err(|_| DebugError::Truncated("program header"))?;
        let p_type = read_u32(bytes, base, big_endian)?;
        if p_type != PT_LOAD {
            continue;
        }
        let seg = if is_64bit {
            LoadSegment {
                flags: read_u32(bytes, base + 4, big_endian)?,
                offset: read_u64(bytes, base + 8, big_endian)?,
                vaddr: read_u64(bytes, base + 16, big_endian)?,
                paddr: read_u64(bytes, base + 24, big_endian)?,
                filesz: read_u64(bytes, base + 32, big_endian)?,
                memsz: read_u64(bytes, base + 40, big_endian)?,
            }
        } else {
            LoadSegment {
                offset: u64::from(read_u32(bytes, base + 4, big_endian)?),
                vaddr: u64::from(read_u32(bytes, base + 8, big_endian)?),
                paddr: u64::from(read_u32(bytes, base + 12, big_endian)?),
                filesz: u64::from(read_u32(bytes, base + 16, big_endian)?),
                memsz: u64::from(read_u32(bytes, base + 20, big_endian)?),
                flags: read_u32(bytes, base + 24, big_endian)?,
            }
        };
        let seg_end = seg
            .offset
            .checked_add(seg.filesz)
            .ok_or(DebugError::InvalidElf("PT_LOAD bounds overflow"))?;
        if seg_end > bytes.len() as u64 {
            return Err(DebugError::Truncated("PT_LOAD segment past end of file"));
        }
        out.push(seg);
    }
    Ok(out)
}

fn section_slice<'a>(bytes: &'a [u8], sec: &SectionHeader) -> Result<&'a [u8], DebugError> {
    let start = usize::try_from(sec.sh_offset)
        .map_err(|_| DebugError::InvalidElf("section offset overflow"))?;
    let len = usize::try_from(sec.sh_size)
        .map_err(|_| DebugError::InvalidElf("section size overflow"))?;
    let end = start
        .checked_add(len)
        .ok_or(DebugError::InvalidElf("section range overflow"))?;
    bytes
        .get(start..end)
        .ok_or(DebugError::Truncated("section past end of file"))
}

fn read_strtab_entry(strtab: &[u8], offset: u32) -> Result<String, DebugError> {
    let start = offset as usize;
    let tail = strtab
        .get(start..)
        .ok_or(DebugError::InvalidElf("symbol name offset out of bounds"))?;
    let nul_pos = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or(DebugError::InvalidElf("unterminated string table entry"))?;
    Ok(String::from_utf8_lossy(&tail[..nul_pos]).into_owned())
}

fn parse_symbols(
    bytes: &[u8],
    is_64bit: bool,
    big_endian: bool,
    sections: &[SectionHeader],
) -> Result<Vec<Symbol>, DebugError> {
    let sym_size = if is_64bit {
        ELF64_SYM_SIZE
    } else {
        ELF32_SYM_SIZE
    };
    let mut symbols = Vec::new();

    // Parse SHT_SYMTAB before SHT_DYNSYM so full static symbols take precedence.
    for target_type in [SHT_SYMTAB, SHT_DYNSYM] {
        for sec in sections.iter().filter(|s| s.sh_type == target_type) {
            if sec.sh_size == 0 {
                continue;
            }
            let strtab_idx = sec.sh_link as usize;
            let strtab_sec = sections
                .get(strtab_idx)
                .ok_or(DebugError::InvalidElf("symtab sh_link out of bounds"))?;
            if strtab_sec.sh_type != SHT_STRTAB {
                return Err(DebugError::InvalidElf("symtab sh_link is not SHT_STRTAB"));
            }
            let strtab = section_slice(bytes, strtab_sec)?;
            let symtab = section_slice(bytes, sec)?;

            let entsize = if sec.sh_entsize == 0 {
                sym_size
            } else {
                usize::try_from(sec.sh_entsize)
                    .map_err(|_| DebugError::InvalidElf("symtab sh_entsize overflow"))?
            };
            if entsize < sym_size {
                return Err(DebugError::InvalidElf("symtab sh_entsize too small"));
            }
            if symtab.len() % entsize != 0 {
                return Err(DebugError::InvalidElf(
                    "symtab size not a multiple of sh_entsize",
                ));
            }

            let count = symtab.len() / entsize;
            for idx in 0..count {
                let base = idx * entsize;
                let (st_name, st_value, st_size, st_info, st_shndx) = if is_64bit {
                    (
                        read_u32(symtab, base, big_endian)?,
                        read_u64(symtab, base + 8, big_endian)?,
                        read_u64(symtab, base + 16, big_endian)?,
                        symtab[base + 4],
                        read_u16(symtab, base + 6, big_endian)?,
                    )
                } else {
                    (
                        read_u32(symtab, base, big_endian)?,
                        u64::from(read_u32(symtab, base + 4, big_endian)?),
                        u64::from(read_u32(symtab, base + 8, big_endian)?),
                        symtab[base + 12],
                        read_u16(symtab, base + 14, big_endian)?,
                    )
                };
                if st_shndx == SHN_UNDEF {
                    continue;
                }
                let name = read_strtab_entry(strtab, st_name)?;
                if name.is_empty() {
                    continue;
                }
                symbols.push(Symbol {
                    name,
                    addr: st_value,
                    size: st_size,
                    kind: SymbolKind::from_st_info(st_info),
                    section: st_shndx,
                });
            }
        }
    }

    symbols.sort_by(|a, b| {
        a.addr
            .cmp(&b.addr)
            .then_with(|| a.kind.lookup_rank().cmp(&b.kind.lookup_rank()))
            .then_with(|| (a.size > 0).cmp(&(b.size > 0)))
            .then_with(|| a.name.cmp(&b.name))
    });
    symbols.dedup_by(|a, b| a.addr == b.addr && a.name == b.name);
    Ok(symbols)
}
