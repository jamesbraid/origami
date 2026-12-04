//! Which versions of its parts a copy of Origami runs.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
