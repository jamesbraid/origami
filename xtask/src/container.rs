//! `cargo xtask container [OPTIONS] -- ARGS...`: `cargo xtask ARGS...` in the build image that
//! apps/android/ci/Containerfile describes, with the mounts and limits a build there needs.

use crate::archive::{self, Result};
use crate::{android, root};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};

const CI_DIR: &str = "apps/android/ci";
const IMAGE: &str = "localhost/origami-android-build";
/// Gradle and the Kotlin daemon start threads per CPU, and podman's default of 2048 processes
/// ends a build on a large host with "unable to create native thread".
const PIDS_LIMIT: u32 = 32768;
const MEMORY_GIB: u32 = 48;
/// xtask options that read a file or directory, which the container gets as a read-only mount.
const INPUT_OPTIONS: [&str; 7] = [
    "--qemu-archive",
    "--prebuilt",
    "--arm64",
    "--x86_64",
    "--unsigned",
    "--previous",
    "--qualified",
];

/// The pinned compiler is checked where the build runs, then xtask replaces the shell.
const ENTRY: &str = r#"want=$(cat apps/android/ci/rust-version); have=$(rustc --version | cut -d' ' -f2)
[ "$have" = "$want" ] || { echo "the image's rustc $have is not the pinned $want; omit --image to build a matching image, or build yours with --build-arg RUST_VERSION=$want" >&2; exit 1; }
case $1 in dist|ndk-cargo|verify-apk) cargo xtask setup android sdk || exit 1;; esac
exec cargo xtask "$@""#;

#[derive(Debug, PartialEq)]
struct Settings {
    image: Option<String>,
    cache: Option<PathBuf>,
    pids_limit: u32,
    memory_gib: u32,
    inner: Vec<String>,
}

const USAGE: &str =
    "usage: cargo xtask container [--image REF] [--cache DIR] [--pids-limit N] [--memory-gib N] -- ARGS...";

fn parse(args: &[String]) -> Result<Settings> {
    let mut settings = Settings {
        image: None,
        cache: None,
        pids_limit: PIDS_LIMIT,
        memory_gib: MEMORY_GIB,
        inner: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        let number = |name: &str, text: String| {
            text.parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("{name} needs a positive whole number, not {text}"))
        };
        match arg.as_str() {
            "--image" => settings.image = Some(value("--image")?),
            "--cache" => settings.cache = Some(value("--cache")?.into()),
            "--pids-limit" => settings.pids_limit = number("--pids-limit", value("--pids-limit")?)?,
            "--memory-gib" => settings.memory_gib = number("--memory-gib", value("--memory-gib")?)?,
            "--" => {
                settings.inner = args.cloned().collect();
                break;
            }
            _ => return Err(USAGE.into()),
        }
    }
    if settings.inner.is_empty() {
        return Err(USAGE.into());
    }
    Ok(settings)
}

/// The image's tag names what it is built from, so a changed Containerfile or Rust version is a
/// new image rather than a stale one under an old tag.
fn image_tag(inputs: &[&[u8]]) -> String {
    let mut all = Vec::new();
    for input in inputs {
        all.extend_from_slice(&(input.len() as u64).to_le_bytes());
        all.extend_from_slice(input);
    }
    format!("{IMAGE}:{}", &archive::sha256_hex(&all)[..12])
}

