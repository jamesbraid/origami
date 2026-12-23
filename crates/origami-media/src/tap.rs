use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_BLOCK_SIZE: usize = 10_240;

const TAR_BLOCK: usize = 512;
const SIMH_FILEMARK: u32 = 0x0000_0000;
const SIMH_EOD: u32 = 0xFFFF_FFFF;
const SIMH_META_BIT: u32 = 0x8000_0000;
const SIMH_GAP: u32 = 0xFFFF_FFFE;

/// Frame a tar byte stream into SIMH `.tap` records followed by filemark and EOD.
pub fn tar_to_tap<R: Read, W: Write>(mut tar: R, mut tap: W, block_size: usize) -> io::Result<()> {
    if block_size == 0 || (block_size as u64) >= (SIMH_META_BIT as u64) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("invalid SIMH tape block size: {block_size}"),
        ));
    }

    let mut buf = vec![0u8; block_size];
    loop {
        let n = read_full_or_eof(&mut tar, &mut buf)?;
        if n == 0 {
            break;
        }
        let len_le = (n as u32).to_le_bytes();
        tap.write_all(&len_le)?;
        tap.write_all(&buf[..n])?;
        if n % 2 == 1 {
            tap.write_all(&[0u8])?;
        }
        tap.write_all(&len_le)?;
    }

    tap.write_all(&SIMH_FILEMARK.to_le_bytes())?;
    tap.write_all(&SIMH_EOD.to_le_bytes())?;
    tap.flush()
}

/// Whether `path` can be a SIMH `.tap` image: blank, or opening with a tape
/// mark, an erase gap, end of medium, or a record framed by its length.
pub fn is_tap(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut word = [0u8; 4];
    match read_full_or_eof(&mut file, &mut word)? {
        0 => return Ok(true),
        4 => {}
        _ => return Ok(false),
    }
    let header = u32::from_le_bytes(word);
    if matches!(header, SIMH_FILEMARK | SIMH_EOD | SIMH_GAP) {
        return Ok(true);
    }
    // Only the error flag may be set above the 24-bit record length.
    if header & !SIMH_META_BIT > 0x00ff_ffff {
        return Ok(false);
    }
    let len = u64::from(header & 0x00ff_ffff);
    // Records of odd length are padded, though some writers leave it out.
    for trailer_at in [4 + len + len % 2, 4 + len] {
        file.seek(SeekFrom::Start(trailer_at))?;
        if read_full_or_eof(&mut file, &mut word)? == 4 && u32::from_le_bytes(word) == header {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Extract the first tape file from a SIMH `.tap` stream, validating record framing.
pub fn tap_to_tar<R: Read, W: Write>(mut tap: R, mut tar: W) -> io::Result<u64> {
    let mut total = 0u64;
    let mut hdr = [0u8; 4];
    let mut scratch = [0u8; 64 * 1024];

    loop {
        let got = read_full_or_eof(&mut tap, &mut hdr)?;
        if got == 0 {
            break;
        }
        if got < 4 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "truncated SIMH tap record header",
            ));
        }
        let rec_len = u32::from_le_bytes(hdr);
        if rec_len == SIMH_FILEMARK || rec_len == SIMH_EOD {
            break;
        }
        if rec_len & SIMH_META_BIT != 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("unsupported SIMH tap metadata/error marker: {rec_len:#010x}"),
            ));
        }

        let mut remaining = rec_len as u64;
        while remaining > 0 {
            let want = remaining.min(scratch.len() as u64) as usize;
            tap.read_exact(&mut scratch[..want])?;
            tar.write_all(&scratch[..want])?;
            remaining -= want as u64;
            total += want as u64;
        }

        if rec_len % 2 == 1 {
            let mut pad = [0u8; 1];
            tap.read_exact(&mut pad)?;
        }

        let mut trl = [0u8; 4];
        tap.read_exact(&mut trl)?;
        let trl_len = u32::from_le_bytes(trl);
        if trl_len != rec_len {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("mismatched SIMH tap record trailer: header {rec_len}, trailer {trl_len}"),
            ));
        }
    }

    tar.flush()?;
    Ok(total)
}

