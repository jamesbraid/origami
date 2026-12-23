//! Shared Instigator binary resolution, independent of any emulator backend.

use crate::Result;
use std::path::{Path, PathBuf};

/// Platform executable filename for `stem`.
pub fn binary_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.into()
    }
}

/// Non-empty `ORIGAMI_INSTIGATOR` override from the environment.
pub fn env_override() -> Option<PathBuf> {
    std::env::var_os("ORIGAMI_INSTIGATOR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// A product program in the sibling `bin` or beside the executable: an app
/// named `Origami` cannot share a directory with `origami` on macOS or Windows.
pub fn product_program(exe_dir: &Path, stem: &str) -> PathBuf {
    let name = binary_name(stem);
    if exe_dir.file_name().is_some_and(|dir| dir == "bin") {
        return exe_dir.join(name);
    }
    let sibling = exe_dir.join("..").join("bin").join(&name);
    if sibling.is_file() {
        sibling
    } else {
        exe_dir.join(name)
    }
}

/// Resolve the real directory containing `exe`, following symlinks when the
/// package's `../libexec/origami` layout is not beside the link.
pub fn real_exe_dir(exe: &Path) -> Result<PathBuf> {
    let beside = exe
        .parent()
        .ok_or("cannot locate origami executable directory")?;
    let real = (!beside.join("..").join("libexec").join("origami").is_dir())
        .then(|| dunce::canonicalize(exe).ok())
        .flatten();
    Ok(real
        .as_deref()
        .and_then(Path::parent)
        .unwrap_or(beside)
        .to_path_buf())
}

/// Resolve Instigator without requiring the file to exist yet: explicit flag,
/// then `ORIGAMI_INSTIGATOR`, then `runtime_dir`, then beside `exe`.
pub fn resolve(
    explicit: Option<&Path>,
    env: Option<&Path>,
    runtime_dir: Option<&Path>,
    exe: &Path,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(path) = env {
        return path.to_path_buf();
    }
    if let Some(dir) = runtime_dir {
        let own = dir.join(binary_name("instigator"));
        if own.is_file() {
            return own;
        }
    }
    let beside = real_exe_dir(exe)
        .unwrap_or_else(|_| exe.parent().unwrap_or_else(|| Path::new(".")).to_path_buf());
    product_program(&beside, "instigator")
}

/// Locate Instigator using `explicit`, `ORIGAMI_INSTIGATOR`, `runtime_dir`, and
/// the current executable, verifying that the resolved file exists.
pub fn locate(explicit: Option<&Path>, runtime_dir: Option<&Path>) -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let env = env_override();
    locate_with(explicit, env.as_deref(), runtime_dir, &exe)
}

pub fn locate_with(
    explicit: Option<&Path>,
    env: Option<&Path>,
    runtime_dir: Option<&Path>,
    exe: &Path,
) -> Result<PathBuf> {
    let path = resolve(explicit, env, runtime_dir, exe);
    if !path.is_file() {
        let label = if explicit.is_some() {
            "Instigator not found"
        } else if env.is_some() {
            "ORIGAMI_INSTIGATOR not found"
        } else {
            "packaged Instigator missing"
        };
        return Err(format!("{label}: {}", path.display()).into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn explicit_and_env_override_take_precedence_over_runtime_and_product() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let rt = root.path().join("rt");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&rt).unwrap();
        let exe = bin.join(binary_name("origami"));
        let beside = bin.join(binary_name("instigator"));
        let rt_inst = rt.join(binary_name("instigator"));
        let env_inst = root.path().join("env-instigator");
        let cli_inst = root.path().join("cli-instigator");
        fs::write(&beside, "").unwrap();
        fs::write(&rt_inst, "").unwrap();
        fs::write(&env_inst, "").unwrap();
        fs::write(&cli_inst, "").unwrap();

        assert_eq!(locate_with(None, None, None, &exe).unwrap(), beside);
        assert_eq!(locate_with(None, None, Some(&rt), &exe).unwrap(), rt_inst);
        assert_eq!(
            locate_with(None, Some(&env_inst), Some(&rt), &exe).unwrap(),
            env_inst
        );
        assert_eq!(
            locate_with(Some(&cli_inst), Some(&env_inst), Some(&rt), &exe).unwrap(),
            cli_inst
        );
    }

    #[test]
    fn missing_override_reports_an_error_instead_of_falling_back() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join(binary_name("origami"));
        fs::write(bin.join(binary_name("instigator")), "").unwrap();
        let missing = root.path().join("does-not-exist");

        let env_err = locate_with(None, Some(&missing), None, &exe)
            .unwrap_err()
            .to_string();
        assert!(
            env_err.contains("ORIGAMI_INSTIGATOR not found"),
            "{env_err}"
        );

        let cli_err = locate_with(Some(&missing), None, None, &exe)
            .unwrap_err()
            .to_string();
        assert!(cli_err.contains("Instigator not found"), "{cli_err}");
    }
}
