//! `cargo xtask bindings kotlin|swift|csharp --out DIR [--library FILE]`: the UniFFI bindings of
//! the core's library, one task for every language. Swift and C# default to the host's debug
//! library on the fake engine, which it builds; Kotlin takes the Android library to be packaged.
//! `cargo xtask bindings check --library FILE` generates all three and fails on any item one
//! language has and another lacks, unless crates/origami-ffi/bindings/surface-allowlist.txt names it.

use crate::archive::Result;
use crate::{cargo, root, run, target_dir};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const ALLOWLIST: &str = "crates/origami-ffi/bindings/surface-allowlist.txt";

/// The C# generator, which is not on crates.io: its release for UniFFI 0.32.
const CSHARP_REPO: &str = "https://github.com/NordSecurity/uniffi-bindgen-cs";
const CSHARP_TAG: &str = "v0.12.0+v0.32.0";
const USAGE: &str = "usage: cargo xtask bindings kotlin|swift|csharp --out DIR [--library FILE] | check --library FILE";

#[derive(Debug, PartialEq)]
enum Language {
    Kotlin,
    Swift,
    Csharp,
}

#[derive(Debug, PartialEq)]
struct Request {
    language: Language,
    out: PathBuf,
    library: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Request> {
    let [language, rest @ ..] = args else {
        return Err(USAGE.into());
    };
    let language = match language.as_str() {
        "kotlin" => Language::Kotlin,
        "swift" => Language::Swift,
        "csharp" => Language::Csharp,
        _ => return Err(USAGE.into()),
    };
    let (mut out, mut library) = (None, None);
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let value = rest.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--out" => out = Some(PathBuf::from(value)),
            "--library" => library = Some(PathBuf::from(value)),
            _ => return Err(USAGE.into()),
        }
    }
    let out = out.ok_or(USAGE)?;
    if language == Language::Kotlin && library.is_none() {
        return Err("kotlin needs --library, the Android library the app packages".into());
    }
    Ok(Request {
        language,
        out,
        library,
    })
}

/// The host's debug library on the fake engine, built if need be.
fn host_library() -> Result<PathBuf> {
    run(cargo(&[
        "build",
        "-p",
        "origami-ffi",
        "--features",
        "fake",
        "--lib",
    ]))?;
    let name = if cfg!(windows) {
        "origami_ffi.dll"
    } else if cfg!(target_os = "macos") {
        "liborigami_ffi.dylib"
    } else {
        "liborigami_ffi.so"
    };
    Ok(target_dir().join("debug").join(name))
}

fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(std::env::current_dir()?.join(path))
}

/// The C# generator at its pinned tag, installed under the target directory on first use.
fn csharp_tool() -> Result<PathBuf> {
    let root_dir = target_dir()
        .join("tools")
        .join(format!("uniffi-bindgen-cs-{CSHARP_TAG}"));
    let exe = root_dir.join("bin").join(if cfg!(windows) {
        "uniffi-bindgen-cs.exe"
    } else {
        "uniffi-bindgen-cs"
    });
    if !exe.is_file() {
        let mut install = cargo(&[
            "install",
            "uniffi-bindgen-cs",
            "--locked",
            "--git",
            CSHARP_REPO,
        ]);
        install.args(["--tag", CSHARP_TAG, "--root"]).arg(&root_dir);
        run(install)?;
    }
    Ok(exe)
}

/// Every exported item a generated binding declares: UniFFI names one checksum per item.
fn items(text: &str) -> BTreeSet<String> {
    const PREFIX: &str = "uniffi_origami_ffi_checksum_";
    let mut found = BTreeSet::new();
    for (at, _) in text.match_indices(PREFIX) {
        let name: String = text[at + PREFIX.len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        found.insert(name);
    }
    found
}

/// The items the three bindings do not all declare, and the allowlist entries that name none.
fn surface_gaps(
    kotlin: &BTreeSet<String>,
    swift: &BTreeSet<String>,
    csharp: &BTreeSet<String>,
    allowed: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let all: BTreeSet<&String> = kotlin.iter().chain(swift).chain(csharp).collect();
    let differing: BTreeSet<&String> = all
        .into_iter()
        .filter(|item| !(kotlin.contains(*item) && swift.contains(*item) && csharp.contains(*item)))
        .collect();
    let new = differing
        .iter()
        .filter(|item| !allowed.contains(**item))
        .map(|item| {
            let langs: Vec<&str> = [("kotlin", kotlin), ("swift", swift), ("csharp", csharp)]
                .into_iter()
                .filter(|(_, set)| set.contains(item.as_str()))
                .map(|(name, _)| name)
                .collect();
            format!("{item} (only in {})", langs.join(", "))
        })
        .collect();
    let stale = allowed
        .iter()
        .filter(|item| !differing.contains(item))
        .cloned()
        .collect();
    (new, stale)
}

fn check(library: &Path) -> Result<()> {
    let dir = target_dir().join("bindings-check");
    let _ = std::fs::remove_dir_all(&dir);
    let read = |language: &str, file: &str, library: Option<&Path>| -> Result<String> {
        let out = dir.join(language);
        let mut args = vec![
            language.to_string(),
            "--out".into(),
            out.display().to_string(),
        ];
        if let Some(library) = library {
            args.extend(["--library".into(), library.display().to_string()]);
        }
        run_bindings(&args)?;
        let found =
            walk(&out, file).ok_or_else(|| format!("no {file} generated for {language}"))?;
        Ok(std::fs::read_to_string(found)?)
    };
    let kotlin = items(&read("kotlin", "origami_ffi.kt", Some(library))?);
    let swift = items(&read("swift", "origami_ffi.swift", None)?);
    let csharp = items(&read("csharp", "origami_ffi.cs", None)?);
    let list = std::fs::read_to_string(root().join(ALLOWLIST))?;
    let allowed = list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect();
    let (new, stale) = surface_gaps(&kotlin, &swift, &csharp, &allowed);
    for item in &stale {
        eprintln!("bindings: {item} is allowlisted but the three bindings now agree on it");
    }
    if new.is_empty() {
        return Ok(());
    }
    Err(format!(
        "items not declared by all three bindings, and not in {ALLOWLIST}:\n  {}",
        new.join("\n  ")
    )
    .into())
}

fn walk(dir: &Path, file: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = walk(&path, file) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n == file) {
            return Some(path);
        }
    }
    None
}