/// Pack a directory tree into a POSIX ustar tar archive without following symlinks.
pub fn pack_dir_to_tar<W: Write>(src: &Path, mut out: W) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("tar source is not a directory: {}", src.display()),
        ));
    }
    pack_dir_recursive(src, "", &mut out)?;
    // Two 512-byte zero blocks terminate a POSIX tar archive.
    let zeros = [0u8; TAR_BLOCK * 2];
    out.write_all(&zeros)?;
    out.flush()
}

fn pack_dir_recursive<W: Write>(dir: &Path, prefix: &str, out: &mut W) -> io::Result<()> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name().into_string().map_err(|os| {
            io::Error::new(
                ErrorKind::InvalidInput,
                format!("non-UTF-8 entry name in {}: {:?}", dir.display(), os),
            )
        })?;
        entries.push((name, item.path()));
    }
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    for (name, path) in entries {
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let meta = fs::symlink_metadata(&path)?;
        let ft = meta.file_type();
        if ft.is_dir() {
            let mode = file_perms(&meta, 0o755);
            let hdr = build_ustar_header(&format!("{rel}/"), mode, 0, b'5', "")?;
            out.write_all(&hdr)?;
            pack_dir_recursive(&path, &rel, out)?;
        } else if ft.is_file() {
            let mode = file_perms(&meta, 0o644);
            let size = meta.len();
            let hdr = build_ustar_header(&rel, mode, size, b'0', "")?;
            out.write_all(&hdr)?;
            let mut file = File::open(&path)?;
            let copied = io::copy(&mut file, out)?;
            if copied != size {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "file size changed while packing {}: expected {size}, read {copied}",
                        path.display()
                    ),
                ));
            }
            let rem = (copied as usize) % TAR_BLOCK;
            if rem != 0 {
                let pad = [0u8; TAR_BLOCK];
                out.write_all(&pad[..TAR_BLOCK - rem])?;
            }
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
            let hdr = build_ustar_header(&rel, 0o777, 0, b'2', &target)?;
            out.write_all(&hdr)?;
        } else {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("unsupported file type for tar: {}", path.display()),
            ));
        }
    }
    Ok(())
}

/// Extract a POSIX ustar tar archive into `dst`, rejecting path traversal and symlink parents.
pub fn unpack_tar_to_dir<R: Read>(mut tar: R, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    let mut header = [0u8; TAR_BLOCK];
    let mut dir_modes: Vec<(PathBuf, u32)> = Vec::new();
    let mut buf = [0u8; 64 * 1024];

    loop {
        let n = read_full_or_eof(&mut tar, &mut header)?;
        if n == 0 {
            break;
        }
        if n < TAR_BLOCK {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "truncated tar header block",
            ));
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }

        verify_tar_checksum(&header)?;
        let raw_path = extract_header_path(&header)?;
        let mode = parse_octal(&header[100..108])? as u32;
        let size = parse_octal(&header[124..136])?;
        let mut typeflag = header[156];
        if typeflag == 0 && raw_path.ends_with('/') {
            typeflag = b'5';
        } else if typeflag == 0 {
            typeflag = b'0';
        }

        let rel_path = sanitize_tar_path(&raw_path)?;
        let Some(rel_path) = rel_path else {
            skip_tar_payload(&mut tar, size, &mut buf)?;
            continue;
        };
        let target_path = ensure_safe_target(dst, &rel_path)?;

        match typeflag {
            b'5' => {
                fs::create_dir_all(&target_path)?;
                dir_modes.push((target_path, mode & 0o777));
                skip_tar_payload(&mut tar, size, &mut buf)?;
            }
            b'0' => {
                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                remove_existing_symlink(&target_path)?;
                let mut file = File::create(&target_path)?;
                let mut remaining = size;
                while remaining > 0 {
                    let want = remaining.min(buf.len() as u64) as usize;
                    tar.read_exact(&mut buf[..want])?;
                    file.write_all(&buf[..want])?;
                    remaining -= want as u64;
                }
                file.flush()?;
                skip_padding(&mut tar, size, &mut buf)?;
                set_perms(&target_path, mode & 0o777)?;
            }
            b'2' => {
                if let Some(parent) = target_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let link_target = read_cstr(&header[157..257])?;
                remove_existing_file_or_symlink(&target_path)?;
                create_symlink(&link_target, &target_path)?;
                skip_tar_payload(&mut tar, size, &mut buf)?;
            }
            other => {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("unsupported tar entry typeflag {other:#04x} for {raw_path:?}"),
                ));
            }
        }
    }

    // Apply directory modes bottom-up so read-only directories do not block extraction.
    dir_modes.sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));
    for (path, mode) in dir_modes {
        set_perms(&path, mode)?;
    }
    Ok(())
}

