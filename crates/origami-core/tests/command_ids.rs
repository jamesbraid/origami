//! A View command has one id in every shell. The core's table names them; a
//! shell that spells one differently (`view.scale1x` for `view.scale-1x`) would
//! silently get a command nobody else has.

use origami_core::facade::{commands_for, Platform};
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;

/// View ids only a shell has, with no core command behind them.
const SHELL_ONLY: &[&str] = &["view.full-screen"];

fn ids_in(root: &Path, files: &[&str]) -> BTreeSet<String> {
    let rx = Regex::new(r#""(view\.[a-z0-9-]+)""#).unwrap();
    files
        .iter()
        .flat_map(|f| {
            let text = std::fs::read_to_string(root.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
            rx.captures_iter(&text)
                .map(|c| c[1].to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn the_shells_spell_every_view_command_as_the_core_does() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let known: BTreeSet<String> = commands_for(Platform::Linux)
        .into_iter()
        .map(|c| c.id)
        .chain(SHELL_ONLY.iter().map(|s| s.to_string()))
        .collect();
    for (shell, files) in [
        (
            "windows",
            &[
                "apps/windows/Origami.App/MainWindow.xaml.cs",
                "apps/windows/Origami.App/Selftest.cs",
            ][..],
        ),
        (
            "gtk",
            &[
                "crates/origami-gtk/src/commands.rs",
                "crates/origami-gtk/src/window.rs",
            ][..],
        ),
    ] {
        let unknown: Vec<_> = ids_in(&root, files).difference(&known).cloned().collect();
        assert!(
            unknown.is_empty(),
            "{shell} spells View commands the core does not: {unknown:?}"
        );
    }
}

#[test]
fn the_view_commands_use_the_macos_words_on_every_desktop() {
    for platform in [Platform::Macos, Platform::Windows, Platform::Linux] {
        let words: Vec<_> = commands_for(platform)
            .into_iter()
            .filter(|c| c.id.starts_with("view.") && !c.id.starts_with("view.console"))
            .filter(|c| {
                [
                    "view.fit",
                    "view.actual-size",
                    "view.scale-1x",
                    "view.scale-2x",
                ]
                .contains(&c.id.as_str())
            })
            .map(|c| c.title)
            .collect();
        assert_eq!(
            words,
            ["Fit to window", "Actual size", "Scale 1×", "Scale 2×"],
            "{platform:?}"
        );
    }
}
