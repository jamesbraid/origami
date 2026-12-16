//! `cargo xtask dist --app --platform android-arm64`: the APK, from the pinned QEMU
//! archive, the NDK-built runner and JNI library, and the Gradle project in apps/android.

use crate::archive::{self, Result};
use crate::lock::{Lock, QEMU_ANDROID_PLATFORM};
use crate::{app, cargo, notices, root, run, target_dir};
use goblin::elf::{header, program_header, section_header, sym, Elf};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const TRIPLE: &str = "aarch64-linux-android";
pub const NDK: &str = "28.2.13676358";
pub const BUILD_TOOLS: &str = "37.0.0";
const MIN_API: u32 = 30;
const PAGE: u64 = 16384;
const APP_ID: &str = "fans.irix.origami";
/// The debug variant's package, so it installs beside a release.
const DEBUG_APP_ID: &str = "fans.irix.origami.debug";
/// SHA-256 of the certificate in apps/android/debug.keystore, the public key every debug build is
/// signed with.
const DEBUG_CERT_SHA256: &str = "74d45111c38df1856efece34f461da59929c10262c79feb42f542ccfeacddae0";
const LIBS: &str = "lib/arm64-v8a";

/// Every native library a release APK carries, and which of them Android
/// starts as programs rather than loads.
const NATIVE: [(&str, bool); 7] = [
    ("libc++_shared.so", false),
    ("libjnidispatch.so", false),
    ("liborigami_ffi.so", false),
    ("liborigami.so", true),
    ("libqemu-system-mips64.so", true),
    ("libqemu-img.so", true),
    ("libqemu-sgi-machine-init.so", true),
];

/// Libraries a Maven dependency may add to the APK: Compose's path library.
const DEPENDENCY_LIBS: [&str; 1] = ["libandroidx.graphics.path.so"];

/// Where each file of the QEMU archive goes in the APK.
const QEMU_FILES: [(&str, &str); 5] = [
    (
        "bin/qemu-system-mips64",
        "lib/arm64-v8a/libqemu-system-mips64.so",
    ),
    ("bin/qemu-img", "lib/arm64-v8a/libqemu-img.so"),
    (
        "bin/qemu-sgi-machine-init",
        "lib/arm64-v8a/libqemu-sgi-machine-init.so",
    ),
    ("lib/libc++_shared.so", "lib/arm64-v8a/libc++_shared.so"),
    (
        "android-build-receipt.json",
        "assets/qemu/android-build-receipt.json",
    ),
];
const PROVENANCE: &str = "assets/qemu/release.json";

/// A version's numbers: `X.Y.Z`, an `-rcN` prerelease, and whether it is a
/// build after that tag (`-3-gabc1234`, `-dirty`).
fn parse_version(version: &str) -> Option<(u32, u32, u32, Option<u32>, bool)> {
    let mut parts = version.split('-').peekable();
    let numbers: Vec<u32> = parts
        .next()?
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let [major, minor, patch] = numbers[..] else {
        return None;
    };
    let rc = match parts.peek().and_then(|p| p.strip_prefix("rc")) {
        Some(n) => {
            parts.next();
            Some(n.parse().ok()?)
        }
        None => None,
    };
    let rest: Vec<&str> = parts.collect();
    let hash = |p: &str| {
        p.len() > 1 && p.starts_with('g') && p[1..].bytes().all(|b| b.is_ascii_hexdigit())
    };
    let after = match rest[..] {
        [] => false,
        ["dirty"] => true,
        [n, g] | [n, g, "dirty"] if n.parse::<u32>().is_ok() && hash(g) => true,
        _ => return None,
    };
    Some((major, minor, patch, rc, after))
}

/// `X.Y.Z` or `X.Y.Z-rcN`, the versions v* tags name, as opposed to a
/// build after one.
pub fn is_release(version: &str) -> bool {
    parse_version(version).is_some_and(|v| !v.4)
}

pub fn not_a_tag(version: &str) -> String {
    if version == "unknown" || version.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!(
            "no v* tag is reachable from this checkout (git describe gave {version}); \
             run `git fetch --tags`, and `git fetch --unshallow` in a shallow clone"
        )
    } else {
        format!("{version} is not X.Y.Z or X.Y.Z-rcN; build from a checkout with its v* tags")
    }
}

/// major·10⁶ + minor·10⁴ + patch·100, plus N for `-rcN` or 99 for the release,
/// so codes rise through candidates to the release; a build after a tag takes its code.
pub fn version_code(version: &str) -> Result<u32> {
    let (major, minor, patch, rc, _) = parse_version(version).ok_or_else(|| not_a_tag(version))?;
    let slot = rc.unwrap_or(99);
    if major > 2000 || minor > 99 || patch > 99 || !(1..=99).contains(&slot) || rc == Some(99) {
        return Err(format!("{version} has no Android versionCode").into());
    }
    Ok(major * 1_000_000 + minor * 10_000 + patch * 100 + slot)
}

fn env_dir(names: &[&str]) -> Result<PathBuf> {
    names
        .iter()
        .find_map(std::env::var_os)
        .map(PathBuf::from)
        .ok_or_else(|| format!("set {} to the Android SDK", names.join(" or ")).into())
}

/// Where sdkmanager puts the pinned build tools and NDK under `sdk`.
pub fn build_tools_dir(sdk: &Path) -> PathBuf {
    sdk.join("build-tools").join(BUILD_TOOLS)
}

pub fn ndk_dir(sdk: &Path) -> PathBuf {
    sdk.join("ndk").join(NDK)
}

pub fn build_tools() -> Result<PathBuf> {
    let dir = build_tools_dir(&env_dir(&["ANDROID_HOME", "ANDROID_SDK_ROOT"])?);
    if !dir.join("aapt2").is_file() {
        return Err(format!(
            "{} has no aapt2; run cargo xtask setup android",
            dir.display()
        )
        .into());
    }
    Ok(dir)
}

fn ndk() -> Result<PathBuf> {
    let dir = ndk_dir(&env_dir(&["ANDROID_HOME", "ANDROID_SDK_ROOT"])?);
    let llvm = dir.join("toolchains/llvm/prebuilt/linux-x86_64");
    if !llvm.is_dir() {
        return Err(format!(
            "no NDK {NDK} at {}; run cargo xtask setup android",
            dir.display()
        )
        .into());
    }
    Ok(llvm)
}

