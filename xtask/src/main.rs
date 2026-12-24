//! Build tasks for the product: fetch the pinned QEMU and Instigator
//! releases, run the tests against them, and lay out the release archive.
//!
//! ```text
//! cargo xtask runtime [--platform P] [--qemu-archive FILE]
//! cargo xtask test    [--only unit|runtime|workflows] [--qemu-archive FILE]
//! cargo xtask dist    [--qemu-archive FILE] [--out DIR]
//! cargo xtask dist --app [--prebuild DIR | --prebuilt DIR] [--target TRIPLE]
//! cargo xtask dist --app --platform android-arm64 [--debug] [--qemu-archive FILE] [--out DIR]
//! cargo xtask container [--image REF] [--cache DIR] [--pids-limit N] [--memory-gib N] -- ARGS...
//! cargo xtask ndk-cargo SUBCOMMAND [ARGS...]
//! cargo xtask verify-apk APK --cert SHA256 [--unsigned APK] [--previous APK] [--qualified APK] [--qemu-archive FILE]
//! cargo xtask universal --arm64 FILE --x86_64 FILE [--out DIR]
//! cargo xtask bump    qemu|instigator TAG
//! cargo xtask stills
//! cargo xtask tokens [--check]
//! cargo xtask icons [--check]
//! cargo xtask selftest --display [--out DIR]
//! cargo xtask setup android [--check] [--default] [sdk | build-tools | emulator | rust]...
//! cargo xtask check android-cfg
//! cargo xtask bindings kotlin|swift|csharp --out DIR [--library FILE] | check --library FILE
//! ```

mod android;
mod app;
mod archive;
mod bindings;
mod check;
mod container;
mod design;
mod icons;
mod instigator;
mod lock;
mod notices;
mod selftest;
mod setup;
mod stills;
mod tokens;
mod universal;

use archive::Result;
use lock::{Asset, Lock, Pin, PLATFORMS};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    // A cross-built xtask.exe runs where its build path does not exist.
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    if built.join("runtime.lock").is_file() {
        built.to_path_buf()
    } else {
        std::env::current_dir().unwrap()
    }
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"))
}

fn exe(name: &str, platform: &str) -> String {
    if platform.starts_with("windows") {
        format!("{name}.exe")
    } else {
        name.into()
    }
}

#[derive(Default)]
struct Options {
    platform: Option<String>,
    qemu_archive: Option<PathBuf>,
    out: Option<PathBuf>,
    app: bool,
    debug: bool,
    display: bool,
    only: Option<String>,
    target: Option<String>,
    prebuild: Option<PathBuf>,
    prebuilt: Option<PathBuf>,
    arm64: Option<PathBuf>,
    x86_64: Option<PathBuf>,
    cert: Option<String>,
    unsigned: Option<PathBuf>,
    previous: Option<PathBuf>,
    qualified: Option<PathBuf>,
    positional: Vec<String>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--platform" => options.platform = Some(value("--platform")?),
            "--qemu-archive" => options.qemu_archive = Some(value("--qemu-archive")?.into()),
            "--out" => options.out = Some(value("--out")?.into()),
            "--app" => options.app = true,
            "--debug" => options.debug = true,
            "--display" => options.display = true,
            "--only" => options.only = Some(value("--only")?),
            "--target" => options.target = Some(value("--target")?),
            "--prebuild" => options.prebuild = Some(value("--prebuild")?.into()),
            "--prebuilt" => options.prebuilt = Some(value("--prebuilt")?.into()),
            "--arm64" => options.arm64 = Some(value("--arm64")?.into()),
            "--x86_64" => options.x86_64 = Some(value("--x86_64")?.into()),
            "--cert" => options.cert = Some(value("--cert")?),
            "--unsigned" => options.unsigned = Some(value("--unsigned")?.into()),
            "--previous" => options.previous = Some(value("--previous")?.into()),
            "--qualified" => options.qualified = Some(value("--qualified")?.into()),
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}").into()),
            _ => options.positional.push(arg.clone()),
        }
    }
    if let Some(platform) = &options.platform {
        if !PLATFORMS.contains(&platform.as_str()) && platform != lock::QEMU_ANDROID_PLATFORM {
            return Err(format!("unknown platform {platform}; one of {PLATFORMS:?}").into());
        }
    }
    Ok(options)
}

/// A directory's files, with their contents, for comparing two trees.
fn contents(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for rel in archive::list(dir)? {
        if dir.join(&rel).is_file() {
            files.insert(rel.clone(), fs::read(dir.join(&rel))?);
        }
    }
    Ok(files)
}

