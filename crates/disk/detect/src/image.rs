//! Disk image containers as positioned readers: raw, CHD and a minimal qcow2.

use chd::Chd;
use disk_rofs::{invalid, Dev, ReadAt};
use flate2::read::DeflateDecoder;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Container format of a disk image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Chd,
    Qcow2,
}

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Format::Raw => "raw",
            Format::Chd => "chd",
            Format::Qcow2 => "qcow2",
        })
    }
}

/// Container metadata returned by [`open_with_info`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageInfo {
    pub format: Format,
    pub size: u64,
    pub backing_chain: Vec<PathBuf>,
}

/// Opens an image by its leading bytes: CHD, qcow2, or raw.
pub fn open(path: &Path) -> io::Result<(Dev, u64)> {
    let (dev, info) = open_with_info(path)?;
    Ok((dev, info.size))
}

/// Opens an image and returns its container format, virtual size, and qcow2 backing chain.
pub fn open_with_info(path: &Path) -> io::Result<(Dev, ImageInfo)> {
    let mut magic = [0u8; 8];
    File::open(path)?.read_exact_at(0, &mut magic)?;
    if &magic == b"MComprHD" {
        let d = ChdDev::open(path)?;
        let size = d.size;
        Ok((
            std::sync::Arc::new(d),
            ImageInfo {
                format: Format::Chd,
                size,
                backing_chain: Vec::new(),
            },
        ))
    } else if magic[..4] == *b"QFI\xfb" {
        let d = Qcow2::open(path)?;
        let info = ImageInfo {
            format: Format::Qcow2,
            size: d.size,
            backing_chain: d.backing_chain().to_vec(),
        };
        Ok((std::sync::Arc::new(d), info))
    } else {
        let f = File::open(path)?;
        let size = f.metadata()?.len();
        Ok((
            std::sync::Arc::new(f),
            ImageInfo {
                format: Format::Raw,
                size,
                backing_chain: Vec::new(),
            },
        ))
    }
}

/// Opens the CHD `base` with the writes that `diff`, a CHD made from it, holds.
pub fn open_with_diff(base: &Path, diff: &Path) -> io::Result<(Dev, u64)> {
    let d = ChdDev::open_over(diff, Some(base))?;
    let size = d.size;
    Ok((Arc::new(d), size))
}

const HUNKS_CACHED: usize = 32;
const MAX_HUNK: u64 = 1 << 20;
/// Bounds the map the chd crate allocates for a header it has not checked.
const MAX_HUNKS: u64 = 1 << 23;

struct ChdState {
    chd: Chd<BufReader<File>>,
    temp: Vec<u8>,
    cache: HashMap<u32, Vec<u8>>,
}

/// A CHD v5 hard-disk image read hunk by hunk through the `chd` crate.
pub struct ChdDev {
    state: Mutex<ChdState>,
    hunk: u64,
    pub size: u64,
}

/// Checks a version 5 header before the `chd` crate allocates from it.
fn check_chd_header(file: &File) -> io::Result<()> {
    let len = file.metadata()?.len();
    let mut h = [0u8; 124];
    file.read_exact_at(0, &mut h)?;
    let be32 = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap());
    let be64 = |o: usize| u64::from_be_bytes(h[o..o + 8].try_into().unwrap());
    let (logical, hunk) = (be64(32), be32(56) as u64);
    if be32(8) != 124 || be32(12) != 5 {
        return Err(invalid("chd: not a version 5 header"));
    }
    if !(512..=MAX_HUNK).contains(&hunk) || logical == 0 || logical.div_ceil(hunk) > MAX_HUNKS {
        return Err(invalid("chd: implausible hunk or logical size"));
    }
    let map = be64(40);
    if map < 124 || map >= len {
        return Err(invalid("chd: map outside the file"));
    }
    // A compressed map starts with its byte length; an uncompressed one is 4 bytes a hunk.
    let map_len = if be32(16) != 0 {
        let mut l = [0u8; 4];
        file.read_exact_at(map, &mut l)?;
        u32::from_be_bytes(l) as u64 + 16
    } else {
        logical.div_ceil(hunk) * 4
    };
    if map + map_len > len {
        return Err(invalid("chd: map runs past the end of the file"));
    }
    Ok(())
}

