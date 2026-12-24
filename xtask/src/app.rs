//! `cargo xtask dist --app`: the native app packages, each the command-line
//! archive's tree plus the platform's app and its notices.

use crate::archive::{self, Result};
use crate::{cargo, notices, root, run, target_dir};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Everything the app step needs from the shared product staging.
pub struct Product<'a> {
    pub platform: &'a str,
    pub version: &'a str,
    /// The command-line archive's tree, with `bin/origami` and the licences.
    pub stage: &'a Path,
    pub out: &'a Path,
}

fn require(path: &str, what: &str) -> Result<()> {
    if root().join(path).exists() {
        Ok(())
    } else {
        Err(format!("{what} is not in this checkout ({path})").into())
    }
}

/// Appends the app's Rust crates to the stage's `THIRD_PARTY_NOTICES`.
fn append_notices(stage: &Path, section: &str) -> Result<()> {
    let path = stage.join("share/origami/licenses/THIRD_PARTY_NOTICES");
    let mut text = fs::read_to_string(&path)?;
    text.push_str(section);
    fs::write(path, text)?;
    Ok(())
}

/// Has the credits crate read `notices`, which lists the crates this app links,
/// in the builds that follow, so its Licences view matches the package.
pub(crate) fn show_in_app(notices: &Path) {
    std::env::set_var("ORIGAMI_NOTICES", notices);
}

/// The notices section for the crates `roots` link beyond the command-line tool's.
pub(crate) fn app_notices(
    title: &str,
    roots: &[&str],
    triple: &str,
    manifest: &Path,
) -> Result<String> {
    let cli = notices::crates(&root().join("Cargo.toml"), &["origami"], triple)?;
    let skip = cli.iter().map(|k| k.id()).collect();
    let crates = notices::crates(manifest, roots, triple)?;
    let intro = "The app links these crates in addition to those above. Libraries it loads\nfrom the host (such as GTK on Linux) are not bundled.";
    notices::render(title, intro, &crates, &skip)
}

/// Builds only the Rust parts of the Windows app into `dir`.
pub fn prebuild(platform: &str, dir: &Path, target: Option<&str>) -> Result<()> {
    if platform != "windows-x86_64" {
        return Err("--prebuild is for windows-x86_64".into());
    }
    require("apps/windows", "the Windows app")?;
    windows_prebuild(dir, target, platform)
}

pub fn dist(product: &Product, options: &crate::Options) -> Result<()> {
    // Every app embeds or bundles the machine pictures.
    crate::stills::run()?;
    match product.platform {
        "linux-x86_64" | "linux-arm64" => linux(product),
        "macos-arm64" | "macos-x86_64" => macos(product, options.target.as_deref()),
        "windows-x86_64" | "windows-arm64" => windows(product, options),
        other => Err(format!("no app for {other}").into()),
    }
}

/// MSBuild's `Platform` for a Windows package.
fn msbuild_platform(platform: &str) -> &'static str {
    if platform == "windows-arm64" {
        "ARM64"
    } else {
        "x64"
    }
}

/// The CPU name Rust, and so the ghostty-vt cache directory, uses.
fn rust_arch(platform: &str) -> &'static str {
    if platform.ends_with("arm64") {
        "aarch64"
    } else {
        "x86_64"
    }
}

fn pack_app(product: &Product, stage: &Path) -> Result<()> {
    fs::create_dir_all(product.out)?;
    let file = product.out.join(format!(
        "origami-{}-{}.{}",
        product.version,
        product.platform,
        crate::lock::archive_extension(product.platform)
    ));
    archive::pack(stage, &format!("origami-{}", product.version), &file)?;
    println!("{}", file.display());
    Ok(())
}

