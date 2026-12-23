use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};

pub const SECTOR_SIZE: usize = 2048;

const SYSTEM_AREA_SECTORS: u32 = 16;
const PVD_SECTOR: u32 = 16;
const VDST_SECTOR: u32 = 17;
const PATH_TABLE_START_SECTOR: u32 = 18;

const DIR_FLAG: u8 = 0x02;
const FIXED_DATE: [u8; 7] = [120, 1, 1, 0, 0, 0, 0]; // 2020-01-01 00:00:00 UTC
const FIXED_PVD_DATE: &[u8; 17] = b"2020010100000000\0";
const ZERO_PVD_DATE: &[u8; 17] = b"0000000000000000\0";

const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;

const SUSP_MAX_CHUNK: usize = 120;
const MAX_DIR_RECORD_LEN: usize = 254;
const CE_ENTRY_LEN: usize = 28;

const RRIP_ID: &[u8] = b"RRIP_1991A";
const RRIP_DES: &[u8] =
    b"THE ROCK RIDGE INTERCHANGE PROTOCOL PROVIDES SUPPORT FOR POSIX FILE SYSTEM SEMANTICS";
const RRIP_SRC: &[u8] = b"PLEASE CONTACT DISC PUBLISHER FOR SPECIFICATION SOURCE.  SEE PUBLISHER IDENTIFIER IN PRIMARY VOLUME DESCRIPTOR FOR CONTACT INFORMATION.";

#[derive(Debug, Clone)]
pub enum IsoEntryKind {
    File(Vec<u8>),
    Dir(Vec<IsoEntry>),
    Symlink(String),
}

#[derive(Debug, Clone)]
pub struct IsoEntry {
    pub name: String,
    pub mode: u32,
    pub kind: IsoEntryKind,
}

impl IsoEntry {
    pub fn file(name: impl Into<String>, mode: u32, data: Vec<u8>) -> Self {
        Self {
            name: name.into(),
            mode,
            kind: IsoEntryKind::File(data),
        }
    }

    pub fn dir(name: impl Into<String>, mode: u32, children: Vec<IsoEntry>) -> Self {
        Self {
            name: name.into(),
            mode,
            kind: IsoEntryKind::Dir(children),
        }
    }

    pub fn symlink(name: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            mode: 0o777,
            kind: IsoEntryKind::Symlink(target.into()),
        }
    }
}

enum FileSource {
    Memory(Vec<u8>),
    Disk(PathBuf),
}

struct BuildNode {
    name: String,
    iso_name: Vec<u8>,
    mode: u32,
    kind: BuildKind,
}

enum BuildKind {
    File {
        source: FileSource,
        len: u32,
        extent: u32,
    },
    Dir {
        dir_idx: usize,
    },
    Symlink {
        target: String,
    },
}

struct DirRecordInfo {
    dir_num: u16,
    parent_dir_num: u16,
    iso_id: Vec<u8>,
    mode: u32,
    nlink: u32,
    children: Vec<BuildNode>,
    extent: u32,
    data_len: u32,
}

struct DirLayout {
    bytes: Vec<u8>,
    ce_refs: Vec<CePatch>,
}

struct CePatch {
    dir_buf_offset: usize,
    ce_block_idx: usize,
}

struct CeBlock {
    buf_offset: usize,
    len: usize,
    next_patch: Option<(usize, usize)>,
}

struct CeArena {
    data: Vec<u8>,
    blocks: Vec<CeBlock>,
}

impl CeArena {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            blocks: Vec::new(),
        }
    }

    fn alloc_chain(&mut self, entries: &[Vec<u8>]) -> usize {
        let mut chunks: Vec<Vec<Vec<u8>>> = Vec::new();
        let mut idx = 0;
        while idx < entries.len() {
            let mut cur = Vec::new();
            let remaining_after = |next_idx: usize| next_idx < entries.len();
            let mut used = 0;
            while idx < entries.len() {
                let reserve = if remaining_after(idx + 1) {
                    CE_ENTRY_LEN
                } else {
                    0
                };
                if used + entries[idx].len() + reserve > SECTOR_SIZE {
                    break;
                }
                used += entries[idx].len();
                cur.push(entries[idx].clone());
                idx += 1;
            }
            if cur.is_empty() {
                cur.push(entries[idx].clone());
                idx += 1;
            }
            chunks.push(cur);
        }

        // Allocate from the back so each block already knows its successor index.
        let mut next_block_idx: Option<usize> = None;
        let mut first_block_idx = 0;
        for chunk in chunks.into_iter().rev() {
            let mut payload = Vec::new();
            for entry in &chunk {
                payload.extend_from_slice(entry);
            }
            let next_patch = next_block_idx.map(|succ| {
                let off = payload.len();
                payload.extend_from_slice(&encode_ce_placeholder());
                (off, succ)
            });

            let rem = self.data.len() % SECTOR_SIZE;
            if rem != 0 && rem + payload.len() > SECTOR_SIZE {
                self.data.resize(self.data.len() + (SECTOR_SIZE - rem), 0);
            }
            let buf_offset = self.data.len();
            let len = payload.len();
            self.data.extend_from_slice(&payload);
            if self.data.len() % 2 == 1 {
                self.data.push(0);
            }
            let block_idx = self.blocks.len();
            self.blocks.push(CeBlock {
                buf_offset,
                len,
                next_patch,
            });
            first_block_idx = block_idx;
            next_block_idx = Some(block_idx);
        }
        first_block_idx
    }

    fn patch_all(&mut self, ce_start_sector: u32) {
        let addrs: Vec<(u32, u32, u32)> = self
            .blocks
            .iter()
            .map(|b| {
                let sector = ce_start_sector + (b.buf_offset / SECTOR_SIZE) as u32;
                let offset = (b.buf_offset % SECTOR_SIZE) as u32;
                (sector, offset, b.len as u32)
            })
            .collect();

        for idx in 0..self.blocks.len() {
            if let Some((rel_off, succ)) = self.blocks[idx].next_patch {
                let pos = self.blocks[idx].buf_offset + rel_off;
                let (sec, off, len) = addrs[succ];
                write_ce_entry(&mut self.data[pos..pos + CE_ENTRY_LEN], sec, off, len);
            }
        }
    }

    fn sector_count(&self) -> u32 {
        self.data.len().div_ceil(SECTOR_SIZE) as u32
    }
}