fn configs_dir() -> PathBuf {
    root().join("resources/instigator/configs")
}

/// Stops when the install configurations compiled into the product differ
/// from the ones the pinned Instigator carries, because the recipes would
/// then describe a different Instigator than the one that runs them.
fn check_configs(instigator: &Path) -> Result<()> {
    if contents(&configs_dir())? != contents(&instigator.join("configs"))? {
        return Err(format!(
            "resources/instigator/configs differs from the configs in the pinned Instigator; \
             run `cargo xtask bump instigator {}` to refresh them",
            Lock::read(&root().join("runtime.lock"))?.instigator.tag
        )
        .into());
    }
    Ok(())
}

/// Where a QEMU archive keeps its keymaps. QEMU moved them under `share/qemu`
/// in sgi-origami 11.1.90 (upstream e27ef99da0a); the pinned 11.1.50-1 still
/// has them at `share/keymaps`. Drop the old path once the pin moves past it.
fn keymaps_dir(qemu_dir: &Path) -> Result<PathBuf> {
    for rel in ["share/qemu/keymaps", "share/keymaps"] {
        let path = qemu_dir.join(rel);
        if path.is_dir() {
            return Ok(path);
        }
    }
    Err("the QEMU archive has no share/qemu/keymaps or share/keymaps".into())
}

/// Downloads the pinned releases and lays them out as the product expects
/// them under `target/runtime/<platform>/`, returning that directory:
///
/// ```text
/// bin/instigator              libexec/origami/qemu-*, DLLs
/// share/origami/qemu/keymaps  share/origami/licenses/
/// ```
fn runtime(platform: &str, qemu_archive: Option<&Path>) -> Result<PathBuf> {
    let lock = Lock::read(&root().join("runtime.lock"))?;
    let base = target_dir().join("runtime");
    let cache = base.join("downloads");
    let qemu_file = match qemu_archive {
        Some(path) => path.to_path_buf(),
        None => {
            let asset = &lock.qemu.platforms[platform];
            archive::fetch(&asset.url, &asset.sha256, &cache)?
        }
    };
    let instigator = &lock.instigator.platforms[platform];
    let instigator_file = match &instigator.commit {
        Some(_) => None,
        None => Some(archive::fetch(&instigator.url, &instigator.sha256, &cache)?),
    };

    let dir = base.join(platform);
    let instigator_pin = match &instigator.commit {
        Some(commit) => format!("{commit} {}", instigator::go_version()?),
        None => instigator.pin().to_string(),
    };
    let stamp = format!(
        "qemu {} {}\ninstigator {} {}\n",
        lock.qemu.tag,
        archive::sha256_file(&qemu_file)?,
        lock.instigator.tag,
        instigator_pin
    );
    let stamp_file = dir.join("stamp");
    if fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp) {
        return Ok(dir.join("tree"));
    }

    let raw = dir.join("raw");
    let (qemu_dir, instigator_dir, tree) =
        (raw.join("qemu"), raw.join("instigator"), dir.join("tree"));
    archive::unpack(&qemu_file, &qemu_dir)?;
    match (&instigator_file, &instigator.commit) {
        (Some(file), _) => archive::unpack(file, &instigator_dir)?,
        (None, Some(commit)) => instigator::build(
            platform,
            commit,
            &lock.instigator.tag,
            &cache,
            &instigator_dir,
        )?,
        (None, None) => unreachable!("Lock::read gives every asset an archive or a commit"),
    }
    check_configs(&instigator_dir)?;

    for required in ["qemu-system-mips64", "qemu-img", "qemu-sgi-machine-init"] {
        let path = qemu_dir.join("bin").join(exe(required, platform));
        if !path.is_file() {
            return Err(format!("the QEMU archive has no bin/{}", exe(required, platform)).into());
        }
    }
    let keymaps = keymaps_dir(&qemu_dir)?;
    if tree.exists() {
        fs::remove_dir_all(&tree)?;
    }
    // Origami starts no Itanium machine yet, and this program adds about 50 MB.
    let itanium = qemu_dir.join("bin").join(exe("qemu-system-ia64", platform));
    if itanium.exists() {
        fs::remove_file(itanium)?;
    }
    archive::copy_tree(&qemu_dir.join("bin"), &tree.join("libexec/origami"))?;
    archive::copy_tree(&keymaps, &tree.join("share/origami/qemu/keymaps"))?;
    let licenses = tree.join("share/origami/licenses");
    if qemu_dir.join("licenses").is_dir() {
        archive::copy_tree(&qemu_dir.join("licenses"), &licenses)?;
    }
    let name = exe("instigator", platform);
    archive::copy_file(&instigator_dir.join(&name), &tree.join("bin").join(&name))?;
    for file in ["LICENSE", "THIRD_PARTY_NOTICES"] {
        if instigator_dir.join(file).is_file() {
            archive::copy_file(
                &instigator_dir.join(file),
                &licenses.join(format!("instigator.{file}")),
            )?;
        }
    }
    fs::remove_dir_all(&raw)?;
    fs::write(&stamp_file, stamp)?;
    Ok(tree)
}