fn linux(product: &Product) -> Result<()> {
    require("crates/origami-gtk", "the GTK app")?;
    let triple = notices::triple(product.platform, None);
    let manifest = root().join("Cargo.toml");
    append_notices(
        product.stage,
        &app_notices("Rust crates (app)", &["origami-gtk"], triple, &manifest)?,
    )?;
    show_in_app(
        &product
            .stage
            .join("share/origami/licenses/THIRD_PARTY_NOTICES"),
    );
    let mut build = cargo(&[
        "build",
        "--release",
        "--locked",
        "-p",
        "origami-gtk",
        "-p",
        "origami",
        "--bin",
        "origami-gtk",
        "--bin",
        "origami",
        "--features",
        "origami-gtk/iris,origami/iris",
    ]);
    // The About window shows this; Cargo's own version is a placeholder.
    build.env("ORIGAMI_VERSION", product.version);
    run(build)?;
    archive::copy_file(
        &target_dir().join("release/origami-gtk"),
        &product.stage.join("bin/origami-gtk"),
    )?;
    // The app's runner hosts iris machines, which the command-line package's does not.
    archive::copy_file(
        &target_dir().join("release/origami"),
        &product.stage.join("bin/origami"),
    )?;
    let id = "fans.irix.Origami";
    archive::copy_file(
        &root().join(format!("resources/linux/{id}.desktop")),
        &product
            .stage
            .join(format!("share/applications/{id}.desktop")),
    )?;
    archive::copy_tree(
        &root().join("resources/linux/icons/hicolor"),
        &product.stage.join("share/icons/hicolor"),
    )?;
    pack_app(product, product.stage)
}

fn macos(product: &Product, target: Option<&str>) -> Result<()> {
    require("apps/macos/build.sh", "the macOS app")?;
    let triple = notices::triple(product.platform, None);
    let manifest = root().join("Cargo.toml");
    append_notices(
        product.stage,
        &app_notices("Rust crates (app)", &["origami-ffi"], triple, &manifest)?,
    )?;
    show_in_app(
        &product
            .stage
            .join("share/origami/licenses/THIRD_PARTY_NOTICES"),
    );
    // The runner hosts iris machines, which the command-line package's does not.
    let mut runner = cargo(&[
        "build",
        "--release",
        "--locked",
        "--bin",
        "origami",
        "--features",
        "iris",
    ]);
    runner.args(target.iter().flat_map(|t| ["--target", t]));
    run(runner)?;
    archive::copy_file(
        &target_dir()
            .join(target.unwrap_or_default())
            .join("release/origami"),
        &product.stage.join("bin/origami"),
    )?;
    let work = target_dir().join("dist").join(product.platform);
    let app = work.join("Origami.app");
    let _ = fs::remove_dir_all(&app);
    let mut build = Command::new(root().join("apps/macos/build.sh"));
    build
        .env("APP_OUT", &app)
        // build.sh copies bin/, libexec/ and share/ in; the app is not named
        // Origami, as macOS file names ignore case.
        .env("ORIGAMI_PRODUCT", product.stage)
        .env("ORIGAMI_FFI_FEATURES", "iris")
        .env("ORIGAMI_TARGET", target.unwrap_or_default())
        .env("CARGO_TARGET_DIR", target_dir());
    run(build)?;
    let plist = app.join("Contents/Info.plist");
    let mut set = Command::new("/usr/libexec/PlistBuddy");
    set.arg("-c")
        .arg(format!(
            "Set :CFBundleShortVersionString {}",
            product.version
        ))
        .arg(&plist);
    run(set)?;
    let mut sign = Command::new("codesign");
    sign.args(["--force", "--deep", "--sign", "-"]).arg(&app);
    run(sign)?;
    fs::create_dir_all(product.out)?;
    let file = product.out.join(format!(
        "origami-{}-{}.zip",
        product.version, product.platform
    ));
    let _ = fs::remove_file(&file);
    let mut zip = Command::new("ditto");
    zip.args(["-c", "-k", "--keepParent"]).arg(&app).arg(&file);
    run(zip)?;
    println!("{}", file.display());
    Ok(())
}