pub fn build_from_entries<W: Write + Seek>(
    root_entries: &[IsoEntry],
    volume_id: &str,
    out: W,
) -> io::Result<()> {
    let mut tree = BuildTree::new();
    let mut raw_root = Vec::with_capacity(root_entries.len());
    for entry in root_entries {
        raw_root.push(node_from_entry(entry)?);
    }
    tree.assign_dir(raw_root, 0o755)?;
    write_iso(tree, volume_id, out)
}

pub fn build_from_dir<W: Write + Seek>(src: &Path, volume_id: &str, out: W) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("ISO9660 source is not a directory: {}", src.display()),
        ));
    }
    let root_mode = file_perms(&meta, 0o755);
    let raw_root = read_dir_nodes(src)?;
    let mut tree = BuildTree::new();
    tree.assign_dir(raw_root, root_mode)?;
    write_iso(tree, volume_id, out)
}

enum RawKind {
    File(FileSource, u32),
    Dir(Vec<RawNode>),
    Symlink(String),
}

struct RawNode {
    name: String,
    mode: u32,
    kind: RawKind,
}

fn validate_entry_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("invalid ISO9660 entry name: {name:?}"),
        ));
    }
    Ok(())
}

fn node_from_entry(entry: &IsoEntry) -> io::Result<RawNode> {
    validate_entry_name(&entry.name)?;
    let kind = match &entry.kind {
        IsoEntryKind::File(data) => {
            let len = u32::try_from(data.len()).map_err(|_| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("file exceeds 4 GiB ISO9660 limit: {}", entry.name),
                )
            })?;
            RawKind::File(FileSource::Memory(data.clone()), len)
        }
        IsoEntryKind::Dir(children) => {
            let mut raw = Vec::with_capacity(children.len());
            for child in children {
                raw.push(node_from_entry(child)?);
            }
            RawKind::Dir(raw)
        }
        IsoEntryKind::Symlink(target) => RawKind::Symlink(target.clone()),
    };
    Ok(RawNode {
        name: entry.name.clone(),
        mode: entry.mode & 0o7777,
        kind,
    })
}

fn read_dir_nodes(dir: &Path) -> io::Result<Vec<RawNode>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        let name = item.file_name().into_string().map_err(|os| {
            io::Error::new(
                ErrorKind::InvalidInput,
                format!("non-UTF-8 entry name in {}: {:?}", dir.display(), os),
            )
        })?;
        validate_entry_name(&name)?;
        // Never follow symlinks when walking the source tree.
        let meta = fs::symlink_metadata(&path)?;
        let ft = meta.file_type();
        let kind = if ft.is_dir() {
            RawKind::Dir(read_dir_nodes(&path)?)
        } else if ft.is_file() {
            let len = u32::try_from(meta.len()).map_err(|_| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("file exceeds 4 GiB ISO9660 limit: {}", path.display()),
                )
            })?;
            RawKind::File(FileSource::Disk(path), len)
        } else if ft.is_symlink() {
            let target = fs::read_link(&path)?
                .into_os_string()
                .into_string()
                .map_err(|os| {
                    io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("non-UTF-8 symlink target for {}: {:?}", path.display(), os),
                    )
                })?;
            RawKind::Symlink(target)
        } else {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("unsupported file type for ISO9660: {}", path.display()),
            ));
        };
        let default_mode = if ft.is_dir() { 0o755 } else { 0o644 };
        entries.push(RawNode {
            name,
            mode: file_perms(&meta, default_mode),
            kind,
        });
    }
    Ok(entries)
}

#[cfg(unix)]
fn file_perms(meta: &fs::Metadata, _default: u32) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn file_perms(_meta: &fs::Metadata, default: u32) -> u32 {
    default
}

struct BuildTree {
    dirs: Vec<DirRecordInfo>,
}

impl BuildTree {
    fn new() -> Self {
        Self { dirs: Vec::new() }
    }

    fn assign_dir(&mut self, root_children: Vec<RawNode>, root_mode: u32) -> io::Result<()> {
        let mut queue: VecDeque<(usize, Vec<RawNode>)> = VecDeque::new();
        self.dirs.push(DirRecordInfo {
            dir_num: 1,
            parent_dir_num: 1,
            iso_id: vec![0x00],
            mode: root_mode & 0o7777,
            nlink: 2,
            children: Vec::new(),
            extent: 0,
            data_len: 0,
        });
        queue.push_back((0, root_children));

        while let Some((dir_idx, mut raw_children)) = queue.pop_front() {
            raw_children.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
            let mut used_iso = HashSet::new();
            let mut nodes = Vec::with_capacity(raw_children.len());
            for child in raw_children {
                let is_dir = matches!(child.kind, RawKind::Dir(_));
                let iso_name = make_unique_iso_name(&child.name, is_dir, &mut used_iso);
                nodes.push((child, iso_name));
            }
            // ECMA-119 requires directory records sorted by ISO identifier.
            nodes.sort_by(|a, b| a.1.cmp(&b.1));

            let parent_num = self.dirs[dir_idx].dir_num;
            let mut subdirs = 0u32;
            let mut built_children = Vec::with_capacity(nodes.len());
            for (raw, iso_name) in nodes {
                let kind = match raw.kind {
                    RawKind::File(source, len) => BuildKind::File {
                        source,
                        len,
                        extent: 0,
                    },
                    RawKind::Symlink(target) => BuildKind::Symlink { target },
                    RawKind::Dir(sub_raw) => {
                        let next_num = u16::try_from(self.dirs.len() + 1).map_err(|_| {
                            io::Error::new(
                                ErrorKind::InvalidInput,
                                "ISO9660 path table supports at most 65535 directories",
                            )
                        })?;
                        let sub_idx = self.dirs.len();
                        self.dirs.push(DirRecordInfo {
                            dir_num: next_num,
                            parent_dir_num: parent_num,
                            iso_id: iso_name.clone(),
                            mode: raw.mode,
                            nlink: 2,
                            children: Vec::new(),
                            extent: 0,
                            data_len: 0,
                        });
                        queue.push_back((sub_idx, sub_raw));
                        subdirs += 1;
                        BuildKind::Dir { dir_idx: sub_idx }
                    }
                };
                built_children.push(BuildNode {
                    name: raw.name,
                    iso_name,
                    mode: raw.mode,
                    kind,
                });
            }
            self.dirs[dir_idx].nlink = 2 + subdirs;
            self.dirs[dir_idx].children = built_children;
        }
        Ok(())
    }
}