fn native(options: &Options) -> Result<&'static str> {
    native_on(lock::host_platform()?, options)
}

fn native_on(host: &'static str, options: &Options) -> Result<&'static str> {
    if let Some(platform) = &options.platform {
        let apple = host == "macos-x86_64"
            && platform == "macos-arm64"
            && options.target.as_deref() == Some("aarch64-apple-darwin");
        let cross = options.app
            && ((platform == "windows-x86_64"
                && (options.target.is_some() || options.prebuilt.is_some()))
                // The NDK's compilers run only on x86-64 Linux.
                || (platform == lock::QEMU_ANDROID_PLATFORM && host == "linux-x86_64"));
        if platform != host && !cross && !apple {
            return Err(format!("this task builds for {host}, not {platform}").into());
        }
        if let Some(known) = PLATFORMS.iter().find(|p| **p == platform) {
            return Ok(known);
        }
        if platform == lock::QEMU_ANDROID_PLATFORM {
            return Ok(lock::QEMU_ANDROID_PLATFORM);
        }
    }
    Ok(host)
}

fn cargo(args: &[&str]) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
    command.args(args).current_dir(root());
    command
}

fn run(mut command: Command) -> Result<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(format!("{command:?} failed: {status}").into());
    }
    Ok(())
}

/// Which parts of `cargo xtask test` to run: unit, runtime contract, workflows, or default (unit + runtime).
fn test_parts(only: Option<&str>) -> Result<(bool, bool, bool)> {
    match only {
        None => Ok((true, true, false)),
        Some("unit") => Ok((true, false, false)),
        Some("runtime") => Ok((false, true, false)),
        Some("workflows") => Ok((false, false, true)),
        Some(other) => Err(format!("--only takes unit, runtime, or workflows, not {other}").into()),
    }
}

fn test(options: &Options) -> Result<()> {
    let (unit, contract, workflows) = test_parts(options.only.as_deref())?;
    let platform = native(options)?;
    let env_runtime = std::env::var_os("ORIGAMI_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    // The workspace tests run against stand-in runtimes, so only contract/workflow runs need QEMU.
    let runtime_dir = if contract {
        Some(runtime(platform, options.qemu_archive.as_deref())?.join("libexec/origami"))
    } else if workflows {
        Some(match env_runtime {
            Some(dir) => dir,
            None => runtime(platform, options.qemu_archive.as_deref())?.join("libexec/origami"),
        })
    } else {
        None
    };
    if unit {
        // Every failing test binary in one run, not just the first.
        run(cargo(&["test", "--locked", "--no-fail-fast"]))?;
    }
    if contract {
        let rt_dir = runtime_dir.as_ref().unwrap();
        let mut command = cargo(&[
            "test",
            "--locked",
            "--test",
            "runtime",
            "--",
            "--include-ignored",
        ]);
        command.env("ORIGAMI_RUNTIME_DIR", rt_dir);
        run(command)?;
    }
    if workflows {
        let rt_dir = runtime_dir.as_ref().unwrap();
        run(cargo(&["build", "--locked", "--bin", "origami"]))?;
        let mut command = cargo(&[
            "test",
            "--locked",
            "--test",
            "workflows",
            "--",
            "--test-threads=1",
        ]);
        command.env("ORIGAMI_RUNTIME_DIR", rt_dir);
        run(command)?;
    }
    Ok(())
}

/// `0.4.1` at a release tag, `0.4.0-5-gabc1234` after one, `-dirty` with
/// tracked edits, and the bare commit without a `v*` tag. A commit with several
/// tags is the pushed one, else the highest, a release above its candidates.
fn describe() -> String {
    let pushed = std::env::var("GITHUB_REF_TYPE")
        .ok()
        .filter(|kind| kind == "tag")
        .and_then(|_| std::env::var("GITHUB_REF_NAME").ok());
    describe_in(&root(), pushed.as_deref())
}

fn describe_in(tree: &Path, pushed: Option<&str>) -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .args(["--no-optional-locks", "-C"])
            .arg(tree)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
    };
    // Not git describe alone: checkout leaves a pushed tag lightweight, and describe ranks that below an annotated rc.
    let at_head = git(&[
        "-c",
        "versionsort.suffix=-rc",
        "tag",
        "--points-at",
        "HEAD",
        "--list",
        "v[0-9]*",
        "--sort=-version:refname",
    ])
    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    .unwrap_or_default();
    let tags: Vec<&str> = at_head.lines().collect();
    let tag = pushed
        .filter(|p| tags.contains(p))
        .or(tags.first().copied());
    let Some(out) = (match tag {
        Some(tag) => Some(tag.to_string()),
        None => git(&["describe", "--tags", "--match", "v[0-9]*", "--always"])
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned()),
    }) else {
        return "unknown".into();
    };
    let mut version = out.trim().to_string();
    if version.is_empty() {
        return "unknown".into();
    }
    git(&["update-index", "-q", "--refresh"]);
    if git(&["diff-index", "--quiet", "HEAD", "--"]).is_none() {
        version.push_str("-dirty");
    }
    version
        .strip_prefix('v')
        .map(str::to_string)
        .unwrap_or(version)
}