/// `path` made absolute against `cwd`, without `.` and `..`, which the container resolves from
/// a different directory.
fn absolute(path: &str, cwd: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in cwd.join(path).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// The xtask arguments with every path made absolute, the `--out` directory the container
/// writes, and the files and directories it only reads.
#[derive(Debug, PartialEq)]
struct Paths {
    inner: Vec<String>,
    out: Option<PathBuf>,
    inputs: Vec<PathBuf>,
}

fn resolve_paths(inner: &[String], cwd: &Path) -> Result<Paths> {
    let mut paths = Paths {
        inner: Vec::new(),
        out: None,
        inputs: Vec::new(),
    };
    let mut args = inner.iter();
    while let Some(arg) = args.next() {
        paths.inner.push(arg.clone());
        let is_out = arg == "--out";
        if !is_out && !INPUT_OPTIONS.contains(&arg.as_str()) {
            continue;
        }
        let Some(value) = args.next() else { break };
        let path = absolute(value, cwd);
        if is_out {
            paths.out = Some(path.clone());
        } else if path.exists() {
            paths.inputs.push(path.clone());
        } else {
            return Err(format!("{arg} {value}: no such file or directory").into());
        }
        paths.inner.push(path.display().to_string());
    }
    Ok(paths)
}

/// The container's mounts: the checkout, the writable output and cache, the git directory of a
/// worktree, and the inputs, each unless an earlier mount already holds it.
fn mounts(tree: &Path, common: &Path, cache: &Path, paths: &Paths) -> Vec<(PathBuf, bool)> {
    let mut all: Vec<(PathBuf, bool)> = Vec::new();
    let writable = [Some(tree), paths.out.as_deref(), Some(cache), Some(common)];
    for dir in writable.into_iter().flatten() {
        if !all.iter().any(|(held, _)| dir.starts_with(held)) {
            all.push((dir.to_path_buf(), false));
        }
    }
    for input in &paths.inputs {
        if !all.iter().any(|(held, _)| input.starts_with(held)) {
            all.push((input.clone(), true));
        }
    }
    all
}

struct Run<'a> {
    image: &'a str,
    tree: &'a Path,
    mounts: &'a [(PathBuf, bool)],
    cache: &'a Path,
    /// Rootless podman maps the user with `--userns=keep-id`; any other engine runs as this id.
    keep_id: bool,
    user: (u32, u32),
    settings: &'a Settings,
    inner: &'a [String],
}

/// The arguments after `<engine> run`. Only the `-e` variables named here reach the container, so a
/// host's signing secrets stay out of it.
fn run_args(r: &Run) -> Vec<String> {
    let mut args: Vec<String> = ["--rm", "--pids-limit"].map(String::from).into();
    args.push(r.settings.pids_limit.to_string());
    for flag in ["--memory", "--memory-swap"] {
        args.push(format!("{flag}={}g", r.settings.memory_gib));
    }
    // The container's user must own what it writes into the mounts.
    if r.keep_id {
        args.push("--userns=keep-id".into());
    } else {
        args.extend(["--user".into(), format!("{}:{}", r.user.0, r.user.1)]);
    }
    for (mount, read_only) in r.mounts {
        let mode = if *read_only { ":ro" } else { "" };
        args.extend(["-v".into(), format!("{0}:{0}{mode}", mount.display())]);
    }
    let cache = r.cache;
    for (name, dir) in [
        ("HOME", "home"),
        ("CARGO_HOME", "cargo"),
        ("CARGO_TARGET_DIR", "target"),
        ("GRADLE_USER_HOME", "gradle"),
        ("ANDROID_HOME", "sdk"),
    ] {
        args.extend(["-e".into(), format!("{name}={}", cache.join(dir).display())]);
    }
    // A JDK takes its home from the passwd entry, which podman points at the working directory,
    // so Gradle would put the Android debug key and the Kotlin daemon's files in the checkout.
    args.extend([
        "-e".into(),
        format!(
            "JAVA_TOOL_OPTIONS=-Duser.home={}",
            cache.join("home").display()
        ),
    ]);
    args.extend(["-w".into(), r.tree.display().to_string(), r.image.into()]);
    args.extend(["sh", "-c", ENTRY, "sh"].map(String::from));
    args.extend(r.inner.iter().cloned());
    args
}

