//! Embeds the app's git description, which `facade::app_version` reports.

use std::path::Path;
use std::process::Command;
use vergen_gitcl::{Emitter, Gitcl};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=VERGEN_GIT_DESCRIBE");
    // The release a checkout without tags is a build after, from the changelog.
    let changelog = Path::new("../../CHANGELOG.md");
    println!("cargo:rerun-if-changed={}", changelog.display());
    let released = std::fs::read_to_string(changelog).ok().and_then(|text| {
        text.lines()
            .filter_map(|l| l.strip_prefix("## "))
            .map(|l| l.split_whitespace().next().unwrap_or(""))
            .find(|v| v.split('.').count() == 3 && v.split('.').all(|n| n.parse::<u32>().is_ok()))
            .map(str::to_owned)
    });
    let base = released.unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default());
    println!("cargo:rustc-env=ORIGAMI_BASE_VERSION={base}");
    let git = Gitcl::builder()
        .describe(true, true, Some("v[0-9]*"))
        .build();
    Emitter::default().add_instructions(&git)?.emit()?;
    // Git refs alone do not change when an existing source file is edited.
    let files = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .output();
    if let Ok(files) = files {
        if !files.status.success() {
            return Ok(());
        }
        for file in String::from_utf8(files.stdout)?.split('\0') {
            if Path::new(file).is_file() {
                println!("cargo:rerun-if-changed={file}");
            }
        }
    }
    // Tags can change the description without changing HEAD or source files.
    // Git resolves shared refs correctly for linked worktrees.
    for name in ["index", "refs", "packed-refs"] {
        if let Ok(path) = Command::new("git")
            .args(["rev-parse", "--git-path", name])
            .output()
        {
            if path.status.success() {
                let path = String::from_utf8(path.stdout)?;
                let path = path.trim();
                if Path::new(path).exists() {
                    println!("cargo:rerun-if-changed={path}");
                }
            }
        }
    }
    Ok(())
}
