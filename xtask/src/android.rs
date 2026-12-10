//! `cargo xtask dist --app --platform android-arm64`: the Android APK, built
//! from the QEMU archive runtime.lock pins, the runner and JNI library
//! cross-built with the NDK, and the Gradle project in apps/android.

use crate::archive::{self, Result};
use crate::lock::{Lock, QEMU_ANDROID_PLATFORM};
use crate::{app, cargo, notices, root, run, target_dir};
use goblin::elf::{header, program_header, section_header, sym, Elf};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const TRIPLE: &str = "aarch64-linux-android";
const NDK: &str = "28.2.13676358";
const BUILD_TOOLS: &str = "37.0.0";
const MIN_API: u32 = 30;
const PAGE: u64 = 16384;
const APP_ID: &str = "fans.irix.origami";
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

/// major·10⁶ + minor·10⁴ + patch·100, plus N for `-rcN` or 99 for the release,
/// so codes rise through candidates to the release; a build after a tag takes its code.
pub fn version_code(version: &str) -> Result<u32> {
    let (major, minor, patch, rc, _) = parse_version(version).ok_or_else(|| {
        format!("{version} is not X.Y.Z or X.Y.Z-rcN; build from a checkout with its v* tags")
    })?;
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

pub fn build_tools() -> Result<PathBuf> {
    let dir = env_dir(&["ANDROID_HOME", "ANDROID_SDK_ROOT"])?
        .join("build-tools")
        .join(BUILD_TOOLS);
    if !dir.join("aapt2").is_file() {
        return Err(format!("{} has no aapt2; run apps/android/ci/sdk.sh", dir.display()).into());
    }
    Ok(dir)
}

fn ndk() -> Result<PathBuf> {
    let dir = env_dir(&["ANDROID_HOME", "ANDROID_SDK_ROOT"])?
        .join("ndk")
        .join(NDK);
    let llvm = dir.join("toolchains/llvm/prebuilt/linux-x86_64");
    if !llvm.is_dir() {
        return Err(format!(
            "no NDK {NDK} at {}; run apps/android/ci/sdk.sh",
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

/// What `aapt2` reports of an APK's manifest, after the checks every
/// release APK must pass.
#[derive(Debug, PartialEq)]
pub struct Badging {
    pub version_code: u64,
    pub version_name: String,
}

pub fn badging(apk: &Path, tools: &Path) -> Result<Badging> {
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
    parse_badging(&text, &tree)
}

fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!(" {key}='"))? + key.len() + 3;
    line[start..].split('\'').next()
}

fn parse_badging(text: &str, tree: &str) -> Result<Badging> {
    let package = text
        .lines()
        .find(|l| l.starts_with("package: "))
        .ok_or("aapt2 reports no package")?;
    if quoted(package, "name") != Some(APP_ID) {
        return Err(format!("the APK is not {APP_ID}: {package}").into());
    }
    let version_code = quoted(package, "versionCode")
        .and_then(|c| c.parse().ok())
        .filter(|c| *c > 0)
        .ok_or("the APK has no versionCode")?;
    let version_name = quoted(package, "versionName")
        .unwrap_or_default()
        .to_string();
    let line = |prefix: &str| text.lines().any(|l| l == prefix);
    if line("application-debuggable") {
        return Err("the APK is debuggable".into());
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
    command
}

/// The Maven libraries the APK carries, from the release runtime classpath
/// Gradle locks, each with the licences its POM declares.
fn maven_notices(project: &Path) -> Result<String> {
    let lockfile = fs::read_to_string(project.join("app/gradle.lockfile"))?;
    let cache = std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".gradle")))
        .ok_or("set GRADLE_USER_HOME or HOME")?
        .join("caches/modules-2/files-2.1");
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

/// The command-line package's notices, the app's Rust crates and Maven
/// libraries, and the texts in apps/android/notices for what those leave out.
fn notices_text(project: &Path) -> Result<String> {
    let base = fs::read_to_string(root().join("THIRD_PARTY_NOTICES"))?;
    let mut text = notices::cli(&base, TRIPLE)?;
    text.push_str(&app::app_notices(
        "Rust crates (app)",
        &["origami-ffi"],
        TRIPLE,
        &root().join("Cargo.toml"),
    )?);
    text.push_str(&maven_notices(project)?);
    text.push_str("\nQEMU's own licences are in the app's assets/qemu/licenses/.\n");
    for supplement in ["RUNTIME-SUPPLEMENT.txt", "QEMU-DIRECT-CHD.txt"] {
        text.push('\n');
        text.push_str(&fs::read_to_string(
            root().join("apps/android/notices").join(supplement),
        )?);
    }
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
pub fn dist(version: &str, release: bool, qemu_archive: Option<&Path>, out: &Path) -> Result<()> {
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
    let mut resolve = gradle(
        &first,
        version,
        code,
        &[
            "-q",
            ":app:dependencies",
            "--configuration",
            "releaseRuntimeClasspath",
        ],
    );
    resolve.stdout(std::process::Stdio::null());
    run(resolve)?;
    let notices_file = work.join("THIRD_PARTY_NOTICES");
    fs::write(&notices_file, notices_text(&first)?)?;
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
                "qemu,iris,render,android-hardware-buffer",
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
    check_jni(&fs::read(libs.join("liborigami_ffi.so"))?)?;
    let sysroot = llvm.join(format!("sysroot/usr/lib/{TRIPLE}/{MIN_API}"));
    for entry in fs::read_dir(&libs)? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        check_elf(&name, &fs::read(&path)?, Some(&sysroot))?;
    }
    let mut bindings = Command::new(root().join("crates/origami-ffi/bindings/kotlin/gen.sh"));
    bindings
        .arg(stage.join("kotlin"))
        .arg(libs.join("liborigami_ffi.so"));
    run(bindings)?;

    let artifacts = format!("-PorigamiArtifacts={}", stage.display());
    let assemble = |project: &Path| -> Result<PathBuf> {
        run(gradle(
            project,
            version,
            code,
            &[&artifacts, ":app:assembleRelease"],
        ))?;
        Ok(project.join("app/build/outputs/apk/release/app-release-unsigned.apk"))
    };
    let apk = assemble(&first)?;
    if release {
        let second = work.join("gradle-b");
        copy_project(&second)?;
        if fs::read(&apk)? != fs::read(assemble(&second)?)? {
            return Err("two clean builds of the release APK differ".into());
        }
    }
    let found = badging(&apk, &tools)?;
    if found.version_name != version {
        return Err(format!(
            "the APK's versionName is {}, not {version}",
            found.version_name
        )
        .into());
    }
    check_contents(&apk, &qemu)?;
    let file = out.join(format!("origami-{version}-{QEMU_ANDROID_PLATFORM}.apk"));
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
        let error = dist("abc1234", false, Some(missing), Path::new("/nonexistent"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("is not X.Y.Z"), "{error}");
    }

    #[test]
    fn reads_the_version_from_a_release_manifest() {
        assert_eq!(
            parse_badging(BADGING, TREE).unwrap(),
            Badging {
                version_code: 80001,
                version_name: "0.8.0-rc1".into()
            }
        );
    }

    #[test]
    fn refuses_debuggable_or_compressed_native_programs() {
        let debuggable = format!("{BADGING}application-debuggable\n");
        assert!(parse_badging(&debuggable, TREE).is_err());
        assert!(parse_badging(BADGING, &TREE.replace("=true", "=false")).is_err());
        assert!(parse_badging(
            &BADGING.replace("fans.irix.origami'", "fans.irix.origami.preview'"),
            TREE
        )
        .is_err());
    }

    /// A minimal AArch64 ET_DYN image: one LOAD segment, then optionally a
    /// PT_INTERP naming `interp`.
    fn elf(align: u64, interp: Option<&str>) -> Vec<u8> {
        let phnum: u16 = if interp.is_some() { 2 } else { 1 };
        let mut image = vec![0u8; 64];
        image[..8].copy_from_slice(b"\x7fELF\x02\x01\x01\x00");
        image[16..18].copy_from_slice(&3u16.to_le_bytes());
        image[18..20].copy_from_slice(&183u16.to_le_bytes());
        image[20..24].copy_from_slice(&1u32.to_le_bytes());
        image[32..40].copy_from_slice(&64u64.to_le_bytes());
        image[52..54].copy_from_slice(&64u16.to_le_bytes());
        image[54..56].copy_from_slice(&56u16.to_le_bytes());
        image[56..58].copy_from_slice(&phnum.to_le_bytes());
        image[58..60].copy_from_slice(&64u16.to_le_bytes());
        let data_at = 64 + 56 * u64::from(phnum);
        let size = data_at + interp.map_or(0, |i| i.len() as u64 + 1);
        let header = |kind: u32, offset: u64, filesz: u64, align: u64| {
            let mut h = Vec::new();
            h.extend(kind.to_le_bytes());
            h.extend(5u32.to_le_bytes());
            for v in [offset, offset, offset, filesz, filesz, align] {
                h.extend(v.to_le_bytes());
            }
            h
        };
        image.extend(header(1, 0, size, align));
        if let Some(interp) = interp {
            image.extend(header(3, data_at, interp.len() as u64 + 1, 1));
            image.extend(interp.as_bytes());
            image.push(0);
        }
        image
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

    fn qemu_archive(receipt: serde_json::Value, extra: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            Default::default(),
        ));
        let receipt = receipt.to_string();
        let mut files: Vec<(&str, &[u8])> = vec![
            ("android-build-receipt.json", receipt.as_bytes()),
            ("bin/qemu-system-mips64", b"emulator"),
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

    fn receipt() -> serde_json::Value {
        let sha = |d: &[u8]| archive::sha256_hex(d);
        serde_json::json!({
            "qemu_commit": "99c1859d312f9cf249e681e6ff6a14c02d590efe",
            "dirty": false,
            "triplet": "arm64-android",
            "configure": ["--with-coroutine=asm", "--enable-chd"],
            "programs": {
                "qemu-system-mips64": { "stripped_sha256": sha(b"emulator") },
                "qemu-img": { "stripped_sha256": sha(b"img") },
                "tools/sgi/qemu-sgi-machine-init": { "stripped_sha256": sha(b"init") },
            },
        })
    }

    #[test]
    fn refuses_a_qemu_archive_whose_receipt_differs() {
        let mut changed = receipt();
        changed["programs"]["qemu-img"]["stripped_sha256"] = "0".repeat(64).into();
        let error = Qemu::read(&qemu_archive(changed, &[])).err().unwrap();
        assert!(
            error
                .to_string()
                .contains("differs from the archive's qemu-img"),
            "{error}"
        );
        let mut threads = receipt();
        threads["configure"] = serde_json::json!(["--enable-chd"]);
        assert!(Qemu::read(&qemu_archive(threads, &[])).is_err());
    }

    #[test]
    fn a_qemu_archive_needs_the_coroutine_switch() {
        // The stand-in emulator is no ELF, so the receipt passes and the symbol check fails.
        let error = Qemu::read(&qemu_archive(receipt(), &[])).err().unwrap();
        assert!(
            error.to_string().contains("Malformed")
                || error.to_string().contains("ELF")
                || error.to_string().contains("coroutine"),
            "{error}"
        );
    }

    #[test]
    fn a_qemu_archive_may_not_repeat_a_file() {
        let error = Qemu::read(&qemu_archive(receipt(), &[("./bin/qemu-img", b"img")]))
            .err()
            .unwrap();
        assert!(error.to_string().contains("twice"), "{error}");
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