pub fn run_bindings(args: &[String]) -> Result<()> {
    if let [check_word, flag, library] = args {
        if check_word == "check" && flag == "--library" {
            return check(&absolute(Path::new(library))?);
        }
    }
    let request = parse(args)?;
    let out = absolute(&request.out)?;
    std::fs::create_dir_all(&out)?;
    match request.language {
        Language::Kotlin | Language::Swift => {
            let library = match request.library {
                Some(library) => absolute(&library)?,
                None => host_library()?,
            };
            let kotlin = request.language == Language::Kotlin;
            let mut generate = cargo(&["run", "--quiet", "--locked", "-p", "origami-ffi"]);
            // The generator's own build does not depend on the library's features.
            generate.args(if kotlin {
                ["--no-default-features", "--features", "fake"].as_slice()
            } else {
                ["--features", "fake"].as_slice()
            });
            generate.args(["--bin", "uniffi-bindgen", "--", "generate", "--library"]);
            generate
                .arg(&library)
                .args(["--language", if kotlin { "kotlin" } else { "swift" }]);
            if kotlin {
                generate.arg("--no-format");
            }
            generate.arg("--out-dir").arg(&out);
            run(generate)
        }
        Language::Csharp => {
            let library = match request.library {
                Some(library) => absolute(&library)?,
                None => host_library()?,
            };
            let mut generate = Command::new(csharp_tool()?);
            // The generator runs `cargo metadata`, so it must run inside a crate.
            generate
                .arg("--library")
                .arg(&library)
                .arg("--out-dir")
                .arg(&out)
                .current_dir(root().join("crates/origami-ffi"));
            run(generate)
        }
    }
}

/// The C# bindings of `library`, for the Windows app.
pub fn csharp(library: &Path, out: &Path) -> Result<()> {
    run_bindings(&[
        "csharp".into(),
        "--library".into(),
        library.display().to_string(),
        "--out".into(),
        out.display().to_string(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn kotlin_needs_the_android_library_and_the_others_do_not() {
        assert!(parse(&words("kotlin --out o")).is_err());
        let request = parse(&words("kotlin --out o --library l.so")).unwrap();
        assert_eq!(request.library, Some("l.so".into()));
        assert_eq!(parse(&words("swift --out o")).unwrap().library, None);
        assert_eq!(
            parse(&words("csharp --out o")).unwrap().language,
            Language::Csharp
        );
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn items_are_read_from_checksum_names() {
        let text =
            "x uniffi_origami_ffi_checksum_func_a(); uniffi_origami_ffi_checksum_method_b_c ";
        assert_eq!(items(text), set(&["func_a", "method_b_c"]));
    }

    #[test]
    fn an_item_not_in_all_three_must_be_allowlisted() {
        let (kotlin, swift) = (set(&["a", "b"]), set(&["a"]));
        let (new, stale) = surface_gaps(&kotlin, &swift, &swift, &set(&[]));
        assert_eq!(new, ["b (only in kotlin)"]);
        assert!(stale.is_empty());
        let (new, stale) = surface_gaps(&kotlin, &swift, &swift, &set(&["b", "gone"]));
        assert!(new.is_empty());
        assert_eq!(stale, ["gone"]);
    }

    #[test]
    fn arguments_must_name_a_language_and_an_output() {
        assert!(parse(&[]).is_err());
        assert!(parse(&words("java --out o")).is_err());
        assert!(parse(&words("swift")).is_err());
        assert!(parse(&words("swift --out")).is_err());
        assert!(parse(&words("swift --out o --verbose x")).is_err());
    }
}