/// Every app puts its own iris runner at bin/origami, so the plain one is not built.
fn skips_plain_runner(options: &Options) -> bool {
    options.app && options.prebuilt.is_none()
}

fn dist(options: &Options) -> Result<()> {
    let platform = native(options)?;
    let version = describe();
    // The builds below embed this, so the CLI, the app and its bundle name the same version.
    if version.starts_with(|c: char| c.is_ascii_digit()) && version.contains('.') {
        std::env::set_var("ORIGAMI_VERSION", &version);
    }
    if options.debug && platform != lock::QEMU_ANDROID_PLATFORM {
        return Err(
            "--debug builds the Android debug variant; use --platform android-arm64".into(),
        );
    }
    if let Some(dir) = &options.prebuild {
        return app::prebuild(platform, dir, options.target.as_deref());
    }
    if platform == lock::QEMU_ANDROID_PLATFORM {
        let out = options
            .out
            .clone()
            .unwrap_or_else(|| target_dir().join("dist"));
        fs::create_dir_all(&out)?;
        return android::dist(
            &version,
            android::is_release(&version),
            options.debug,
            options.qemu_archive.as_deref(),
            &out,
        );
    }
    let tree = runtime(platform, options.qemu_archive.as_deref())?;
    let prebuilt = options.prebuilt.as_deref();
    let release = match &options.target {
        Some(target) => target_dir().join(target).join("release"),
        None => target_dir().join("release"),
    };
    let name = exe("origami", platform);
    let skip_plain = skips_plain_runner(options);
    let built = match prebuilt {
        Some(dir) => dir.join(&name),
        None => {
            if !skip_plain {
                let mut build = cargo(&["build", "--release", "--locked", "--bin", "origami"]);
                build.args(options.target.iter().flat_map(|t| ["--target", t]));
                run(build)?;
            }
            release.join(&name)
        }
    };
    let top = format!("origami-cli-{version}");
    let stage = target_dir().join("dist").join(platform).join("tree");
    if stage.exists() {
        fs::remove_dir_all(&stage)?;
    }
    archive::copy_tree(&tree, &stage)?;
    if !skip_plain {
        archive::copy_file(&built, &stage.join("bin").join(&name))?;
    }
    let licenses = stage.join("share/origami/licenses");
    archive::copy_file(&root().join("LICENSE"), &licenses.join("origami.LICENSE"))?;
    fs::write(
        licenses.join("QEMU_SOURCE.txt"),
        origami_credits::qemu_source_file()?,
    )?;
    // A cross-built package has no cargo where it is assembled; its notices
    // were generated with the Rust parts.
    let notices = match prebuilt {
        Some(dir) => fs::read_to_string(dir.join("THIRD_PARTY_NOTICES"))?,
        None => {
            let base = fs::read_to_string(root().join("THIRD_PARTY_NOTICES"))?;
            notices::cli(&base, notices::triple(platform, options.target.as_deref()))?
        }
    };
    fs::create_dir_all(&licenses)?;
    fs::write(licenses.join("THIRD_PARTY_NOTICES"), notices)?;

    let out = options
        .out
        .clone()
        .unwrap_or_else(|| target_dir().join("dist"));
    fs::create_dir_all(&out)?;
    if options.app {
        return app::dist(
            &app::Product {
                platform,
                version: &version,
                stage: &stage,
                out: &out,
            },
            options,
        );
    }
    let file = out.join(format!(
        "{top}-{platform}.{}",
        lock::archive_extension(platform)
    ));
    archive::pack(&stage, &top, &file)?;
    println!("{}", file.display());
    Ok(())
}

