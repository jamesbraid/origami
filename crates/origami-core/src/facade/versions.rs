//! Which versions of its parts a copy of Origami runs, for About and
//! Diagnostics, and the same as text for a bug report.

use super::labels::component_name;
use super::{serve_events, Core, UiString};
use origami_engine::Engine;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// This build's version: `ORIGAMI_VERSION` where a release build sets it, else
/// the git description such as `0.7.0-17-g73da88b`. A checkout with no tags
/// describes as a bare hash, which becomes the last release and the hash,
/// `0.7.0-g73da88b`; with no git at all it is the last release alone.
/// Every front end shows this.
pub fn app_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        let release = option_env!("ORIGAMI_VERSION").filter(|v| !v.is_empty());
        let describe = option_env!("VERGEN_GIT_DESCRIBE");
        version_of(release, describe, env!("ORIGAMI_BASE_VERSION"))
    })
}

fn version_of(release: Option<&str>, describe: Option<&str>, base: &str) -> String {
    let tagged = |v: &str| v.starts_with(|c: char| c.is_ascii_digit()) && v.contains('.');
    match (release, describe.map(|d| d.trim_start_matches('v'))) {
        (Some(v), _) => v.trim_start_matches('v').to_owned(),
        (None, Some(d)) if tagged(d) => d.to_owned(),
        (None, Some(hash)) => format!("{base}-g{hash}"),
        (None, None) => base.to_owned(),
    }
}

/// One part of the product and what it says its version is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    /// `app`, `qemu`, `iris` or `instigator`.
    pub id: String,
    /// What About calls it: `Origami`, `QEMU`, `Iris` or `Instigator`.
    pub name: String,
    /// As the part reports it. `None` when it would not run or answer.
    pub version: Option<String>,
    /// The full tag or commit when `version` is shortened.
    pub source: Option<String>,
    /// The part's executable, where it has one.
    pub path: Option<PathBuf>,
}

impl Core {
    /// The app, each engine and the install server, in that order. Runs the
    /// programs not yet asked: call off the UI thread.
    pub fn versions(&self) -> Vec<Component> {
        let instigator = self.inner.config.instigator.as_deref().map(|path| {
            let mut known = self
                .inner
                .instigator_version
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if known.is_none() {
                *known = instigator_version(path);
            }
            (path, known.clone())
        });
        let parts = components(&self.inner.engines, instigator);
        if self.inner.config.profile.lists_install_server {
            return with_install_server(parts);
        }
        parts
    }

    /// [`Core::versions`] and the host's system as lines to paste into a bug report.
    pub fn version_text(&self) -> String {
        version_text(&self.versions())
    }
}

fn with_install_server(mut parts: Vec<Component>) -> Vec<Component> {
    if !parts.iter().any(|part| part.id == "instigator") {
        parts.push(Component {
            id: "instigator".into(),
            name: "Instigator".into(),
            version: None,
            source: None,
            path: None,
        });
    }
    parts
}

/// What the Instigator at `path` says its version is, if it answers in a few seconds.
pub fn instigator_version(path: &Path) -> Option<String> {
    serve_events::version(path)
}

/// The app, `engines` and the install server at the path, with its version if known.
pub fn components(
    engines: &[Arc<dyn Engine>],
    instigator: Option<(&Path, Option<String>)>,
) -> Vec<Component> {
    let mut parts = vec![Component {
        id: "app".into(),
        name: UiString::Origami.text().into(),
        version: Some(app_version().into()),
        source: None,
        path: None,
    }];
    for engine in engines {
        let info = engine.info();
        parts.push(Component {
            name: component_name(&info.id),
            version: engine.program_version(),
            id: info.id,
            source: info.source,
            path: info.program,
        });
    }
    if let Some((path, version)) = instigator {
        parts.push(Component {
            id: "instigator".into(),
            name: "Instigator".into(),
            version,
            source: None,
            path: Some(path.to_path_buf()),
        });
    }
    parts
}