/// The QEMU archive's files, keyed by their path in the APK, after checking
/// them against its build receipt.
pub struct Qemu {
    pub sha256: String,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Qemu {
    /// The pinned archive, or `archive` (a local QEMU build) in its place.
    pub fn pinned(archive: Option<&Path>) -> Result<Qemu> {
        let file = match archive {
            Some(path) => path.to_path_buf(),
            None => {
                let lock = Lock::read(&root().join("runtime.lock"))?;
                let asset = lock.qemu.platforms.get(QEMU_ANDROID_PLATFORM).ok_or(
                    "runtime.lock pins no android-arm64 QEMU archive; \
                     `cargo xtask bump qemu TAG` adds it from a release that publishes one",
                )?;
                archive::fetch(
                    &asset.url,
                    &asset.sha256,
                    &target_dir().join("runtime/downloads"),
                )?
            }
        };
        Qemu::read(&fs::read(&file)?)
    }

    pub fn read(bytes: &[u8]) -> Result<Qemu> {
        let mut files = BTreeMap::new();
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        for entry in tar.entries()? {
            let mut entry = entry?;
            let name = entry
                .path()?
                .to_string_lossy()
                .trim_start_matches("./")
                .to_string();
            let target = match QEMU_FILES.iter().find(|(from, _)| *from == name) {
                Some((_, to)) => to.to_string(),
                None => match name.strip_prefix("licenses/") {
                    Some(file) if !file.is_empty() && !file.contains('/') => {
                        format!("assets/qemu/licenses/{file}")
                    }
                    _ => continue,
                },
            };
            if !entry.header().entry_type().is_file() || entry.size() == 0 {
                return Err(format!("the Android QEMU archive's {name} is not a file").into());
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            if files.insert(target, data).is_some() {
                return Err(format!("the Android QEMU archive has {name} twice").into());
            }
        }
        let qemu = Qemu {
            sha256: archive::sha256_hex(bytes),
            files,
        };
        for (from, to) in QEMU_FILES {
            if !qemu.files.contains_key(to) {
                return Err(format!("the Android QEMU archive has no {from}").into());
            }
        }
        if !qemu.files.contains_key("assets/qemu/licenses/qemu.COPYING") {
            return Err("the Android QEMU archive has no licenses/qemu.COPYING".into());
        }
        qemu.check_receipt()?;
        Ok(qemu)
    }

    /// The receipt names a clean CHD build with assembly coroutines and the
    /// archive's program hashes, and the emulator defines the coroutine switch.
    fn check_receipt(&self) -> Result<()> {
        let receipt: serde_json::Value =
            serde_json::from_slice(&self.files["assets/qemu/android-build-receipt.json"])?;
        let commit = receipt["qemu_commit"].as_str().unwrap_or_default();
        let configure: Vec<&str> = receipt["configure"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .collect();
        if commit.len() != 40
            || !commit.bytes().all(|b| b.is_ascii_hexdigit())
            || receipt["dirty"] != false
            || receipt["triplet"] != "arm64-android"
            || !configure.contains(&"--with-coroutine=asm")
            || !configure.contains(&"--enable-chd")
        {
            return Err(
                "the Android QEMU build receipt is not a clean CHD build with assembly coroutines"
                    .into(),
            );
        }
        for (program, key) in [
            ("libqemu-system-mips64.so", "qemu-system-mips64"),
            ("libqemu-img.so", "qemu-img"),
            (
                "libqemu-sgi-machine-init.so",
                "tools/sgi/qemu-sgi-machine-init",
            ),
        ] {
            let actual = archive::sha256_hex(&self.files[&format!("{LIBS}/{program}")]);
            if receipt["programs"][key]["stripped_sha256"] != actual.as_str() {
                return Err(format!(
                    "the Android QEMU build receipt differs from the archive's {key}"
                )
                .into());
            }
        }
        coroutine_switch(&self.files[&format!("{LIBS}/libqemu-system-mips64.so")])
    }

    /// `assets/qemu/release.json`: which archive the APK's QEMU files came
    /// from, which the app checks has not changed under a running machine.
    pub fn provenance(&self) -> Vec<u8> {
        let files: BTreeMap<&str, String> = self
            .files
            .iter()
            .map(|(name, data)| (name.as_str(), archive::sha256_hex(data)))
            .collect();
        let record = serde_json::json!({ "archive_sha256": self.sha256, "files": files });
        format!("{record}\n").into_bytes()
    }
}

fn coroutine_switch(image: &[u8]) -> Result<()> {
    let elf = Elf::parse(image)?;
    let defined = |table: &goblin::elf::Symtab, names: &goblin::strtab::Strtab| {
        table.iter().any(|s| {
            s.st_type() == sym::STT_FUNC
                && s.st_size > 0
                && names.get_at(s.st_name) == Some("coroutine_asm_switch")
                && elf.section_headers.get(s.st_shndx).is_some_and(|h| {
                    h.sh_flags & u64::from(section_header::SHF_EXECINSTR) != 0
                        && h.sh_addr <= s.st_value
                        && s.st_value + s.st_size <= h.sh_addr + h.sh_size
                })
        })
    };
    if defined(&elf.syms, &elf.strtab) || defined(&elf.dynsyms, &elf.dynstrtab) {
        Ok(())
    } else {
        Err("the Android QEMU executable defines no coroutine_asm_switch".into())
    }
}

/// Fails unless Android can load `name` from the app's library directory on
/// 16 KiB pages; with `sysroot`, its needed libraries must be bundled or in it.
pub fn check_elf(name: &str, image: &[u8], sysroot: Option<&Path>) -> Result<()> {
    let bad = |what: &str| -> Result<()> { Err(format!("{name}: {what}").into()) };
    let elf = Elf::parse(image).map_err(|e| format!("{name}: {e}"))?;
    if !elf.is_64 || !elf.little_endian || elf.header.e_machine != header::EM_AARCH64 {
        return bad("expected AArch64 ELF64");
    }
    if elf.header.e_type != header::ET_DYN {
        return bad("expected a position-independent ELF");
    }
    let loads: Vec<_> = elf
        .program_headers
        .iter()
        .filter(|p| p.p_type == program_header::PT_LOAD)
        .collect();
    if loads.is_empty()
        || loads.iter().any(|p| {
            p.p_align < PAGE
                || !p.p_align.is_power_of_two()
                || p.p_vaddr.wrapping_sub(p.p_offset) % p.p_align != 0
                || p.p_filesz > p.p_memsz
                || p.p_offset + p.p_filesz > image.len() as u64
        })
    {
        return bad("LOAD segments must support 16 KiB pages");
    }
    let program = NATIVE.iter().any(|(n, program)| *n == name && *program);
    if program && elf.interpreter != Some("/system/bin/linker64") {
        return bad("expected the Android interpreter");
    }
    for path in elf.runpaths.iter().chain(&elf.rpaths) {
        if path.split(':').any(|dir| dir.starts_with('/')) {
            return bad(&format!("absolute library search path {path}"));
        }
    }
    if let Some(sysroot) = sysroot {
        for needed in &elf.libraries {
            if *needed != "libc++_shared.so" && !sysroot.join(needed).is_file() {
                return bad(&format!(
                    "{needed} is neither bundled nor in the API {MIN_API} NDK"
                ));
            }
        }
    }
    Ok(())
}

/// The JNI library and the runner are built separately: in one build Iris's
/// native-activity glue reaches the JNI library, which then needs `android_main`.
fn check_jni(image: &[u8]) -> Result<()> {
    let elf = Elf::parse(image)?;
    let undefined = elf.dynsyms.iter().any(|s| {
        s.st_shndx == section_header::SHN_UNDEF as usize
            && elf.dynstrtab.get_at(s.st_name) == Some("android_main")
    });
    if undefined {
        return Err("liborigami_ffi.so needs android_main; build it apart from the runner".into());
    }
    Ok(())
}

/// The display's forced import fault, built only with origami-ffi's
/// `android-test-hooks`, must never reach a release.
const TEST_HOOK_MARKER: &[u8] = b"ORIGAMI_DISPLAY_FORCE_IMPORT_FAULT";

fn check_no_test_hooks(image: &[u8]) -> Result<()> {
    if image
        .windows(TEST_HOOK_MARKER.len())
        .any(|window| window == TEST_HOOK_MARKER)
    {
        return Err("liborigami_ffi.so was built with android-test-hooks".into());
    }
    Ok(())
}

/// A message only the libghostty-vt engine's code carries. The release library is stripped, so
/// the engine's own symbols are gone; without the `ghostty` feature the console runs the vt100
/// engine meant for debugging.
const GHOSTTY_MARKER: &[u8] = b"ghostty_terminal_new";

fn check_ghostty(image: &[u8]) -> Result<()> {
    if !image
        .windows(GHOSTTY_MARKER.len())
        .any(|window| window == GHOSTTY_MARKER)
    {
        return Err("liborigami_ffi.so was built without the `ghostty` feature".into());
    }
    Ok(())
}

/// What `aapt2` reports of an APK's manifest, after the checks every
/// release APK must pass.
#[derive(Debug, PartialEq)]
pub struct Badging {
    pub version_code: u64,
    pub version_name: String,
}

pub fn badging(apk: &Path, tools: &Path, debug: bool) -> Result<Badging> {
    let aapt2 = |args: &[&str]| -> Result<String> {
        let out = Command::new(tools.join("aapt2"))
            .args(args)
            .arg(apk)
            .output()?;
        if !out.status.success() {
            return Err(format!("aapt2 {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?)
    };
    let text = aapt2(&["dump", "badging"])?;
    let tree = aapt2(&["dump", "xmltree", "--file", "AndroidManifest.xml"])?;
    parse_badging(&text, &tree, debug)
}

fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!(" {key}='"))? + key.len() + 3;
    line[start..].split('\'').next()
}

fn parse_badging(text: &str, tree: &str, debug: bool) -> Result<Badging> {
    let package = text
        .lines()
        .find(|l| l.starts_with("package: "))
        .ok_or("aapt2 reports no package")?;
    let id = if debug { DEBUG_APP_ID } else { APP_ID };
    if quoted(package, "name") != Some(id) {
        return Err(format!("the APK is not {id}: {package}").into());
    }
    let version_code = quoted(package, "versionCode")
        .and_then(|c| c.parse().ok())
        .filter(|c| *c > 0)
        .ok_or("the APK has no versionCode")?;
    let version_name = quoted(package, "versionName")
        .unwrap_or_default()
        .to_string();
    let line = |prefix: &str| text.lines().any(|l| l == prefix);
    if line("application-debuggable") != debug {
        return Err(format!("the APK is {}debuggable", if debug { "not " } else { "" }).into());
    }
    if !line(&format!("minSdkVersion:'{MIN_API}'")) || !line("targetSdkVersion:'37'") {
        return Err(format!("the APK must support API {MIN_API} and target API 37").into());
    }
    if !tree
        .lines()
        .any(|l| l.contains(":extractNativeLibs(") && l.trim_end().ends_with("=true"))
    {
        return Err("the APK must extract its native programs for the app to start them".into());
    }
    Ok(Badging {
        version_code,
        version_name,
    })
}

/// Checks the APK's native libraries and QEMU files, returning each native
/// library's SHA-256.
pub fn check_contents(apk: &Path, qemu: &Qemu) -> Result<BTreeMap<String, String>> {
    let mut zip = zip::ZipArchive::new(fs::File::open(apk)?)?;
    let mut native = BTreeMap::new();
    let mut packaged = BTreeMap::new();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i)?;
        let name = file.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        let is_lib = name.starts_with("lib/");
        if !is_lib && !name.starts_with("assets/qemu/") {
            continue;
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        if is_lib {
            let Some(lib) = name.strip_prefix(&format!("{LIBS}/")) else {
                return Err(format!("{name}: the APK carries only arm64-v8a libraries").into());
            };
            if lib.contains('/') || !lib.ends_with(".so") {
                return Err(format!("{name}: not a native library").into());
            }
            if !NATIVE.iter().any(|(n, _)| *n == lib) && !DEPENDENCY_LIBS.contains(&lib) {
                return Err(format!("{name}: not a native library the APK ships").into());
            }
            check_elf(lib, &data, None)?;
            native.insert(name.clone(), archive::sha256_hex(&data));
        }
        if packaged.insert(name.clone(), data).is_some() {
            return Err(format!("the APK has {name} twice").into());
        }
    }
    for (lib, _) in NATIVE {
        if !native.contains_key(&format!("{LIBS}/{lib}")) {
            return Err(format!("the APK has no {lib}").into());
        }
    }
    let mut expected: BTreeMap<&str, &[u8]> = qemu
        .files
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let provenance = qemu.provenance();
    expected.insert(PROVENANCE, &provenance);
    for (name, data) in &packaged {
        if name.starts_with("assets/qemu/") && expected.get(name.as_str()) != Some(&data.as_slice())
        {
            return Err(format!("the APK's {name} is not the pinned QEMU archive's").into());
        }
    }
    for (name, data) in expected {
        if packaged.get(name).map(Vec::as_slice) != Some(data) {
            return Err(format!("the APK's {name} is not the pinned QEMU archive's").into());
        }
    }
    Ok(native)
}

/// The SHA-256 fingerprints of the certificates that signed `apk`, which
/// `apksigner` also checks verify.
fn signers(apk: &Path, tools: &Path) -> Result<Vec<String>> {
    let out = Command::new(tools.join("apksigner"))
        .args(["verify", "--print-certs"])
        .arg(apk)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "{}: apksigner verify: {}",
            apk.display(),
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(parse_signers(&String::from_utf8(out.stdout)?))
}

fn parse_signers(text: &str) -> Vec<String> {
    let mut found: Vec<String> = text
        .lines()
        .filter_map(|l| l.split_once("certificate SHA-256 digest: "))
        .map(|(_, d)| d.trim().to_lowercase())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Whether `cert` is the only signer.
fn signed_by_alone(found: &[String], cert: &str) -> bool {
    found.len() == 1 && found[0] == cert
}

/// An update must carry a higher versionCode than the release it replaces.
fn check_rises(before: u64, now: u64) -> Result<()> {
    if before >= now {
        return Err(format!(
            "versionCode {now} does not rise from the previous release's {before}"
        )
        .into());
    }
    Ok(())
}

/// The toolchain each Rust-built library records in its `.comment` section.
fn toolchain(image: &[u8]) -> Result<String> {
    let elf = Elf::parse(image)?;
    let comment = elf
        .section_headers
        .iter()
        .find(|h| elf.shdr_strtab.get_at(h.sh_name) == Some(".comment"))
        .ok_or("no .comment section")?;
    let range = comment.file_range().ok_or("empty .comment section")?;
    Ok(String::from_utf8_lossy(&image[range])
        .split('\0')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("; "))
}

/// The libraries built from this repository, which embed the version text
/// and so differ between a release candidate and its release.
const VERSIONED: [&str; 2] = ["liborigami.so", "liborigami_ffi.so"];

/// Fails unless `qualified` is signed by `cert` alone and `apk` carries its native
/// libraries byte for byte, or for the versioned ones, built by the same toolchain.
fn check_qualified(apk: &Path, qualified: &Path, tools: &Path, cert: &str) -> Result<()> {
    if !signed_by_alone(&signers(qualified, tools)?, cert) {
        return Err(format!(
            "the release candidate {} is not signed by the release certificate alone",
            qualified.display()
        )
        .into());
    }
    let read = |path: &Path| -> Result<BTreeMap<String, Vec<u8>>> {
        let mut zip = zip::ZipArchive::new(fs::File::open(path)?)?;
        let mut libs = BTreeMap::new();
        for i in 0..zip.len() {
            let mut file = zip.by_index(i)?;
            if let Some(name) = file.name().strip_prefix(&format!("{LIBS}/")) {
                let name = name.to_string();
                let mut data = Vec::new();
                file.read_to_end(&mut data)?;
                libs.insert(name, data);
            }
        }
        Ok(libs)
    };
    let (ours, theirs) = (read(apk)?, read(qualified)?);
    if ours.keys().ne(theirs.keys()) {
        return Err("the APK's native libraries are not the release candidate's".into());
    }
    for (name, data) in &ours {
        if VERSIONED.contains(&name.as_str()) {
            let (ours, theirs) = (toolchain(data)?, toolchain(&theirs[name])?);
            if ours != theirs {
                return Err(format!(
                    "{name} was built by another Rust toolchain than the qualified release \
                     candidate's ({ours} and {theirs}); both builds use apps/android/ci/rust-version"
                )
                .into());
            }
        } else if *data != theirs[name] {
            return Err(format!("{name} differs from the qualified release candidate's").into());
        }
    }
    Ok(())
}

pub struct Signed<'a> {
    pub apk: &'a Path,
    pub cert: &'a str,
    pub unsigned: Option<&'a Path>,
    pub previous: Option<&'a Path>,
    pub qualified: Option<&'a Path>,
    /// A local QEMU build's archive in place of the pinned one.
    pub qemu_archive: Option<&'a Path>,
}

/// Checks a signed release APK passes the build's checks, is signed by the
/// release certificate alone, updates `previous` and carries `qualified`'s libraries.
pub fn verify(signed: &Signed, version: &str) -> Result<serde_json::Value> {
    let tools = build_tools()?;
    let cert = signed.cert.replace(':', "").to_lowercase();
    if cert.len() != 64 || !cert.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("the certificate fingerprint is not a SHA-256".into());
    }
    let apk = signed.apk;
    if !signed_by_alone(&signers(apk, &tools)?, &cert) {
        return Err(format!(
            "{} is not signed by the release certificate alone",
            apk.display()
        )
        .into());
    }
    run({
        let mut zipalign = Command::new(tools.join("zipalign"));
        zipalign.args(["-c", "-P", "16", "4"]).arg(apk);
        zipalign
    })?;
    let found = badging(apk, &tools, false)?;
    if found.version_name != version || found.version_code != u64::from(version_code(version)?) {
        return Err(format!("the APK has {found:?}, not version {version}").into());
    }
    let qemu = Qemu::pinned(signed.qemu_archive)?;
    let native = check_contents(apk, &qemu)?;
    let mut receipt = serde_json::json!({
        "apk_sha256": archive::sha256_file(apk)?,
        "certificate_sha256": cert,
        "version_name": found.version_name,
        "version_code": found.version_code,
        "qemu_archive_sha256": qemu.sha256,
        "native_sha256": native,
    });
    if let Some(unsigned) = signed.unsigned {
        receipt["unsigned_apk_sha256"] = archive::sha256_file(unsigned)?.into();
    }
    if let Some(previous) = signed.previous {
        if !signed_by_alone(&signers(previous, &tools)?, &cert) {
            return Err(
                "the previous release's APK has another signer, so this one cannot update it"
                    .into(),
            );
        }
        let before = badging(previous, &tools, false)?;
        check_rises(before.version_code, found.version_code)?;
        receipt["previous_apk_sha256"] = archive::sha256_file(previous)?.into();
        receipt["previous_version_code"] = before.version_code.into();
    }
    if let Some(qualified) = signed.qualified {
        check_qualified(apk, qualified, &tools, &cert)?;
        receipt["qualified_apk_sha256"] = archive::sha256_file(qualified)?.into();
    }
    Ok(receipt)
}

/// Copies the Gradle project to `to` without its build output, so each
/// build starts clean.
fn copy_project(to: &Path) -> Result<()> {
    let from = root().join("apps/android");
    let _ = fs::remove_dir_all(to);
    for rel in archive::list(&from)? {
        let skip = rel.components().any(|c| {
            let c = c.as_os_str();
            c == "build" || c == ".gradle" || c == "local.properties"
        });
        let source = from.join(&rel);
        if skip || source.is_dir() {
            continue;
        }
        archive::copy_file(&source, &to.join(&rel))?;
    }
    Ok(())
}

fn gradle(project: &Path, version: &str, code: u32, args: &[&str]) -> Command {
    let mut command = Command::new(project.join("gradlew"));
    command
        .args([
            "--no-daemon",
            "--no-build-cache",
            "--no-configuration-cache",
        ])
        .args(args)
        .env("ORIGAMI_VERSION", version)
        .env("ORIGAMI_VERSION_CODE", code.to_string())
        .current_dir(project);
    // CI sets this when the Gradle cache was an exact hit, so a release never asks a public repository.
    if std::env::var_os("ORIGAMI_GRADLE_OFFLINE").is_some_and(|v| v == "1") {
        command.arg("--offline");
    }
    // The one cache the resolve, the build and the notices all read.
    if let Ok(home) = gradle_user_home() {
        command.env("GRADLE_USER_HOME", home);
    }
    command
}

/// The last of the repository errors and their causes in a `--debug` log, which a plain failure
/// hides behind "plugin not found".
fn repository_failures(log: &str) -> String {
    let mut lines: Vec<&str> = log
        .lines()
        .filter(|l| {
            l.contains("Error while accessing remote repository") || l.starts_with("Caused by: ")
        })
        .collect();
    lines.drain(..lines.len().saturating_sub(20));
    lines.join("\n")
}

/// `GRADLE_USER_HOME`, else `~/.gradle`: where Gradle caches the Maven POMs the notices read.
fn gradle_user_home() -> Result<PathBuf> {
    std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".gradle")))
        .ok_or_else(|| "set GRADLE_USER_HOME or HOME".into())
}

