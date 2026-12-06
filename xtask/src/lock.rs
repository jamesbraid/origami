//! `runtime.lock`: the QEMU and Instigator releases and the machine stills the product is built from.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const PLATFORMS: [&str; 6] = [
    "linux-x86_64",
    "linux-arm64",
    "macos-arm64",
    "macos-x86_64",
    "windows-x86_64",
    "windows-arm64",
];
pub const QEMU_ANDROID_PLATFORM: &str = "android-arm64";
pub const QEMU_REPO: &str = "jamesbraid/qemu-sgi-origami";
pub const INSTIGATOR_REPO: &str = "jamesbraid/instigator";

#[derive(Debug, Deserialize, PartialEq)]
pub struct Lock {
    pub format: u32,
    pub qemu: Pin,
    pub instigator: Pin,
    pub stills: Stills,
}

/// The hinv-stills archive the apps' machine pictures are made from.
#[derive(Debug, Deserialize, PartialEq)]
pub struct Stills {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct Pin {
    pub tag: String,
    pub platforms: BTreeMap<String, Asset>,
    pub android: Option<AndroidSource>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub struct AndroidSource {
    pub tracked_revision: String,
    pub source_manifest_sha256: String,
    pub catalogue_sha256: Option<String>,
    pub executable_sha256: Option<String>,
}

impl Pin {
    pub fn update_qemu_release(&mut self, release: Pin) -> Result<(), String> {
        let has_android = release.platforms.contains_key(QEMU_ANDROID_PLATFORM);
        let requires_android =
            self.platforms.contains_key(QEMU_ANDROID_PLATFORM) || self.android.is_some();
        if requires_android && !has_android {
            return Err(format!(
                "QEMU release {} has no {QEMU_ANDROID_PLATFORM} archive checksum. The current pin requires Android.",
                release.tag
            ));
        }
        if has_android {
            self.android = None;
        }
        self.update_release(release);
        Ok(())
    }

    pub fn update_release(&mut self, release: Pin) {
        self.tag = release.tag;
        self.platforms = release.platforms;
    }
}

/// A release archive (`url` and `sha256`), or for a platform the project
/// publishes no archive for, the `commit` of its source to build.
#[derive(Debug, Deserialize, PartialEq)]
pub struct Asset {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub commit: Option<String>,
}

impl Asset {
    pub fn release(url: String, sha256: String) -> Asset {
        Asset {
            url,
            sha256,
            commit: None,
        }
    }

    /// What identifies the bytes: the archive's hash or the source commit.
    pub fn pin(&self) -> &str {
        self.commit.as_deref().unwrap_or(&self.sha256)
    }
}

impl Lock {
    pub fn read(path: &Path) -> Result<Lock, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let lock: Lock = toml::from_str(&text)
            .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
        if lock.format != 1 {
            return Err(format!(
                "{} has format {}, want 1",
                path.display(),
                lock.format
            ));
        }
        for (name, pin) in [("qemu", &lock.qemu), ("instigator", &lock.instigator)] {
            for platform in PLATFORMS {
                let Some(asset) = pin.platforms.get(platform) else {
                    return Err(format!("{name} pin has no {platform} entry"));
                };
                let archive = !asset.url.is_empty() && !asset.sha256.is_empty();
                if !archive && asset.commit.is_none() {
                    return Err(format!(
                        "{name} {platform} needs a url and sha256, or a commit"
                    ));
                }
            }
        }
        if lock.stills.sha256.len() != 64 || lock.stills.url.is_empty() {
            return Err("the stills pin needs a url and a 64-digit sha256".into());
        }
        Ok(lock)
    }
}

/// The platform this build runs on, named as the release archives are.
pub fn host_platform() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("linux", "aarch64") => Ok("linux-arm64"),
        ("macos", "aarch64") => Ok("macos-arm64"),
        ("macos", "x86_64") => Ok("macos-x86_64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        ("windows", "aarch64") => Ok("windows-arm64"),
        (os, arch) => Err(format!("no product platform for {os} on {arch}")),
    }
}

pub fn archive_extension(platform: &str) -> &'static str {
    if platform.starts_with("windows") {
        "zip"
    } else {
        "tar.gz"
    }
}

/// The QEMU release asset for a tag: `<tag>-<platform>.<ext>`, with the
/// tag being `sgi-origami-<version>-<n>`.
pub fn qemu_asset_name(tag: &str, platform: &str) -> String {
    format!("{tag}-{platform}.{}", archive_extension(platform))
}

pub fn instigator_asset_name(tag: &str, platform: &str) -> Result<String, String> {
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let target = match platform {
        "linux-x86_64" => "linux_amd64",
        "linux-arm64" => "linux_arm64",
        "macos-arm64" => "darwin_arm64",
        "macos-x86_64" => "darwin_amd64",
        "windows-x86_64" => "windows_amd64",
        "windows-arm64" => "windows_arm64",
        other => return Err(format!("unknown platform {other}")),
    };
    Ok(format!(
        "instigator_{version}_{target}.{}",
        archive_extension(platform)
    ))
}