fn github_text(repo: &str, tag: &str, asset: &str) -> Result<String> {
    let url = lock::download_url(repo, tag, asset);
    Ok(String::from_utf8(archive::http_get(&url)?)?)
}

/// The commit a tag names, which `git ls-remote` reports on the peeled line
/// of an annotated tag.
fn tag_commit(repo: &str, tag: &str) -> Result<String> {
    let url = format!("https://github.com/{repo}.git");
    let out = Command::new("git")
        .args([
            "ls-remote",
            &url,
            &format!("refs/tags/{tag}^{{}}"),
            &format!("refs/tags/{tag}"),
        ])
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let found = text.lines().filter_map(|l| l.split_once('\t'));
    let commit = found
        .clone()
        .find(|(_, name)| name.ends_with("^{}"))
        .or_else(|| found.clone().next())
        .map(|(sha, _)| sha.to_string());
    commit.ok_or_else(|| format!("cannot find tag {tag} in {url}").into())
}

/// Each platform's checksum from the release's published list, falling back
/// to a per-archive `.sha256` file for any platform the combined list lacks.
/// A release that has neither list is reported as that, not as every
/// archive missing.
fn release_pin(
    repo: &str,
    tag: &str,
    combined: &str,
    asset_name: &dyn Fn(&str) -> Result<String>,
    source_platform: Option<&str>,
    read_asset: impl Fn(&str) -> Result<String>,
) -> Result<Pin> {
    let combined_sums = match read_asset(combined) {
        Ok(text) => lock::parse_checksums(&text),
        Err(error) => {
            eprintln!("note: {repo} {tag} has no usable {combined} ({error}); trying per-archive .sha256 files");
            BTreeMap::new()
        }
    };
    let mut platforms = BTreeMap::new();
    let mut missing = Vec::new();
    let android = (repo == lock::QEMU_REPO).then_some(lock::QEMU_ANDROID_PLATFORM);
    for platform in PLATFORMS.into_iter().chain(android) {
        let asset = asset_name(platform)?;
        let hash = match combined_sums.get(&asset) {
            Some(hash) => Some(hash.clone()),
            None => read_asset(&format!("{asset}.sha256"))
                .ok()
                .and_then(|text| lock::parse_checksums(&text).remove(&asset)),
        };
        match hash {
            Some(sha256) => {
                platforms.insert(
                    platform.to_string(),
                    Asset::release(lock::download_url(repo, tag, &asset), sha256),
                );
            }
            // No archive for this platform yet: build the tagged source.
            None if source_platform == Some(platform) => {
                platforms.insert(
                    platform.to_string(),
                    Asset {
                        url: String::new(),
                        sha256: String::new(),
                        commit: Some(tag_commit(repo, tag)?),
                    },
                );
            }
            None if android == Some(platform) => {}
            None => missing.push(asset),
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "{repo} release {tag} has no checksum for: {}",
            missing.join(", ")
        )
        .into());
    }
    Ok(Pin {
        tag: tag.into(),
        platforms,
    })
}

/// Replaces the embedded configs with the ones in the Instigator archive at
/// `pin`, checking that archive has them before anything is removed.
fn refresh_configs(pin: &Pin) -> Result<()> {
    // A source-built platform has no archive to read the configs from.
    let has_archive = |p: &str| pin.platforms.get(p).is_some_and(|a| a.commit.is_none());
    let platform = lock::host_platform()
        .ok()
        .filter(|p| has_archive(p))
        .or_else(|| PLATFORMS.iter().copied().find(|p| has_archive(p)))
        .ok_or("no platform has an Instigator archive")?;
    let asset = &pin.platforms[platform];
    let file = archive::fetch(
        &asset.url,
        &asset.sha256,
        &target_dir().join("runtime/downloads"),
    )?;
    let unpacked = target_dir().join("runtime/bump-instigator");
    archive::unpack(&file, &unpacked)?;
    if !unpacked.join("configs").is_dir() {
        return Err(format!("{} has no configs/ directory", asset.url).into());
    }
    let staged = configs_dir().with_extension("new");
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    archive::copy_tree(&unpacked.join("configs"), &staged)?;
    fs::remove_dir_all(configs_dir())?;
    fs::rename(&staged, configs_dir())?;
    fs::remove_dir_all(&unpacked)?;
    Ok(())
}

