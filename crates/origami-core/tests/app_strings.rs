//! What the apps may write for themselves. Words shown in the same
//! place come from the core (`UiString`), so a user-visible literal in app
//! source must be Sentence case, must not repeat a core string, and must not
//! be shown by two apps. Self-test files are not scanned.

use origami_core::facade::every_text;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Capitalised words that are names, not Title Case.
const PROPER: &[&str] = &[
    "IRIX", "CD", "CD-ROM", "Origami", "Finder", "OK", "ID", "QEMU", "Iris", "MIPSpro", "RAD4",
    "PROM", "NFS", "GB", "MB", "SGI", "Explorer", "Files", "Sound", "Luck", "Commons", "Monitor",
    "HTTPS", "HTTP", "URL", "Segoe", "UI", "Variable", "Cascadia", "Mono", "Consolas", "Render",
    "System", "Meta",
];

/// Literals two apps may both write: platform words and shortcut text.
const SHARED_OK: &[&str] = &["Quit", "Hide", "Services", "Window", "Edit", "View", "Help"];

/// The calls and properties that put a literal in front of a person.
const SWIFT: &str = r#"(?:Text|Button|Label|Toggle|Picker|Section|TextField|LabeledContent|Stepper|Menu|help|accessibilityLabel|navigationTitle|Window|WindowGroup|addButton|messageText|informativeText)\(\s*(?:withTitle:\s*)?"([^"\\]{2,})""#;
const CSHARP: &str = r#"(?:Text|Content|Header|Label|Title|PlaceholderText|ToolTip|PrimaryButtonText|SecondaryButtonText|CloseButtonText|Description)\s*=\s*"([^"\\{]{2,})""#;
const KOTLIN: &str =
    r#"(?:\bText\(|contentDescription\s*=|\blabel\s*=|\btitle\s*=)\s*"([^"\\]{2,})""#;
const GTK: &str = r#"\.(?:label|title|subtitle|tooltip_text|placeholder_text|description|button_label|heading|body)\(\s*&?"([^"\\{]{2,})"|(?:button|check|append|set_label|set_title|set_tooltip_text|with_label|value_row)\(\s*(?:Some\()?"([^"\\{]{2,})""#;

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(
                name.as_str(),
                "target" | "obj" | "bin" | "Generated" | ".build" | "build"
            ) {
                sources(&path, out);
            }
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("swift" | "cs" | "xaml" | "rs" | "kt")
        ) && !name.contains("Selftest")
            && !name.contains("Tests")
            && !name.contains("selftest")
        {
            out.push(path);
        }
    }
}

/// Every user-visible literal in an app's sources, with where it is.
fn literals(app_dirs: &[&str], pattern: &str) -> BTreeMap<String, Vec<String>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rx = Regex::new(pattern).unwrap();
    let mut files = Vec::new();
    for d in app_dirs {
        sources(&root.join(d), &mut files);
    }
    assert!(
        files.len() > 8,
        "{app_dirs:?}: only {} sources",
        files.len()
    );
    // A Kotlin string template holds values, not words.
    let template = Regex::new(r"\$\{[^}]*\}|\$\w+").unwrap();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap_or_default();
        for m in rx.captures_iter(&text) {
            let s = m.iter().skip(1).flatten().next().unwrap().as_str();
            if template
                .replace_all(s, "")
                .chars()
                .any(|c| c.is_alphabetic())
            {
                let line = text[..m.get(0).unwrap().start()].matches('\n').count() + 1;
                found.entry(s.to_string()).or_default().push(format!(
                    "{}:{line}",
                    file.strip_prefix(&root).unwrap().display()
                ));
            }
        }
    }
    found
}