pub fn download_url(repo: &str, tag: &str, asset: &str) -> String {
    format!("https://github.com/{repo}/releases/download/{tag}/{asset}")
}

const HEADER: &str = "\
# The QEMU and Instigator releases this product runs against. `cargo xtask
# bump qemu TAG` and `cargo xtask bump instigator TAG` rewrite this file from
# the release's published checksums; do not edit those hashes by hand. The
# stills pin is set by hand from the hinv-stills release it names.
";

fn table(out: &mut String, name: &str, pin: &Pin) {
    out.push_str(&format!(
        "\n[{name}]\ntag = \"{}\"\n[{name}.platforms]\n",
        pin.tag
    ));
    for (platform, asset) in &pin.platforms {
        match &asset.commit {
            Some(commit) => {
                out.push_str(&format!("{platform:<14} = {{ commit = \"{commit}\" }}\n"))
            }
            None => out.push_str(&format!(
                "{platform:<14} = {{ url = \"{}\", sha256 = \"{}\" }}\n",
                asset.url, asset.sha256
            )),
        }
    }
    if let Some(android) = &pin.android {
        out.push_str(&format!(
            "\n[{name}.android]\ntracked_revision = \"{}\"\nsource_manifest_sha256 = \"{}\"\n",
            android.tracked_revision, android.source_manifest_sha256
        ));
        if let Some(digest) = &android.catalogue_sha256 {
            out.push_str(&format!("catalogue_sha256 = \"{digest}\"\n"));
        }
        if let Some(digest) = &android.executable_sha256 {
            out.push_str(&format!("executable_sha256 = \"{digest}\"\n"));
        }
    }
}

/// The file's text.
pub fn render(lock: &Lock) -> String {
    let mut out = String::from(HEADER);
    out.push_str("\nformat = 1\n");
    table(&mut out, "qemu", &lock.qemu);
    table(&mut out, "instigator", &lock.instigator);
    let stills = &lock.stills;
    out.push_str(&format!(
        "\n[stills]\nversion = \"{}\"\nurl = \"{}\"\nsha256 = \"{}\"\nbytes = {}\n",
        stills.version, stills.url, stills.sha256, stills.bytes
    ));
    out
}