fn build_ustar_header(
    path: &str,
    mode: u32,
    size: u64,
    typeflag: u8,
    linkname: &str,
) -> io::Result<[u8; TAR_BLOCK]> {
    let mut hdr = [0u8; TAR_BLOCK];
    let (name, prefix) = split_ustar_path(path)?;
    hdr[..name.len()].copy_from_slice(name.as_bytes());
    if !prefix.is_empty() {
        hdr[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    }
    if linkname.len() > 100 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("ustar symlink target exceeds 100 bytes: {linkname:?}"),
        ));
    }
    hdr[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());

    write_octal(&mut hdr[100..108], (mode & 0o7777) as u64, 7)?;
    write_octal(&mut hdr[108..116], 0, 7)?;
    write_octal(&mut hdr[116..124], 0, 7)?;
    write_octal(&mut hdr[124..136], size, 11)?;
    write_octal(&mut hdr[136..148], 0, 11)?;
    hdr[148..156].fill(b' ');
    hdr[156] = typeflag;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");

    let sum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let chk = format!("{sum:06o}\0 ");
    hdr[148..156].copy_from_slice(chk.as_bytes());
    Ok(hdr)
}

fn split_ustar_path(path: &str) -> io::Result<(&str, &str)> {
    if path.len() <= 100 {
        return Ok((path, ""));
    }
    for (idx, b) in path.bytes().enumerate() {
        if b == b'/' && idx > 0 && idx <= 155 {
            let tail = &path[idx + 1..];
            if !tail.is_empty() && tail.len() <= 100 {
                return Ok((tail, &path[..idx]));
            }
        }
    }
    Err(io::Error::new(
        ErrorKind::InvalidInput,
        format!("path exceeds POSIX ustar limits: {path:?}"),
    ))
}

fn write_octal(dst: &mut [u8], val: u64, digits: usize) -> io::Result<()> {
    let s = format!("{val:0width$o}", width = digits);
    if s.len() > digits {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("value {val} does not fit in {digits} octal digits"),
        ));
    }
    dst[..digits].copy_from_slice(s.as_bytes());
    dst[digits] = 0;
    Ok(())
}

fn parse_octal(field: &[u8]) -> io::Result<u64> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let trimmed = std::str::from_utf8(&field[..end])
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "non-UTF-8 tar numeric field"))?
        .trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 8).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid octal field in tar header: {trimmed:?}"),
        )
    })
}

fn verify_tar_checksum(hdr: &[u8; TAR_BLOCK]) -> io::Result<()> {
    let expected = parse_octal(&hdr[148..156])?;
    let mut unsigned_sum = 0u64;
    for (i, &b) in hdr.iter().enumerate() {
        unsigned_sum += if (148..156).contains(&i) {
            u64::from(b' ')
        } else {
            u64::from(b)
        };
    }
    if unsigned_sum != expected {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("tar header checksum mismatch: expected {expected:#o}, got {unsigned_sum:#o}"),
        ));
    }
    Ok(())
}

fn read_cstr(field: &[u8]) -> io::Result<String> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8(field[..end].to_vec())
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "non-UTF-8 string in tar header"))
}

