//! `cargo xtask setup android [--check] [--default] [PART]...`: installs what the Android build
//! needs, at the versions in apps/android/ci/sdk-pins. Parts: `sdk` (platform, build tools and
//! NDK), `build-tools` alone, `emulator` (emulator, platform tools and a system image) and
//! `rust` (the toolchain in apps/android/ci/rust-version with the Android target). With none
//! named it does `sdk` and `rust`. `--default` also makes that toolchain rustup's default, which
//! CI wants and a developer's machine should not get unasked.

use crate::android::TRIPLE;
use crate::archive::{self, Result};
use crate::root;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const PINS: &str = include_str!("../../apps/android/ci/sdk-pins");
const USAGE: &str =
    "usage: cargo xtask setup android [--check] [--default] [sdk | build-tools | emulator | rust]...";

struct Pins {
    tools_zip: String,
    tools_sha256: String,
    platform: String,
    build_tools: String,
    ndk: String,
    emulator_image: String,
}

fn parse_pins(text: &str) -> Result<Pins> {
    let mut found = std::collections::BTreeMap::new();
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
    {
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("sdk-pins: `{line}`"))?;
        found.insert(key.trim(), value.trim().trim_matches('\'').to_string());
    }
    let mut get = |key: &str| {
        found
            .remove(key)
            .ok_or_else(|| format!("sdk-pins has no {key}"))
    };
    Ok(Pins {
        tools_zip: get("tools_zip")?,
        tools_sha256: get("tools_sha256")?,
        platform: get("platform")?,
        build_tools: get("build_tools")?,
        ndk: get("ndk")?,
        emulator_image: get("emulator_image")?,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Sdk,
    BuildTools,
    Emulator,
    Rust,
}

impl Part {
    /// The sdkmanager packages of an SDK part, as IDs with `;` between their fields.
    fn packages(self, pins: &Pins) -> Vec<String> {
        match self {
            Part::Sdk => vec![
                pins.platform.clone(),
                format!("build-tools;{}", pins.build_tools),
                format!("ndk;{}", pins.ndk),
            ],
            Part::BuildTools => vec![format!("build-tools;{}", pins.build_tools)],
            Part::Emulator => vec![
                "emulator".into(),
                "platform-tools".into(),
                pins.emulator_image.clone(),
            ],
            Part::Rust => Vec::new(),
        }
    }
}

/// Where sdkmanager puts a package: its ID with `/` for `;`.
fn package_dir(sdk: &Path, package: &str) -> PathBuf {
    sdk.join(package.replace(';', "/"))
}

/// A package is installed when sdkmanager has written its description, which it does last.
fn installed(sdk: &Path, package: &str) -> bool {
    package_dir(sdk, package).join("package.xml").is_file()
}

/// The packages of `parts`, once each, that the SDK lacks.
fn missing_packages(sdk: &Path, pins: &Pins, parts: &BTreeSet<Part>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut missing = Vec::new();
    for package in parts.iter().flat_map(|part| part.packages(pins)) {
        if seen.insert(package.clone()) && !installed(sdk, &package) {
            missing.push(package);
        }
    }
    missing
}

#[derive(Debug)]
struct Request {
    check: bool,
    make_default: bool,
    parts: BTreeSet<Part>,
}

fn parse(args: &[String]) -> Result<Request> {
    let [target, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    if target != "android" {
        return Err(format!("cannot set up `{target}`\n{USAGE}").into());
    }
    let mut request = Request {
        check: false,
        make_default: false,
        parts: BTreeSet::new(),
    };
    for arg in rest {
        match arg.as_str() {
            "--check" => request.check = true,
            "--default" => request.make_default = true,
            "sdk" => drop(request.parts.insert(Part::Sdk)),
            "build-tools" => drop(request.parts.insert(Part::BuildTools)),
            "emulator" => drop(request.parts.insert(Part::Emulator)),
            "rust" => drop(request.parts.insert(Part::Rust)),
            _ => return Err(format!("`{arg}` is not a part or option\n{USAGE}").into()),
        }
    }
    if request.parts.is_empty() {
        request.parts.extend([Part::Sdk, Part::Rust]);
    }
    Ok(request)
}

fn sdk_dir() -> Result<PathBuf> {
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .find_map(std::env::var_os)
        .map(PathBuf::from)
        .ok_or_else(|| "set ANDROID_HOME or ANDROID_SDK_ROOT to where the Android SDK goes".into())
}

fn rust_version() -> Result<String> {
    let file = root().join("apps/android/ci/rust-version");
    Ok(fs::read_to_string(&file)
        .map_err(|e| format!("{}: {e}", file.display()))?
        .trim()
        .to_string())
}

fn run(mut command: Command) -> Result<()> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed: {status}").into())
    }
}