/// The Maven libraries the APK carries, from the release runtime classpath
/// Gradle locks, each with the licences its POM declares.
fn maven_notices(project: &Path) -> Result<String> {
    let lockfile = fs::read_to_string(project.join("app/gradle.lockfile"))?;
    let cache = gradle_user_home()?.join("caches/modules-2/files-2.1");
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in lockfile.lines() {
        let Some((coordinate, configurations)) = line.split_once('=') else {
            continue;
        };
        if !configurations
            .split(',')
            .any(|c| c == "releaseRuntimeClasspath")
        {
            continue;
        }
        let licences = pom_licences(&cache, coordinate, 0)?;
        groups
            .entry(licences)
            .or_default()
            .push(coordinate.to_string());
    }
    if groups.is_empty() {
        return Err("app/gradle.lockfile locks no releaseRuntimeClasspath".into());
    }
    let bar = "=".repeat(78);
    let mut out = format!(
        "\n{bar}\nJava and Kotlin libraries (app)\n{bar}\n\n\
         The Android app links these Maven libraries, under the licences their POMs declare.\n"
    );
    for (licences, names) in groups {
        out.push_str(&format!("\n--- {}\n{licences}\n", names.join(", ")));
    }
    Ok(out)
}

/// The `<license>` names and URLs in a POM in Gradle's cache, or its parent's.
fn pom_licences(cache: &Path, coordinate: &str, depth: u32) -> Result<String> {
    let mut parts = coordinate.split(':');
    let (Some(group), Some(artifact), Some(version)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("{coordinate}: not group:artifact:version").into());
    };
    let pom_name = format!("{artifact}-{version}.pom");
    let dir = cache.join(group).join(artifact).join(version);
    let pom = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join(&pom_name))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            format!(
                "no {pom_name} in {}; resolve the Gradle project first",
                dir.display()
            )
        })?;
    let text = fs::read_to_string(pom)?;
    let tag = |block: &str, name: &str| -> Option<String> {
        let start = block.find(&format!("<{name}>"))? + name.len() + 2;
        let end = block[start..].find(&format!("</{name}>"))?;
        Some(block[start..start + end].trim().to_string())
    };
    let licences: Vec<String> = text
        .split("<license>")
        .skip(1)
        .filter_map(|block| {
            let block = block.split("</license>").next()?;
            let name = tag(block, "name")?;
            Some(match tag(block, "url") {
                Some(url) => format!("{name} ({url})"),
                None => name,
            })
        })
        .collect();
    if !licences.is_empty() {
        return Ok(licences.join("\n"));
    }
    let parent = text.split("<parent>").nth(1).and_then(|p| {
        Some(format!(
            "{}:{}:{}",
            tag(p, "groupId")?,
            tag(p, "artifactId")?,
            tag(p, "version")?
        ))
    });
    match parent {
        Some(parent) if depth < 4 => pom_licences(cache, &parent, depth + 1),
        _ => Err(format!("{coordinate}: its POM declares no licence").into()),
    }
}

