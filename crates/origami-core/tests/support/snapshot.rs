//! Writes words to text and compares them with committed copies. Shared by the
//! integration test and the in-crate one, which sees what the facade keeps private.

use std::fmt::{Debug, Write};
use std::path::PathBuf;

/// One file's worth of words: `name: value` items under `== section` headings.
#[derive(Default)]
pub struct Words(String);

impl Words {
    pub fn section(&mut self, title: &str) {
        writeln!(self.0, "\n== {title}").unwrap();
    }

    /// A value, one field per line when it has several.
    pub fn item(&mut self, name: &str, value: impl Debug) {
        writeln!(self.0, "{name}: {value:#?}").unwrap();
    }

    /// One quoted line with no name.
    pub fn quoted(&mut self, text: &str) {
        writeln!(self.0, "{text:?}").unwrap();
    }

    /// Text that spans lines, as the reader sees it.
    pub fn block(&mut self, name: &str, text: &str) {
        writeln!(self.0, "{name}:\n{text}\n--").unwrap();
    }

    pub fn into_text(self) -> String {
        self.0
    }
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/desktop-words")
        .join(name)
}

/// The lines that differ, by longest common subsequence, so a removed line shows alone.
fn diff(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut keep = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            keep[i][j] = if a[i] == b[j] {
                keep[i + 1][j + 1] + 1
            } else {
                keep[i + 1][j].max(keep[i][j + 1])
            };
        }
    }
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if j == b.len() || (i < a.len() && keep[i + 1][j] >= keep[i][j + 1]) {
            writeln!(out, "  line {}: - {}", head + i + 1, a[i]).unwrap();
            i += 1;
        } else {
            writeln!(out, "  line {}: + {}", head + j + 1, b[j]).unwrap();
            j += 1;
        }
    }
    out
}

/// Compares every file with its committed copy and reports every one that differs.
/// `DESKTOP_WORDS_UPDATE=1` rewrites them, and is refused in CI.
pub fn check(files: Vec<(String, String)>) {
    if std::env::var("DESKTOP_WORDS_UPDATE").as_deref() == Ok("1") {
        assert!(
            std::env::var_os("CI").is_none(),
            "DESKTOP_WORDS_UPDATE=1 would rewrite the words in CI; run it on a machine and commit"
        );
        for (name, text) in files {
            std::fs::write(path(&name), text).unwrap();
        }
        return;
    }
    let mut failures = String::new();
    for (name, now) in files {
        match std::fs::read_to_string(path(&name)) {
            Ok(then) if then == now => {}
            Ok(then) => {
                let lines = diff(&then, &now);
                let shown: String = lines.lines().take(60).map(|l| format!("{l}\n")).collect();
                writeln!(failures, "{name}:\n{shown}").unwrap();
                let more = lines.lines().count().saturating_sub(60);
                if more > 0 {
                    writeln!(failures, "  ... and {more} more").unwrap();
                }
            }
            Err(e) => writeln!(failures, "{name}: {e}").unwrap(),
        }
    }
    assert!(
        failures.is_empty(),
        "a desktop word changed. If that is intended, rerun with DESKTOP_WORDS_UPDATE=1 and say \
         why in the commit.\n{failures}"
    );
}