fn rustup(args: &[&str]) -> String {
    Command::new("rustup")
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Whether rustup has the pinned toolchain with the Android target and clippy.
fn rust_installed(version: &str) -> bool {
    rustup(&["toolchain", "list"])
        .lines()
        .any(|line| line.starts_with(&format!("{version}-")))
        && rustup(&["target", "list", "--installed", "--toolchain", version])
            .lines()
            .any(|line| line.trim() == TRIPLE)
        && rustup(&["component", "list", "--installed", "--toolchain", version])
            .lines()
            .any(|line| line.starts_with("clippy"))
}

fn rust_active(version: &str) -> bool {
    rustup(&["show", "active-toolchain"]).starts_with(&format!("{version}-"))
}

fn sdkmanager(sdk: &Path) -> PathBuf {
    sdk.join("cmdline-tools/latest/bin/sdkmanager")
}

/// The command-line tools, which are what installs every other package.
fn install_cmdline_tools(sdk: &Path, pins: &Pins) -> Result<()> {
    let work = sdk.join(".xtask-download");
    let zip = archive::fetch(
        &format!(
            "https://dl.google.com/android/repository/{}",
            pins.tools_zip
        ),
        &pins.tools_sha256,
        &work,
    )?;
    let unpacked = work.join("unpacked");
    archive::unpack(&zip, &unpacked)?;
    let latest = sdk.join("cmdline-tools/latest");
    if latest.exists() {
        fs::remove_dir_all(&latest)?;
    }
    fs::create_dir_all(sdk.join("cmdline-tools"))?;
    fs::rename(unpacked.join("cmdline-tools"), &latest)?;
    fs::remove_dir_all(&work)?;
    Ok(())
}

fn install_packages(sdk: &Path, pins: &Pins, packages: &[String]) -> Result<()> {
    if !sdkmanager(sdk).is_file() {
        install_cmdline_tools(sdk, pins)?;
    }
    // The licences are accepted for every package installed here; a refusal to read them is
    // not an error, a package that stays uninstalled is.
    let mut licences = Command::new(sdkmanager(sdk))
        .arg(format!("--sdk_root={}", sdk.display()))
        .arg("--licenses")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = licences.stdin.take() {
        let _ = stdin.write_all(&b"y\n".repeat(100));
    }
    let _ = licences.wait();
    let mut install = Command::new(sdkmanager(sdk));
    install
        .arg(format!("--sdk_root={}", sdk.display()))
        .args(packages)
        .stdout(Stdio::null());
    run(install)
}

fn install_rust(version: &str) -> Result<()> {
    let mut install = Command::new("rustup");
    install.args(["toolchain", "install", version, "--profile", "minimal"]);
    install.args(["--component", "clippy", "--target", TRIPLE]);
    run(install)
}

pub fn run_setup(args: &[String]) -> Result<()> {
    setup_in(None, args)
}

/// `run_setup` with the SDK directory given instead of read from the environment.
fn setup_in(sdk: Option<PathBuf>, args: &[String]) -> Result<()> {
    let request = parse(args)?;
    let pins = parse_pins(PINS)?;
    let sdk_parts: BTreeSet<Part> = request
        .parts
        .iter()
        .copied()
        .filter(|p| *p != Part::Rust)
        .collect();
    let sdk = match (sdk_parts.is_empty(), sdk) {
        (true, _) => None,
        (false, Some(sdk)) => Some(sdk),
        (false, None) => Some(sdk_dir()?),
    };
    let rust = if request.parts.contains(&Part::Rust) {
        Some(rust_version()?)
    } else {
        None
    };
    let packages = |sdk: &Option<PathBuf>| match sdk {
        Some(sdk) => missing_packages(sdk, &pins, &sdk_parts),
        None => Vec::new(),
    };
    let install_toolchain = rust.as_deref().is_some_and(|v| !rust_installed(v));
    let activate = request.make_default && rust.as_deref().is_some_and(|v| !rust_active(v));
    let mut missing: Vec<String> = packages(&sdk)
        .iter()
        .map(|p| format!("Android SDK package {p}"))
        .collect();
    if let (Some(version), true) = (&rust, install_toolchain) {
        missing.push(format!(
            "Rust {version} with clippy and the {TRIPLE} target"
        ));
    }
    if let (Some(version), true) = (&rust, activate) {
        missing.push(format!("Rust {version} as rustup's default toolchain"));
    }
    if request.check {
        if missing.is_empty() {
            return Ok(());
        }
        return Err(format!("missing:\n  {}", missing.join("\n  ")).into());
    }
    if let Some(sdk) = &sdk {
        fs::create_dir_all(sdk)?;
        // Two first runs on a shared SDK would otherwise write into each other.
        let lock = fs::File::create(sdk.join(".xtask-setup.lock"))?;
        lock.lock()?;
        let todo = packages(&Some(sdk.clone()));
        if !todo.is_empty() {
            install_packages(sdk, &pins, &todo)?;
            let still = packages(&Some(sdk.clone()));
            if !still.is_empty() {
                return Err(format!("sdkmanager did not install: {}", still.join(", ")).into());
            }
        }
    }
    if let Some(version) = &rust {
        if install_toolchain {
            install_rust(version)?;
        }
        if request.make_default {
            run({
                let mut default = Command::new("rustup");
                default.args(["default", version]);
                default
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::android::{build_tools_dir, ndk_dir};

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn pins() -> Pins {
        parse_pins(PINS).unwrap()
    }

    #[test]
    fn the_checks_in_android_rs_look_where_setup_installs() {
        let sdk = Path::new("/sdk");
        let pins = pins();
        assert_eq!(ndk_dir(sdk), package_dir(sdk, &format!("ndk;{}", pins.ndk)));
        assert_eq!(
            build_tools_dir(sdk),
            package_dir(sdk, &format!("build-tools;{}", pins.build_tools))
        );
    }

    #[test]
    fn an_empty_sdk_lacks_every_pinned_package() {
        let all = [Part::Sdk, Part::BuildTools, Part::Emulator].into();
        let pins = pins();
        assert_eq!(
            missing_packages(&scratch("empty-sdk"), &pins, &all),
            [
                pins.platform.clone(),
                format!("build-tools;{}", pins.build_tools),
                format!("ndk;{}", pins.ndk),
                "emulator".into(),
                "platform-tools".into(),
                pins.emulator_image.clone(),
            ]
        );
    }

    #[test]
    fn check_names_every_missing_package_through_the_command() {
        let sdk = scratch("check-sdk");
        let error = setup_in(Some(sdk), &words("android --check sdk emulator"))
            .unwrap_err()
            .to_string();
        let pins = pins();
        for package in [
            pins.platform.clone(),
            format!("build-tools;{}", pins.build_tools),
            format!("ndk;{}", pins.ndk),
            "emulator".into(),
            "platform-tools".into(),
            pins.emulator_image.clone(),
        ] {
            assert!(error.contains(&package), "{package} in {error}");
        }
    }

    #[test]
    fn check_passes_once_the_packages_are_there() {
        let sdk = scratch("full-sdk");
        let pins = pins();
        for package in Part::Sdk.packages(&pins) {
            let dir = package_dir(&sdk, &package);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("package.xml"), "<xml/>").unwrap();
        }
        setup_in(Some(sdk.clone()), &words("android --check sdk")).unwrap();
        let _ = fs::remove_dir_all(&sdk);
    }

    #[test]
    fn a_directory_without_its_package_description_is_not_installed() {
        let sdk = scratch("half-sdk");
        let pins = pins();
        fs::create_dir_all(ndk_dir(&sdk)).unwrap();
        let missing = missing_packages(&sdk, &pins, &[Part::Sdk].into());
        assert!(missing.contains(&format!("ndk;{}", pins.ndk)));
        let _ = fs::remove_dir_all(&sdk);
    }

    #[test]
    fn the_pins_file_matches_the_versions_the_build_checks() {
        let pins = pins();
        assert_eq!(pins.ndk, crate::android::NDK);
        assert_eq!(pins.build_tools, crate::android::BUILD_TOOLS);
    }

    #[test]
    fn arguments_pick_parts_and_default_to_sdk_and_rust() {
        let request = parse(&words("android --check")).unwrap();
        assert!(request.check && !request.make_default);
        assert_eq!(request.parts, [Part::Sdk, Part::Rust].into());
        let request = parse(&words("android --default build-tools rust")).unwrap();
        assert!(request.make_default);
        assert_eq!(request.parts, [Part::BuildTools, Part::Rust].into());
    }

    #[test]
    fn a_bad_argument_is_named() {
        assert!(parse(&words("ios"))
            .unwrap_err()
            .to_string()
            .contains("`ios`"));
        let error = parse(&words("android emulater")).unwrap_err().to_string();
        assert!(error.contains("`emulater`"), "{error}");
        assert!(parse(&[]).is_err());
    }
}