fn write_iso<W: Write + Seek>(mut tree: BuildTree, volume_id: &str, mut out: W) -> io::Result<()> {
    let l_table_len = path_table_size(&tree.dirs);
    let pt_sectors = (l_table_len as usize).div_ceil(SECTOR_SIZE) as u32;
    let l_table_sector = PATH_TABLE_START_SECTOR;
    let m_table_sector = l_table_sector + pt_sectors;
    let dir_start_sector = m_table_sector + pt_sectors;

    // Pass 1: serialize directories to compute exact sector counts and fill the CE arena.
    let mut ce_arena = CeArena::new();
    let mut dir_layouts = Vec::with_capacity(tree.dirs.len());
    let mut next_sector = dir_start_sector;
    for dir_idx in 0..tree.dirs.len() {
        let layout = serialize_dir(&tree.dirs, dir_idx, &mut ce_arena);
        let sectors = layout.bytes.len().div_ceil(SECTOR_SIZE) as u32;
        tree.dirs[dir_idx].extent = next_sector;
        tree.dirs[dir_idx].data_len = sectors * SECTOR_SIZE as u32;
        next_sector += sectors;
        dir_layouts.push(layout);
    }

    let ce_start_sector = next_sector;
    let ce_sectors = ce_arena.sector_count();
    ce_arena.patch_all(ce_start_sector);
    next_sector += ce_sectors;

    // Assign file extents in directory traversal order.
    let mut file_order: Vec<(usize, usize)> = Vec::new();
    for dir_idx in 0..tree.dirs.len() {
        for child_idx in 0..tree.dirs[dir_idx].children.len() {
            if let BuildKind::File { len, extent, .. } =
                &mut tree.dirs[dir_idx].children[child_idx].kind
            {
                if *len > 0 {
                    *extent = next_sector;
                    next_sector += (*len as usize).div_ceil(SECTOR_SIZE) as u32;
                    file_order.push((dir_idx, child_idx));
                }
            }
        }
    }
    let total_sectors = next_sector;

    // Pass 2: patch directory record extents, lengths, and CE pointers in place.
    let ce_addrs: Vec<(u32, u32, u32)> = ce_arena
        .blocks
        .iter()
        .map(|b| {
            let sec = ce_start_sector + (b.buf_offset / SECTOR_SIZE) as u32;
            let off = (b.buf_offset % SECTOR_SIZE) as u32;
            (sec, off, b.len as u32)
        })
        .collect();
    for (dir_idx, layout) in dir_layouts.iter_mut().enumerate() {
        patch_dir_layout(layout, &tree.dirs, dir_idx, &ce_addrs);
    }

    // Write 32 KiB zeroed system area.
    let zero_sector = [0u8; SECTOR_SIZE];
    for _ in 0..SYSTEM_AREA_SECTORS {
        out.write_all(&zero_sector)?;
    }

    // Sector 16: Primary Volume Descriptor.
    debug_assert_eq!(PVD_SECTOR, SYSTEM_AREA_SECTORS);
    let pvd = build_pvd(
        volume_id,
        total_sectors,
        l_table_len,
        l_table_sector,
        m_table_sector,
        &tree.dirs[0],
    );
    out.write_all(&pvd)?;

    // Sector 17: Volume Descriptor Set Terminator.
    debug_assert_eq!(VDST_SECTOR, PVD_SECTOR + 1);
    let mut vdst = [0u8; SECTOR_SIZE];
    vdst[0] = 255;
    vdst[1..6].copy_from_slice(b"CD001");
    vdst[6] = 1;
    out.write_all(&vdst)?;

    // Path tables (L then M).
    let l_table = build_path_table(&tree.dirs, false);
    write_padded(&mut out, &l_table)?;
    let m_table = build_path_table(&tree.dirs, true);
    write_padded(&mut out, &m_table)?;

    // Directory sectors.
    for layout in &dir_layouts {
        write_padded(&mut out, &layout.bytes)?;
    }

    // Continuation area sectors.
    if !ce_arena.data.is_empty() {
        write_padded(&mut out, &ce_arena.data)?;
    }

    // File data extents.
    for (dir_idx, child_idx) in file_order {
        let BuildKind::File { source, len, .. } = &tree.dirs[dir_idx].children[child_idx].kind
        else {
            continue;
        };
        write_file_extent(&mut out, source, *len as u64)?;
    }

    out.flush()
}