/// One `Name version` line per part (`Name not found` for one that did not
/// answer) and the host's system last: the block to paste into a bug report.
pub fn version_text(parts: &[Component]) -> String {
    text(parts, &crate::hinv::system_line())
}

pub(super) fn text(parts: &[Component], system: &str) -> String {
    let mut out = String::new();
    for part in parts {
        match &part.version {
            Some(version) => out += &format!("{} {version}\n", part.name),
            None => out += &format!("{} not found\n", part.name),
        }
    }
    out + system + "\n"
}

/// [`version_text`] without its last line, the system's: the parts About lists.
pub fn component_lines(version_text: &str) -> String {
    let lines: Vec<&str> = version_text.lines().collect();
    let parts = lines.split_last().map_or(&[][..], |(_, parts)| parts);
    parts.iter().map(|l| format!("{l}\n")).collect()
}

/// A start failure's details with the parts' versions after a blank line.
pub fn details_with_versions(details: &str, version_text: &str) -> String {
    let parts = component_lines(version_text);
    match details.trim_end() {
        "" => parts,
        d => format!("{d}\n\n{parts}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, version: Option<&str>) -> Component {
        Component {
            id: name.to_lowercase(),
            name: name.into(),
            version: version.map(Into::into),
            source: None,
            path: None,
        }
    }

    #[test]
    fn the_text_names_each_part_and_the_system_and_says_what_is_missing() {
        let parts = [
            part("Origami", Some("0.7.0-17-g73da88b")),
            part("QEMU", Some("(sgi-origami 11.1.90-5)")),
            part("Instigator", None),
        ];
        assert_eq!(
            text(&parts, "macOS 26.1, arm64"),
            "Origami 0.7.0-17-g73da88b\nQEMU (sgi-origami 11.1.90-5)\nInstigator not found\nmacOS 26.1, arm64\n"
        );
    }

    #[test]
    fn copied_versions_stay_name_and_version_even_with_a_source_commit() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let mut iris = part("Iris", Some("0123456"));
        iris.source = Some(commit.into());
        assert_eq!(text(&[iris], "macOS"), "Iris 0123456\nmacOS\n");
    }

    #[test]
    fn a_host_that_lists_the_install_server_names_it_without_a_fake_path() {
        let parts = with_install_server(components(&[], None));
        let instigator = parts.iter().find(|part| part.id == "instigator").unwrap();
        assert_eq!(instigator.version, None);
        assert_eq!(instigator.path, None);
        assert!(text(&parts, "Android").contains("Instigator not found\n"));
    }

    #[test]
    fn the_app_version_has_no_leading_v() {
        assert!(!app_version().is_empty() && !app_version().starts_with('v'));
    }

    #[test]
    fn a_checkout_without_tags_is_the_last_release_and_the_hash_not_a_bare_hash() {
        let of = |release, describe| version_of(release, describe, "0.7.0");
        assert_eq!(of(None, Some("v0.7.0-26-g6865407e")), "0.7.0-26-g6865407e");
        assert_eq!(of(None, Some("v0.7.1-dirty")), "0.7.1-dirty");
        assert_eq!(of(None, Some("04e75e4")), "0.7.0-g04e75e4");
        assert_eq!(of(None, Some("0123456-dirty")), "0.7.0-g0123456-dirty");
        assert_eq!(of(None, None), "0.7.0");
        assert_eq!(of(Some("v0.8.0"), Some("04e75e4")), "0.8.0");
    }

    #[test]
    fn about_lists_the_parts_and_a_failure_ends_with_them() {
        let text = "Origami 0.7.0\nQEMU (sgi-origami 11.1.90-5)\nmacOS 26.1, arm64\n";
        let parts = "Origami 0.7.0\nQEMU (sgi-origami 11.1.90-5)\n";
        assert_eq!(component_lines(text), parts);
        assert_eq!(component_lines(""), "");
        assert_eq!(
            details_with_versions("drive 1 missing\n", text),
            format!("drive 1 missing\n\n{parts}")
        );
        assert_eq!(details_with_versions("", text), parts);
    }
}
