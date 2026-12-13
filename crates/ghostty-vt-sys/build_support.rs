//! The Android half of build.rs, kept apart so `cargo test` can reach it: lib.rs
//! includes this file for its tests, build.rs includes it for the build.

use std::ffi::OsString;
use std::path::PathBuf;

/// The NDK the app builds with: xtask's `NDK`, and `ndk=` in apps/android/ci/sdk-pins.
pub const NDK_VERSION: &str = "28.2.13676358";
/// The app's minSdk, xtask's `MIN_API`: the newest bionic the library may use.
pub const ANDROID_API: u32 = 30;

/// Zig's name for the Android target of a Cargo architecture.
pub fn android_target(arch: &str) -> Result<String, String> {
    match arch {
        "aarch64" | "x86_64" => Ok(format!("{arch}-linux-android.{ANDROID_API}")),
        _ => Err(format!("libghostty-vt has no Android build for {arch}")),
    }
}

/// The pinned NDK's directory, found as xtask finds it: under the first of
/// ANDROID_HOME and ANDROID_SDK_ROOT that is set.
pub fn ndk_dir(var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, String> {
    let sdk = ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .iter()
        .find_map(|name| var(name))
        .ok_or("set ANDROID_HOME or ANDROID_SDK_ROOT to the Android SDK")?;
    Ok(PathBuf::from(sdk).join("ndk").join(NDK_VERSION))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> String {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::read_to_string(root.join(path)).unwrap()
    }

    #[test]
    fn android_target_names_the_two_abis_at_the_min_api() {
        assert_eq!(
            android_target("aarch64").unwrap(),
            "aarch64-linux-android.30"
        );
        assert_eq!(android_target("x86_64").unwrap(), "x86_64-linux-android.30");
        assert!(android_target("arm")
            .unwrap_err()
            .contains("no Android build for arm"));
    }

    #[test]
    fn ndk_dir_prefers_android_home_then_sdk_root() {
        let env = |home: Option<&str>, root: Option<&str>| {
            let (home, root) = (home.map(OsString::from), root.map(OsString::from));
            move |name: &str| match name {
                "ANDROID_HOME" => home.clone(),
                "ANDROID_SDK_ROOT" => root.clone(),
                _ => None,
            }
        };
        let pinned = format!("ndk/{NDK_VERSION}");
        assert_eq!(
            ndk_dir(env(Some("/sdk"), Some("/other"))).unwrap(),
            PathBuf::from("/sdk").join(&pinned)
        );
        assert_eq!(
            ndk_dir(env(None, Some("/other"))).unwrap(),
            PathBuf::from("/other").join(&pinned)
        );
        assert!(ndk_dir(env(None, None))
            .unwrap_err()
            .contains("ANDROID_HOME"));
    }

    #[test]
    fn pins_agree_with_xtask_and_the_sdk_script() {
        let xtask = read("xtask/src/android.rs");
        assert!(xtask.contains(&format!("const NDK: &str = \"{NDK_VERSION}\";")));
        assert!(xtask.contains(&format!("const MIN_API: u32 = {ANDROID_API};")));
        assert!(read("apps/android/ci/sdk-pins").contains(&format!("ndk='{NDK_VERSION}'")));
        let script = read("crates/ghostty-vt-sys/ci/build-lib.sh");
        for arch in ["aarch64", "x86_64"] {
            assert!(script.contains(&android_target(arch).unwrap()), "{arch}");
        }
    }
}