/// The CHD library licences the QEMU archive carries, which the APK ships as assets too.
fn chd_licences(qemu: &Qemu) -> Result<String> {
    let mut out = String::new();
    for (name, data) in &qemu.files {
        if let Some(file) = name.strip_prefix("assets/qemu/licenses/libchdman-rs-") {
            out.push_str(&format!(
                "\n--- libchdman-rs-{file} (Android QEMU)\n{}\n",
                String::from_utf8_lossy(data).trim_end()
            ));
        }
    }
    if out.is_empty() {
        return Err("the Android QEMU archive has no licenses/libchdman-rs-* file".into());
    }
    Ok(out)
}

/// The command-line package's notices, the app's Rust crates and Maven
/// libraries, the QEMU archive's CHD licences and apps/android/notices for the
/// QEMU libraries whose texts the archive lacks.
fn notices_text(project: &Path, qemu: &Qemu) -> Result<String> {
    let base = fs::read_to_string(root().join("THIRD_PARTY_NOTICES"))?;
    let triple = notices::triple(QEMU_ANDROID_PLATFORM, None);
    let mut text = notices::cli(&base, triple)?;
    text.push_str(&app::app_notices(
        "Rust crates (app)",
        &["origami-ffi"],
        triple,
        &root().join("Cargo.toml"),
    )?);
    text.push_str(&maven_notices(project)?);
    text.push_str("\nQEMU's own licences are in the app's assets/qemu/licenses/.\n");
    text.push_str(&chd_licences(qemu)?);
    text.push('\n');
    text.push_str(&fs::read_to_string(
        root().join("apps/android/notices/QEMU-DIRECT-CHD.txt"),
    )?);
    Ok(text)
}

/// Cargo for the Android target, with the NDK's API 30 compilers.
fn ndk_cargo(llvm: &Path, args: &[&str]) -> Command {
    let bin = llvm.join("bin");
    let clang = bin.join(format!("{TRIPLE}{MIN_API}-clang"));
    let mut command = cargo(args);
    command
        .env("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", &clang)
        .env("CC_aarch64_linux_android", &clang)
        .env(
            "CXX_aarch64_linux_android",
            bin.join(format!("{TRIPLE}{MIN_API}-clang++")),
        )
        .env("AR_aarch64_linux_android", bin.join("llvm-ar"))
        // libchdman-rs has no prebuilt for Android.
        .env("LIBCHDMAN_FORCE_SOURCE", "1");
    command
}

/// `cargo xtask ndk-cargo SUBCOMMAND ARGS...`: Cargo for aarch64-linux-android
/// with the NDK's compilers, for CI to check what the APK builds.
pub fn ndk_cargo_run(args: &[String]) -> Result<()> {
    let Some((subcommand, rest)) = args.split_first() else {
        return Err("usage: cargo xtask ndk-cargo SUBCOMMAND [ARGS...]".into());
    };
    let mut full = vec![subcommand.as_str(), "--target", TRIPLE];
    full.extend(rest.iter().map(String::as_str));
    run(ndk_cargo(&ndk()?, &full))
}

/// The machine pictures and About scenes the app shows.
fn stage_identity(stage: &Path) -> Result<()> {
    crate::stills::run()?;
    let identity = root().join("resources/identity");
    let to = stage.join("assets/identity");
    archive::copy_file(
        &identity.join("cube-dark-256.webp"),
        &to.join("cube-dark-256.webp"),
    )?;
    archive::copy_file(
        &identity.join("stills/manifest.json"),
        &to.join("stills.json"),
    )?;
    archive::copy_tree(&identity.join("scenes"), &to.join("scenes"))?;
    for rel in archive::list(&identity.join("stills"))? {
        if rel.to_string_lossy().ends_with("@2x.png") {
            archive::copy_file(
                &identity.join("stills").join(&rel),
                &to.join("stills").join(&rel),
            )?;
        }
    }
    Ok(())
}