/// The chd crate panics on some corrupt input; report that as an error.
fn guarded<T>(what: &str, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(invalid(format!("chd: {what} is corrupt"))))
}

impl ChdDev {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_over(path, None)
    }

    fn open_over(path: &Path, parent: Option<&Path>) -> io::Result<Self> {
        let checked = |path: &Path| {
            let file = File::open(path)?;
            check_chd_header(&file)?;
            Ok::<_, io::Error>(BufReader::new(file))
        };
        let (file, parent) = (checked(path)?, parent.map(checked).transpose()?);
        guarded("header", || {
            let failed = |e| invalid(format!("chd: {e}"));
            let parent = parent.map(|file| Chd::open(file, None).map(Box::new));
            let chd = Chd::open(file, parent.transpose().map_err(failed)?).map_err(failed)?;
            let (hunk, size) = (
                chd.header().hunk_size() as u64,
                chd.header().logical_bytes(),
            );
            Ok(ChdDev {
                state: Mutex::new(ChdState {
                    chd,
                    temp: vec![],
                    cache: HashMap::new(),
                }),
                hunk,
                size,
            })
        })
    }
}

impl ReadAt for ChdDev {
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.size {
            return Ok(0);
        }
        let n = buf
            .len()
            .min((self.size - pos) as usize)
            .min((self.hunk - pos % self.hunk) as usize);
        let idx = (pos / self.hunk) as u32;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.cache.contains_key(&idx) {
            let ChdState { chd, temp, cache } = &mut *st;
            let out = guarded("hunk", || {
                let mut out = chd.get_hunksized_buffer();
                chd.hunk(idx)
                    .and_then(|mut h| h.read_hunk_in(temp, &mut out))
                    .map_err(|e| invalid(format!("chd hunk {idx}: {e}")))?;
                Ok(out)
            })?;
            if cache.len() >= HUNKS_CACHED {
                cache.clear();
            }
            cache.insert(idx, out);
        }
        let off = (pos % self.hunk) as usize;
        buf[..n].copy_from_slice(&st.cache[&idx][off..off + n]);
        Ok(n)
    }
}

const QCOW_OFFSET_MASK: u64 = 0x00ff_ffff_ffff_fe00;
const QCOW_EXT_BACKING_FORMAT: u32 = 0xE279_2ACA;
const QCOW_MAX_BACKING_DEPTH: usize = 32;
const QCOW_MAX_BACKING_NAME: u64 = 4096;
const QCOW_COMPRESSED_CACHED: usize = 32;

/// A qcow2 reader for version 2 or 3 images with backing-chain and deflate support.
pub struct Qcow2 {
    file: File,
    file_len: u64,
    cluster_bits: u32,
    cluster: u64,
    l1: Vec<u64>,
    l2: Mutex<HashMap<u64, Vec<u8>>>,
    compressed: Mutex<HashMap<u64, Vec<u8>>>,
    backing: Option<(Dev, u64)>,
    backing_chain: Vec<PathBuf>,
    pub size: u64,
}

fn read_backing_format(file: &File, ext_start: u64, limit: u64) -> io::Result<Option<String>> {
    let mut off = ext_start;
    for _ in 0..1024 {
        if off.checked_add(8).is_none_or(|e| e > limit) {
            return Ok(None);
        }
        let mut hdr = [0u8; 8];
        file.read_exact_at(off, &mut hdr)?;
        let kind = u32::from_be_bytes(hdr[0..4].try_into().unwrap());
        let len = u32::from_be_bytes(hdr[4..8].try_into().unwrap()) as u64;
        if kind == 0 {
            return Ok(None);
        }
        let data_start = off + 8;
        let padded = len.checked_next_multiple_of(8);
        let Some(next) = padded.and_then(|p| data_start.checked_add(p)) else {
            return Err(invalid("qcow2: header extension length overflow"));
        };
        if data_start.checked_add(len).is_none_or(|e| e > limit) || next > limit {
            return Err(invalid("qcow2: header extension runs out of bounds"));
        }
        if kind == QCOW_EXT_BACKING_FORMAT {
            let mut raw = vec![0u8; len as usize];
            file.read_exact_at(data_start, &mut raw)?;
            let fmt = std::str::from_utf8(&raw)
                .map_err(|_| invalid("qcow2: backing format is not UTF-8"))?;
            return Ok(Some(fmt.to_string()));
        }
        off = next;
    }
    Ok(None)
}