/// A git command's output, or git's own error text.
fn git(tree: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(tree)
        .args(args)
        // A fetch must fail, not wait for a password nobody can type.
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// The version comes from the nearest v* tag, which a worktree or shallow clone may lack.
fn require_tag(tree: &Path) -> Result<()> {
    let describe = || git(tree, &["describe", "--tags", "--match", "v[0-9]*"]);
    if describe().is_ok() {
        return Ok(());
    }
    eprintln!("xtask: no v* tag in this checkout; fetching tags");
    let fetched = git(tree, &["fetch", "--tags", "--quiet"]);
    match (describe(), fetched) {
        (Ok(_), _) => Ok(()),
        (Err(found), Err(fetch)) => Err(format!(
            "{}\ngit fetch --tags failed: {fetch}\ngit describe: {found}",
            android::not_a_tag("unknown")
        )
        .into()),
        (Err(found), Ok(_)) => {
            Err(format!("{}\ngit describe: {found}", android::not_a_tag("unknown")).into())
        }
    }
}

fn id(flag: &str) -> Result<u32> {
    let out = Command::new("id").arg(flag).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().parse()?)
}

/// Runs the engine, naming it when it cannot be started.
fn engine_output(engine: &str, args: &[&str]) -> Result<Output> {
    Command::new(engine).args(args).output().map_err(|e| {
        let message = if e.kind() == ErrorKind::NotFound {
            format!(
                "container engine `{engine}` not found; install podman, or set CONTAINER_ENGINE to the engine to use"
            )
        } else {
            format!("cannot run container engine `{engine}`: {e}")
        };
        message.into()
    })
}

#[derive(Debug, PartialEq)]
enum Kind {
    Podman,
    Docker,
}

/// What `<engine> --version` prints says which engine it is, whatever the executable is called.
fn engine_kind(version: &str) -> Option<Kind> {
    let version = version.to_lowercase();
    if version.contains("podman") {
        Some(Kind::Podman)
    } else if version.contains("docker") {
        Some(Kind::Docker)
    } else {
        None
    }
}

/// Whether to map the user with `--userns=keep-id`, which only rootless podman has.
fn keep_id(engine: &str) -> Result<bool> {
    let version = engine_output(engine, &["--version"])?;
    let text = String::from_utf8_lossy(&version.stdout);
    match engine_kind(&text) {
        Some(Kind::Podman) => {
            let info = engine_output(engine, &["info", "--format", "{{.Host.Security.Rootless}}"])?;
            Ok(String::from_utf8_lossy(&info.stdout).trim() == "true")
        }
        Some(Kind::Docker) => Ok(false),
        None => Err(format!(
            "`{engine} --version` says `{}`, which is neither podman nor docker",
            text.trim()
        )
        .into()),
    }
}

/// The mounts would be unreadable in the container, and relabelling them (`:Z`) would relabel
/// the user's checkout and cache.
fn refuse_selinux(enforce: &str) -> Result<()> {
    if enforce.trim() == "1" {
        return Err("SELinux is enforcing, which this command does not support: the container \
                    could not read the mounts, and relabelling them would change your checkout's labels"
            .into());
    }
    Ok(())
}

fn build_image(engine: &str, image: &str, tree: &Path, rust: &str) -> Result<()> {
    eprintln!("xtask: building {image} with Rust {rust}");
    let ci = tree.join(CI_DIR);
    let status = Command::new(engine)
        .args(["build", "--build-arg"])
        .arg(format!("RUST_VERSION={rust}"))
        .args(["-t", image, "-f"])
        .arg(ci.join("Containerfile"))
        .arg(&ci)
        .status()?;
    if !status.success() {
        return Err(format!("{engine} build failed: {status}").into());
    }
    Ok(())
}

/// Makes the image local: an `--image` the store lacks is pulled, and the pinned one is built.
fn ensure_image(engine: &str, image: &str, named: bool, tree: &Path, rust: &str) -> Result<()> {
    if engine_output(engine, &["image", "inspect", image])?
        .status
        .success()
    {
        return Ok(());
    }
    if named {
        eprintln!("xtask: pulling {image}");
        let status = Command::new(engine).args(["pull", image]).status()?;
        if !status.success() {
            return Err(format!("{engine} pull {image} failed: {status}").into());
        }
        return Ok(());
    }
    build_image(engine, image, tree, rust)
}