/// Builds the unsigned `out/origami-<version>-android-arm64.apk`. A release is
/// built twice from fresh copies of the project, which must match byte for byte.
/// With `debug`, the `fans.irix.origami.debug` app signed with the checked-in debug key is built once
/// as `origami-<version>-android-arm64-debug.apk`.
pub fn dist(
    version: &str,
    release: bool,
    debug: bool,
    qemu_archive: Option<&Path>,
    out: &Path,
) -> Result<()> {
    let code = version_code(version)?;
    let tools = build_tools()?;
    let llvm = ndk()?;
    let qemu = Qemu::pinned(qemu_archive)?;
    let work = target_dir().join("dist").join(QEMU_ANDROID_PLATFORM);
    let _ = fs::remove_dir_all(&work);
    let stage = work.join("native");
    let libs = stage.join("jniLibs/arm64-v8a");
    for (name, data) in &qemu.files {
        let to = match name.strip_prefix("lib/") {
            Some(rel) => stage.join("jniLibs").join(rel),
            None => stage.join(name),
        };
        fs::create_dir_all(to.parent().unwrap())?;
        fs::write(to, data)?;
    }
    fs::write(stage.join(PROVENANCE), qemu.provenance())?;
    stage_identity(&stage)?;

    let first = work.join("gradle-a");
    copy_project(&first)?;
    // Resolving the runtime classpath fetches the POMs the notices read.
    // Only --debug logs why a repository fetch failed, so keep it and print the cause on failure.
    let mut resolve = gradle(
        &first,
        version,
        code,
        &[
            "--debug",
            ":app:dependencies",
            "--configuration",
            "releaseRuntimeClasspath",
        ],
    );
    let resolve_log = work.join("gradle-resolve.log");
    resolve.stdout(fs::File::create(&resolve_log)?);
    if let Err(error) = run(resolve) {
        let log = fs::read(&resolve_log).unwrap_or_default();
        let causes = repository_failures(&String::from_utf8_lossy(&log));
        return Err(format!("{error}\nGradle's repository errors:\n{causes}").into());
    }
    let notices_file = work.join("THIRD_PARTY_NOTICES");
    fs::write(&notices_file, notices_text(&first, &qemu)?)?;
    app::show_in_app(&notices_file);

    let release_dir = target_dir().join(TRIPLE).join("release");
    for (selection, built, to) in [
        (
            ["-p", "origami", "--bin", "origami", "--features", "iris"].as_slice(),
            "origami",
            "liborigami.so",
        ),
        (
            [
                "-p",
                "origami-ffi",
                "--lib",
                "--no-default-features",
                "--features",
                "qemu,iris,render,ghostty",
            ]
            .as_slice(),
            "liborigami_ffi.so",
            "liborigami_ffi.so",
        ),
    ] {
        let mut args = vec!["build", "--release", "--locked", "--target", TRIPLE];
        args.extend(selection);
        run(ndk_cargo(&llvm, &args))?;
        archive::copy_file(&release_dir.join(built), &libs.join(to))?;
    }
    let jni = fs::read(libs.join("liborigami_ffi.so"))?;
    check_jni(&jni)?;
    check_no_test_hooks(&jni)?;
    check_ghostty(&jni)?;
    let sysroot = llvm.join(format!("sysroot/usr/lib/{TRIPLE}/{MIN_API}"));
    for entry in fs::read_dir(&libs)? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        check_elf(&name, &fs::read(&path)?, Some(&sysroot))?;
    }
    crate::bindings::run_bindings(&[
        "kotlin".into(),
        "--out".into(),
        stage.join("kotlin").display().to_string(),
        "--library".into(),
        libs.join("liborigami_ffi.so").display().to_string(),
    ])?;

    let artifacts = format!("-PorigamiArtifacts={}", stage.display());
    let (task, built) = if debug {
        (
            ":app:assembleDebug",
            "app/build/outputs/apk/debug/app-debug.apk",
        )
    } else {
        (
            ":app:assembleRelease",
            "app/build/outputs/apk/release/app-release-unsigned.apk",
        )
    };
    let assemble = |project: &Path| -> Result<PathBuf> {
        let mut args = vec![artifacts.as_str(), task];
        if debug {
            args.insert(1, "-PorigamiDebugApp=true");
        }
        run(gradle(project, version, code, &args))?;
        Ok(project.join(built))
    };
    let apk = assemble(&first)?;
    if release && !debug {
        let second = work.join("gradle-b");
        copy_project(&second)?;
        if fs::read(&apk)? != fs::read(assemble(&second)?)? {
            return Err("two clean builds of the release APK differ".into());
        }
    }
    let found = badging(&apk, &tools, debug)?;
    if found.version_name != version {
        return Err(format!(
            "the APK's versionName is {}, not {version}",
            found.version_name
        )
        .into());
    }
    check_contents(&apk, &qemu)?;
    let suffix = if debug { "-debug" } else { "" };
    if debug && !signed_by_alone(&signers(&apk, &tools)?, DEBUG_CERT_SHA256) {
        return Err(format!(
            "the debug APK is not signed by the checked-in debug key ({DEBUG_CERT_SHA256}) alone"
        )
        .into());
    }
    let file = out.join(format!(
        "origami-{version}-{QEMU_ANDROID_PLATFORM}{suffix}.apk"
    ));
    archive::copy_file(&apk, &file)?;
    println!("{}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BADGING: &str = "package: name='fans.irix.origami' versionCode='80001' versionName='0.8.0-rc1' platformBuildVersionName='17'\n\
minSdkVersion:'30'\ntargetSdkVersion:'37'\napplication-label:'Origami'\n";
    const TREE: &str = "E: manifest\n  E: application\n    A: http://schemas.android.com/apk/res/android:extractNativeLibs(0x010104ea)=true\n";

    #[test]
    fn version_codes_rise_through_candidates_to_the_release() {
        let order = [
            "0.7.1",
            "0.8.0-rc1",
            "0.8.0-rc2",
            "0.8.0",
            "0.8.1-rc1",
            "0.9.0",
            "1.0.0",
        ];
        let codes: Vec<u32> = order.iter().map(|v| version_code(v).unwrap()).collect();
        assert!(codes.windows(2).all(|w| w[0] < w[1]), "{codes:?}");
        assert_eq!(version_code("0.8.0").unwrap(), 80099);
        assert_eq!(version_code("0.8.0-rc1").unwrap(), 80001);
    }

    #[test]
    fn a_build_after_a_tag_takes_its_code() {
        assert_eq!(
            version_code("0.8.0-12-gabc1234").unwrap(),
            version_code("0.8.0").unwrap()
        );
        assert_eq!(version_code("0.8.0-rc2-3-gabc1234-dirty").unwrap(), 80002);
        assert!(!is_release("0.8.0-3-gabc1234") && is_release("0.8.0-rc2") && is_release("0.8.0"));
    }

    #[test]
    fn versions_without_a_tag_have_no_code() {
        // A shallow clone describes as a bare commit; it must not fall back to a guess.
        for version in [
            "abc1234",
            "unknown",
            "0.8.0-beta1",
            "0.8",
            "0.8.0-rc0",
            "0.100.0",
        ] {
            assert!(version_code(version).is_err(), "{version}");
        }
    }

    #[test]
    fn dist_refuses_a_version_that_is_not_a_tag_before_building() {
        let missing = Path::new("/nonexistent/qemu.tar.gz");
        let error = dist(
            "abc1234",
            false,
            false,
            Some(missing),
            Path::new("/nonexistent"),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no v* tag is reachable"), "{error}");
        assert!(error.contains("git fetch --tags"), "{error}");
    }

    #[test]
    fn reads_the_version_from_a_release_manifest() {
        assert_eq!(
            parse_badging(BADGING, TREE, false).unwrap(),
            Badging {
                version_code: 80001,
                version_name: "0.8.0-rc1".into()
            }
        );
    }

    #[test]
    fn refuses_debuggable_or_compressed_native_programs() {
        let debuggable = format!("{BADGING}application-debuggable\n");
        assert!(parse_badging(&debuggable, TREE, false).is_err());
        assert!(parse_badging(BADGING, &TREE.replace("=true", "=false"), false).is_err());
        assert!(parse_badging(
            &BADGING.replace("fans.irix.origami'", "fans.irix.origami.preview'"),
            TREE,
            false
        )
        .is_err());
    }

    #[test]
    fn a_debug_build_is_the_debuggable_debug_package_and_a_release_is_not() {
        let debug = BADGING.replace("fans.irix.origami'", "fans.irix.origami.debug'")
            + "application-debuggable\n";
        assert_eq!(
            parse_badging(&debug, TREE, true).unwrap().version_code,
            80001
        );
        assert!(parse_badging(&debug, TREE, false).is_err());
        assert!(parse_badging(BADGING, TREE, true).is_err());
        let undebuggable = BADGING.replace("fans.irix.origami'", "fans.irix.origami.debug'");
        assert!(parse_badging(&undebuggable, TREE, true).is_err());
    }

    #[test]
    fn the_checked_in_debug_key_has_the_pinned_certificate() {
        let keystore = root().join("apps/android/debug.keystore");
        let out = match Command::new("keytool")
            .args(["-list", "-v", "-storepass", "android", "-keystore"])
            .arg(&keystore)
            .output()
        {
            Ok(out) => out,
            // A host without a JDK has nothing to read the key with; the build checks the APK too.
            Err(_) => return,
        };
        let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
        assert!(text.contains("alias name: androiddebugkey"), "{text}");
        let fingerprint: String = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("sha256:"))
            .expect("keytool prints a SHA256 line")
            .chars()
            .filter(|c| *c != ':' && !c.is_whitespace())
            .collect();
        assert_eq!(fingerprint, DEBUG_CERT_SHA256);
    }

    #[test]
    fn a_debug_apk_must_be_signed_by_the_checked_in_key_alone() {
        let own = vec![DEBUG_CERT_SHA256.to_string()];
        assert!(signed_by_alone(&own, DEBUG_CERT_SHA256));
        assert!(!signed_by_alone(&["ab12".to_string()], DEBUG_CERT_SHA256));
        assert!(!signed_by_alone(
            &[own[0].clone(), "ab12".into()],
            DEBUG_CERT_SHA256
        ));
        assert_eq!(DEBUG_CERT_SHA256.len(), 64);
    }

    #[test]
    fn a_checkout_without_tags_is_told_how_to_get_them() {
        for version in ["unknown", "ce931d5c"] {
            let error = not_a_tag(version);
            assert!(error.contains("git fetch --tags"), "{error}");
        }
        assert!(not_a_tag("0.8.0-beta1").contains("is not X.Y.Z"));
    }

    /// Where a synthetic image's `coroutine_asm_switch` is, if anywhere.
    #[derive(Clone, Copy, PartialEq)]
    enum Switch {
        Absent,
        InText,
        InData,
        Empty,
        Undefined,
    }

    struct Section {
        name: &'static str,
        kind: u32,
        flags: u64,
        offset: u64,
        size: u64,
        link: u32,
        info: u32,
        entsize: u64,
    }

    /// A minimal AArch64 ET_DYN image, one LOAD segment over the file, with the parts
    /// a check reads: interpreter, RUNPATH, `.comment` and symbol table.
    struct Image {
        align: u64,
        interp: Option<&'static str>,
        runpath: Option<&'static str>,
        comment: Option<&'static str>,
        switch: Switch,
    }

    impl Image {
        fn new(align: u64) -> Image {
            Image {
                align,
                interp: None,
                runpath: None,
                comment: None,
                switch: Switch::Absent,
            }
        }

        fn build(&self) -> Vec<u8> {
            fn put(image: &mut Vec<u8>, bytes: &[u8]) -> u64 {
                while !image.len().is_multiple_of(8) {
                    image.push(0);
                }
                let at = image.len() as u64;
                image.extend(bytes);
                at
            }
            let phnum = 1 + u16::from(self.interp.is_some()) + u16::from(self.runpath.is_some());
            let mut image = vec![0u8; 64 + 56 * usize::from(phnum)];
            let interp = self
                .interp
                .map(|i| put(&mut image, format!("{i}\0").as_bytes()));
            let dynstr = self.runpath.map(|r| format!("\0{r}\0"));
            let dynamic = dynstr.as_ref().map(|strings| {
                let strtab = put(&mut image, strings.as_bytes());
                let mut entries = Vec::new();
                for (tag, value) in [(5u64, strtab), (10, strings.len() as u64), (29, 1), (0, 0)] {
                    entries.extend(tag.to_le_bytes());
                    entries.extend(value.to_le_bytes());
                }
                (put(&mut image, &entries), entries.len() as u64)
            });
            let text = put(&mut image, &[0u8; 16]);
            let data = put(&mut image, &[0u8; 16]);
            let names = b"\0coroutine_asm_switch\0";
            let strtab = put(&mut image, names);
            let (shndx, size) = match self.switch {
                Switch::Absent => (0, 0),
                Switch::InText => (1u16, 8u64),
                Switch::InData => (2, 8),
                Switch::Empty => (1, 0),
                Switch::Undefined => (0, 8),
            };
            let mut symbols = vec![0u8; 24];
            if self.switch != Switch::Absent {
                symbols.extend(1u32.to_le_bytes());
                symbols.extend([0x12, 0]);
                symbols.extend(shndx.to_le_bytes());
                symbols.extend((if shndx == 2 { data } else { text }).to_le_bytes());
                symbols.extend(size.to_le_bytes());
            }
            let symtab = put(&mut image, &symbols);
            let comment = self
                .comment
                .map(|c| put(&mut image, format!("{c}\0").as_bytes()));
            let section_names = b"\0.text\0.data\0.strtab\0.symtab\0.comment\0.shstrtab\0";
            let name_at = |name: &str| {
                let text = String::from_utf8_lossy(section_names);
                text.find(&format!("\0{name}\0")).unwrap() as u32 + 1
            };
            let shstrtab = put(&mut image, section_names);
            let end = image.len() as u64;
            let section = |name, kind, flags, offset, size, link, info, entsize| Section {
                name,
                kind,
                flags,
                offset,
                size,
                link,
                info,
                entsize,
            };
            let mut sections = vec![
                section(".text", 1, 6, text, 16, 0, 0, 0),
                section(".data", 1, 3, data, 16, 0, 0, 0),
                section(".strtab", 3, 0, strtab, names.len() as u64, 0, 0, 0),
                section(".symtab", 2, 0, symtab, symbols.len() as u64, 3, 1, 24),
            ];
            if let Some(at) = comment {
                let len = self.comment.unwrap().len() as u64 + 1;
                sections.push(section(".comment", 1, 0x30, at, len, 0, 0, 1));
            }
            let len = section_names.len() as u64;
            sections.push(section(".shstrtab", 3, 0, shstrtab, len, 0, 0, 0));
            let shnum = sections.len() as u16 + 1;
            let shstrndx = shnum - 1;
            let shoff = put(&mut image, &[0u8; 64]);
            for sec in sections {
                image.extend(name_at(sec.name).to_le_bytes());
                image.extend(sec.kind.to_le_bytes());
                image.extend(sec.flags.to_le_bytes());
                // The address is the offset, as the segment maps the file one to one.
                image.extend(sec.offset.to_le_bytes());
                image.extend(sec.offset.to_le_bytes());
                image.extend(sec.size.to_le_bytes());
                image.extend(sec.link.to_le_bytes());
                image.extend(sec.info.to_le_bytes());
                image.extend(1u64.to_le_bytes());
                image.extend(sec.entsize.to_le_bytes());
            }
            image[..8].copy_from_slice(b"\x7fELF\x02\x01\x01\x00");
            image[16..18].copy_from_slice(&3u16.to_le_bytes());
            image[18..20].copy_from_slice(&183u16.to_le_bytes());
            image[20..24].copy_from_slice(&1u32.to_le_bytes());
            image[32..40].copy_from_slice(&64u64.to_le_bytes());
            image[40..48].copy_from_slice(&shoff.to_le_bytes());
            image[52..54].copy_from_slice(&64u16.to_le_bytes());
            image[54..56].copy_from_slice(&56u16.to_le_bytes());
            image[56..58].copy_from_slice(&phnum.to_le_bytes());
            image[58..60].copy_from_slice(&64u16.to_le_bytes());
            image[60..62].copy_from_slice(&shnum.to_le_bytes());
            image[62..64].copy_from_slice(&shstrndx.to_le_bytes());
            let header = |kind: u32, offset: u64, size: u64, align: u64| {
                let mut h = Vec::new();
                h.extend(kind.to_le_bytes());
                h.extend(5u32.to_le_bytes());
                for v in [offset, offset, offset, size, size, align] {
                    h.extend(v.to_le_bytes());
                }
                h
            };
            let mut headers = header(1, 0, end, self.align);
            if let Some(at) = interp {
                headers.extend(header(3, at, self.interp.unwrap().len() as u64 + 1, 1));
            }
            if let Some((at, size)) = dynamic {
                headers.extend(header(2, at, size, 8));
            }
            image[64..64 + headers.len()].copy_from_slice(&headers);
            image
        }
    }

    fn elf(align: u64, interp: Option<&'static str>) -> Vec<u8> {
        Image {
            interp,
            ..Image::new(align)
        }
        .build()
    }

    #[test]
    fn accepts_16k_pages_and_refuses_4k() {
        check_elf("liborigami_ffi.so", &elf(PAGE, None), None).unwrap();
        let error = check_elf("liborigami_ffi.so", &elf(4096, None), None).unwrap_err();
        assert!(error.to_string().contains("16 KiB"), "{error}");
    }

    #[test]
    fn programs_need_the_android_linker() {
        check_elf(
            "liborigami.so",
            &elf(PAGE, Some("/system/bin/linker64")),
            None,
        )
        .unwrap();
        assert!(check_elf(
            "liborigami.so",
            &elf(PAGE, Some("/lib/ld-linux-aarch64.so.1")),
            None
        )
        .is_err());
        assert!(check_elf("liborigami.so", &elf(PAGE, None), None).is_err());
    }

    /// A runner image that defines the coroutine switch.
    fn emulator() -> Vec<u8> {
        Image {
            switch: Switch::InText,
            ..Image::new(PAGE)
        }
        .build()
    }

    fn qemu_archive(
        emulator: &[u8],
        receipt: serde_json::Value,
        extra: &[(&str, &[u8])],
    ) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            Default::default(),
        ));
        let receipt = receipt.to_string();
        let mut files: Vec<(&str, &[u8])> = vec![
            ("android-build-receipt.json", receipt.as_bytes()),
            ("bin/qemu-system-mips64", emulator),
            ("bin/qemu-img", b"img"),
            ("bin/qemu-sgi-machine-init", b"init"),
            ("lib/libc++_shared.so", b"c++"),
            ("licenses/qemu.COPYING", b"GPL"),
        ];
        files.extend(extra);
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    fn receipt(emulator: &[u8]) -> serde_json::Value {
        let sha = |d: &[u8]| archive::sha256_hex(d);
        serde_json::json!({
            "qemu_commit": "99c1859d312f9cf249e681e6ff6a14c02d590efe",
            "dirty": false,
            "triplet": "arm64-android",
            "configure": ["--with-coroutine=asm", "--enable-chd"],
            "programs": {
                "qemu-system-mips64": { "stripped_sha256": sha(emulator) },
                "qemu-img": { "stripped_sha256": sha(b"img") },
                "tools/sgi/qemu-sgi-machine-init": { "stripped_sha256": sha(b"init") },
            },
        })
    }

    #[test]
    fn refuses_a_qemu_archive_whose_receipt_differs() {
        let emulator = emulator();
        let mut changed = receipt(&emulator);
        changed["programs"]["qemu-img"]["stripped_sha256"] = "0".repeat(64).into();
        let error = Qemu::read(&qemu_archive(&emulator, changed, &[]))
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains("differs from the archive's qemu-img"),
            "{error}"
        );
        let mut threads = receipt(&emulator);
        threads["configure"] = serde_json::json!(["--enable-chd"]);
        assert!(Qemu::read(&qemu_archive(&emulator, threads, &[])).is_err());
    }

    #[test]
    fn a_qemu_archive_with_the_coroutine_switch_reads() {
        let emulator = emulator();
        let qemu = Qemu::read(&qemu_archive(&emulator, receipt(&emulator), &[])).unwrap();
        assert!(qemu.files.contains_key("assets/qemu/licenses/qemu.COPYING"));
    }

    #[test]
    fn a_qemu_archive_needs_the_coroutine_switch() {
        for switch in [
            Switch::Absent,
            Switch::InData,
            Switch::Empty,
            Switch::Undefined,
        ] {
            let emulator = Image {
                switch,
                ..Image::new(PAGE)
            }
            .build();
            let error = Qemu::read(&qemu_archive(&emulator, receipt(&emulator), &[]))
                .err()
                .unwrap();
            assert_eq!(
                error.to_string(),
                "the Android QEMU executable defines no coroutine_asm_switch",
                "{}",
                switch as u8
            );
        }
    }

    #[test]
    fn a_qemu_archive_may_not_repeat_a_file() {
        let emulator = emulator();
        let error = Qemu::read(&qemu_archive(
            &emulator,
            receipt(&emulator),
            &[("./bin/qemu-img", b"img")],
        ))
        .err()
        .unwrap();
        assert!(error.to_string().contains("twice"), "{error}");
    }

    #[test]
    fn a_jni_library_with_the_test_hooks_is_refused() {
        let mut image = elf(PAGE, None);
        check_no_test_hooks(&image).unwrap();
        image.extend(TEST_HOOK_MARKER);
        let error = check_no_test_hooks(&image).unwrap_err().to_string();
        assert!(error.contains("android-test-hooks"), "{error}");
    }

    #[test]
    fn the_test_hook_marker_is_what_the_display_reads() {
        let viewer = include_str!("../../crates/origami-display/src/v4/viewer.rs");
        let marker = std::str::from_utf8(TEST_HOOK_MARKER).unwrap();
        assert!(viewer.contains(&format!("\"{marker}\"")));
    }

    #[test]
    fn a_jni_library_without_the_ghostty_engine_is_refused() {
        let mut image = elf(PAGE, None);
        let error = check_ghostty(&image).unwrap_err().to_string();
        assert!(error.contains("`ghostty` feature"), "{error}");
        image.extend(GHOSTTY_MARKER);
        check_ghostty(&image).unwrap();
    }

    #[test]
    #[ignore = "reads a JNI library built with --features android-test-hooks"]
    fn a_hook_build_of_the_jni_library_is_refused() {
        let path = std::env::var_os("ORIGAMI_TEST_HOOKED_JNI").unwrap();
        assert!(check_no_test_hooks(&fs::read(path).unwrap()).is_err());
    }

    #[test]
    fn a_runpath_is_refused_only_when_absolute() {
        let with = |runpath| {
            Image {
                runpath: Some(runpath),
                ..Image::new(PAGE)
            }
            .build()
        };
        check_elf("liborigami_ffi.so", &with("$ORIGIN"), None).unwrap();
        let error = check_elf("liborigami_ffi.so", &with("$ORIGIN:/opt/lib"), None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("absolute library search path"), "{error}");
        assert!(check_elf("liborigami_ffi.so", &with("/data/local/tmp"), None).is_err());
    }

    #[test]
    fn the_coroutine_switch_must_be_a_function_in_code() {
        let with = |switch| {
            Image {
                switch,
                ..Image::new(PAGE)
            }
            .build()
        };
        coroutine_switch(&with(Switch::InText)).unwrap();
        for switch in [
            Switch::Absent,
            Switch::InData,
            Switch::Empty,
            Switch::Undefined,
        ] {
            assert!(coroutine_switch(&with(switch)).is_err(), "{}", switch as u8);
        }
    }

    fn certs(digests: &[&str]) -> String {
        digests
            .iter()
            .enumerate()
            .map(|(n, d)| format!("Signer #{} certificate SHA-256 digest: {d}\n", n + 1))
            .collect()
    }

    #[test]
    fn reads_the_signers_apksigner_prints() {
        let text = format!(
            "Verifies\nSigner #1 certificate DN: CN=x\n{}Signer #1 certificate SHA-1 digest: aa\n",
            certs(&["AB12"])
        );
        assert_eq!(parse_signers(&text), ["ab12"]);
        assert_eq!(parse_signers(&certs(&["BB", "AA", "bb"])), ["aa", "bb"]);
        assert!(parse_signers("Verifies\n").is_empty());
    }

    #[test]
    fn only_the_pinned_certificate_alone_may_sign() {
        let pinned = "ab".repeat(32);
        let other = "cd".repeat(32);
        assert!(signed_by_alone(std::slice::from_ref(&pinned), &pinned));
        assert!(!signed_by_alone(std::slice::from_ref(&other), &pinned));
        assert!(!signed_by_alone(&[pinned.clone(), other], &pinned));
        assert!(!signed_by_alone(&[], &pinned));
    }

    #[test]
    fn an_update_must_raise_the_version_code() {
        check_rises(80001, 80002).unwrap();
        check_rises(80099, 90001).unwrap();
        for (before, now) in [(80002, 80002), (80099, 80001)] {
            let error = check_rises(before, now).unwrap_err().to_string();
            assert!(error.contains("does not rise"), "{error}");
        }
    }

    fn write_apk(dir: &Path, name: &str, files: &[(String, Vec<u8>)]) -> PathBuf {
        let path = dir.join(name);
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, data) in files {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zip, data).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn apk_with(dir: &Path, name: &str, libs: &[(&str, &[u8])]) -> PathBuf {
        let files: Vec<_> = libs
            .iter()
            .map(|(lib, data)| (format!("{LIBS}/{lib}"), data.to_vec()))
            .collect();
        write_apk(dir, name, &files)
    }

    fn scratch(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("xtask-{name}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The pinned QEMU files of a release APK whose native libraries are
    /// synthetic images, and the files that APK holds.
    fn release_files() -> (Qemu, Vec<(String, Vec<u8>)>) {
        let program = Image {
            interp: Some("/system/bin/linker64"),
            ..Image::new(PAGE)
        }
        .build();
        let library = Image::new(PAGE).build();
        let mut qemu = Qemu {
            sha256: "0".repeat(64),
            files: BTreeMap::new(),
        };
        let mut files = Vec::new();
        for (lib, is_program) in NATIVE {
            let data = if is_program { &program } else { &library };
            let name = format!("{LIBS}/{lib}");
            if lib.starts_with("libqemu-") || lib == "libc++_shared.so" {
                qemu.files.insert(name.clone(), data.clone());
            }
            files.push((name, data.clone()));
        }
        qemu.files.insert(
            "assets/qemu/android-build-receipt.json".into(),
            b"{}".to_vec(),
        );
        qemu.files
            .insert("assets/qemu/licenses/qemu.COPYING".into(), b"GPL".to_vec());
        for (name, data) in &qemu.files {
            if name.starts_with("assets/") {
                files.push((name.clone(), data.clone()));
            }
        }
        files.push((PROVENANCE.into(), qemu.provenance()));
        (qemu, files)
    }

    fn contents_error(files: &[(String, Vec<u8>)], qemu: &Qemu) -> String {
        let dir = scratch("contents");
        let apk = write_apk(&dir, "app.apk", files);
        let result = check_contents(&apk, qemu);
        fs::remove_dir_all(dir).unwrap();
        result.unwrap_err().to_string()
    }

    #[test]
    fn a_release_apk_with_the_pinned_files_passes() {
        let (qemu, mut files) = release_files();
        let dir = scratch("contents-ok");
        let apk = write_apk(&dir, "app.apk", &files);
        assert_eq!(check_contents(&apk, &qemu).unwrap().len(), NATIVE.len());
        // Compose's own library is allowed, and anything else that is not an asset or library is ignored.
        files.push((
            format!("{LIBS}/libandroidx.graphics.path.so"),
            Image::new(PAGE).build(),
        ));
        files.push(("classes.dex".into(), b"dex".to_vec()));
        let apk = write_apk(&dir, "more.apk", &files);
        assert_eq!(check_contents(&apk, &qemu).unwrap().len(), NATIVE.len() + 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_native_library_that_differs_from_the_archive_is_refused() {
        let (qemu, mut files) = release_files();
        let other = Image {
            comment: Some("another build"),
            interp: Some("/system/bin/linker64"),
            ..Image::new(PAGE)
        }
        .build();
        for (name, data) in &mut files {
            if name.ends_with("libqemu-img.so") {
                *data = other.clone();
            }
        }
        let error = contents_error(&files, &qemu);
        assert!(
            error.contains("libqemu-img.so is not the pinned"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_or_extra_asset_is_refused() {
        let (qemu, files) = release_files();
        let without: Vec<_> = files
            .iter()
            .filter(|(n, _)| n != "assets/qemu/licenses/qemu.COPYING")
            .cloned()
            .collect();
        let error = contents_error(&without, &qemu);
        assert!(error.contains("qemu.COPYING is not the pinned"), "{error}");
        let mut with = files.clone();
        with.push(("assets/qemu/licenses/extra.txt".into(), b"x".to_vec()));
        let error = contents_error(&with, &qemu);
        assert!(error.contains("extra.txt is not the pinned"), "{error}");
        let mut changed = files;
        changed.retain(|(n, _)| n != PROVENANCE);
        let error = contents_error(&changed, &qemu);
        assert!(error.contains("release.json is not the pinned"), "{error}");
    }

    #[test]
    fn an_unexpected_native_library_is_refused() {
        let (qemu, mut files) = release_files();
        files.push((format!("{LIBS}/libextra.so"), Image::new(PAGE).build()));
        let error = contents_error(&files, &qemu);
        assert!(error.contains("libextra.so"), "{error}");
        let (qemu, mut files) = release_files();
        files.retain(|(n, _)| !n.ends_with("libjnidispatch.so"));
        let error = contents_error(&files, &qemu);
        assert!(error.contains("no libjnidispatch.so"), "{error}");
        let (qemu, mut files) = release_files();
        files.push((
            "lib/x86_64/libjnidispatch.so".into(),
            Image::new(PAGE).build(),
        ));
        assert!(contents_error(&files, &qemu).contains("arm64-v8a"));
    }

    /// Write an executable script from a child, so no fork by another test thread can inherit
    /// a write descriptor and make running it fail with "Text file busy".
    #[cfg(unix)]
    fn executable(path: &Path, body: &str) {
        use std::io::Write;
        use std::process::Stdio;
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        write!(writer.stdin.take().unwrap(), "#!/bin/sh\n{body}").unwrap();
        assert!(writer.wait().unwrap().success());
    }

    /// An `apksigner` that prints the certificates listed in `<apk>.certs`.
    #[cfg(unix)]
    fn fake_tools(dir: &Path) -> PathBuf {
        let tools = dir.join("tools");
        fs::create_dir_all(&tools).unwrap();
        executable(&tools.join("apksigner"), "cat \"$3.certs\"\n");
        tools
    }

    #[cfg(unix)]
    #[test]
    fn a_script_runs_while_other_threads_fork() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let dir = scratch("busy");
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        Command::new("true").status().unwrap();
                    }
                });
            }
            let _stop = Stop(&stop);
            for i in 0..200 {
                let tool = dir.join(format!("tool{i}"));
                executable(&tool, "exit 0\n");
                assert!(Command::new(&tool).status().unwrap().success());
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_release_carries_its_candidates_native_files() {
        let dir = scratch("qualified");
        let tools = fake_tools(&dir);
        let cert = "ab".repeat(32);
        let signed = |apk: PathBuf, who: &str| {
            fs::write(format!("{}.certs", apk.display()), certs(&[who])).unwrap();
            apk
        };
        let rc = signed(
            apk_with(
                &dir,
                "rc.apk",
                &[("libc++_shared.so", b"c++"), ("libqemu-img.so", b"img")],
            ),
            &cert,
        );
        let same = apk_with(
            &dir,
            "same.apk",
            &[("libc++_shared.so", b"c++"), ("libqemu-img.so", b"img")],
        );
        let other = apk_with(
            &dir,
            "other.apk",
            &[("libc++_shared.so", b"c++"), ("libqemu-img.so", b"new")],
        );
        let fewer = apk_with(&dir, "fewer.apk", &[("libc++_shared.so", b"c++")]);
        check_qualified(&same, &rc, &tools, &cert).unwrap();
        let error = check_qualified(&other, &rc, &tools, &cert)
            .unwrap_err()
            .to_string();
        assert!(error.contains("libqemu-img.so differs"), "{error}");
        assert!(check_qualified(&fewer, &rc, &tools, &cert).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_candidate_signed_by_another_certificate_does_not_qualify() {
        let dir = scratch("qualified-signer");
        let tools = fake_tools(&dir);
        let cert = "ab".repeat(32);
        let libs: [(&str, &[u8]); 1] = [("libc++_shared.so", b"c++")];
        let apk = apk_with(&dir, "apk.apk", &libs);
        let rc = apk_with(&dir, "rc.apk", &libs);
        for who in [
            certs(&["cd".repeat(32).as_str()]),
            certs(&[cert.as_str(), "cd"]),
        ] {
            fs::write(format!("{}.certs", rc.display()), who).unwrap();
            let error = check_qualified(&apk, &rc, &tools, &cert)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("not signed by the release certificate"),
                "{error}"
            );
        }
        fs::write(format!("{}.certs", rc.display()), certs(&[&cert])).unwrap();
        check_qualified(&apk, &rc, &tools, &cert).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_candidate_from_another_toolchain_is_named_as_that() {
        let dir = scratch("qualified-toolchain");
        let tools = fake_tools(&dir);
        let cert = "ab".repeat(32);
        let built_by = |comment| {
            Image {
                comment: Some(comment),
                ..Image::new(PAGE)
            }
            .build()
        };
        let apk = apk_with(
            &dir,
            "apk.apk",
            &[("liborigami.so", &built_by("rustc 1.100.1"))],
        );
        let rc = apk_with(
            &dir,
            "rc.apk",
            &[("liborigami.so", &built_by("rustc 1.101.0"))],
        );
        fs::write(format!("{}.certs", rc.display()), certs(&[&cert])).unwrap();
        let error = check_qualified(&apk, &rc, &tools, &cert)
            .unwrap_err()
            .to_string();
        assert!(error.contains("another Rust toolchain"), "{error}");
        assert!(
            error.contains("1.100.1") && error.contains("1.101.0"),
            "{error}"
        );
        // The same toolchain passes though the images differ, as the embedded version text does.
        let same = apk_with(
            &dir,
            "same.apk",
            &[("liborigami.so", &built_by("rustc 1.101.0"))],
        );
        check_qualified(&same, &rc, &tools, &cert).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_chd_licences_come_from_the_qemu_archive() {
        let mut qemu = Qemu {
            sha256: String::new(),
            files: BTreeMap::new(),
        };
        let error = chd_licences(&qemu).unwrap_err().to_string();
        assert!(error.contains("no licenses/libchdman-rs-"), "{error}");
        qemu.files.insert(
            "assets/qemu/licenses/libchdman-rs-0.1.0.LICENSE".into(),
            b"BSD 3-Clause License\n".to_vec(),
        );
        qemu.files
            .insert("assets/qemu/licenses/qemu.COPYING".into(), b"GPL".to_vec());
        let text = chd_licences(&qemu).unwrap();
        assert!(text.contains("libchdman-rs-0.1.0.LICENSE") && text.contains("BSD 3-Clause"));
        assert!(!text.contains("GPL"));
    }

    #[test]
    fn the_notices_target_is_the_one_the_libraries_are_built_for() {
        assert_eq!(notices::triple(QEMU_ANDROID_PLATFORM, None), TRIPLE);
    }

    #[test]
    #[ignore = "cargo metadata fetches the git dependencies of every workspace member"]
    fn the_android_notices_name_every_rust_crate_the_apk_links() {
        let base = fs::read_to_string(root().join("THIRD_PARTY_NOTICES")).unwrap();
        let mut text = notices::cli(&base, TRIPLE).unwrap();
        text.push_str(
            &app::app_notices(
                "Rust crates (app)",
                &["origami-ffi"],
                TRIPLE,
                &root().join("Cargo.toml"),
            )
            .unwrap(),
        );
        for id in ["MIT", "Apache-2.0", "MPL-2.0"] {
            assert!(text.contains(&format!("--- {id} licence text")), "{id}");
        }
        for roots in [["origami"], ["origami-ffi"]] {
            for krate in notices::crates(&root().join("Cargo.toml"), &roots, TRIPLE).unwrap() {
                assert!(
                    text.contains(&krate.id()),
                    "{} is not in the notices",
                    krate.id()
                );
            }
        }
    }

    #[test]
    fn the_copied_gradle_project_retries_a_failed_repository_fetch() {
        let copy = scratch("gradle-retries");
        copy_project(&copy).unwrap();
        let props = fs::read_to_string(copy.join("gradle.properties")).unwrap();
        let get = |key: &str| -> u64 {
            let prefix = format!("systemProp.org.gradle.internal.repository.{key}=");
            let line = props.lines().find_map(|l| l.strip_prefix(&prefix));
            line.unwrap_or_else(|| panic!("gradle.properties does not set {key}"))
                .parse()
                .unwrap()
        };
        // Gradle's defaults (3 tries, 1 s then 2 s apart) give up on a Maven Central
        // outage of a few seconds. The waits double, so tries and first wait set the window.
        let window_ms = get("initial.backoff") * ((1 << (get("max.tentatives") - 1)) - 1);
        assert!(window_ms >= 300_000, "retries ride out only {window_ms} ms");
    }

    #[test]
    fn gradle_runs_offline_only_when_the_workflow_says_its_cache_is_complete() {
        let offline = || {
            gradle(Path::new("/p"), "0.8.0", 80099, &["task"])
                .get_args()
                .any(|a| a == "--offline")
        };
        // One test, so no other test reads the variable while it changes.
        std::env::remove_var("ORIGAMI_GRADLE_OFFLINE");
        assert!(!offline());
        // The workflow sets an empty value when the cache was not an exact hit.
        std::env::set_var("ORIGAMI_GRADLE_OFFLINE", "");
        assert!(!offline());
        std::env::set_var("ORIGAMI_GRADLE_OFFLINE", "1");
        assert!(offline());
        std::env::remove_var("ORIGAMI_GRADLE_OFFLINE");
    }

    #[test]
    fn a_failed_resolve_names_the_repository_error_behind_plugin_not_found() {
        let log = "[DEBUG] [x] noise\n\
            2026 [DEBUG] [x] Error while accessing remote repository MavenRepo. Waiting 1000ms before next retry. 7 retries left\n\
            org.gradle.ResourceException: Could not resolve\n\
            Caused by: HttpRequestException: Could not GET 'https://repo.maven.apache.org/x.pom'. Received status code 503\n\
            \tat org.gradle.Foo.bar(Foo.java:1)\n";
        let text = repository_failures(log);
        assert!(text.contains("MavenRepo"), "{text}");
        assert!(text.contains("status code 503"), "{text}");
        assert!(
            !text.contains("noise") && !text.contains("Foo.java"),
            "{text}"
        );
        let many = "Caused by: x\n".repeat(50);
        assert_eq!(repository_failures(&many).lines().count(), 20);
    }

    #[test]
    #[ignore = "reads the POMs a Gradle build cached in GRADLE_USER_HOME"]
    fn the_android_notices_name_every_maven_library_the_apk_links() {
        let project = root().join("apps/android");
        let text = maven_notices(&project).unwrap();
        let lock = fs::read_to_string(project.join("app/gradle.lockfile")).unwrap();
        let mut count = 0;
        for line in lock.lines() {
            let Some((coordinate, configurations)) = line.split_once('=') else {
                continue;
            };
            if configurations
                .split(',')
                .any(|c| c == "releaseRuntimeClasspath")
            {
                count += 1;
                assert!(
                    text.contains(coordinate),
                    "{coordinate} is not in the notices"
                );
            }
        }
        assert!(count > 50, "{count}");
    }

    #[test]
    #[ignore = "downloads the pinned Android QEMU archive"]
    fn the_pinned_qemu_archive_passes() {
        let qemu = Qemu::pinned(None).unwrap();
        assert!(qemu.files.contains_key("assets/qemu/licenses/qemu.COPYING"));
        for (name, data) in &qemu.files {
            if let Some(lib) = name.strip_prefix(&format!("{LIBS}/")) {
                check_elf(lib, data, None).unwrap();
            }
        }
    }
}
