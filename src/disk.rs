use disk_detect::image;
use disk_rofs::FileType;
use origami_machine::Result;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

/// Resolves an image path or machine directory to the disk image file to inspect.
/// For a machine directory, selects the first `disk` drive and prefers its active
/// `state/overlays/<hash>/disk.qcow2` overlay when present.
pub fn resolve_image(target: &Path) -> Result<PathBuf> {
    if target.is_dir() && target.join("machine.toml").is_file() {
        let file = origami_machine::read_machine(target)?;
        let drive = file
            .drive
            .iter()
            .find(|d| d.kind == "disk")
            .ok_or_else(|| format!("no disk drive configured in {}", target.display()))?;
        let base = origami_machine::resolve(target, &drive.image);
        if drive.overlay {
            if let Some(overlay) = find_overlay(target, &base, drive.bus, drive.target) {
                return Ok(overlay);
            }
        }
        return Ok(base);
    }
    Ok(target.to_path_buf())
}

fn find_overlay(machine: &Path, base: &Path, bus: u32, target: u32) -> Option<PathBuf> {
    let root = machine.join("state/overlays");
    let key = format!("{bus}:{target}");
    let direct = root
        .join(origami_machine::sha256_hex(key.as_bytes()))
        .join("disk.qcow2");
    if direct.is_file() {
        return Some(direct);
    }
    // CHD overlays hash the drive identity including its name/base path.
    #[cfg(unix)]
    {
        let entries = std::fs::read_dir(&root).ok()?;
        for entry in entries.flatten() {
            let dir = entry.path();
            let disk = dir.join("disk.qcow2");
            let meta = dir.join("base.json");
            if !disk.is_file() || !meta.is_file() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&meta) else {
                continue;
            };
            let Ok(identity) =
                serde_json::from_slice::<origami_machine::protected_media::BaseIdentity>(&bytes)
            else {
                continue;
            };
            if identity.matches(base).unwrap_or(false) {
                return Some(disk);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (&root, base);
    None
}

pub fn info(target: &Path) -> Result<(Value, String)> {
    let path = resolve_image(target)?;
    let (dev, img) = image::open_with_info(&path)?;
    let table = disk_detect::partition_table(&dev, img.size);
    let detected = disk_detect::detect(&dev, img.size);
    let backing_chain: Vec<String> = img
        .backing_chain
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let partitions: Vec<Value> = table
        .partitions
        .iter()
        .map(|p| {
            json!({
                "slot": p.slot,
                "kind": p.kind,
                "start": p.start,
                "len": p.len,
                "fs": p.fs,
            })
        })
        .collect();
    let os = detected.to_string();
    // Always said for IRIX: people take a missing line to mean the greeter is fine.
    let login = os.starts_with("IRIX").then(|| {
        let (vols, _) = disk_detect::mount_any(&dev, img.size)
            .map_err(|e| format!("cannot read the filesystem: {e}"))?;
        let exists = |path: &str| vols.resolve(path).is_ok();
        let flag = |name: &str| {
            let path = format!("/etc/config/{name}");
            let mut text = Vec::new();
            if exists(&path) {
                vols.copy_file(&path, &mut text)
                    .map_err(|e| format!("cannot read {path}: {e}"))?;
            }
            Ok::<_, String>(text.trim_ascii() == b"on")
        };
        Ok::<_, String>(login_screen(
            exists("/usr/bin/X11/xdm"),
            // /usr/bin/X11/X refuses to run with this off, whatever starts xdm.
            flag("windowsystem")?,
            exists("/usr/Cadmin/bin/clogin"),
            flag("visuallogin")?,
        ))
    });
    let login = login.map(|found| found.unwrap_or_else(|why| format!("unknown ({why})")));
    let mut val = json!({
        "path": path.display().to_string(),
        "format": img.format.to_string(),
        "size": img.size,
        "backing_chain": backing_chain,
        "partition_table": table.kind,
        "partitions": partitions,
        "os": os,
    });
    let mut text = format!(
        "path: {}\nformat: {}\nsize: {} bytes\npartition table: {}\nos: {}\n",
        path.display(),
        img.format,
        img.size,
        table.kind,
        os
    );
    if let Some(login) = login {
        val["login_screen"] = json!(&login);
        text.push_str(&format!("login screen: {login}\n"));
    }
    if !backing_chain.is_empty() {
        text.push_str("backing chain:\n");
        for b in &backing_chain {
            text.push_str(&format!("  - {b}\n"));
        }
    }
    if !table.partitions.is_empty() {
        text.push_str("partitions:\n");
        for p in &table.partitions {
            let slot = p.slot.map_or_else(|| "-".to_owned(), |s| s.to_string());
            let fs = p.fs.as_deref().unwrap_or("-");
            text.push_str(&format!(
                "  slot {slot}: {} start={} len={} fs={fs}\n",
                p.kind, p.start, p.len
            ));
        }
    }
    Ok((val, text))
}

/// What an IRIX disk puts up to log in. Its Xlogin script needs both clogin
/// and the visuallogin flag, or leaves the plain xdm login up.
fn login_screen(xdm: bool, starts: bool, clogin: bool, visuallogin: bool) -> String {
    if !xdm {
        return "none (X is not installed: no /usr/bin/X11/xdm)".into();
    }
    let greeter = match (clogin, visuallogin) {
        (false, _) => "plain xdm (no /usr/Cadmin/bin/clogin: desktop not fully installed)",
        (_, false) => "plain xdm (visuallogin is off)",
        _ => "clogin",
    };
    if starts {
        greeter.into()
    } else {
        format!("none (windowsystem is off; turned on it would show {greeter})")
    }
}

pub fn ls(target: &Path, guest_path: &str) -> Result<(Value, String)> {
    let path = resolve_image(target)?;
    let (dev, size) = image::open(&path)?;
    let (vols, _) = disk_detect::mount_any(&dev, size)?;
    let abs = vols.resolve(guest_path)?;
    let st = vols.stat(&abs)?;
    if st.file_type != FileType::Dir {
        let name = abs.rsplit('/').next().unwrap_or(&abs);
        let val = json!({
            "path": abs,
            "entries": [{
                "name": name,
                "type": kind_str(st.file_type),
                "size": st.size,
            }],
        });
        let text = format!("{} {:>10} {}\n", kind_char(st.file_type), st.size, name);
        return Ok((val, text));
    }
    let mut entries = vols.read_dir(&abs)?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut rows = Vec::with_capacity(entries.len());
    let mut text = String::new();
    for entry in entries {
        let child = if abs == "/" {
            format!("/{}", entry.name)
        } else {
            format!("{abs}/{}", entry.name)
        };
        let size = vols
            .stat(&child)
            .ok()
            .filter(|s| s.file_type == FileType::File)
            .map(|s| s.size);
        rows.push(json!({
            "name": entry.name,
            "type": kind_str(entry.file_type),
            "size": size,
        }));
        match size {
            Some(sz) => text.push_str(&format!(
                "{} {:>10} {}\n",
                kind_char(entry.file_type),
                sz,
                entry.name
            )),
            None => text.push_str(&format!(
                "{} {:>10} {}\n",
                kind_char(entry.file_type),
                "-",
                entry.name
            )),
        }
    }
    Ok((json!({ "path": abs, "entries": rows }), text))
}

pub fn cat(target: &Path, guest_path: &str) -> Result<()> {
    let path = resolve_image(target)?;
    let (dev, size) = image::open(&path)?;
    let (vols, _) = disk_detect::mount_any(&dev, size)?;
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    vols.copy_file(guest_path, &mut out)?;
    out.flush()?;
    Ok(())
}

pub fn get(target: &Path, guest_path: &str, dest: &Path) -> Result<(Value, String)> {
    let path = resolve_image(target)?;
    let (dev, size) = image::open(&path)?;
    let (vols, _) = disk_detect::mount_any(&dev, size)?;
    let file = File::create(dest)?;
    let mut out = BufWriter::new(file);
    let bytes = vols.copy_file(guest_path, &mut out)?;
    out.flush()?;
    let val = json!({
        "source": path.display().to_string(),
        "guest_path": guest_path,
        "dest": dest.display().to_string(),
        "bytes": bytes,
    });
    let text = format!("{guest_path} -> {} ({bytes} bytes)\n", dest.display());
    Ok((val, text))
}

fn kind_char(t: FileType) -> char {
    match t {
        FileType::Dir => 'd',
        FileType::Symlink => 'l',
        FileType::File => '-',
        FileType::Other => '?',
    }
}

fn kind_str(t: FileType) -> &'static str {
    match t {
        FileType::Dir => "dir",
        FileType::Symlink => "symlink",
        FileType::File => "file",
        FileType::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Builds a minimal v3 qcow2 overlay pointing at `backing_name` with all
    /// clusters unallocated so reads fall straight through to the backing file.
    fn qcow2_overlay(backing_name: &str, virtual_size: u64) -> Vec<u8> {
        let mut img = vec![0u8; 4 * 4096];
        img[0..4].copy_from_slice(b"QFI\xfb");
        img[4..8].copy_from_slice(&3u32.to_be_bytes());
        img[20..24].copy_from_slice(&12u32.to_be_bytes());
        img[24..32].copy_from_slice(&virtual_size.to_be_bytes());
        img[36..40].copy_from_slice(&1u32.to_be_bytes());
        img[40..48].copy_from_slice(&4096u64.to_be_bytes());
        img[100..104].copy_from_slice(&104u32.to_be_bytes());
        let backing_off = 112usize;
        img[8..16].copy_from_slice(&(backing_off as u64).to_be_bytes());
        img[16..20].copy_from_slice(&(backing_name.len() as u32).to_be_bytes());
        img[backing_off..backing_off + backing_name.len()].copy_from_slice(backing_name.as_bytes());
        img
    }

    #[test]
    fn info_ls_cat_get_work_on_raw_and_qcow2_backing_chain() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/machines/disk-irix-6.5.30.img");
        if !fixture.is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let raw_size = std::fs::metadata(&fixture).unwrap().len();
        let overlay = dir.path().join("overlay.qcow2");
        let mut f = File::create(&overlay).unwrap();
        f.write_all(&qcow2_overlay(fixture.to_str().unwrap(), raw_size))
            .unwrap();
        drop(f);

        let (raw_info, _) = info(&fixture).unwrap();
        assert_eq!(raw_info["format"], "raw");
        assert!(raw_info["os"].as_str().unwrap().contains("IRIX"));

        let (ov_info, ov_text) = info(&overlay).unwrap();
        assert_eq!(ov_info["format"], "qcow2");
        assert_eq!(ov_info["backing_chain"].as_array().unwrap().len(), 1);
        assert!(ov_text.contains("backing chain:"));

        let (ov_ls, _) = ls(&overlay, "/").unwrap();
        let names: Vec<&str> = ov_ls["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert!(names.contains(&"unix"), "entries: {names:?}");

        let dest = dir.path().join("unix.out");
        let (got, _) = get(&overlay, "/unix", &dest).unwrap();
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(got["bytes"].as_u64().unwrap() as usize, bytes.len());
        assert!(bytes.windows(12).any(|w| w == b"IRIX Release"));
    }

    #[test]
    fn every_irix_disk_gets_a_plain_login_screen_answer() {
        assert_eq!(login_screen(true, true, true, true), "clogin");
        assert!(login_screen(true, true, false, true).contains("no /usr/Cadmin"));
        assert!(login_screen(true, true, true, false).contains("visuallogin"));
        let off = login_screen(true, false, true, true);
        assert!(off.starts_with("none (windowsystem is off"), "{off}");
        assert!(login_screen(false, false, false, false).contains("X is not installed"));
    }

    #[test]
    fn resolve_image_prefers_active_overlay_for_machine_dir() {
        let dir = tempfile::tempdir().unwrap();
        let disks = dir.path().join("disks");
        std::fs::create_dir_all(&disks).unwrap();
        let base = disks.join("os.raw");
        std::fs::write(&base, b"base").unwrap();
        let toml = "format = 5\n[engine]\nid = \"qemu\"\n[machine]\nmodel = \"origin200\"\nnodes = 1\ncpus_per_node = 1\nmemory_per_node = \"64MiB\"\n[[drive]]\nname = \"disk0\"\ntype = \"disk\"\nbus = 0\ntarget = 1\nimage = \"disks/os.raw\"\noverlay = true\n";
        std::fs::write(dir.path().join("machine.toml"), toml).unwrap();
        assert_eq!(resolve_image(dir.path()).unwrap(), base);

        let hash = origami_machine::sha256_hex(b"0:1");
        let overlay = dir
            .path()
            .join("state/overlays")
            .join(hash)
            .join("disk.qcow2");
        std::fs::create_dir_all(overlay.parent().unwrap()).unwrap();
        std::fs::write(&overlay, b"ov").unwrap();
        assert_eq!(resolve_image(dir.path()).unwrap(), overlay);
    }
}