/// The container takes Linux paths, which `Path::join` renders with backslashes on Windows.
fn refuse_host(family: &str) -> Result<()> {
    if family != "unix" {
        return Err(format!(
            "cargo xtask container does not support a {family} host: its mounts and variables \
             are Linux paths. Run it from a Linux shell or inside WSL"
        )
        .into());
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    refuse_host(std::env::consts::FAMILY)?;
    let settings = parse(args)?;
    let tree = root();
    let engine = std::env::var("CONTAINER_ENGINE").unwrap_or_else(|_| "podman".into());
    let keep_id = keep_id(&engine)?;
    if let Ok(enforce) = fs::read_to_string("/sys/fs/selinux/enforce") {
        refuse_selinux(&enforce)?;
    }
    require_tag(&tree)?;
    let ci = tree.join(CI_DIR);
    let rust_file = fs::read_to_string(ci.join("rust-version"))?;
    let rust = rust_file.trim();
    let image = match &settings.image {
        Some(image) => image.clone(),
        None => image_tag(&[&fs::read(ci.join("Containerfile"))?, rust.as_bytes()]),
    };
    ensure_image(&engine, &image, settings.image.is_some(), &tree, rust)?;
    let common = git(
        &tree,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .map(PathBuf::from)
    .map_err(|e| format!("git does not name this checkout's git directory: {e}"))?;
    let cwd = std::env::current_dir()?;
    let cache = match &settings.cache {
        Some(dir) => absolute(&dir.to_string_lossy(), &cwd),
        None => std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
            .ok_or("set --cache, XDG_CACHE_HOME or HOME")?
            .join("origami-android-build"),
    };
    let paths = resolve_paths(&settings.inner, &cwd)?;
    for dir in ["home", "cargo", "target", "gradle", "sdk"] {
        fs::create_dir_all(cache.join(dir))?;
    }
    if let Some(out) = &paths.out {
        fs::create_dir_all(out)?;
    }
    let held = mounts(&tree, &common, &cache, &paths);
    let argv = run_args(&Run {
        image: &image,
        tree: &tree,
        mounts: &held,
        cache: &cache,
        keep_id,
        user: (id("-u")?, id("-g")?),
        settings: &settings,
        inner: &paths.inner,
    });
    eprintln!(
        "xtask: {image}, pids limit {}, memory {}g, cache {}",
        settings.pids_limit,
        settings.memory_gib,
        cache.display()
    );
    let status = Command::new(&engine).arg("run").args(&argv).status()?;
    if !status.success() {
        return Err(format!("{engine} run failed: {status}").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    fn settings(inner: &str) -> Settings {
        parse(&words(&format!("-- {inner}"))).unwrap()
    }

    fn held(tree: &str, common: &str, out: Option<&str>, inputs: &[&str]) -> Vec<(PathBuf, bool)> {
        let paths = Paths {
            inner: Vec::new(),
            out: out.map(PathBuf::from),
            inputs: inputs.iter().map(PathBuf::from).collect(),
        };
        mounts(Path::new(tree), Path::new(common), Path::new("/c"), &paths)
    }

    fn argv(keep_id: bool, inner: &str) -> Vec<String> {
        let settings = settings(inner);
        let inner = words(inner);
        run_args(&Run {
            image: "img:1",
            tree: Path::new("/t"),
            mounts: &held("/t", "/t/.git", None, &[]),
            cache: Path::new("/c"),
            keep_id,
            user: (1000, 100),
            settings: &settings,
            inner: &inner,
        })
    }

    fn volumes(args: &[String]) -> Vec<&str> {
        args.windows(2)
            .filter(|w| w[0] == "-v")
            .map(|w| w[1].as_str())
            .collect()
    }

    #[test]
    fn parses_options_and_the_xtask_arguments_after_the_dashes() {
        let parsed = parse(&words(
            "--image i --cache /c --pids-limit 9 --memory-gib 5 -- dist --app --debug",
        ))
        .unwrap();
        assert_eq!(parsed.image.as_deref(), Some("i"));
        assert_eq!((parsed.pids_limit, parsed.memory_gib), (9, 5));
        assert_eq!(parsed.inner, words("dist --app --debug"));
        let defaults = settings("dist");
        assert_eq!(
            (defaults.pids_limit, defaults.memory_gib),
            (PIDS_LIMIT, MEMORY_GIB)
        );
    }

    #[test]
    fn refuses_a_missing_command_an_unknown_option_and_a_bad_limit() {
        for bad in [
            "",
            "--image i",
            "--sign -- dist",
            "--pids-limit lots -- dist",
            "--pids-limit 0 -- dist",
            "--cache",
        ] {
            assert!(parse(&words(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_image_tag_follows_its_inputs() {
        let base = image_tag(&[b"FROM x", b"sdk", b"1.100.1"]);
        assert!(base.starts_with("localhost/origami-android-build:"));
        assert_eq!(base, image_tag(&[b"FROM x", b"sdk", b"1.100.1"]));
        assert_ne!(base, image_tag(&[b"FROM x", b"sdk", b"1.100.2"]));
        assert_ne!(base, image_tag(&[b"FROM x", b"sdk2", b"1.100.1"]));
        // Moving a byte between inputs is a different image.
        assert_ne!(image_tag(&[b"ab", b"c"]), image_tag(&[b"a", b"bc"]));
    }

    #[test]
    // The container takes Linux paths, which Windows renders with backslashes.
    #[cfg(unix)]
    fn a_relative_output_directory_is_made_absolute_for_the_container() {
        // The container starts in the checkout, not where the command was run.
        let cwd = Path::new("/w/sub");
        let paths = resolve_paths(&words("dist --app --out ../o"), cwd).unwrap();
        assert_eq!(paths.inner, words("dist --app --out /w/o"));
        assert_eq!(paths.out, Some("/w/o".into()));
        let paths = resolve_paths(&words("dist --out /abs/./x"), cwd).unwrap();
        assert_eq!(paths.inner, words("dist --out /abs/x"));
        assert_eq!(resolve_paths(&words("dist --app"), cwd).unwrap().out, None);
        assert_eq!(
            resolve_paths(&words("dist --out"), cwd).unwrap().inner,
            words("dist --out")
        );
    }

    #[test]
    fn an_input_path_is_made_absolute_and_must_exist() {
        let dir = std::env::temp_dir().join(format!("xtask-container-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("qemu.tar.gz"), b"x").unwrap();
        let paths = resolve_paths(&words("dist --qemu-archive qemu.tar.gz"), &dir).unwrap();
        assert_eq!(paths.inputs, [dir.join("qemu.tar.gz")]);
        assert_eq!(
            paths.inner[2],
            dir.join("qemu.tar.gz").display().to_string()
        );
        let error = resolve_paths(&words("dist --qemu-archive missing.tar.gz"), &dir)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--qemu-archive missing.tar.gz"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mounts_hold_each_path_once_and_inputs_read_only() {
        let rw = |p: &str| (PathBuf::from(p), false);
        // A worktree's git directory is outside the checkout; a plain clone's is not.
        assert_eq!(
            held("/t", "/main.git", Some("/o"), &[]),
            [rw("/t"), rw("/o"), rw("/c"), rw("/main.git")]
        );
        assert_eq!(held("/t", "/t/.git", None, &[]), [rw("/t"), rw("/c")]);
        // An output or input inside a mount adds none.
        assert_eq!(
            held("/t", "/t/.git", Some("/t/out"), &["/t/q.tar.gz", "/c/q"]),
            [rw("/t"), rw("/c")]
        );
        let args = {
            let settings = settings("dist");
            run_args(&Run {
                image: "img:1",
                tree: Path::new("/t"),
                mounts: &held("/t", "/t/.git", None, &["/m/q.tar.gz"]),
                cache: Path::new("/c"),
                keep_id: true,
                user: (1, 1),
                settings: &settings,
                inner: &words("dist"),
            })
        };
        assert_eq!(
            volumes(&args),
            ["/t:/t", "/c:/c", "/m/q.tar.gz:/m/q.tar.gz:ro"]
        );
    }

    #[test]
    // The container takes Linux paths, which Windows renders with backslashes.
    #[cfg(unix)]
    fn raises_the_limits_and_keeps_one_cache_for_cargo_and_gradle() {
        let args = argv(true, "dist --app");
        let has = |pair: &[&str]| args.windows(pair.len()).any(|w| w == pair);
        assert!(has(&["--pids-limit", "32768"]));
        assert!(
            args.contains(&"--memory=48g".to_string())
                && args.contains(&"--memory-swap=48g".to_string())
        );
        for var in [
            "HOME=/c/home",
            "CARGO_HOME=/c/cargo",
            "CARGO_TARGET_DIR=/c/target",
            "GRADLE_USER_HOME=/c/gradle",
            "ANDROID_HOME=/c/sdk",
        ] {
            assert!(has(&["-e", var]), "{var}");
        }
        assert!(has(&["-e", "JAVA_TOOL_OPTIONS=-Duser.home=/c/home"]));
        // Nothing else of the host's environment is named.
        assert_eq!(args.iter().filter(|a| *a == "-e").count(), 6);
        assert!(has(&["-w", "/t", "img:1", "sh", "-c"]));
        // The SDK is in the cache, not the image, so the entry installs it before the build.
        assert!(ENTRY.contains("dist|ndk-cargo|verify-apk) cargo xtask setup android sdk"));
        assert_eq!(&args[args.len() - 2..], words("dist --app"));
    }

    #[test]
    fn rootless_podman_keeps_the_user_id_and_any_other_engine_runs_as_it() {
        assert!(argv(true, "dist").contains(&"--userns=keep-id".to_string()));
        let other = argv(false, "dist");
        assert!(!other.contains(&"--userns=keep-id".to_string()));
        assert!(other.windows(2).any(|w| w == ["--user", "1000:100"]));
    }

    #[test]
    fn the_engine_is_known_by_what_it_prints_not_by_its_name() {
        assert_eq!(engine_kind("podman version 5.8.10"), Some(Kind::Podman));
        assert_eq!(
            engine_kind("Docker version 27.1.1, build 6312585"),
            Some(Kind::Docker)
        );
        assert_eq!(engine_kind("nerdctl version 2.0"), None);
        let error = keep_id("/nonexistent/engine").unwrap_err().to_string();
        assert!(
            error.contains("/nonexistent/engine") && error.contains("CONTAINER_ENGINE"),
            "{error}"
        );
    }

    #[test]
    fn a_host_whose_paths_are_not_linux_paths_is_refused() {
        assert!(refuse_host("unix").is_ok());
        let error = refuse_host("windows").unwrap_err().to_string();
        assert!(
            error.contains("windows") && error.contains("Linux"),
            "{error}"
        );
    }

    #[test]
    fn selinux_enforcing_is_refused_with_the_reason() {
        assert!(refuse_selinux("0\n").is_ok());
        assert!(refuse_selinux("1\n")
            .unwrap_err()
            .to_string()
            .contains("relabelling"));
    }

    #[test]
    fn a_missing_tag_reports_what_git_said() {
        let dir = std::env::temp_dir().join(format!("xtask-container-git-{}", std::process::id()));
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
        let error = require_tag(&dir).unwrap_err().to_string();
        assert!(error.contains("git fetch --tags"), "{error}");
        assert!(error.contains("git describe:"), "{error}");
        run(&["tag", "v1.2.3"]);
        assert!(require_tag(&dir).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }
}