fn build_pvd(
    volume_id: &str,
    total_sectors: u32,
    path_table_len: u32,
    l_table_sector: u32,
    m_table_sector: u32,
    root: &DirRecordInfo,
) -> [u8; SECTOR_SIZE] {
    let mut pvd = [0u8; SECTOR_SIZE];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    fill_spaces(&mut pvd[8..40], "");
    fill_spaces(&mut pvd[40..72], &sanitize_volume_id(volume_id));
    both_u32(&mut pvd[80..88], total_sectors);
    both_u16(&mut pvd[120..124], 1);
    both_u16(&mut pvd[124..128], 1);
    both_u16(&mut pvd[128..132], SECTOR_SIZE as u16);
    both_u32(&mut pvd[132..140], path_table_len);
    pvd[140..144].copy_from_slice(&l_table_sector.to_le_bytes());
    pvd[148..152].copy_from_slice(&m_table_sector.to_be_bytes());

    // Embedded root record in PVD must be exactly 34 bytes with no SUSP entries.
    let root_rec = encode_dir_record(&[0x00], root.extent, root.data_len, DIR_FLAG, &[]);
    debug_assert_eq!(root_rec.len(), 34);
    pvd[156..190].copy_from_slice(&root_rec);

    fill_spaces(&mut pvd[190..318], "");
    fill_spaces(&mut pvd[318..446], "");
    fill_spaces(&mut pvd[446..574], "");
    fill_spaces(&mut pvd[574..702], "");
    fill_spaces(&mut pvd[702..739], "");
    fill_spaces(&mut pvd[739..776], "");
    fill_spaces(&mut pvd[776..813], "");
    pvd[813..830].copy_from_slice(FIXED_PVD_DATE);
    pvd[830..847].copy_from_slice(FIXED_PVD_DATE);
    pvd[847..864].copy_from_slice(ZERO_PVD_DATE);
    pvd[864..881].copy_from_slice(ZERO_PVD_DATE);
    pvd[881] = 1;
    pvd
}

fn path_table_size(dirs: &[DirRecordInfo]) -> u32 {
    let mut size = 0usize;
    for dir in dirs {
        size += 8 + dir.iso_id.len() + (dir.iso_id.len() % 2);
    }
    size as u32
}

fn build_path_table(dirs: &[DirRecordInfo], big_endian: bool) -> Vec<u8> {
    let mut buf = Vec::with_capacity(path_table_size(dirs) as usize);
    for dir in dirs {
        buf.push(dir.iso_id.len() as u8);
        buf.push(0);
        if big_endian {
            buf.extend_from_slice(&dir.extent.to_be_bytes());
            buf.extend_from_slice(&dir.parent_dir_num.to_be_bytes());
        } else {
            buf.extend_from_slice(&dir.extent.to_le_bytes());
            buf.extend_from_slice(&dir.parent_dir_num.to_le_bytes());
        }
        buf.extend_from_slice(&dir.iso_id);
        if dir.iso_id.len() % 2 == 1 {
            buf.push(0);
        }
    }
    buf
}

fn serialize_dir(dirs: &[DirRecordInfo], dir_idx: usize, ce_arena: &mut CeArena) -> DirLayout {
    let dir = &dirs[dir_idx];
    let parent = &dirs[(dir.parent_dir_num - 1) as usize];
    let mut bytes = Vec::new();
    let mut ce_refs = Vec::new();

    // "." record; root carries SUSP SP and RRIP ER.
    let mut dot_susp = Vec::new();
    if dir_idx == 0 {
        dot_susp.push(encode_sp());
    }
    dot_susp.push(encode_px(S_IFDIR | dir.mode, dir.nlink));
    if dir_idx == 0 {
        dot_susp.push(encode_er());
    }
    push_record(
        &mut bytes,
        &mut ce_refs,
        ce_arena,
        &[0x00],
        0,
        0,
        DIR_FLAG,
        &dot_susp,
    );

    // ".." record.
    let dotdot_susp = vec![encode_px(S_IFDIR | parent.mode, parent.nlink)];
    push_record(
        &mut bytes,
        &mut ce_refs,
        ce_arena,
        &[0x01],
        0,
        0,
        DIR_FLAG,
        &dotdot_susp,
    );

    for child in &dir.children {
        let (flags, mode, nlink) = match &child.kind {
            BuildKind::Dir { dir_idx: sub } => (DIR_FLAG, S_IFDIR | child.mode, dirs[*sub].nlink),
            BuildKind::File { .. } => (0x00, S_IFREG | child.mode, 1),
            BuildKind::Symlink { .. } => (0x00, S_IFLNK | 0o777, 1),
        };
        let mut susp = Vec::new();
        susp.push(encode_px(mode, nlink));
        susp.extend(encode_nm_entries(child.name.as_bytes()));
        if let BuildKind::Symlink { target } = &child.kind {
            susp.extend(encode_sl_entries(target.as_bytes()));
        }
        push_record(
            &mut bytes,
            &mut ce_refs,
            ce_arena,
            &child.iso_name,
            0,
            0,
            flags,
            &susp,
        );
    }

    let rem = bytes.len() % SECTOR_SIZE;
    if rem != 0 {
        bytes.resize(bytes.len() + (SECTOR_SIZE - rem), 0);
    }
    DirLayout { bytes, ce_refs }
}