fn open_backing(
    parent_path: &Path,
    name: &str,
    format: Option<&str>,
    visited: &mut HashSet<PathBuf>,
) -> io::Result<(Dev, u64, Vec<PathBuf>)> {
    if visited.len() >= QCOW_MAX_BACKING_DEPTH {
        return Err(invalid("qcow2: backing chain exceeds maximum depth"));
    }
    let bp = if Path::new(name).is_absolute() {
        PathBuf::from(name)
    } else {
        parent_path.parent().unwrap_or(Path::new(".")).join(name)
    };
    let canon = std::fs::canonicalize(&bp)
        .map_err(|e| invalid(format!("qcow2: backing file {name}: {e}")))?;
    if !visited.insert(canon.clone()) {
        return Err(invalid("qcow2: backing file cycle"));
    }
    let res = match format {
        Some("qcow2") => {
            let b = Qcow2::open_with_visited(&canon, visited)?;
            let mut chain = vec![canon.clone()];
            chain.extend(b.backing_chain.iter().cloned());
            let size = b.size;
            Ok((Arc::new(b) as Dev, size, chain))
        }
        Some("chd") => {
            let b = ChdDev::open(&canon)?;
            let size = b.size;
            Ok((Arc::new(b) as Dev, size, vec![canon.clone()]))
        }
        Some("raw") => {
            let f = File::open(&canon)?;
            let size = f.metadata()?.len();
            Ok((Arc::new(f) as Dev, size, vec![canon.clone()]))
        }
        Some(other) => Err(invalid(format!(
            "qcow2: unsupported backing file format {other}"
        ))),
        None => {
            let f = File::open(&canon)?;
            let size = f.metadata()?.len();
            let mut magic = [0u8; 4];
            let is_qcow2 =
                size >= 4 && f.read_exact_at(0, &mut magic).is_ok() && magic == *b"QFI\xfb";
            if is_qcow2 {
                let b = Qcow2::open_with_visited(&canon, visited)?;
                let mut chain = vec![canon.clone()];
                chain.extend(b.backing_chain.iter().cloned());
                let bsize = b.size;
                Ok((Arc::new(b) as Dev, bsize, chain))
            } else {
                Ok((Arc::new(f) as Dev, size, vec![canon.clone()]))
            }
        }
    };
    visited.remove(&canon);
    res
}