fn extract_header_path(hdr: &[u8; TAR_BLOCK]) -> io::Result<String> {
    let name = read_cstr(&hdr[..100])?;
    let prefix = if hdr[257..262] == *b"ustar" {
        read_cstr(&hdr[345..500])?
    } else {
        String::new()
    };
    if prefix.is_empty() {
        Ok(name)
    } else {
        Ok(format!("{prefix}/{name}"))
    }
}

fn sanitize_tar_path(raw: &str) -> io::Result<Option<PathBuf>> {
    if raw.is_empty() || raw.contains('\0') || raw.starts_with('/') || raw.contains('\\') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("unsafe tar entry path: {raw:?}"),
        ));
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("tar path traversal rejected: {raw:?}"),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Ok(None);
    }
    Ok(Some(clean))
}

fn ensure_safe_target(dst: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut cur = dst.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        cur.push(comp);
        if idx + 1 < comps.len() {
            // Reject intermediate symlinks so archive entries cannot write outside `dst`.
            if let Ok(meta) = fs::symlink_metadata(&cur) {
                if meta.file_type().is_symlink() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("tar entry traverses symlink component: {}", rel.display()),
                    ));
                }
            }
        }
    }
    Ok(cur)
}

fn remove_existing_symlink(path: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn remove_existing_file_or_symlink(path: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_file() || meta.file_type().is_symlink() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn skip_tar_payload<R: Read>(tar: &mut R, size: u64, buf: &mut [u8]) -> io::Result<()> {
    let mut remaining = size;
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        tar.read_exact(&mut buf[..want])?;
        remaining -= want as u64;
    }
    skip_padding(tar, size, buf)
}

fn skip_padding<R: Read>(tar: &mut R, size: u64, buf: &mut [u8]) -> io::Result<()> {
    let rem = (size as usize) % TAR_BLOCK;
    if rem != 0 {
        let pad = TAR_BLOCK - rem;
        tar.read_exact(&mut buf[..pad])?;
    }
    Ok(())
}

fn read_full_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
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

#[cfg(unix)]
fn set_perms(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_perms(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn create_symlink(target: &str, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(not(unix))]
fn create_symlink(_target: &str, path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        format!(
            "symlinks are not supported on this platform: {}",
            path.display()
        ),
    ))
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
                .join(format!("tap-{label}-{}-{n}", std::process::id()));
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

    fn make_raw_tar_with_entry(name: &str, typeflag: u8, payload: &[u8]) -> Vec<u8> {
        let hdr = build_ustar_header(name, 0o644, payload.len() as u64, typeflag, "").unwrap();
        let mut out = Vec::new();
        out.extend_from_slice(&hdr);
        out.extend_from_slice(payload);
        let rem = payload.len() % TAR_BLOCK;
        if rem != 0 {
            out.resize(out.len() + (TAR_BLOCK - rem), 0);
        }
        out.resize(out.len() + TAR_BLOCK * 2, 0);
        out
    }

    #[test]
    fn round_trip_dir_tar_tap_tar_dir() {
        let tmp = TempDir::new("roundtrip");
        let src = tmp.0.join("src");
        let dst = tmp.0.join("dst");
        fs::create_dir_all(src.join("a/b/c")).unwrap();
        fs::write(src.join("readme.txt"), b"hello tape\n").unwrap();
        fs::write(src.join("run.sh"), b"#!/bin/sh\nexit 0\n").unwrap();
        let big: Vec<u8> = (0..25_000usize)
            .map(|i| (i.wrapping_mul(73) ^ (i >> 3)) as u8)
            .collect();
        fs::write(src.join("a/b/c/big.bin"), &big).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            fs::set_permissions(src.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
            symlink("../../readme.txt", src.join("a/b/link")).unwrap();
        }

        let mut tar_bytes = Vec::new();
        pack_dir_to_tar(&src, &mut tar_bytes).unwrap();
        assert_eq!(tar_bytes.len() % TAR_BLOCK, 0);

        let mut tap_bytes = Vec::new();
        tar_to_tap(Cursor::new(&tar_bytes), &mut tap_bytes, DEFAULT_BLOCK_SIZE).unwrap();
        assert!(tap_bytes.ends_with(&[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]));

        let mut recovered_tar = Vec::new();
        let n = tap_to_tar(Cursor::new(&tap_bytes), &mut recovered_tar).unwrap();
        assert_eq!(n as usize, tar_bytes.len());
        assert_eq!(recovered_tar, tar_bytes);

        unpack_tar_to_dir(Cursor::new(&recovered_tar), &dst).unwrap();
        assert_eq!(fs::read(dst.join("readme.txt")).unwrap(), b"hello tape\n");
        assert_eq!(fs::read(dst.join("a/b/c/big.bin")).unwrap(), big);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dst.join("run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o755);
            assert_eq!(
                fs::read_link(dst.join("a/b/link")).unwrap(),
                PathBuf::from("../../readme.txt")
            );
        }

        // Cross-check generated tar against host tar if available.
        if Command::new("tar").arg("--version").output().is_ok() {
            let tar_path = tmp.0.join("out.tar");
            fs::write(&tar_path, &tar_bytes).unwrap();
            let list = Command::new("tar")
                .args(["-tf"])
                .arg(&tar_path)
                .output()
                .unwrap();
            assert!(
                list.status.success(),
                "{}",
                String::from_utf8_lossy(&list.stderr)
            );
            let text = String::from_utf8_lossy(&list.stdout);
            assert!(text.contains("readme.txt"));
            assert!(text.contains("a/b/c/big.bin"));
        }
    }

    #[test]
    fn tap_handles_odd_record_padding_and_stops_at_filemark() {
        let payload = b"12345";
        let mut tap = Vec::new();
        tar_to_tap(Cursor::new(payload), &mut tap, 3).unwrap();
        // Record 1: [3][b"123"][0][3], Record 2: [2][b"45"][2], FM, EOD.
        assert_eq!(
            tap,
            vec![
                3, 0, 0, 0, b'1', b'2', b'3', 0, 3, 0, 0, 0, 2, 0, 0, 0, b'4', b'5', 2, 0, 0, 0, 0,
                0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
            ]
        );
        // Append a second tape file after the filemark; tap_to_tar must stop at the first filemark.
        tap.extend_from_slice(&[2, 0, 0, 0, b'X', b'Y', 2, 0, 0, 0]);
        let mut out = Vec::new();
        let n = tap_to_tar(Cursor::new(&tap), &mut out).unwrap();
        assert_eq!(n, 5);
        assert_eq!(out, payload);
    }

    #[test]
    fn tap_rejects_mismatched_trailer() {
        let bad_tap = vec![4, 0, 0, 0, b'a', b'b', b'c', b'd', 5, 0, 0, 0];
        let mut out = Vec::new();
        let err = tap_to_tar(Cursor::new(&bad_tap), &mut out).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("mismatched"));
    }

    #[test]
    fn unpack_rejects_traversal_and_absolute_paths() {
        let tmp = TempDir::new("traversal");
        let dst = tmp.0.join("out");

        for bad in ["../escape", "sub/../../escape", "/abs/path", "foo\\bar"] {
            let tar = make_raw_tar_with_entry(bad, b'0', b"evil");
            let err = unpack_tar_to_dir(Cursor::new(&tar), &dst).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::InvalidInput, "should reject {bad:?}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn unpack_rejects_symlink_parent_traversal() {
        let tmp = TempDir::new("symparent");
        let dst = tmp.0.join("out");
        let outside = tmp.0.join("outside");
        fs::create_dir_all(&outside).unwrap();

        let mut tar = Vec::new();
        let link_hdr = build_ustar_header("escape", 0o777, 0, b'2', "../outside").unwrap();
        tar.extend_from_slice(&link_hdr);
        let file_hdr = build_ustar_header("escape/pwned", 0o644, 4, b'0', "").unwrap();
        tar.extend_from_slice(&file_hdr);
        tar.extend_from_slice(b"oops");
        tar.resize(tar.len() + (TAR_BLOCK - 4), 0);
        tar.resize(tar.len() + TAR_BLOCK * 2, 0);

        let err = unpack_tar_to_dir(Cursor::new(&tar), &dst).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
        assert!(!outside.join("pwned").exists());
    }
}