fn patch_dir_layout(
    layout: &mut DirLayout,
    dirs: &[DirRecordInfo],
    dir_idx: usize,
    ce_addrs: &[(u32, u32, u32)],
) {
    let dir = &dirs[dir_idx];
    let parent = &dirs[(dir.parent_dir_num - 1) as usize];

    for patch in &layout.ce_refs {
        let (sec, off, len) = ce_addrs[patch.ce_block_idx];
        let pos = patch.dir_buf_offset;
        write_ce_entry(&mut layout.bytes[pos..pos + CE_ENTRY_LEN], sec, off, len);
    }

    // Walk records in exact serialization order and fill extent/length fields.
    let mut off = 0usize;
    let mut rec_idx = 0usize;
    let total_entries = 2 + dir.children.len();
    while rec_idx < total_entries {
        if layout.bytes[off] == 0 {
            let next_sector = ((off / SECTOR_SIZE) + 1) * SECTOR_SIZE;
            off = next_sector;
            continue;
        }
        let rec_len = layout.bytes[off] as usize;
        let (extent, data_len) = match rec_idx {
            0 => (dir.extent, dir.data_len),
            1 => (parent.extent, parent.data_len),
            n => match &dir.children[n - 2].kind {
                BuildKind::Dir { dir_idx: sub } => (dirs[*sub].extent, dirs[*sub].data_len),
                BuildKind::File { len, extent, .. } => (*extent, *len),
                BuildKind::Symlink { .. } => (0, 0),
            },
        };
        both_u32(&mut layout.bytes[off + 2..off + 10], extent);
        both_u32(&mut layout.bytes[off + 10..off + 18], data_len);
        off += rec_len;
        rec_idx += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_record(
    bytes: &mut Vec<u8>,
    ce_refs: &mut Vec<CePatch>,
    ce_arena: &mut CeArena,
    file_id: &[u8],
    extent: u32,
    data_len: u32,
    flags: u8,
    susp: &[Vec<u8>],
) {
    let base_len = 33 + file_id.len() + usize::from(file_id.len().is_multiple_of(2));
    let max_inline = MAX_DIR_RECORD_LEN - base_len;
    let total_susp: usize = susp.iter().map(Vec::len).sum();

    let (inline_susp, ce_patch_rel) = if total_susp <= max_inline {
        let mut buf = Vec::with_capacity(total_susp);
        for e in susp {
            buf.extend_from_slice(e);
        }
        (buf, None)
    } else {
        let limit = max_inline - CE_ENTRY_LEN;
        let mut buf = Vec::new();
        let mut split = 0;
        while split < susp.len() && buf.len() + susp[split].len() <= limit {
            buf.extend_from_slice(&susp[split]);
            split += 1;
        }
        let ce_block_idx = ce_arena.alloc_chain(&susp[split..]);
        let rel_off = base_len + buf.len();
        buf.extend_from_slice(&encode_ce_placeholder());
        (buf, Some((rel_off, ce_block_idx)))
    };

    let rec = encode_dir_record(file_id, extent, data_len, flags, &inline_susp);
    let rem = bytes.len() % SECTOR_SIZE;
    if rem + rec.len() > SECTOR_SIZE {
        bytes.resize(bytes.len() + (SECTOR_SIZE - rem), 0);
    }
    let rec_start = bytes.len();
    bytes.extend_from_slice(&rec);
    if let Some((rel_off, ce_block_idx)) = ce_patch_rel {
        ce_refs.push(CePatch {
            dir_buf_offset: rec_start + rel_off,
            ce_block_idx,
        });
    }
}

fn encode_dir_record(
    file_id: &[u8],
    extent: u32,
    data_len: u32,
    flags: u8,
    susp: &[u8],
) -> Vec<u8> {
    let mut rec = Vec::with_capacity(34 + file_id.len() + susp.len());
    rec.push(0); // length placeholder
    rec.push(0); // extended attribute length
    rec.extend_from_slice(&[0u8; 8]);
    rec.extend_from_slice(&[0u8; 8]);
    rec.extend_from_slice(&FIXED_DATE);
    rec.push(flags);
    rec.push(0); // file unit size
    rec.push(0); // interleave gap size
    rec.extend_from_slice(&[0u8; 4]);
    rec.push(file_id.len() as u8);
    rec.extend_from_slice(file_id);
    if file_id.len().is_multiple_of(2) {
        rec.push(0);
    }
    rec.extend_from_slice(susp);
    if !rec.len().is_multiple_of(2) {
        rec.push(0);
    }
    both_u32(&mut rec[2..10], extent);
    both_u32(&mut rec[10..18], data_len);
    both_u16(&mut rec[28..32], 1);
    rec[0] = rec.len() as u8;
    rec
}

fn encode_sp() -> Vec<u8> {
    vec![b'S', b'P', 7, 1, 0xBE, 0xEF, 0]
}

fn encode_er() -> Vec<u8> {
    let total = 8 + RRIP_ID.len() + RRIP_DES.len() + RRIP_SRC.len();
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(&[
        b'E',
        b'R',
        total as u8,
        1,
        RRIP_ID.len() as u8,
        RRIP_DES.len() as u8,
        RRIP_SRC.len() as u8,
        1,
    ]);
    buf.extend_from_slice(RRIP_ID);
    buf.extend_from_slice(RRIP_DES);
    buf.extend_from_slice(RRIP_SRC);
    buf
}

fn encode_px(mode: u32, nlink: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 44];
    buf[0] = b'P';
    buf[1] = b'X';
    buf[2] = 44;
    buf[3] = 1;
    both_u32(&mut buf[4..12], mode);
    both_u32(&mut buf[12..20], nlink);
    both_u32(&mut buf[20..28], 0); // uid
    both_u32(&mut buf[28..36], 0); // gid
    both_u32(&mut buf[36..44], 0); // file serial number
    buf
}

fn encode_ce_placeholder() -> [u8; CE_ENTRY_LEN] {
    let mut buf = [0u8; CE_ENTRY_LEN];
    buf[0] = b'C';
    buf[1] = b'E';
    buf[2] = CE_ENTRY_LEN as u8;
    buf[3] = 1;
    buf
}

fn write_ce_entry(dst: &mut [u8], sector: u32, offset: u32, len: u32) {
    dst[0] = b'C';
    dst[1] = b'E';
    dst[2] = CE_ENTRY_LEN as u8;
    dst[3] = 1;
    both_u32(&mut dst[4..12], sector);
    both_u32(&mut dst[12..20], offset);
    both_u32(&mut dst[20..28], len);
}

fn encode_nm_entries(name: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let max_data = SUSP_MAX_CHUNK - 5;
    let mut pos = 0;
    while pos < name.len() {
        let end = (pos + max_data).min(name.len());
        let cont = u8::from(end < name.len());
        let mut entry = Vec::with_capacity(5 + (end - pos));
        entry.extend_from_slice(&[b'N', b'M', (5 + end - pos) as u8, 1, cont]);
        entry.extend_from_slice(&name[pos..end]);
        out.push(entry);
        pos = end;
    }
    out
}

fn encode_sl_entries(target: &[u8]) -> Vec<Vec<u8>> {
    let mut comps: Vec<(u8, &[u8])> = Vec::new();
    if target.starts_with(b"/") {
        comps.push((0x08, b"")); // ROOT
    }
    for part in target.split(|&b| b == b'/') {
        if part.is_empty() {
            continue;
        }
        match part {
            b"." => comps.push((0x02, b"")),
            b".." => comps.push((0x04, b"")),
            other => {
                let mut pos = 0;
                while pos < other.len() {
                    let max_part = SUSP_MAX_CHUNK - 7;
                    let end = (pos + max_part).min(other.len());
                    let flags = u8::from(end < other.len());
                    comps.push((flags, &other[pos..end]));
                    pos = end;
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut cur = vec![b'S', b'L', 0, 1, 0];
    for (flags, content) in comps {
        let comp_len = 2 + content.len();
        if cur.len() > 5 && cur.len() + comp_len > SUSP_MAX_CHUNK {
            cur[2] = cur.len() as u8;
            cur[4] = 0x01; // CONTINUE in next SL entry
            out.push(cur);
            cur = vec![b'S', b'L', 0, 1, 0];
        }
        cur.push(flags);
        cur.push(content.len() as u8);
        cur.extend_from_slice(content);
    }
    cur[2] = cur.len() as u8;
    out.push(cur);
    out
}

fn make_unique_iso_name(name: &str, is_dir: bool, used: &mut HashSet<Vec<u8>>) -> Vec<u8> {
    let (raw_base, raw_ext) = if is_dir {
        (name, "")
    } else if let Some(dot) = name.rfind('.') {
        if dot == 0 {
            (&name[1..], "")
        } else {
            (&name[..dot], &name[dot + 1..])
        }
    } else {
        (name, "")
    };

    let base = sanitize_d_chars(raw_base, 8);
    let ext = sanitize_d_chars(raw_ext, 3);
    let format_name = |b: &str| -> Vec<u8> {
        if is_dir {
            b.as_bytes().to_vec()
        } else if ext.is_empty() {
            format!("{b}.;1").into_bytes()
        } else {
            format!("{b}.{ext};1").into_bytes()
        }
    };

    let candidate = format_name(&base);
    if used.insert(candidate.clone()) {
        return candidate;
    }

    for n in 1u32.. {
        let suffix = format!("_{n}");
        let keep = 8usize.saturating_sub(suffix.len());
        let mangled = format!("{}{}", &base[..base.len().min(keep)], suffix);
        let candidate = format_name(&mangled);
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

fn sanitize_d_chars(s: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(max_len);
    for ch in s.chars() {
        if out.len() >= max_len {
            break;
        }
        let up = ch.to_ascii_uppercase();
        if up.is_ascii_uppercase() || up.is_ascii_digit() || up == '_' {
            out.push(up);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

fn sanitize_volume_id(volume_id: &str) -> String {
    let mut out = String::with_capacity(32);
    for ch in volume_id.chars() {
        if out.len() >= 32 {
            break;
        }
        let up = ch.to_ascii_uppercase();
        if up.is_ascii_uppercase() || up.is_ascii_digit() || up == '_' {
            out.push(up);
        } else {
            out.push('_');
        }
    }
    out
}

fn fill_spaces(dst: &mut [u8], text: &str) {
    dst.fill(b' ');
    let src = text.as_bytes();
    let n = src.len().min(dst.len());
    dst[..n].copy_from_slice(&src[..n]);
}

fn both_u16(dst: &mut [u8], val: u16) {
    dst[0..2].copy_from_slice(&val.to_le_bytes());
    dst[2..4].copy_from_slice(&val.to_be_bytes());
}

fn both_u32(dst: &mut [u8], val: u32) {
    dst[0..4].copy_from_slice(&val.to_le_bytes());
    dst[4..8].copy_from_slice(&val.to_be_bytes());
}

fn write_padded<W: Write>(out: &mut W, data: &[u8]) -> io::Result<()> {
    out.write_all(data)?;
    let rem = data.len() % SECTOR_SIZE;
    if rem != 0 {
        let pad = [0u8; SECTOR_SIZE];
        out.write_all(&pad[..SECTOR_SIZE - rem])?;
    }
    Ok(())
}

fn write_file_extent<W: Write>(
    out: &mut W,
    source: &FileSource,
    expected_len: u64,
) -> io::Result<()> {
    let written = match source {
        FileSource::Memory(bytes) => {
            out.write_all(bytes)?;
            bytes.len() as u64
        }
        FileSource::Disk(path) => {
            let mut file = File::open(path)?;
            io::copy(&mut file, out)?
        }
    };
    if written != expected_len {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("file size changed while building ISO9660: expected {expected_len}, wrote {written}"),
        ));
    }
    let rem = (written as usize) % SECTOR_SIZE;
    if rem != 0 {
        let pad = [0u8; SECTOR_SIZE];
        out.write_all(&pad[..SECTOR_SIZE - rem])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join(".scratch")
                .join(format!("iso-{label}-{}-{n}", std::process::id()));
            fs::create_dir_all(&base).unwrap();
            Self(base)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
            if let Some(parent) = self.0.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }

    #[derive(Debug)]
    struct ParsedEntry {
        name: String,
        iso_name: String,
        mode: u32,
        is_dir: bool,
        extent: u32,
        len: u32,
        symlink: Option<String>,
        has_sp: bool,
        has_er: bool,
    }

    fn read_susp<'a>(
        img: &'a [u8],
        initial_slice: &'a [u8],
    ) -> (Option<String>, Option<u32>, Option<String>, bool, bool) {
        let mut nm = Vec::new();
        let mut mode = None;
        let mut sl = String::new();
        let mut has_sp = false;
        let mut has_er = false;

        let mut slice = initial_slice;
        loop {
            let mut next_ce: Option<(u32, u32, u32)> = None;
            let mut pos = 0;
            while pos + 4 <= slice.len() {
                let sig = &slice[pos..pos + 2];
                let len = slice[pos + 2] as usize;
                if len < 4 || pos + len > slice.len() {
                    break;
                }
                let body = &slice[pos..pos + len];
                match sig {
                    b"SP" => has_sp = body[4] == 0xBE && body[5] == 0xEF,
                    b"ER" => {
                        let id_len = body[4] as usize;
                        has_er = &body[8..8 + id_len] == RRIP_ID;
                    }
                    b"PX" => {
                        mode = Some(u32::from_le_bytes(body[4..8].try_into().unwrap()));
                    }
                    b"NM" => {
                        nm.extend_from_slice(&body[5..]);
                    }
                    b"SL" => {
                        let mut cpos = 5;
                        while cpos + 2 <= body.len() {
                            let cflags = body[cpos];
                            let clen = body[cpos + 1] as usize;
                            let cdata = &body[cpos + 2..cpos + 2 + clen];
                            if cflags & 0x08 != 0 {
                                sl.push('/');
                            } else {
                                if !sl.is_empty() && !sl.ends_with('/') {
                                    sl.push('/');
                                }
                                if cflags & 0x02 != 0 {
                                    sl.push('.');
                                } else if cflags & 0x04 != 0 {
                                    sl.push_str("..");
                                } else {
                                    sl.push_str(std::str::from_utf8(cdata).unwrap());
                                }
                            }
                            cpos += 2 + clen;
                        }
                    }
                    b"CE" => {
                        let sec = u32::from_le_bytes(body[4..8].try_into().unwrap());
                        let off = u32::from_le_bytes(body[12..16].try_into().unwrap());
                        let clen = u32::from_le_bytes(body[20..24].try_into().unwrap());
                        next_ce = Some((sec, off, clen));
                    }
                    _ => {}
                }
                pos += len;
            }
            if let Some((sec, off, clen)) = next_ce {
                let start = sec as usize * SECTOR_SIZE + off as usize;
                slice = &img[start..start + clen as usize];
            } else {
                break;
            }
        }
        let nm_str = if nm.is_empty() {
            None
        } else {
            Some(String::from_utf8(nm).unwrap())
        };
        let sl_str = if sl.is_empty() { None } else { Some(sl) };
        (nm_str, mode, sl_str, has_sp, has_er)
    }

    fn read_dir(img: &[u8], extent: u32, len: u32) -> Vec<ParsedEntry> {
        let start = extent as usize * SECTOR_SIZE;
        let data = &img[start..start + len as usize];
        let mut off = 0;
        let mut out = Vec::new();
        while off < data.len() {
            let rec_len = data[off] as usize;
            if rec_len == 0 {
                off = ((off / SECTOR_SIZE) + 1) * SECTOR_SIZE;
                continue;
            }
            let rec = &data[off..off + rec_len];
            let rec_extent = u32::from_le_bytes(rec[2..6].try_into().unwrap());
            let rec_data_len = u32::from_le_bytes(rec[10..14].try_into().unwrap());
            let flags = rec[25];
            let fi_len = rec[32] as usize;
            let fi = &rec[33..33 + fi_len];
            let susp_off = 33 + fi_len + usize::from(fi_len.is_multiple_of(2));
            let (nm, mode, sl, has_sp, has_er) = read_susp(img, &rec[susp_off..]);
            let iso_name = if fi == [0] {
                ".".to_string()
            } else if fi == [1] {
                "..".to_string()
            } else {
                String::from_utf8(fi.to_vec()).unwrap()
            };
            let name = nm.unwrap_or_else(|| iso_name.clone());
            out.push(ParsedEntry {
                name,
                iso_name,
                mode: mode.unwrap(),
                is_dir: flags & DIR_FLAG != 0,
                extent: rec_extent,
                len: rec_data_len,
                symlink: sl,
                has_sp,
                has_er,
            });
            off += rec_len;
        }
        out
    }

    #[test]
    fn builds_valid_iso9660_with_rockridge_and_ce() {
        let long_name = format!("{}.txt", "a_very_long_filename_component_".repeat(5));
        let multi_sector: Vec<u8> = (0..5000usize).map(|i| (i % 251) as u8).collect();
        let exact_sector: Vec<u8> = vec![0x5A; SECTOR_SIZE];
        let entries = vec![
            IsoEntry::file("Hello.txt", 0o644, b"hello world\n".to_vec()),
            IsoEntry::file("hello.txt", 0o755, b"case collision\n".to_vec()),
            IsoEntry::file("empty", 0o644, Vec::new()),
            IsoEntry::file(&long_name, 0o640, b"long name payload".to_vec()),
            IsoEntry::file("exact.bin", 0o644, exact_sector.clone()),
            IsoEntry::symlink("link", "../Hello.txt"),
            IsoEntry::dir(
                "SubDir",
                0o755,
                vec![IsoEntry::file("multi.bin", 0o755, multi_sector.clone())],
            ),
        ];

        let mut img = Vec::new();
        build_from_entries(&entries, "origami-test", Cursor::new(&mut img)).unwrap();

        assert_eq!(img.len() % SECTOR_SIZE, 0);
        // PVD check.
        let pvd = &img[16 * SECTOR_SIZE..17 * SECTOR_SIZE];
        assert_eq!(pvd[0], 1);
        assert_eq!(&pvd[1..6], b"CD001");
        assert_eq!(pvd[6], 1);
        assert_eq!(&pvd[40..52], b"ORIGAMI_TEST");
        let vol_sectors = u32::from_le_bytes(pvd[80..84].try_into().unwrap());
        assert_eq!(vol_sectors as usize * SECTOR_SIZE, img.len());
        // VDST check.
        let vdst = &img[17 * SECTOR_SIZE..18 * SECTOR_SIZE];
        assert_eq!(vdst[0], 255);
        assert_eq!(&vdst[1..6], b"CD001");

        // Embedded root directory record.
        let root_rec = &pvd[156..190];
        assert_eq!(root_rec[0], 34);
        let root_ext = u32::from_le_bytes(root_rec[2..6].try_into().unwrap());
        let root_len = u32::from_le_bytes(root_rec[10..14].try_into().unwrap());

        let root_entries = read_dir(&img, root_ext, root_len);
        assert!(root_entries[0].has_sp, "root '.' missing SP");
        assert!(root_entries[0].has_er, "root '.' missing ER via CE");

        fn by_name<'a>(list: &'a [ParsedEntry], n: &str) -> &'a ParsedEntry {
            list.iter()
                .find(|e| e.name == n)
                .unwrap_or_else(|| panic!("missing {n}"))
        }
        let hello_upper = by_name(&root_entries, "Hello.txt");
        let hello_lower = by_name(&root_entries, "hello.txt");
        assert_ne!(hello_upper.iso_name, hello_lower.iso_name);
        assert_eq!(hello_upper.mode, S_IFREG | 0o644);
        assert_eq!(hello_lower.mode, S_IFREG | 0o755);
        let read_file = |e: &ParsedEntry| {
            let s = e.extent as usize * SECTOR_SIZE;
            &img[s..s + e.len as usize]
        };
        assert_eq!(read_file(hello_upper), b"hello world\n");
        assert_eq!(read_file(hello_lower), b"case collision\n");
        assert_eq!(by_name(&root_entries, "empty").len, 0);
        assert_eq!(
            read_file(by_name(&root_entries, &long_name)),
            b"long name payload"
        );
        assert_eq!(
            read_file(by_name(&root_entries, "exact.bin")),
            exact_sector.as_slice()
        );

        let link = by_name(&root_entries, "link");
        assert_eq!(link.mode, S_IFLNK | 0o777);
        assert_eq!(link.symlink.as_deref(), Some("../Hello.txt"));

        let subdir = by_name(&root_entries, "SubDir");
        assert!(subdir.is_dir);
        let sub_entries = read_dir(&img, subdir.extent, subdir.len);
        let multi = by_name(&sub_entries, "multi.bin");
        assert_eq!(read_file(multi), multi_sector.as_slice());

        // Cross-check against host isoinfo if available.
        if Command::new("isoinfo").arg("-h").output().is_ok() {
            let tmp = TempDir::new("isoinfo");
            let iso_path = tmp.0.join("test.iso");
            fs::write(&iso_path, &img).unwrap();

            let desc = Command::new("isoinfo")
                .args(["-d", "-i"])
                .arg(&iso_path)
                .output()
                .unwrap();
            assert!(
                desc.status.success(),
                "{}",
                String::from_utf8_lossy(&desc.stderr)
            );
            let desc_text = String::from_utf8_lossy(&desc.stdout);
            assert!(desc_text.contains("Volume id: ORIGAMI_TEST"));
            assert!(desc_text.contains("Rock Ridge signatures version 1 found"));

            let ext = Command::new("isoinfo")
                .args(["-R", "-x", "/SubDir/multi.bin", "-i"])
                .arg(&iso_path)
                .output()
                .unwrap();
            assert!(
                ext.status.success(),
                "{}",
                String::from_utf8_lossy(&ext.stderr)
            );
            assert_eq!(ext.stdout, multi_sector);

            let listing = Command::new("isoinfo")
                .args(["-l", "-R", "-i"])
                .arg(&iso_path)
                .output()
                .unwrap();
            assert!(
                listing.status.success(),
                "{}",
                String::from_utf8_lossy(&listing.stderr)
            );
            let list_text = String::from_utf8_lossy(&listing.stdout);
            assert!(
                list_text.contains(&long_name),
                "missing long name in:\n{list_text}"
            );
            assert!(
                list_text.contains("link -> ../Hello.txt"),
                "missing symlink in:\n{list_text}"
            );
        }
    }

    #[test]
    fn build_from_dir_preserves_files_and_does_not_follow_symlinks() {
        let tmp = TempDir::new("fromdir");
        let src = tmp.0.join("src");
        let outside = tmp.0.join("outside");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(src.join("run.sh"), b"#!/bin/sh\necho ok\n").unwrap();
        fs::write(src.join("nested/data.txt"), b"inside").unwrap();
        fs::write(outside.join("secret.txt"), b"do-not-copy").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            fs::set_permissions(src.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
            symlink(&outside, src.join("escape_dir")).unwrap();
        }

        let mut img = Vec::new();
        build_from_dir(&src, "DIRTEST", Cursor::new(&mut img)).unwrap();

        let pvd = &img[16 * SECTOR_SIZE..17 * SECTOR_SIZE];
        let root_ext = u32::from_le_bytes(pvd[158..162].try_into().unwrap());
        let root_len = u32::from_le_bytes(pvd[166..170].try_into().unwrap());
        let root = read_dir(&img, root_ext, root_len);

        let run = root.iter().find(|e| e.name == "run.sh").unwrap();
        #[cfg(unix)]
        assert_eq!(run.mode, S_IFREG | 0o755);
        let s = run.extent as usize * SECTOR_SIZE;
        assert_eq!(&img[s..s + run.len as usize], b"#!/bin/sh\necho ok\n");

        #[cfg(unix)]
        {
            let esc = root.iter().find(|e| e.name == "escape_dir").unwrap();
            assert!(!esc.is_dir, "symlink to directory must not be followed");
            assert_eq!(esc.mode, S_IFLNK | 0o777);
            assert_eq!(esc.symlink.as_deref(), Some(outside.to_str().unwrap()));
        }
    }
}