fn windows(product: &Product, options: &crate::Options) -> Result<()> {
    require("apps/windows", "the Windows app")?;
    let prebuilt = match &options.prebuilt {
        Some(dir) => dir.clone(),
        None => {
            let dir = target_dir().join("dist/windows-prebuilt");
            windows_prebuild(&dir, options.target.as_deref(), product.platform)?;
            dir
        }
    };
    // The app's runner hosts iris machines, which the command-line package's does not.
    archive::copy_file(
        &prebuilt.join("origami.exe"),
        &product.stage.join("bin/origami.exe"),
    )?;
    let app_project = root().join("apps/windows/Origami.App");
    for (from, to) in [("native-out", "native-out"), ("Generated", "Generated")] {
        let to = app_project.join(to);
        // Generated also holds the tracked Tokens.xaml, so it is merged into, not replaced.
        if from == "native-out" {
            let _ = fs::remove_dir_all(&to);
        }
        archive::copy_tree(&prebuilt.join(from), &to)?;
    }
    let publish = target_dir()
        .join("dist")
        .join(product.platform)
        .join("publish");
    let _ = fs::remove_dir_all(&publish);
    let mut dotnet = Command::new("dotnet");
    dotnet
        .args(["publish"])
        .arg(app_project.join("Origami.App.csproj"))
        .args(["-c", "Release", "-p:Qemu=true"])
        .arg(format!(
            "-p:Platform={}",
            msbuild_platform(product.platform)
        ))
        // The assembly version is numeric: the tag part of the description.
        .arg(format!(
            "-p:Version={}",
            product.version.split('-').next().unwrap_or("0.0.0")
        ))
        .arg(format!("-p:InformationalVersion={}", product.version))
        .arg("-o")
        .arg(&publish);
    run(dotnet)?;
    archive::copy_tree(&publish, &product.stage.join("app"))?;
    archive::copy_file(
        &prebuilt.join("native-out/origami_ffi.dll"),
        &product.stage.join("app/origami_ffi.dll"),
    )?;
    let licenses = product.stage.join("share/origami/licenses");
    archive::copy_file(
        &prebuilt.join("THIRD_PARTY_NOTICES"),
        &licenses.join("THIRD_PARTY_NOTICES"),
    )?;
    let pointer = dotnet_notices(
        &app_project,
        &publish,
        &product.stage.join("share/origami/licenses/dotnet"),
    )?;
    append_notices(product.stage, &pointer)?;
    pack_app(product, product.stage)
}

/// Copies the restored NuGet packages' and the runtime pack's licence files
/// into `to`; returns notices text pointing there and naming packages with none.
fn dotnet_notices(project: &Path, publish: &Path, to: &Path) -> Result<String> {
    let read = |path: PathBuf| -> Result<Value> { Ok(serde_json::from_slice(&fs::read(path)?)?) };
    let assets = read(project.join("obj/project.assets.json"))?;
    let deps = read(publish.join("Origami.deps.json"))?;
    let folders: Vec<PathBuf> = assets["packageFolders"]
        .as_object()
        .into_iter()
        .flat_map(|f| f.keys().map(PathBuf::from))
        .collect();
    let restored = assets["libraries"]
        .as_object()
        .into_iter()
        .flat_map(|l| l.keys());
    let packs = deps["libraries"]
        .as_object()
        .into_iter()
        .flat_map(|l| l.keys())
        .filter_map(|k| k.strip_prefix("runtimepack."))
        .collect::<Vec<_>>();
    if packs.is_empty() {
        return Err(
            "Origami.deps.json names no runtime pack; is the publish self-contained?".into(),
        );
    }
    let (mut found, mut missing) = (0, Vec::new());
    for key in restored.map(String::as_str).chain(packs.iter().copied()) {
        let Some((name, version)) = key.split_once('/') else {
            continue;
        };
        let name = name.to_lowercase();
        let before = found;
        for folder in &folders {
            for entry in fs::read_dir(folder.join(&name).join(version))
                .into_iter()
                .flatten()
                .flatten()
            {
                let file = entry.file_name().to_string_lossy().to_uppercase();
                let wanted = ["LICENSE", "THIRD-PARTY", "THIRDPARTY"];
                if entry.path().is_file()
                    && (wanted.iter().any(|p| file.starts_with(p)) || file.contains("NOTICE"))
                {
                    archive::copy_file(&entry.path(), &to.join(&name).join(entry.file_name()))?;
                    found += 1;
                }
            }
        }
        if found == before {
            missing.push(format!("{name} {version}"));
        }
    }
    if found == 0 {
        return Err("the app's NuGet packages carry no licence or notice files".into());
    }
    let mut text = String::from("\nThe .NET runtime and Windows App SDK licences and notices are in\nshare/origami/licenses/dotnet/.\n");
    if !missing.is_empty() {
        text.push_str(&format!(
            "NuGet packages that ship no licence file:\n{}\n",
            missing.join("\n")
        ));
    }
    Ok(text)
}