impl Qcow2 {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut visited = HashSet::new();
        let canon = std::fs::canonicalize(path)?;
        visited.insert(canon.clone());
        Self::open_with_visited(&canon, &mut visited)
    }

    pub fn backing_chain(&self) -> &[PathBuf] {
        &self.backing_chain
    }

    fn open_with_visited(path: &Path, visited: &mut HashSet<PathBuf>) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut h = [0u8; 104];
        file.read_exact_at(0, &mut h)?;
        let be32 = |o: usize| u32::from_be_bytes(h[o..o + 4].try_into().unwrap());
        let be64 = |o: usize| u64::from_be_bytes(h[o..o + 8].try_into().unwrap());
        let version = be32(4);
        if !(2..=3).contains(&version) {
            return Err(invalid(format!("qcow2: unsupported version {version}")));
        }
        if be32(32) != 0 {
            return Err(invalid("qcow2: encryption is not supported"));
        }
        // incompatible features: corrupt (bit 1), external data (2), compression type (3), extended L2 (4)
        if version == 3 && be64(72) & 0x1e != 0 {
            return Err(invalid("qcow2: unsupported incompatible feature"));
        }
        let cluster_bits = be32(20);
        if !(9..=21).contains(&cluster_bits) {
            return Err(invalid("qcow2: implausible cluster size"));
        }
        let l1_size = be32(36) as u64;
        let flen = file.metadata()?.len();
        if be64(40).checked_add(l1_size * 8).is_none_or(|e| e > flen) {
            return Err(invalid("qcow2: L1 table runs past the end of the file"));
        }
        let backing_off = be64(8);
        let (backing, backing_chain) = match backing_off {
            0 => (None, Vec::new()),
            _ => {
                let backing_size = be32(16) as u64;
                if backing_size == 0 || backing_size > QCOW_MAX_BACKING_NAME {
                    return Err(invalid("qcow2: invalid backing file name size"));
                }
                if backing_off
                    .checked_add(backing_size)
                    .is_none_or(|e| e > flen)
                {
                    return Err(invalid(
                        "qcow2: backing file name runs past the end of the file",
                    ));
                }
                let mut name_bytes = vec![0u8; backing_size as usize];
                file.read_exact_at(backing_off, &mut name_bytes)?;
                let name = std::str::from_utf8(&name_bytes)
                    .map_err(|_| invalid("qcow2: backing file name is not UTF-8"))?;
                let ext_start = if version == 3 {
                    (be32(100) as u64).max(104)
                } else {
                    72
                };
                let ext_limit = if backing_off > ext_start {
                    flen.min(backing_off)
                } else {
                    flen
                };
                let fmt = read_backing_format(&file, ext_start, ext_limit)?;
                let (dev, bsize, chain) = open_backing(path, name, fmt.as_deref(), visited)?;
                (Some((dev, bsize)), chain)
            }
        };
        let mut raw = vec![0u8; l1_size as usize * 8];
        file.read_exact_at(be64(40), &mut raw)?;
        let l1 = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_be_bytes(*c))
            .collect();
        Ok(Qcow2 {
            file,
            file_len: flen,
            cluster_bits,
            cluster: 1 << cluster_bits,
            l1,
            l2: Mutex::new(HashMap::new()),
            compressed: Mutex::new(HashMap::new()),
            backing,
            backing_chain,
            size: be64(24),
        })
    }

    fn read_backing(&self, pos: u64, dst: &mut [u8]) -> io::Result<()> {
        let Some((ref dev, bsize)) = self.backing else {
            dst.fill(0);
            return Ok(());
        };
        let avail = bsize.saturating_sub(pos).min(dst.len() as u64) as usize;
        if avail > 0 {
            dev.read_exact_at(pos, &mut dst[..avail])?;
        }
        if avail < dst.len() {
            dst[avail..].fill(0);
        }
        Ok(())
    }

    fn read_compressed(&self, entry: u64, within: u64, dst: &mut [u8]) -> io::Result<()> {
        // qcow2 packs compressed clusters as a byte offset plus additional 512-byte sectors.
        let x = 62 - (self.cluster_bits - 8);
        let off = entry & ((1u64 << x) - 1);
        let nb_csectors = ((entry >> x) & ((1u64 << (62 - x)) - 1)) + 1;
        let csize = nb_csectors
            .checked_mul(512)
            .and_then(|s| s.checked_sub(off & 511))
            .ok_or_else(|| invalid("qcow2: invalid compressed cluster size"))?;
        if off == 0
            || csize > self.cluster
            || off.checked_add(csize).is_none_or(|e| e > self.file_len)
        {
            return Err(invalid("qcow2: compressed cluster out of bounds"));
        }
        let mut cache = self.compressed.lock().unwrap_or_else(|e| e.into_inner());
        if !cache.contains_key(&entry) {
            let mut raw = vec![0u8; csize as usize];
            self.file.read_exact_at(off, &mut raw)?;
            let mut out = Vec::with_capacity(self.cluster as usize);
            DeflateDecoder::new(&raw[..])
                .take(self.cluster + 1)
                .read_to_end(&mut out)
                .map_err(|e| invalid(format!("qcow2: compressed cluster decode: {e}")))?;
            if out.len() != self.cluster as usize {
                return Err(invalid("qcow2: decompressed cluster size mismatch"));
            }
            if cache.len() >= QCOW_COMPRESSED_CACHED {
                cache.clear();
            }
            cache.insert(entry, out);
        }
        let start = within as usize;
        dst.copy_from_slice(&cache[&entry][start..start + dst.len()]);
        Ok(())
    }
}