fn apps() -> [(&'static str, BTreeMap<String, Vec<String>>); 4] {
    [
        ("macOS", literals(&["apps/macos/Sources"], SWIFT)),
        (
            "Windows",
            literals(
                &["apps/windows/Origami.App", "apps/windows/Origami.Logic"],
                CSHARP,
            ),
        ),
        ("GTK", literals(&["crates/origami-gtk/src"], GTK)),
        ("Android", literals(&["apps/android/app/src/main"], KOTLIN)),
    ]
}

/// A two to four word literal with a capital on a later word that is no name.
fn title_case(literal: &str) -> bool {
    if literal == "GNU General Public License" {
        return false;
    }
    let words: Vec<&str> = literal.split(' ').collect();
    (2..=4).contains(&words.len())
        && words.iter().all(|w| {
            let w = w.trim_end_matches('…');
            !w.is_empty() && w.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
        })
        && words[0].starts_with(|c: char| c.is_ascii_uppercase())
        && words[1..].iter().any(|w| {
            let w = w.trim_end_matches('…');
            w.starts_with(|c: char| c.is_ascii_uppercase()) && !PROPER.contains(&w)
        })
}

#[test]
fn app_labels_are_in_sentence_case() {
    let mut bad = Vec::new();
    for (app, found) in apps() {
        for (s, at) in found {
            if title_case(&s) {
                bad.push(format!("{app}: {s:?} at {}", at[0]));
            }
        }
    }
    assert!(bad.is_empty(), "Title Case labels:\n{}", bad.join("\n"));
}

#[test]
fn words_the_core_owns_are_not_written_in_an_app() {
    let core: BTreeSet<&str> = every_text().into_iter().map(|(_, text)| text).collect();
    let mut bad = Vec::new();
    for (app, found) in apps() {
        for (s, at) in found {
            if core.contains(s.as_str()) || s.starts_with("Version ") {
                bad.push(format!(
                    "{app}: {s:?} at {}: use the core's UiString",
                    at[0]
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn two_apps_do_not_write_the_same_words() {
    let all = apps();
    let mut seen: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for (app, found) in &all {
        for s in found.keys() {
            let key = s.trim_end_matches('…').to_lowercase();
            if !s.contains("Ctrl+") && !SHARED_OK.contains(&s.as_str()) {
                seen.entry(key).or_default().insert(app);
            }
        }
    }
    let bad: Vec<_> = seen
        .iter()
        .filter(|(_, a)| a.len() > 1)
        .map(|(s, a)| format!("{s:?} in {a:?}"))
        .collect();
    assert!(
        bad.is_empty(),
        "move these into UiString:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_check_tells_title_case_from_names() {
    assert!(title_case("Power Off"));
    assert!(title_case("Add a Package…"));
    assert!(!title_case("Power off"));
    assert!(!title_case("Install IRIX…"));
    assert!(!title_case("Show in Finder"));
}

/// Android reads its words through the typed `OrigamiUiString`; a lookup by
/// text key would bring back a second table.
#[test]
fn android_asks_for_words_by_variant_not_by_key() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/android");
    let mut files = Vec::new();
    sources_with(&root, "kt", &mut files);
    assert!(files.len() > 50, "only {} Kotlin sources", files.len());
    let bad: Vec<_> = files
        .iter()
        .filter(|f| {
            let text = fs::read_to_string(f).unwrap_or_default();
            text.contains("androidText(") || text.contains("origamiAndroidText")
        })
        .map(|f| f.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    assert!(
        bad.is_empty(),
        "string-keyed lookups in: {}",
        bad.join(", ")
    );
}

fn sources_with(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some("build" | ".gradle")
            ) {
                sources_with(&path, ext, out);
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

/// A dot between two facts reads as a separator; the core words such lines in one string.
#[test]
fn no_app_writes_a_dot_separator() {
    let mut bad = Vec::new();
    for dir in [
        "apps/macos/Sources",
        "apps/windows/Origami.App",
        "apps/windows/Origami.Logic",
        "crates/origami-gtk/src",
        "apps/android/app/src/main",
    ] {
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(dir),
            &mut files,
        );
        // The self-tests assert there is no dot, so they have to write one.
        for file in files
            .iter()
            .filter(|f| !f.to_string_lossy().contains("Selftest"))
        {
            let text = fs::read_to_string(file).unwrap_or_default();
            for (n, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                if code.contains('·') {
                    bad.push(format!("{}:{}", file.display(), n + 1));
                }
            }
        }
    }
    assert!(bad.is_empty(), "separator dots in:\n{}", bad.join("\n"));
}

/// Every word Android shows comes from the core, so a literal in a `Text`, a
/// content description, a label or a title is a word the other apps cannot share.
#[test]
fn android_writes_no_words_of_its_own() {
    let found = literals(&["apps/android/app/src/main"], KOTLIN);
    let bad: Vec<_> = found
        .iter()
        .map(|(s, at)| format!("{s:?} at {}", at[0]))
        .collect();
    assert!(
        bad.is_empty(),
        "take these from the core:\n{}",
        bad.join("\n")
    );
}
