use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use origami_debug::{
    decode_crash, decode_eframe_s, decode_irix_putbuf, decode_linux_log_buf, eframe_byte_len,
    DebugError, ElfImage, OsHint, SymbolKind, EFRAME_WORD_COUNT,
};

const EM_MIPS: u16 = 8;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_DYNSYM: u32 = 11;

struct SymSpec<'a> {
    name: &'a str,
    addr: u64,
    size: u64,
    kind: u8,
    shndx: u16,
}

struct LoadSpec {
    vaddr: u64,
    paddr: u64,
    offset: u64,
    filesz: u64,
    memsz: u64,
    flags: u32,
}

fn push_u16(buf: &mut Vec<u8>, val: u16, be: bool) {
    buf.extend_from_slice(&if be {
        val.to_be_bytes()
    } else {
        val.to_le_bytes()
    });
}

fn push_u32(buf: &mut Vec<u8>, val: u32, be: bool) {
    buf.extend_from_slice(&if be {
        val.to_be_bytes()
    } else {
        val.to_le_bytes()
    });
}

fn push_u64(buf: &mut Vec<u8>, val: u64, be: bool) {
    buf.extend_from_slice(&if be {
        val.to_be_bytes()
    } else {
        val.to_le_bytes()
    });
}

fn build_elf(
    is_64bit: bool,
    be: bool,
    machine: u16,
    entry: u64,
    symtab_type: u32,
    loads: &[LoadSpec],
    syms: &[SymSpec<'_>],
) -> Vec<u8> {
    let ehdr_size = if is_64bit { 64usize } else { 52 };
    let phdr_size = if is_64bit { 56usize } else { 32 };
    let shdr_size = if is_64bit { 64usize } else { 40 };
    let sym_size = if is_64bit { 24usize } else { 16 };

    let mut strtab = vec![0u8];
    // Section 0 symbol is always STN_UNDEF.
    let mut symtab = vec![0u8; sym_size];
    for s in syms {
        let name_off = strtab.len() as u32;
        strtab.extend_from_slice(s.name.as_bytes());
        strtab.push(0);
        if is_64bit {
            push_u32(&mut symtab, name_off, be);
            symtab.push(s.kind);
            symtab.push(0);
            push_u16(&mut symtab, s.shndx, be);
            push_u64(&mut symtab, s.addr, be);
            push_u64(&mut symtab, s.size, be);
        } else {
            push_u32(&mut symtab, name_off, be);
            push_u32(&mut symtab, s.addr as u32, be);
            push_u32(&mut symtab, s.size as u32, be);
            symtab.push(s.kind);
            symtab.push(0);
            push_u16(&mut symtab, s.shndx, be);
        }
    }

    let phoff = ehdr_size;
    let payload_off = phoff + loads.len() * phdr_size;
    let mut payload_end = payload_off;
    for l in loads {
        payload_end = payload_end.max((l.offset + l.filesz) as usize);
    }

    let symtab_off = payload_end;
    let strtab_off = symtab_off + symtab.len();
    let shoff = strtab_off + strtab.len();
    let total_size = shoff + 3 * shdr_size;

    let mut out = Vec::with_capacity(total_size);
    // e_ident
    out.extend_from_slice(&[
        0x7f,
        b'E',
        b'L',
        b'F',
        if is_64bit { 2 } else { 1 },
        if be { 2 } else { 1 },
        1,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    ]);
    push_u16(&mut out, 2, be); // ET_EXEC
    push_u16(&mut out, machine, be);
    push_u32(&mut out, 1, be); // EV_CURRENT
    if is_64bit {
        push_u64(&mut out, entry, be);
        push_u64(
            &mut out,
            if loads.is_empty() { 0 } else { phoff as u64 },
            be,
        );
        push_u64(&mut out, shoff as u64, be);
    } else {
        push_u32(&mut out, entry as u32, be);
        push_u32(
            &mut out,
            if loads.is_empty() { 0 } else { phoff as u32 },
            be,
        );
        push_u32(&mut out, shoff as u32, be);
    }
    push_u32(&mut out, 0, be); // e_flags
    push_u16(&mut out, ehdr_size as u16, be);
    push_u16(&mut out, phdr_size as u16, be);
    push_u16(&mut out, loads.len() as u16, be);
    push_u16(&mut out, shdr_size as u16, be);
    push_u16(&mut out, 3, be); // NULL, symtab, strtab
    push_u16(&mut out, 2, be); // e_shstrndx

    for l in loads {
        push_u32(&mut out, PT_LOAD, be);
        if is_64bit {
            push_u32(&mut out, l.flags, be);
            push_u64(&mut out, l.offset, be);
            push_u64(&mut out, l.vaddr, be);
            push_u64(&mut out, l.paddr, be);
            push_u64(&mut out, l.filesz, be);
            push_u64(&mut out, l.memsz, be);
            push_u64(&mut out, 0x1000, be);
        } else {
            push_u32(&mut out, l.offset as u32, be);
            push_u32(&mut out, l.vaddr as u32, be);
            push_u32(&mut out, l.paddr as u32, be);
            push_u32(&mut out, l.filesz as u32, be);
            push_u32(&mut out, l.memsz as u32, be);
            push_u32(&mut out, l.flags, be);
            push_u32(&mut out, 0x1000, be);
        }
    }

    out.resize(symtab_off, 0);
    out.extend_from_slice(&symtab);
    out.extend_from_slice(&strtab);

    // Section 0: SHT_NULL
    out.resize(out.len() + shdr_size, 0);

    // Section 1: symtab / dynsym (links to section 2)
    write_shdr(
        &mut out,
        is_64bit,
        be,
        symtab_type,
        symtab_off as u64,
        symtab.len() as u64,
        2,
        sym_size as u64,
    );
    // Section 2: strtab
    write_shdr(
        &mut out,
        is_64bit,
        be,
        SHT_STRTAB,
        strtab_off as u64,
        strtab.len() as u64,
        0,
        0,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn write_shdr(
    out: &mut Vec<u8>,
    is_64bit: bool,
    be: bool,
    sh_type: u32,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_entsize: u64,
) {
    push_u32(out, 0, be); // sh_name
    push_u32(out, sh_type, be);
    if is_64bit {
        push_u64(out, 0, be); // sh_flags
        push_u64(out, 0, be); // sh_addr
        push_u64(out, sh_offset, be);
        push_u64(out, sh_size, be);
        push_u32(out, sh_link, be);
        push_u32(out, 0, be); // sh_info
        push_u64(out, 0, be); // sh_addralign
        push_u64(out, sh_entsize, be);
    } else {
        push_u32(out, 0, be); // sh_flags
        push_u32(out, 0, be); // sh_addr
        push_u32(out, sh_offset as u32, be);
        push_u32(out, sh_size as u32, be);
        push_u32(out, sh_link, be);
        push_u32(out, 0, be); // sh_info
        push_u32(out, 0, be); // sh_addralign
        push_u32(out, sh_entsize as u32, be);
    }
}

fn encode_eframe(words: &[u64; EFRAME_WORD_COUNT], is_64bit: bool, be: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(eframe_byte_len(is_64bit));
    for &w in words {
        if is_64bit {
            push_u64(&mut out, w, be);
        } else {
            push_u32(&mut out, w as u32, be);
        }
    }
    out
}

fn mem_reader(regions: HashMap<u64, Vec<u8>>) -> impl Fn(u64, usize) -> Result<Vec<u8>, String> {
    move |addr: u64, len: usize| {
        for (&base, data) in &regions {
            let end = base.saturating_add(data.len() as u64);
            let req_end = addr.saturating_add(len as u64);
            if addr >= base && req_end <= end {
                let start = (addr - base) as usize;
                return Ok(data[start..start + len].to_vec());
            }
        }
        Err(format!("unmapped read 0x{addr:x} ({len} bytes)"))
    }
}

#[test]
fn elf32_be_mips_symbols_and_vaddr_mapping() {
    let bytes = build_elf(
        false,
        true,
        EM_MIPS,
        0x8800_1000,
        SHT_SYMTAB,
        &[LoadSpec {
            vaddr: 0x8800_1000,
            paddr: 0x0800_1000,
            offset: 0x100,
            filesz: 0x200,
            memsz: 0x400,
            flags: 5,
        }],
        &[
            SymSpec {
                name: ".text",
                addr: 0x8800_1000,
                size: 0,
                kind: 3, // STT_SECTION
                shndx: 1,
            },
            SymSpec {
                name: "cmn_err",
                addr: 0x8800_1000,
                size: 0x80,
                kind: 2, // STT_FUNC
                shndx: 1,
            },
            SymSpec {
                name: "panic",
                addr: 0x8800_1100,
                size: 0x40,
                kind: 2,
                shndx: 1,
            },
            SymSpec {
                name: "putbuf",
                addr: 0x8800_2000,
                size: 16,
                kind: 1, // STT_OBJECT
                shndx: 1,
            },
        ],
    );

    let elf = ElfImage::parse(&bytes).expect("valid ELF32-BE");
    assert!(!elf.is_64bit());
    assert!(elf.is_big_endian());
    assert_eq!(elf.machine(), EM_MIPS);
    assert_eq!(elf.entry(), 0x8800_1000);

    // Exact match prefers Func over Section sharing the same address.
    let exact = elf.lookup_addr(0x8800_1000).unwrap();
    assert_eq!(exact.symbol.name, "cmn_err");
    assert_eq!(exact.symbol.kind, SymbolKind::Func);
    assert_eq!(exact.offset, 0);
    assert_eq!(exact.to_string(), "cmn_err");

    // Offset match formats as sym+0xNN.
    let inner = elf.lookup_addr(0x8800_1124).unwrap();
    assert_eq!(inner.symbol.name, "panic");
    assert_eq!(inner.offset, 0x24);
    assert_eq!(inner.to_string(), "panic+0x24");

    assert!(elf.lookup_addr(0x8800_0fff).is_none());
    assert_eq!(elf.lookup_name("putbuf").unwrap().addr, 0x8800_2000);
    assert_eq!(elf.symbols_matching("cmn").len(), 1);
    assert_eq!(elf.symbols_matching("missing").len(), 0);

    // vaddr_to_offset covers filesz only, not BSS tail.
    assert_eq!(elf.vaddr_to_offset(0x8800_1000), Some(0x100));
    assert_eq!(elf.vaddr_to_offset(0x8800_11ff), Some(0x2ff));
    assert_eq!(elf.vaddr_to_offset(0x8800_1200), None);
    assert_eq!(elf.vaddr_to_offset(0x9000_0000), None);

    // Exercise from_path inside the crate's target tmpdir rather than /tmp.
    let tmp_dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(&tmp_dir).unwrap();
    let elf_path = tmp_dir.join("test_elf32_be.elf");
    fs::write(&elf_path, &bytes).unwrap();
    let from_disk = ElfImage::from_path(&elf_path).unwrap();
    let _ = fs::remove_file(&elf_path);
    assert_eq!(from_disk.entry(), 0x8800_1000);
    assert_eq!(from_disk.lookup_name("panic").unwrap().addr, 0x8800_1100);
}

#[test]
fn elf64_be_irix_putbuf_eframe_and_crash_report() {
    let epc_addr = 0xa800_0000_0010_0418u64;
    let eframe_addr = 0xa800_0000_0020_0000u64;
    let putbuf_addr = 0xa800_0000_0030_0000u64;
    let putbufsz_addr = 0xa800_0000_0030_1000u64;
    let putbufwpos_addr = 0xa800_0000_0030_1008u64;

    let bytes = build_elf(
        true,
        true,
        EM_MIPS,
        0xa800_0000_0010_0000,
        SHT_SYMTAB,
        &[LoadSpec {
            vaddr: 0xa800_0000_0010_0000,
            paddr: 0x0010_0000,
            offset: 0x100,
            filesz: 0x100,
            memsz: 0x100,
            flags: 5,
        }],
        &[
            SymSpec {
                name: "xfs_iflush",
                addr: 0xa800_0000_0010_0400,
                size: 0x80,
                kind: 2,
                shndx: 1,
            },
            SymSpec {
                name: "putbuf",
                addr: putbuf_addr,
                size: 0,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "putbufsz",
                addr: putbufsz_addr,
                size: 4, // 32-bit int inside a 64-bit kernel
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "putbufwpos",
                addr: putbufwpos_addr,
                size: 8,
                kind: 1,
                shndx: 1,
            },
        ],
    );

    let elf = ElfImage::parse(&bytes).expect("valid ELF64-BE");
    assert!(elf.is_64bit());
    assert!(elf.is_big_endian());
    assert_eq!(elf.vaddr_to_offset(0xa800_0000_0010_0010), Some(0x110));

    // Ring buffer of 16 bytes: wrote "0123456789ABCDEF" then wrapped with "XY".
    let mut regions = HashMap::new();
    regions.insert(putbuf_addr, b"XY23456789ABCDEF".to_vec());
    regions.insert(putbufsz_addr, 16u32.to_be_bytes().to_vec());
    regions.insert(putbufwpos_addr, 2u64.to_be_bytes().to_vec());

    let mut words = [0u64; EFRAME_WORD_COUNT];
    for (i, slot) in words.iter_mut().enumerate().take(31) {
        *slot = 0x1000_0000_0000_0000 + (i as u64 + 1);
    }
    words[31] = 0x2000_0083; // sr
    words[32] = 0x5555_6666_7777_8888; // lo
    words[33] = 0x1111_2222_3333_4444; // hi
    words[34] = 0xdead_beef_cafe_babe; // badvaddr
    words[35] = 0x0000_0008; // cause (TLBL)
    words[36] = epc_addr; // epc
    regions.insert(eframe_addr, encode_eframe(&words, true, true));

    let reader = mem_reader(regions);
    let report = decode_crash(&elf, Some(eframe_addr), &reader).unwrap();
    assert_eq!(report.os_hint, OsHint::Irix);
    assert_eq!(report.log_text, "23456789ABCDEFXY");
    let frame = report.frame.unwrap();
    assert_eq!(frame.regs[0], 0);
    assert_eq!(frame.at(), 0x1000_0000_0000_0001);
    assert_eq!(frame.ra(), 0x1000_0000_0000_001f);
    assert_eq!(frame.sr, 0x2000_0083);
    assert_eq!(frame.cause, 0x0000_0008);
    assert_eq!(frame.epc, epc_addr);
    assert_eq!(frame.badvaddr, 0xdead_beef_cafe_babe);
    assert_eq!(frame.hi, 0x1111_2222_3333_4444);
    assert_eq!(frame.lo, 0x5555_6666_7777_8888);
    let epc_sym = report.resolved_epc.unwrap();
    assert_eq!(epc_sym.to_string(), "xfs_iflush+0x18");
}

#[test]
fn irix_putbuf_unwrapped_and_fallback_symbols() {
    let bytes = build_elf(
        false,
        true,
        EM_MIPS,
        0x8000_0000,
        SHT_SYMTAB,
        &[],
        &[
            SymSpec {
                name: "putbuf",
                addr: 0x8001_0000,
                size: 16,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "putbuf_w",
                addr: 0x8001_0100,
                size: 4,
                kind: 1,
                shndx: 1,
            },
        ],
    );
    let elf = ElfImage::parse(&bytes).unwrap();
    let mut buf = vec![0u8; 16];
    buf[..6].copy_from_slice(b"IRIX!\n");
    let mut regions = HashMap::new();
    regions.insert(0x8001_0000, buf);
    regions.insert(0x8001_0100, 6u32.to_be_bytes().to_vec());
    let text = decode_irix_putbuf(&elf, mem_reader(regions)).unwrap();
    assert_eq!(text, "IRIX!\n");

    let empty_elf =
        ElfImage::parse(&build_elf(false, true, EM_MIPS, 0, SHT_SYMTAB, &[], &[])).unwrap();
    assert_eq!(
        decode_irix_putbuf(&empty_elf, |_, _| Ok(vec![])),
        Err(DebugError::MissingSymbol("putbuf"))
    );
}

#[test]
fn elf64_le_linux_log_buf_variants() {
    // Plain buffer with trailing NUL padding and dynsym table.
    let plain_elf = ElfImage::parse(&build_elf(
        true,
        false,
        EM_X86_64,
        0xffff_ffff_8100_0000,
        SHT_DYNSYM,
        &[LoadSpec {
            vaddr: 0xffff_ffff_8100_0000,
            paddr: 0x0100_0000,
            offset: 0x100,
            filesz: 0x80,
            memsz: 0x80,
            flags: 5,
        }],
        &[
            SymSpec {
                name: "start_kernel",
                addr: 0xffff_ffff_8100_0000,
                size: 0x40,
                kind: 2,
                shndx: 1,
            },
            SymSpec {
                name: "__log_buf",
                addr: 0xffff_ffff_8120_0000,
                size: 24,
                kind: 1,
                shndx: 1,
            },
        ],
    ))
    .expect("valid ELF64-LE");
    assert!(plain_elf.is_64bit());
    assert!(!plain_elf.is_big_endian());
    assert_eq!(plain_elf.machine(), EM_X86_64);
    assert_eq!(
        plain_elf
            .lookup_addr(0xffff_ffff_8100_0010)
            .unwrap()
            .to_string(),
        "start_kernel+0x10"
    );

    let mut plain_buf = vec![0u8; 24];
    plain_buf[..13].copy_from_slice(b"Linux boot ok");
    let mut regions = HashMap::new();
    regions.insert(0xffff_ffff_8120_0000, plain_buf);
    let report = decode_crash(&plain_elf, None, mem_reader(regions)).unwrap();
    assert_eq!(report.os_hint, OsHint::Linux);
    assert_eq!(report.log_text, "Linux boot ok");

    // Wrapped buffer using log_first_idx and log_next_idx.
    let idx_elf = ElfImage::parse(&build_elf(
        true,
        false,
        EM_X86_64,
        0xffff_ffff_8100_0000,
        SHT_SYMTAB,
        &[],
        &[
            SymSpec {
                name: "__log_buf",
                addr: 0x1000,
                size: 0,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "__log_buf_len",
                addr: 0x2000,
                size: 4,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "log_first_idx",
                addr: 0x2004,
                size: 4,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "log_next_idx",
                addr: 0x2008,
                size: 4,
                kind: 1,
                shndx: 1,
            },
        ],
    ))
    .unwrap();
    let mut idx_regions = HashMap::new();
    idx_regions.insert(0x1000, b"TAIL__HEAD".to_vec());
    idx_regions.insert(0x2000, 10u32.to_le_bytes().to_vec());
    idx_regions.insert(0x2004, 6u32.to_le_bytes().to_vec());
    idx_regions.insert(0x2008, 4u32.to_le_bytes().to_vec());
    assert_eq!(
        decode_linux_log_buf(&idx_elf, mem_reader(idx_regions)).unwrap(),
        "HEADTAIL"
    );

    // Wrapped buffer using legacy log_end.
    let end_elf = ElfImage::parse(&build_elf(
        true,
        false,
        EM_X86_64,
        0xffff_ffff_8100_0000,
        SHT_SYMTAB,
        &[],
        &[
            SymSpec {
                name: "__log_buf",
                addr: 0x1000,
                size: 0,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "log_buf_len",
                addr: 0x2000,
                size: 4,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "log_end",
                addr: 0x2004,
                size: 4,
                kind: 1,
                shndx: 1,
            },
        ],
    ))
    .unwrap();
    let mut end_regions = HashMap::new();
    end_regions.insert(0x1000, b"34OLD012".to_vec());
    end_regions.insert(0x2000, 8u32.to_le_bytes().to_vec());
    end_regions.insert(0x2004, 18u32.to_le_bytes().to_vec()); // 18 % 8 == 2
    assert_eq!(
        decode_linux_log_buf(&end_elf, mem_reader(end_regions)).unwrap(),
        "OLD01234"
    );
}

#[test]
fn irix_putbuf_pointer_and_putbufndx_cursor() {
    let ptr_addr = 0xa800_0000_0040_0000u64;
    let buf_addr = 0xa800_0000_005c_9c00u64;
    let sz_addr = 0xa800_0000_0040_0008u64;
    let ndx_addr = 0xa800_0000_0040_0010u64;

    let elf = ElfImage::parse(&build_elf(
        true,
        true,
        EM_MIPS,
        0xa800_0000_0010_0000,
        SHT_SYMTAB,
        &[],
        &[
            SymSpec {
                name: "putbuf",
                addr: ptr_addr,
                size: 8,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "putbufsz",
                addr: sz_addr,
                size: 4,
                kind: 1,
                shndx: 1,
            },
            SymSpec {
                name: "putbufndx",
                addr: ndx_addr,
                size: 4,
                kind: 1,
                shndx: 1,
            },
        ],
    ))
    .unwrap();

    let mut regions = HashMap::new();
    regions.insert(ptr_addr, buf_addr.to_be_bytes().to_vec());
    regions.insert(buf_addr, b"END_START_".to_vec());
    regions.insert(sz_addr, 10u32.to_be_bytes().to_vec());
    regions.insert(ndx_addr, 4u32.to_be_bytes().to_vec());
    assert_eq!(
        decode_irix_putbuf(&elf, mem_reader(regions)).unwrap(),
        "START_END_"
    );
}

#[test]
fn decode_eframe_s_32bit_be_and_bounds_check() {
    let mut words = [0u64; EFRAME_WORD_COUNT];
    words[0] = 0x01; // at
    words[28] = 0x887f_fff0; // sp
    words[30] = 0x8800_1234; // ra
    words[31] = 0x0000_ff01; // sr
    words[32] = 0xcccc_dddd; // lo
    words[33] = 0xaaaa_bbbb; // hi
    words[34] = 0x0000_0000; // badvaddr
    words[35] = 0x0000_0010; // cause
    words[36] = 0x8800_5678; // epc

    let raw = encode_eframe(&words, false, true);
    let frame = decode_eframe_s(&raw, false, true).unwrap();
    assert_eq!(frame.regs[0], 0);
    assert_eq!(frame.at(), 0x01);
    assert_eq!(frame.sp(), 0x887f_fff0);
    assert_eq!(frame.ra(), 0x8800_1234);
    assert_eq!(frame.sr, 0x0000_ff01);
    assert_eq!(frame.cause, 0x0000_0010);
    assert_eq!(frame.epc, 0x8800_5678);
    assert_eq!(frame.hi, 0xaaaa_bbbb);
    assert_eq!(frame.lo, 0xcccc_dddd);

    assert!(matches!(
        decode_eframe_s(&raw[..raw.len() - 1], false, true),
        Err(DebugError::Truncated(_))
    ));
}

#[test]
fn malformed_and_truncated_elfs_return_errors() {
    assert!(ElfImage::parse(&[]).is_err());
    assert!(ElfImage::parse(&[0x7f, b'E', b'L']).is_err());

    let mut bad_magic = vec![0u8; 64];
    bad_magic[4] = 2;
    bad_magic[5] = 1;
    bad_magic[6] = 1;
    assert_eq!(
        ElfImage::parse(&bad_magic).unwrap_err(),
        DebugError::InvalidElf("bad ELF magic")
    );

    let mut bad_class = bad_magic.clone();
    bad_class[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    bad_class[4] = 9;
    assert!(matches!(
        ElfImage::parse(&bad_class),
        Err(DebugError::Unsupported(_))
    ));

    let mut bad_endian = bad_class;
    bad_endian[4] = 2;
    bad_endian[5] = 9;
    assert!(matches!(
        ElfImage::parse(&bad_endian),
        Err(DebugError::Unsupported(_))
    ));

    // Valid ELF truncated at every prefix must fail without panicking.
    let valid = build_elf(
        false,
        true,
        EM_MIPS,
        0x8000_0000,
        SHT_SYMTAB,
        &[LoadSpec {
            vaddr: 0x8000_0000,
            paddr: 0,
            offset: 0x60,
            filesz: 0x20,
            memsz: 0x20,
            flags: 5,
        }],
        &[SymSpec {
            name: "main",
            addr: 0x8000_0000,
            size: 4,
            kind: 2,
            shndx: 1,
        }],
    );
    for len in 0..valid.len() {
        assert!(
            ElfImage::parse(&valid[..len]).is_err(),
            "prefix len {len} should fail"
        );
    }

    // Corrupt strtab to omit NUL terminator.
    let mut unterminated = valid.clone();
    let last_shdr = unterminated.len() - 40;
    let strtab_off = u32::from_be_bytes(
        unterminated[last_shdr + 16..last_shdr + 20]
            .try_into()
            .unwrap(),
    ) as usize;
    let strtab_sz = u32::from_be_bytes(
        unterminated[last_shdr + 20..last_shdr + 24]
            .try_into()
            .unwrap(),
    ) as usize;
    for b in &mut unterminated[strtab_off..strtab_off + strtab_sz] {
        *b = b'A';
    }
    assert!(matches!(
        ElfImage::parse(&unterminated),
        Err(DebugError::InvalidElf(_))
    ));

    // Short read from read_mem returns InvalidBuffer instead of panicking.
    let elf = ElfImage::parse(&build_elf(
        false,
        true,
        EM_MIPS,
        0,
        SHT_SYMTAB,
        &[],
        &[SymSpec {
            name: "putbuf",
            addr: 0x1000,
            size: 16,
            kind: 1,
            shndx: 1,
        }],
    ))
    .unwrap();
    assert!(matches!(
        decode_irix_putbuf(&elf, |_, _| Ok(vec![1, 2, 3])),
        Err(DebugError::InvalidBuffer(_))
    ));
    assert_eq!(
        decode_irix_putbuf(&elf, |_, _| Err("bus error".to_string())),
        Err(DebugError::MemoryRead("bus error".to_string()))
    );
}