fn bump(what: &str, tag: &str) -> Result<()> {
    let path = root().join("runtime.lock");
    let mut lock = Lock::read(&path)?;
    match what {
        "qemu" => {
            lock.qemu.update_qemu_release(release_pin(
                lock::QEMU_REPO,
                tag,
                "SHA256SUMS",
                &|p| Ok(lock::qemu_asset_name(tag, p)),
                None,
                |asset| github_text(lock::QEMU_REPO, tag, asset),
            )?)?;
        }
        "instigator" => {
            // Releases have no Windows arm64 archive yet, so that platform is
            // built from the tag's source.
            lock.instigator.update_release(release_pin(
                lock::INSTIGATOR_REPO,
                tag,
                "checksums.txt",
                &|p| lock::instigator_asset_name(tag, p).map_err(Into::into),
                Some("windows-arm64"),
                |asset| github_text(lock::INSTIGATOR_REPO, tag, asset),
            )?);
            // Before the lock changes, so a release that cannot supply the
            // configs leaves both the lock and the configs as they were.
            refresh_configs(&lock.instigator)?;
            eprintln!(
                "refreshed resources/instigator/configs, replacing any local edits; also update \
                 the tag named in the READMEs under resources/instigator and crates/*/tests/data, \
                 and refresh the transcripts there if Instigator changed them"
            );
        }
        other => return Err(format!("bump qemu or bump instigator, not {other}").into()),
    }
    fs::write(&path, lock::render(&lock))?;
    eprintln!("runtime.lock now pins {what} {tag}");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = (|| -> Result<()> {
        let Some((command, rest)) = args.split_first() else {
            return Err(
                "usage: cargo xtask runtime | test | selftest --display | dist | container | setup android | bindings | stills | bump qemu|instigator TAG | tokens [--check] | icons [--check] | check android-cfg".into(),
            );
        };
        if command == "bindings" {
            return bindings::run_bindings(rest);
        }
        if command == "setup" {
            return setup::run_setup(rest);
        }
        if command == "stills" {
            return stills::run();
        }
        if command == "check" {
            return match rest {
                [what] if what == "android-cfg" => check::android_cfg(&root()),
                _ => Err("usage: cargo xtask check android-cfg".into()),
            };
        }
        if command == "container" {
            return container::run(rest);
        }
        if command == "ndk-cargo" {
            return android::ndk_cargo_run(rest);
        }
        if command == "icons" {
            let check = match rest {
                [] => false,
                [flag] if flag == "--check" => true,
                _ => return Err("usage: cargo xtask icons [--check]".into()),
            };
            return icons::run(&root(), check);
        }
        if command == "tokens" {
            let check = match rest {
                [] => false,
                [flag] if flag == "--check" => true,
                _ => return Err("usage: cargo xtask tokens [--check]".into()),
            };
            return tokens::run(&root(), check);
        }
        let options = parse(rest)?;
        match command.as_str() {
            "runtime" => {
                let platform = match &options.platform {
                    Some(platform) => platform.as_str(),
                    None => lock::host_platform()?,
                };
                println!(
                    "{}",
                    runtime(platform, options.qemu_archive.as_deref())?.display()
                );
                Ok(())
            }
            "universal" => match (&options.arm64, &options.x86_64) {
                (Some(arm64), Some(x86_64)) => {
                    let out = options
                        .out
                        .clone()
                        .unwrap_or_else(|| target_dir().join("dist"));
                    universal::run_universal(arm64, x86_64, &out)
                }
                _ => Err(
                    "usage: cargo xtask universal --arm64 FILE --x86_64 FILE [--out DIR]".into(),
                ),
            },
            "selftest" if options.display => selftest::run_display(options.out.clone()),
            "selftest" => Err("usage: cargo xtask selftest --display [--out DIR]".into()),
            "test" => test(&options),
            "verify-apk" => match (options.positional.as_slice(), &options.cert) {
                ([apk], Some(cert)) => {
                    let signed = android::Signed {
                        apk: Path::new(apk),
                        cert,
                        unsigned: options.unsigned.as_deref(),
                        previous: options.previous.as_deref(),
                        qualified: options.qualified.as_deref(),
                        qemu_archive: options.qemu_archive.as_deref(),
                    };
                    let receipt = android::verify(&signed, &describe())?;
                    println!("{}", serde_json::to_string_pretty(&receipt)?);
                    Ok(())
                }
                _ => Err("usage: cargo xtask verify-apk APK --cert SHA256 [--unsigned APK] [--previous APK] [--qualified APK] [--qemu-archive FILE]".into()),
            },
            "dist" => dist(&options),
            "bump" => match options.positional.as_slice() {
                [what, tag] => bump(what, tag),
                _ => Err("usage: cargo xtask bump qemu|instigator TAG".into()),
            },
            other => Err(format!("unknown task {other}").into()),
        }
    })();
    if let Err(error) = result {
        eprintln!("xtask: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repo whose one commit has the tags `tags`, each `(name, annotated)`, in order.
    fn tagged_repo(name: &str, tags: &[(&str, bool)]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("xtask-describe-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        run(&["init", "-q"]);
        run(&["commit", "-q", "--allow-empty", "-m", "first"]);
        for (tag, annotated) in tags {
            if *annotated {
                run(&["tag", "-a", "-m", tag, tag]);
            } else {
                run(&["tag", tag]);
            }
        }
        dir
    }

    #[test]
    fn only_picks_one_part_of_the_test_task() {
        assert_eq!(test_parts(None).unwrap(), (true, true, false));
        assert_eq!(test_parts(Some("unit")).unwrap(), (true, false, false));
        assert_eq!(test_parts(Some("runtime")).unwrap(), (false, true, false));
        assert_eq!(test_parts(Some("workflows")).unwrap(), (false, false, true));
        assert!(test_parts(Some("both")).is_err());
        let options = parse(&["--only".into(), "workflows".into()]).unwrap();
        assert_eq!(options.only.as_deref(), Some("workflows"));
    }

    #[test]
    fn an_intel_mac_builds_for_apple_silicon_only_when_given_the_target() {
        let mut options = Options {
            platform: Some("macos-arm64".into()),
            ..Options::default()
        };
        assert!(native_on("macos-x86_64", &options).is_err());
        options.target = Some("aarch64-apple-darwin".into());
        assert_eq!(native_on("macos-x86_64", &options).unwrap(), "macos-arm64");
        assert!(native_on("linux-x86_64", &options).is_err());
    }

    #[test]
    fn an_app_skips_the_plain_runner_build_unless_one_is_supplied() {
        let app = Options {
            app: true,
            ..Options::default()
        };
        assert!(skips_plain_runner(&app));
        let prebuilt = Options {
            app: true,
            prebuilt: Some("prebuilt".into()),
            ..Options::default()
        };
        assert!(!skips_plain_runner(&prebuilt));
        assert!(!skips_plain_runner(&Options::default()));
    }

    #[test]
    fn a_release_tag_beats_its_candidate_at_one_commit() {
        // actions/checkout leaves the pushed tag lightweight, and git describe prefers annotated tags.
        let dir = tagged_repo("checkout", &[("v0.8.0-rc7", true), ("v0.8.0", false)]);
        assert_eq!(describe_in(&dir, Some("v0.8.0")), "0.8.0");
        assert_eq!(describe_in(&dir, None), "0.8.0");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_release_tag_beats_its_candidate_when_both_are_annotated() {
        let dir = tagged_repo("annotated", &[("v0.8.0", true), ("v0.8.0-rc7", true)]);
        assert_eq!(describe_in(&dir, None), "0.8.0");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_pushed_candidate_is_kept_when_its_release_is_also_at_the_commit() {
        let dir = tagged_repo("rerun", &[("v0.8.0-rc7", true), ("v0.8.0", true)]);
        assert_eq!(describe_in(&dir, Some("v0.8.0-rc7")), "0.8.0-rc7");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_highest_candidate_wins_without_a_release_and_a_later_commit_is_after_the_tag() {
        let dir = tagged_repo("rcs", &[("v0.8.0-rc9", true), ("v0.8.0-rc10", false)]);
        assert_eq!(describe_in(&dir, None), "0.8.0-rc10");
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        };
        run(&["commit", "-q", "--allow-empty", "-m", "second"]);
        assert!(describe_in(&dir, None).contains("-1-g"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn qemu_release_pin_reads_all_seven_published_archives() {
        let tag = "sgi-origami-11.1.90-6";
        let expected: BTreeMap<_, _> = PLATFORMS
            .into_iter()
            .chain(["android-arm64"])
            .enumerate()
            .map(|(n, platform)| (platform, format!("{n:064x}")))
            .collect();
        let sums: String = expected
            .iter()
            .map(|(platform, hash)| format!("{hash}  {}\n", lock::qemu_asset_name(tag, platform)))
            .collect();
        let pin = release_pin(
            lock::QEMU_REPO,
            tag,
            "SHA256SUMS",
            &|platform| Ok(lock::qemu_asset_name(tag, platform)),
            None,
            |asset| {
                assert_eq!(asset, "SHA256SUMS");
                Ok(sums.clone())
            },
        )
        .unwrap();
        assert_eq!(pin.platforms.len(), expected.len());
        for (platform, hash) in expected {
            assert_eq!(pin.platforms[platform].sha256, hash);
        }
        assert_eq!(
            pin.platforms["android-arm64"].url,
            "https://github.com/jamesbraid/qemu-sgi-origami/releases/download/sgi-origami-11.1.90-6/sgi-origami-11.1.90-6-android-arm64.tar.gz"
        );
    }

    #[test]
    fn qemu_release_pin_accepts_android_fallback_and_desktop_only_releases() {
        let tag = "sgi-origami-test";
        let hash = "ca".repeat(32);
        let android = lock::qemu_asset_name(tag, "android-arm64");
        let sums: String = PLATFORMS
            .into_iter()
            .map(|platform| format!("{hash}  {}\n", lock::qemu_asset_name(tag, platform)))
            .collect();
        for available in [false, true] {
            let pin = release_pin(
                lock::QEMU_REPO,
                tag,
                "SHA256SUMS",
                &|platform| Ok(lock::qemu_asset_name(tag, platform)),
                None,
                |asset| {
                    if asset == "SHA256SUMS" {
                        return Ok(sums.clone());
                    }
                    assert_eq!(asset, format!("{android}.sha256"));
                    if available {
                        Ok(format!("{hash}  {android}\n"))
                    } else {
                        Err("release has only desktop archives".into())
                    }
                },
            )
            .unwrap();
            assert_eq!(
                pin.platforms.len(),
                PLATFORMS.len() + usize::from(available)
            );
            assert_eq!(pin.platforms.contains_key("android-arm64"), available);
        }
    }

    /// Packs a synthetic QEMU archive holding a keymap directory at each path
    /// in `keymap_dirs` (paths inside the archive) and unpacks it, so detection
    /// sees what `runtime` sees.
    fn unpacked_archive(name: &str, keymap_dirs: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-keymaps-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let tree = dir.join("tree");
        fs::create_dir_all(tree.join("bin")).unwrap();
        fs::write(tree.join("bin/qemu-img"), b"").unwrap();
        for rel in keymap_dirs {
            fs::create_dir_all(tree.join(rel)).unwrap();
            fs::write(tree.join(rel).join("en-us"), b"").unwrap();
        }
        let archive = dir.join("qemu.tar.gz");
        archive::pack(&tree, "qemu-1", &archive).unwrap();
        let unpacked = dir.join("unpacked");
        archive::unpack(&archive, &unpacked).unwrap();
        unpacked.join("qemu-1")
    }

    #[test]
    fn finds_keymaps_under_share_qemu() {
        let qemu = unpacked_archive("new", &["share/qemu/keymaps"]);
        assert_eq!(keymaps_dir(&qemu).unwrap(), qemu.join("share/qemu/keymaps"));
    }

    #[test]
    fn finds_keymaps_at_the_pinned_old_path() {
        let qemu = unpacked_archive("old", &["share/keymaps"]);
        assert_eq!(keymaps_dir(&qemu).unwrap(), qemu.join("share/keymaps"));
    }

    #[test]
    fn prefers_the_new_path_when_both_exist() {
        let qemu = unpacked_archive("both", &["share/keymaps", "share/qemu/keymaps"]);
        assert_eq!(keymaps_dir(&qemu).unwrap(), qemu.join("share/qemu/keymaps"));
    }

    #[test]
    fn rejects_an_archive_without_keymaps() {
        let qemu = unpacked_archive("none", &[]);
        let error = keymaps_dir(&qemu).unwrap_err().to_string();
        assert_eq!(
            error,
            "the QEMU archive has no share/qemu/keymaps or share/keymaps"
        );
    }
}