/// Parses `sha256sum` output: `<hex>  <name>` per line, `*` before binary names.
pub fn parse_checksums(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let (hash, name) = line.split_once(char::is_whitespace)?;
            let name = name.trim().trim_start_matches('*');
            (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !name.is_empty())
                .then(|| (name.to_string(), hash.to_ascii_lowercase()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(tag: &str, hash: &str) -> Pin {
        Pin {
            tag: tag.into(),
            android: None,
            platforms: PLATFORMS
                .iter()
                .map(|p| {
                    (
                        p.to_string(),
                        Asset::release(format!("https://example.invalid/{tag}/{p}"), hash.into()),
                    )
                })
                .collect(),
        }
    }

    fn stills() -> Stills {
        Stills {
            version: "20260101-0123abcd".into(),
            url: "https://example.invalid/hinv-stills.tar.gz".into(),
            sha256: "ef".repeat(32),
            bytes: 1234,
        }
    }

    #[test]
    fn qemu_release_pin_round_trips_without_the_legacy_android_override() {
        let mut lock = Lock {
            format: 1,
            qemu: pin("old", &"ab".repeat(32)),
            instigator: pin("v0.5.0", &"bc".repeat(32)),
            stills: stills(),
        };
        lock.qemu.android = Some(AndroidSource {
            tracked_revision: "a".repeat(40),
            source_manifest_sha256: "b".repeat(64),
            catalogue_sha256: Some("c".repeat(64)),
            executable_sha256: Some("d".repeat(64)),
        });
        let mut release = pin("new", &"cd".repeat(32));
        let android = Asset::release(
            "https://example.invalid/qemu-new-android-arm64.tar.gz".into(),
            "ef".repeat(32),
        );
        release.platforms.insert("android-arm64".into(), android);
        lock.qemu.update_qemu_release(release).unwrap();

        let rendered = render(&lock);
        assert!(!rendered.contains("[qemu.android]"));
        let actual: Lock = toml::from_str(&rendered).unwrap();
        assert_eq!(actual, lock);
        assert_eq!(actual.qemu.tag, "new");
        assert_eq!(actual.qemu.platforms.len(), 7);
        assert_eq!(
            actual.qemu.platforms["android-arm64"].sha256,
            "ef".repeat(32)
        );
        assert_eq!(actual.instigator, pin("v0.5.0", &"bc".repeat(32)));
        assert_eq!(actual.stills, stills());
    }

    #[test]
    fn qemu_release_pin_refuses_to_drop_required_android() {
        let mut legacy = pin("legacy-qemu", &"ab".repeat(32));
        legacy.android = Some(AndroidSource {
            tracked_revision: "a".repeat(40),
            source_manifest_sha256: "b".repeat(64),
            catalogue_sha256: None,
            executable_sha256: None,
        });
        let mut published = pin("published-qemu", &"bc".repeat(32));
        published.platforms.insert(
            QEMU_ANDROID_PLATFORM.into(),
            Asset::release(
                "https://example.invalid/android-arm64.tar.gz".into(),
                "cd".repeat(32),
            ),
        );

        for qemu in [legacy, published] {
            let mut lock = Lock {
                format: 1,
                qemu,
                instigator: pin("instigator", &"de".repeat(32)),
                stills: stills(),
            };
            let before = render(&lock);
            let error = lock
                .qemu
                .update_qemu_release(pin("desktop-qemu", &"ef".repeat(32)))
                .expect_err("an existing Android pin requires an Android archive");
            assert!(
                error.contains("desktop-qemu") && error.contains(QEMU_ANDROID_PLATFORM),
                "{error}"
            );
            assert_eq!(render(&lock), before);
        }

        let mut desktop = pin("desktop-before", &"12".repeat(32));
        desktop
            .update_qemu_release(pin("desktop-after", &"34".repeat(32)))
            .unwrap();
        assert_eq!(desktop, pin("desktop-after", &"34".repeat(32)));
    }

    #[test]
    fn names_follow_the_release_conventions() {
        let tag = "sgi-origami-11.1.50-1";
        assert_eq!(
            qemu_asset_name(tag, "linux-x86_64"),
            "sgi-origami-11.1.50-1-linux-x86_64.tar.gz"
        );
        assert_eq!(
            qemu_asset_name(tag, "windows-x86_64"),
            "sgi-origami-11.1.50-1-windows-x86_64.zip"
        );
        assert_eq!(
            qemu_asset_name(tag, "macos-x86_64"),
            "sgi-origami-11.1.50-1-macos-x86_64.tar.gz"
        );
        assert_eq!(
            qemu_asset_name(tag, "windows-arm64"),
            "sgi-origami-11.1.50-1-windows-arm64.zip"
        );
        assert_eq!(
            instigator_asset_name("v0.5.0", "macos-arm64").unwrap(),
            "instigator_0.5.0_darwin_arm64.tar.gz"
        );
        assert_eq!(
            instigator_asset_name("v0.5.0", "windows-x86_64").unwrap(),
            "instigator_0.5.0_windows_amd64.zip"
        );
        assert_eq!(
            instigator_asset_name("v0.5.0", "macos-x86_64").unwrap(),
            "instigator_0.5.0_darwin_amd64.tar.gz"
        );
        assert_eq!(
            instigator_asset_name("v0.5.0", "linux-arm64").unwrap(),
            "instigator_0.5.0_linux_arm64.tar.gz"
        );
    }

    #[test]
    fn a_rendered_lock_reads_back() {
        let lock = Lock {
            format: 1,
            qemu: pin("sgi-origami-11.1.50-1", &"cd".repeat(32)),
            instigator: pin("v0.5.0", &"ab".repeat(32)),
            stills: stills(),
        };
        let text = render(&lock);
        let path = std::env::temp_dir().join(format!("xtask-lock-{}", std::process::id()));
        std::fs::write(&path, &text).unwrap();
        let back = Lock::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(back, lock);
    }

    #[test]
    fn a_source_pinned_platform_reads_back() {
        let mut lock = Lock {
            format: 1,
            qemu: pin("sgi-origami-11.1.50-1", &"cd".repeat(32)),
            instigator: pin("v0.5.0", &"ab".repeat(32)),
            stills: stills(),
        };
        let commit = "793926e3b1f784e26f9c14f06cc1a587a7c07507";
        lock.instigator.platforms.insert(
            "windows-arm64".into(),
            Asset {
                url: String::new(),
                sha256: String::new(),
                commit: Some(commit.into()),
            },
        );
        let text = render(&lock);
        assert!(text.contains(&format!("windows-arm64  = {{ commit = \"{commit}\" }}")));
        let path = std::env::temp_dir().join(format!("xtask-lock-src-{}", std::process::id()));
        std::fs::write(&path, &text).unwrap();
        let back = Lock::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(back, lock);
    }

    #[test]
    fn checksums_parse_both_sha256sum_spellings() {
        let hash = "0f".repeat(32);
        let sums = parse_checksums(&format!("{hash}  a.tar.gz\n{hash} *b.zip\nnot a hash  c\n"));
        assert_eq!(sums.len(), 2);
        assert_eq!(sums["a.tar.gz"], hash);
        assert_eq!(sums["b.zip"], hash);
    }
}