impl ReadAt for Qcow2 {
    fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.size {
            return Ok(0);
        }
        let n = buf
            .len()
            .min((self.size - pos) as usize)
            .min((self.cluster - pos % self.cluster) as usize);
        let (ci, within) = (pos / self.cluster, pos % self.cluster);
        let per_l2 = self.cluster / 8;
        let l1e = self.l1.get((ci / per_l2) as usize).copied().unwrap_or(0);
        let l2_off = l1e & QCOW_OFFSET_MASK;
        if l2_off == 0 {
            self.read_backing(pos, &mut buf[..n])?;
            return Ok(n);
        }
        let entry = {
            let mut cache = self.l2.lock().unwrap_or_else(|e| e.into_inner());
            if !cache.contains_key(&l2_off) {
                let mut t = vec![0; self.cluster as usize];
                self.file.read_exact_at(l2_off, &mut t)?;
                if cache.len() >= 64 {
                    cache.clear();
                }
                cache.insert(l2_off, t);
            }
            let i = (ci % per_l2) as usize * 8;
            u64::from_be_bytes(cache[&l2_off][i..i + 8].try_into().unwrap())
        };
        if entry >> 62 & 1 != 0 {
            self.read_compressed(entry, within, &mut buf[..n])?;
            return Ok(n);
        }
        let off = entry & QCOW_OFFSET_MASK;
        if entry & 1 != 0 {
            buf[..n].fill(0);
        } else if off == 0 {
            self.read_backing(pos, &mut buf[..n])?;
        } else {
            self.file.read_exact_at(off + within, &mut buf[..n])?;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 4 KiB clusters: cluster 0 header, 1 L1, 2 L2, 3 data. Virtual
    /// cluster 0 is allocated, cluster 1 is a zero cluster, 2 is unallocated.
    fn qcow2() -> Vec<u8> {
        let mut img = vec![0u8; 4 * 4096];
        img[0..4].copy_from_slice(b"QFI\xfb");
        img[4..8].copy_from_slice(&3u32.to_be_bytes());
        img[20..24].copy_from_slice(&12u32.to_be_bytes());
        img[24..32].copy_from_slice(&(3u64 * 4096).to_be_bytes());
        img[36..40].copy_from_slice(&1u32.to_be_bytes());
        img[40..48].copy_from_slice(&4096u64.to_be_bytes());
        img[4096..4104].copy_from_slice(&(2u64 * 4096).to_be_bytes());
        img[8192..8200].copy_from_slice(&(3u64 * 4096).to_be_bytes());
        img[8200..8208].copy_from_slice(&1u64.to_be_bytes());
        img[3 * 4096 + 10..3 * 4096 + 15].copy_from_slice(b"hello");
        img
    }

    fn with_file<T>(img: &[u8], f: impl FnOnce(&Path) -> T) -> T {
        let mut t = tempfile::NamedTempFile::new().unwrap();
        t.write_all(img).unwrap();
        f(t.path())
    }

    #[test]
    fn qcow2_reads_allocated_zero_and_missing_clusters() {
        with_file(&qcow2(), |p| {
            let q = Qcow2::open(p).unwrap();
            let mut b = [0xffu8; 5];
            q.read_exact_at(10, &mut b).unwrap();
            assert_eq!(&b, b"hello");
            let mut b = [0xffu8; 8192];
            q.read_exact_at(4096, &mut b).unwrap();
            assert!(b.iter().all(|&x| x == 0));
        });
    }

    #[test]
    fn qcow2_refuses_what_it_cannot_read() {
        let patch = |at: usize, v: &[u8]| {
            let mut img = qcow2();
            img[at..at + v.len()].copy_from_slice(v);
            img
        };
        let cases = [
            ("backing file", patch(8, &1u64.to_be_bytes())),
            ("encryption", patch(32, &1u32.to_be_bytes())),
            ("corrupt bit", patch(72, &2u64.to_be_bytes())),
            ("external data", patch(72, &4u64.to_be_bytes())),
            ("compression type", patch(72, &8u64.to_be_bytes())),
            ("extended L2", patch(72, &16u64.to_be_bytes())),
            ("huge L1", patch(36, &u32::MAX.to_be_bytes())),
            ("L1 offset", patch(40, &u64::MAX.to_be_bytes())),
            ("cluster bits", patch(20, &40u32.to_be_bytes())),
        ];
        for (what, img) in cases {
            assert!(with_file(&img, Qcow2::open).is_err(), "{what}");
        }
    }

    #[test]
    fn qcow2_reads_compressed_clusters_across_boundaries() {
        use flate2::{write::DeflateEncoder, Compression};
        let c0: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        let c1: Vec<u8> = (0..4096).map(|i| (255 - (i % 251)) as u8).collect();
        let compress = |data: &[u8]| {
            let mut e = DeflateEncoder::new(Vec::new(), Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        };
        let z0 = compress(&c0);
        let z1 = compress(&c1);
        let mut img = qcow2();
        let off0 = 3 * 4096usize;
        img[off0..off0 + z0.len()].copy_from_slice(&z0);
        // Place the second compressed stream at a non-512-byte-aligned offset.
        let off1 = off0 + z0.len() + 3;
        if off1 + z1.len() > img.len() {
            img.resize(off1 + z1.len() + 512, 0);
        }
        img[off1..off1 + z1.len()].copy_from_slice(&z1);
        let desc = |off: usize, len: usize| {
            let x = 62 - (12 - 8);
            let nb_csectors = ((off & 511) + len).div_ceil(512) as u64;
            (1u64 << 62) | ((nb_csectors - 1) << x) | (off as u64)
        };
        img[8192..8200].copy_from_slice(&desc(off0, z0.len()).to_be_bytes());
        img[8200..8208].copy_from_slice(&desc(off1, z1.len()).to_be_bytes());
        with_file(&img, |p| {
            let q = Qcow2::open(p).unwrap();
            let mut got = vec![0u8; 8192];
            q.read_exact_at(0, &mut got).unwrap();
            assert_eq!(&got[..4096], &c0[..]);
            assert_eq!(&got[4096..], &c1[..]);
        });
    }

    #[test]
    fn qcow2_rejects_malformed_and_oversized_compressed_clusters() {
        use flate2::{write::DeflateEncoder, Compression};
        let x = 62 - (12 - 8);
        let desc = |off: u64, sectors: u64| (1u64 << 62) | ((sectors - 1) << x) | off;
        let mut bomb = DeflateEncoder::new(Vec::new(), Compression::fast());
        bomb.write_all(&vec![0u8; 8192]).unwrap();
        let bomb = bomb.finish().unwrap();
        let cases: Vec<(&str, u64, Option<&[u8]>)> = vec![
            ("invalid deflate stream", desc(3 * 4096, 1), None),
            ("zero offset", desc(0, 1), None),
            ("past EOF", desc(10 * 4096, 1), None),
            (
                "oversized decompressed data",
                desc(3 * 4096, 1),
                Some(&bomb),
            ),
        ];
        for (what, entry, payload) in cases {
            let mut img = qcow2();
            if let Some(p) = payload {
                img[3 * 4096..3 * 4096 + p.len()].copy_from_slice(p);
            }
            img[8192..8200].copy_from_slice(&entry.to_be_bytes());
            with_file(&img, |p| {
                let q = Qcow2::open(p).unwrap();
                assert!(q.read_exact_at(0, &mut [0u8; 4]).is_err(), "{what}");
            });
        }
    }

    fn qcow2_with_backing(backing: &str, backing_fmt: Option<&str>) -> Vec<u8> {
        let mut img = vec![0u8; 4 * 4096];
        img[0..4].copy_from_slice(b"QFI\xfb");
        img[4..8].copy_from_slice(&3u32.to_be_bytes());
        img[20..24].copy_from_slice(&12u32.to_be_bytes());
        img[24..32].copy_from_slice(&(3u64 * 4096).to_be_bytes());
        img[36..40].copy_from_slice(&1u32.to_be_bytes());
        img[40..48].copy_from_slice(&4096u64.to_be_bytes());
        img[100..104].copy_from_slice(&104u32.to_be_bytes());
        let mut off = 104usize;
        if let Some(fmt) = backing_fmt {
            img[off..off + 4].copy_from_slice(&QCOW_EXT_BACKING_FORMAT.to_be_bytes());
            img[off + 4..off + 8].copy_from_slice(&(fmt.len() as u32).to_be_bytes());
            img[off + 8..off + 8 + fmt.len()].copy_from_slice(fmt.as_bytes());
            off += 8 + fmt.len().next_multiple_of(8);
        }
        // End-of-extensions marker.
        off += 8;
        img[8..16].copy_from_slice(&(off as u64).to_be_bytes());
        img[16..20].copy_from_slice(&(backing.len() as u32).to_be_bytes());
        img[off..off + backing.len()].copy_from_slice(backing.as_bytes());
        img[4096..4104].copy_from_slice(&(2u64 * 4096).to_be_bytes());
        img
    }

    #[test]
    fn qcow2_reads_two_layer_backing_chain() {
        let dir = tempfile::TempDir::new().unwrap();
        let raw_path = dir.path().join("base.raw");
        let mid_path = dir.path().join("mid.qcow2");
        let top_path = dir.path().join("top.qcow2");
        let mut raw = vec![0u8; 3 * 4096];
        raw[0..4096].fill(b'A');
        raw[4096..8192].fill(b'B');
        raw[8192..12288].fill(b'C');
        std::fs::write(&raw_path, &raw).unwrap();

        let mut mid = qcow2_with_backing("base.raw", Some("raw"));
        mid[8200..8208].copy_from_slice(&(3u64 * 4096).to_be_bytes());
        mid[3 * 4096..4 * 4096].fill(b'M');
        std::fs::write(&mid_path, &mid).unwrap();

        // Use an absolute backing path without format extension to cover magic probing.
        let mut top = qcow2_with_backing(mid_path.to_str().unwrap(), None);
        top[8192..8200].copy_from_slice(&(3u64 * 4096).to_be_bytes());
        top[8200..8208].copy_from_slice(&1u64.to_be_bytes()); // zero cluster shadows mid
        top[3 * 4096..4 * 4096].fill(b'T');
        std::fs::write(&top_path, &top).unwrap();

        let q = Qcow2::open(&top_path).unwrap();
        let mut got = vec![0u8; 3 * 4096];
        q.read_exact_at(0, &mut got).unwrap();
        assert!(got[0..4096].iter().all(|&b| b == b'T'));
        assert!(got[4096..8192].iter().all(|&b| b == 0));
        assert!(got[8192..12288].iter().all(|&b| b == b'C'));
    }

    #[test]
    fn qcow2_reads_through_to_a_chd_backing() {
        let chd = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../origami-qemu/tests/fixtures/synthetic.chd");
        let dir = tempfile::TempDir::new().unwrap();
        let top = dir.path().join("top.qcow2");
        std::fs::write(&top, qcow2_with_backing(chd.to_str().unwrap(), Some("chd"))).unwrap();
        let (mut got, mut want) = ([0u8; 512], [0u8; 512]);
        Qcow2::open(&top)
            .unwrap()
            .read_exact_at(0, &mut got)
            .unwrap();
        ChdDev::open(&chd)
            .unwrap()
            .read_exact_at(0, &mut want)
            .unwrap();
        assert_eq!(got, want);
    }

    #[test]
    fn qcow2_rejects_backing_chain_cycle_and_missing() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("missing.qcow2");
        std::fs::write(&missing, qcow2_with_backing("nope.raw", None)).unwrap();
        assert!(Qcow2::open(&missing).is_err());

        let self_cycle = dir.path().join("self.qcow2");
        std::fs::write(&self_cycle, qcow2_with_backing("self.qcow2", None)).unwrap();
        assert!(Qcow2::open(&self_cycle).is_err());

        let a = dir.path().join("a.qcow2");
        let b = dir.path().join("b.qcow2");
        std::fs::write(&a, qcow2_with_backing("b.qcow2", Some("qcow2"))).unwrap();
        std::fs::write(&b, qcow2_with_backing("a.qcow2", Some("qcow2"))).unwrap();
        assert!(Qcow2::open(&a).is_err());

        let bad_fmt = dir.path().join("badfmt.qcow2");
        let dummy = dir.path().join("dummy.raw");
        std::fs::write(&dummy, b"data").unwrap();
        std::fs::write(&bad_fmt, qcow2_with_backing("dummy.raw", Some("vmdk"))).unwrap();
        assert!(Qcow2::open(&bad_fmt).is_err());

        let mut bad_ext = qcow2_with_backing("dummy.raw", None);
        bad_ext[104..108].copy_from_slice(&QCOW_EXT_BACKING_FORMAT.to_be_bytes());
        bad_ext[108..112].copy_from_slice(&u32::MAX.to_be_bytes());
        let bad_ext_path = dir.path().join("badext.qcow2");
        std::fs::write(&bad_ext_path, &bad_ext).unwrap();
        assert!(Qcow2::open(&bad_ext_path).is_err());
    }

    fn chd_header(patch: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut h = vec![0u8; 4096];
        h[0..8].copy_from_slice(b"MComprHD");
        h[8..12].copy_from_slice(&124u32.to_be_bytes());
        h[12..16].copy_from_slice(&5u32.to_be_bytes());
        h[32..40].copy_from_slice(&(1u64 << 20).to_be_bytes());
        h[40..48].copy_from_slice(&1024u64.to_be_bytes());
        h[56..60].copy_from_slice(&4096u32.to_be_bytes());
        patch(&mut h);
        h
    }

    #[test]
    fn a_chd_diff_reads_over_the_image_it_was_made_from() {
        let dir = tempfile::TempDir::new().unwrap();
        let uncompressed = |name: &str, sha1: u8, parent: u8, map: [u32; 2], data: u8| {
            let mut chd = chd_header(|h| h[32..40].copy_from_slice(&8192u64.to_be_bytes()));
            chd[60..64].copy_from_slice(&512u32.to_be_bytes());
            chd[84..104].fill(sha1);
            chd[104..124].fill(parent);
            chd[1024..1028].copy_from_slice(&map[0].to_be_bytes());
            chd[1028..1032].copy_from_slice(&map[1].to_be_bytes());
            chd.extend([data; 4096]);
            let path = dir.path().join(name);
            std::fs::write(&path, chd).unwrap();
            path
        };
        let base = uncompressed("base.chd", 1, 0, [1, 1], b'B');
        let diff = uncompressed("diff.chd", 2, 1, [0, 1], b'D');
        let (dev, size) = open_with_diff(&base, &diff).unwrap();
        let mut got = vec![0; size as usize];
        dev.read_exact_at(0, &mut got).unwrap();
        assert_eq!(got, [[b'B'; 4096], [b'D'; 4096]].concat());

        let other = uncompressed("other.chd", 3, 0, [1, 1], b'B');
        assert!(open_with_diff(&other, &diff).is_err());

        let over = dir.path().join("over.qcow2");
        std::fs::write(&over, qcow2_with_backing("base.chd", Some("chd"))).unwrap();
        let (dev, _) = open(&over).unwrap();
        dev.read_exact_at(0, &mut got[..1]).unwrap();
        assert_eq!(got[0], b'B');
    }

    #[test]
    fn hostile_chd_headers_are_refused_before_allocation() {
        type Patch = Box<dyn FnOnce(&mut Vec<u8>)>;
        let cases: [(&str, Patch); 7] = [
            (
                "logical u64::MAX",
                Box::new(|h| h[32..40].copy_from_slice(&u64::MAX.to_be_bytes())),
            ),
            ("zero hunk", Box::new(|h| h[56..60].fill(0))),
            (
                "hunk over 1 MiB",
                Box::new(|h| h[56..60].copy_from_slice(&(2u32 << 20).to_be_bytes())),
            ),
            (
                "too many hunks",
                Box::new(|h| h[32..40].copy_from_slice(&(1u64 << 40).to_be_bytes())),
            ),
            (
                "map outside file",
                Box::new(|h| h[40..48].copy_from_slice(&u64::MAX.to_be_bytes())),
            ),
            (
                "compressed map past end",
                Box::new(|h| {
                    h[16..20].copy_from_slice(b"zlib");
                    h[1024..1028].copy_from_slice(&u32::MAX.to_be_bytes());
                }),
            ),
            (
                "old version",
                Box::new(|h| h[12..16].copy_from_slice(&4u32.to_be_bytes())),
            ),
        ];
        for (what, patch) in cases {
            let img = chd_header(patch);
            assert!(with_file(&img, ChdDev::open).is_err(), "{what}");
        }
    }

    #[test]
    fn chd_panics_become_errors() {
        let r: io::Result<()> = guarded("test", || panic!("boom"));
        assert!(r.is_err());
    }
}