/// Builds the Windows app's Rust parts into `out`: tools, DLLs, C# bindings,
/// `xtask.exe` and `THIRD_PARTY_NOTICES`.
fn windows_prebuild(out: &Path, target: Option<&str>, platform: &str) -> Result<()> {
    let triple_name = notices::triple(platform, target);
    let native = root().join("apps/windows/native");
    let base = fs::read_to_string(root().join("THIRD_PARTY_NOTICES"))?;
    let mut text = notices::cli(&base, triple_name)?;
    text.push_str(&app_notices(
        "Rust crates (app)",
        &["origami-ffi"],
        triple_name,
        &root().join("Cargo.toml"),
    )?);
    text.push_str(&app_notices(
        "Rust crates (presenter)",
        &["origami_present"],
        triple_name,
        &native.join("Cargo.toml"),
    )?);
    // The Licences view reads this file at build time, so it exists before the builds.
    let notices_file = target_dir().join("dist/windows-notices.txt");
    fs::create_dir_all(notices_file.parent().unwrap())?;
    fs::write(&notices_file, &text)?;
    show_in_app(&notices_file);
    let triple: Vec<&str> = target.into_iter().flat_map(|t| ["--target", t]).collect();
    let release = match target {
        Some(t) => target_dir().join(t).join("release"),
        None => target_dir().join("release"),
    };
    // The runner hosts iris machines and the FFI library offers the engine.
    for selection in [
        ["--bin", "origami", "--features", "iris"],
        ["-p", "origami-ffi", "--features", "iris"],
    ] {
        let mut build = vec!["build", "--release", "--locked"];
        build.extend(&triple);
        build.extend(selection);
        run(cargo(&build))?;
    }
    // The Windows runner has no compiler, so it runs this xtask cross-built.
    let mut build = vec!["build", "--release", "--locked"];
    build.extend(&triple);
    build.extend(["-p", "xtask"]);
    run(cargo(&build))?;
    let mut presenter = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
    presenter
        .args(["build", "--release", "--locked"])
        .args(&triple)
        .current_dir(&native);
    run(presenter)?;
    // The presenter is its own workspace; CARGO_TARGET_DIR, when set, covers it too.
    let presenter_target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| native.join("target"));
    let presenter_dir = match target {
        Some(t) => presenter_target.join(t).join("release"),
        None => presenter_target.join("release"),
    };
    let _ = fs::remove_dir_all(out);
    for (from, to) in [
        (release.join("origami.exe"), "origami.exe"),
        (release.join("xtask.exe"), "xtask.exe"),
        (
            release.join("origami_ffi.dll"),
            "native-out/origami_ffi.dll",
        ),
        (
            presenter_dir.join("origami_present.dll"),
            "native-out/origami_present.dll",
        ),
        // The terminal engine's DLL, which ghostty-vt-sys's build script
        // fetched beside the build output; origami_ffi.dll imports it.
        (
            target_dir().join(format!(
                "ghostty-vt/1.0.1-windows-{}/ghostty-vt.dll",
                rust_arch(platform)
            )),
            "native-out/ghostty-vt.dll",
        ),
    ] {
        archive::copy_file(&from, &out.join(to))?;
    }
    fs::create_dir_all(out.join("Generated"))?;
    crate::bindings::csharp(&release.join("origami_ffi.dll"), &out.join("Generated"))?;
    fs::copy(&notices_file, out.join("THIRD_PARTY_NOTICES"))?;
    Ok(())
}
