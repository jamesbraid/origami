use crate::error::{Kind, Kinded};
use crate::Result;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub base_url: String,
    pub proms: Vec<Prom>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prom {
    /// The machine list's name for the kind of image, such as `ip27-prom`.
    pub kind: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub version: String,
}

pub fn manifest() -> Result<Manifest> {
    Ok(toml::from_str(include_str!(
        "../../../resources/proms.toml"
    ))?)
}

impl Manifest {
    pub fn get(&self, kind: &str) -> Result<&Prom> {
        self.proms
            .iter()
            .find(|prom| prom.kind == kind)
            .ok_or_else(|| {
                let error = format!("no downloadable {kind} image");
                Kinded::new(Kind::MissingFirmware, error).into()
            })
    }
}

pub fn validate_https_url(value: &str) -> Result<()> {
    if value
        .bytes()
        .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
    {
        return Err("media URL must not contain whitespace or control characters".into());
    }
    let url = url::Url::parse(value).map_err(|e| format!("invalid media URL: {e}"))?;
    if !value.starts_with("https://")
        || url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("media URL must use HTTPS without credentials, query or fragment".into());
    }
    // Check the original path: URL parsing normalizes traversal components.
    let authority = value.strip_prefix("https://").unwrap();
    if authority.contains('@') || authority.contains('\\') || !authority.is_ascii() {
        return Err("unsafe media URL".into());
    }
    if let Some((_, path)) = authority.split_once('/') {
        let path = path.strip_suffix('/').unwrap_or(path);
        if !path.is_empty() {
            validate_path(path)?;
        }
    }
    Ok(())
}

fn validate_path(path: &str) -> Result<()> {
    if path.is_empty()
        || !path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!("unsafe PROM object path: {path}").into());
    }
    Ok(())
}

/// Where downloads are kept: `ORIGAMI_CACHE_DIR` when set, which tests use
/// to keep their downloads apart, and otherwise the user's cache directory.
pub(crate) fn cache_dir() -> Result<PathBuf> {
    cache_dir_in(std::env::var_os("ORIGAMI_CACHE_DIR"), dirs::cache_dir())
}

fn cache_dir_in(selected: Option<std::ffi::OsString>, user: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = selected.filter(|dir| !dir.is_empty()) {
        return Ok(dir.into());
    }
    Ok(user
        .ok_or("cannot determine user cache directory; supply local PROM files")?
        .join("origami"))
}

/// The agent every download uses: HTTPS only, no redirects, bounded connect
/// and response waits, and `global` as the limit for the whole call.
pub(crate) fn https_agent(global: Option<std::time::Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(std::time::Duration::from_secs(15)))
        .timeout_recv_response(Some(std::time::Duration::from_secs(30)))
        .timeout_global(global)
        .build()
        .into()
}

fn cached_prom(root: &Path, prom: &Prom) -> Result<Option<PathBuf>> {
    let name = prom.path.rsplit('/').next().unwrap_or(&prom.path);
    let path = root.join("proms").join(&prom.sha256).join(name);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == prom.size)
        && crate::sha256_file(&path)? == prom.sha256
    {
        Ok(Some(path))
    } else {
        Ok(None)
    }
}

/// Download the registry's image of kind `kind`, or reuse a
/// verified cached copy.
pub fn acquire(kind: &str) -> Result<PathBuf> {
    acquire_in(kind, &cache_dir()?)
}

pub fn acquire_in(kind: &str, root: &Path) -> Result<PathBuf> {
    use std::io::{Read, Write};
    let manifest = manifest()?;
    let prom = manifest.get(kind)?;
    let name = prom.path.rsplit('/').next().unwrap_or(&prom.path);
    // Each image keeps SGI's file name, under a directory named by its digest.
    let cache = root.join("proms").join(&prom.sha256);
    let fetch = || -> Result<PathBuf> {
        std::fs::create_dir_all(&cache)?;
        let path = cache.join(name);
        if let Some(path) = cached_prom(root, prom)? {
            return Ok(path);
        }
        eprintln!(
            "Downloading PROM {name} (version {}, {} bytes)",
            prom.version, prom.size
        );
        let agent = https_agent(Some(std::time::Duration::from_secs(120)));
        let mut response = agent
            .get(&format!("{}{}", manifest.base_url, prom.path))
            .call()?;
        // Redirects are refused, so a 3xx response arrives here rather than as an error.
        if response.status() != 200 {
            return Err(format!("PROM download returned HTTP {}", response.status()).into());
        }
        let mut body = Vec::new();
        response.body_mut().as_reader().read_to_end(&mut body)?;
        if crate::sha256_hex(&body) != prom.sha256 {
            return Err("PROM download does not match the manifest's SHA-256".into());
        }
        // Concurrent creates may both download; identical verified bytes make
        // the rename race harmless.
        let mut temp = tempfile::NamedTempFile::new_in(&cache)?;
        temp.write_all(&body)?;
        temp.persist(&path).map_err(|e| e.error)?;
        Ok(path)
    };
    fetch().map_err(|e| cannot_acquire(name, &e))
}

fn cannot_acquire(name: &str, why: &dyn std::fmt::Display) -> crate::Error {
    Kinded::new(
        Kind::MissingFirmware,
        format!("cannot acquire PROM {name}: {why}; working offline needs a verified cached copy"),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_cache_override_replaces_the_user_cache_directory() {
        let user = Some(PathBuf::from("/home/me/.cache"));
        assert_eq!(
            cache_dir_in(Some("/tmp/test".into()), user.clone()).unwrap(),
            PathBuf::from("/tmp/test")
        );
        assert_eq!(
            cache_dir_in(None, user).unwrap(),
            PathBuf::from("/home/me/.cache/origami")
        );
        assert!(cache_dir_in(None, None).is_err());
    }

    #[test]
    fn a_prom_that_cannot_be_had_is_missing_firmware_by_kind() {
        let offline = cannot_acquire("p.bin", &"no route");
        assert_eq!(
            Kinded::kind_of(offline.as_ref()),
            Some(Kind::MissingFirmware)
        );
    }

    #[test]
    fn explicit_prom_cache_checks_bytes_and_keeps_roots_separate() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let bytes = b"synthetic firmware";
        let prom = Prom {
            kind: "test".into(),
            path: "x/test.bin".into(),
            size: bytes.len() as u64,
            sha256: crate::sha256_hex(bytes),
            version: String::new(),
        };
        let folder = a.path().join("proms").join(&prom.sha256);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("test.bin"), bytes).unwrap();
        assert!(cached_prom(a.path(), &prom).unwrap().is_some());
        assert!(cached_prom(b.path(), &prom).unwrap().is_none());
        std::fs::write(folder.join("test.bin"), b"synthetic firmwarE").unwrap();
        assert!(cached_prom(a.path(), &prom).unwrap().is_none());
    }

    #[test]
    fn rejects_unsafe_urls() {
        for value in [
            "http://example.org/prom.bin",
            "https://exam\nple.org/prom.bin",
            "https://example.org\t/prom.bin",
            "https://user:pass@example.org/prom.bin",
            "https://example.org/prom.bin#part",
            "https://example.org/prom.bin?q=1",
            "https://example.org/../prom.bin",
            "https://example.org/%2e%2e/prom.bin",
        ] {
            assert!(validate_https_url(value).is_err(), "{value}");
        }
        validate_https_url("https://origami-dist.irix.fans/prom/test.bin").unwrap();
    }
}
