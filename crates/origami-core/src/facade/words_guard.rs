//! The part of the desktop words guard that needs what the facade keeps private,
//! and an inventory of every sentence in the source, so a reworded one cannot hide.

#[path = "../../tests/support/snapshot.rs"]
mod snapshot;

use super::error::{plain_serve, plain_start, plain_upgrade};
use super::serve_events::{Event, Status};
use super::{CoreError, ErrorKind};
use snapshot::Words;
use std::path::Path;

fn tftp(
    file: &str,
    phase: &str,
    size: Option<u64>,
    sent: Option<u64>,
    result: Option<&str>,
) -> Event {
    Event::Tftp {
        file: file.into(),
        phase: phase.into(),
        size,
        bytes_sent: sent,
        result: result.map(Into::into),
    }
}

fn private() -> String {
    let mut w = Words::default();
    w.section("install server status");
    let events = [
        Event::Ready,
        Event::Bootp {
            result: "answered".into(),
        },
        Event::Bootp {
            result: "ignored".into(),
        },
        tftp("6.5.30/dist/sa", "start", Some(1000), None, None),
        tftp("6.5.30/dist/sa", "progress", Some(1000), Some(420), None),
        tftp(
            "6.5.30/dist/sa",
            "end",
            Some(1000),
            Some(640),
            Some("client_stopped"),
        ),
        tftp("6.5.30/dist/sa", "end", None, None, Some("aborted")),
        tftp("6.5.30/stand/fx.64", "start", None, None, None),
        tftp("6.5.30/stand/fx.64", "end", None, None, Some("ok")),
        tftp("6.5.30/dist/unix.IP22", "end", None, None, Some("notfound")),
        Event::Inst {
            phase: "session_start".into(),
            result: None,
        },
        Event::Inst {
            phase: "go_returned".into(),
            result: None,
        },
        Event::Inst {
            phase: "session_end".into(),
            result: Some("error".into()),
        },
        Event::Stopped {
            error: Some("cannot listen: address in use".into()),
        },
    ];
    let mut status = Status::new("The install server is ready.".into());
    for e in events {
        let label = format!("{e:?}");
        w.item(&label, status.apply(e));
    }
    w.item("server error", status.error);

    w.section("errors made plain");
    let raw = |message: &str| CoreError::new(ErrorKind::Invalid, message);
    for missing in [Some("disk"), Some("cdrom"), Some("tape"), None] {
        w.item(
            &format!("start {missing:?}"),
            plain_start("fuel", raw("cannot read the image"), missing, false),
        );
    }
    w.item(
        "start graphics",
        plain_start("fuel", raw("the graphics board needs a pipe"), None, true),
    );
    w.item(
        "start passes others",
        plain_start("fuel", raw("something else"), None, false),
    );
    w.item("serve", plain_serve("  cannot listen  "));
    w.item(
        "upgrade without firmware",
        plain_upgrade(
            "old",
            CoreError::machine(
                origami_machine::error::Kinded::new(
                    origami_machine::error::Kind::MissingFirmware,
                    "failed; supply --prom FILE",
                )
                .into(),
            ),
        ),
    );
    w.item("upgrade other", plain_upgrade("old", raw("disk full")));

    w.section("names and ids");
    for windows in [false, true] {
        for name in [
            "fuel",
            "",
            "  ",
            "a/b",
            "a\\b",
            ".",
            "..",
            ".origami-create-1",
            "a:b",
            "a ",
            "a.",
            "a*",
        ] {
            w.item(
                &format!("name {name:?} windows={windows}"),
                super::core::name_problem(name, windows),
            );
        }
    }
    w.item("not an id", super::network::not_an_id());

    w.section("versions");
    let part = |name: &str, version: Option<&str>| super::Component {
        id: name.to_lowercase(),
        name: name.into(),
        version: version.map(Into::into),
        source: None,
        path: None,
    };
    w.block(
        "version text",
        &super::versions::text(
            &[part("Origami", Some("0.8.0")), part("QEMU", None)],
            "Linux 6.1, x86_64",
        ),
    );
    w.into_text()
}

/// Whether `text` reads as a sentence or a word for a person, not a key or a path.
fn wordy(text: &str) -> bool {
    let letters = text.chars().any(|c| c.is_ascii_alphabetic());
    letters
        && text.len() >= 3
        && (text.contains(' ') || text.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
}

enum Tok {
    Str(String),
    Word(String),
    Punct(char),
}

/// The tokens of `source` that matter here: strings, words and single punctuation.
fn tokens(source: &str) -> Vec<Tok> {
    // A Windows checkout may end its lines with CRLF; Rust reads both alike.
    let chars: Vec<char> = source.replace("\r\n", "\n").chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c == '\'' {
            // A char literal is skipped; a lifetime has no closing quote near.
            if chars.get(i + 1) == Some(&'\\') {
                i += 2;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
            } else if chars.get(i + 2) == Some(&'\'') {
                i += 2;
            }
            i += 1;
        } else if c == 'r' && matches!(chars.get(i + 1), Some('"' | '#')) && {
            let mut j = i + 1;
            while chars.get(j) == Some(&'#') {
                j += 1;
            }
            chars.get(j) == Some(&'"')
        } {
            let mut j = i + 1;
            let mut hashes = 0;
            while chars[j] == '#' {
                hashes += 1;
                j += 1;
            }
            j += 1;
            let start = j;
            while j < chars.len() {
                if chars[j] == '"' && (0..hashes).all(|k| chars.get(j + 1 + k) == Some(&'#')) {
                    break;
                }
                j += 1;
            }
            out.push(Tok::Str(chars[start..j.min(chars.len())].iter().collect()));
            i = j + 1 + hashes;
        } else if c == '"' {
            let mut j = i + 1;
            let mut text = String::new();
            while j < chars.len() && chars[j] != '"' {
                if chars[j] == '\\' {
                    j += 1;
                    match chars.get(j) {
                        Some('n') => text.push('\n'),
                        Some('t') => text.push('\t'),
                        // A backslash at the end of a line joins it to the next.
                        Some('\n') => {
                            while chars.get(j + 1).is_some_and(|c| c.is_whitespace()) {
                                j += 1;
                            }
                        }
                        Some(other) => text.push(*other),
                        None => {}
                    }
                } else {
                    text.push(chars[j]);
                }
                j += 1;
            }
            out.push(Tok::Str(text));
            i = j + 1;
        } else if c.is_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Word(chars[start..i].iter().collect()));
        } else {
            if !c.is_whitespace() {
                out.push(Tok::Punct(c));
            }
            i += 1;
        }
    }
    out
}

/// The string literals of `source` outside `#[cfg(test)] mod` items, in order.
fn literals(source: &str) -> Vec<String> {
    let toks = tokens(source);
    let is = |at: usize, p: char| matches!(toks.get(at), Some(Tok::Punct(c)) if *c == p);
    let word = |at: usize, w: &str| matches!(toks.get(at), Some(Tok::Word(x)) if x == w);
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let test_mod = is(i, '#')
            && is(i + 1, '[')
            && word(i + 2, "cfg")
            && is(i + 3, '(')
            && word(i + 4, "test")
            && is(i + 5, ')')
            && is(i + 6, ']')
            && word(i + 7, "mod");
        if test_mod {
            i += 8;
            let mut depth = 0;
            while i < toks.len() {
                if is(i, ';') && depth == 0 {
                    break;
                }
                if is(i, '{') {
                    depth += 1;
                }
                if is(i, '}') {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                i += 1;
            }
        } else if let Tok::Str(text) = &toks[i] {
            out.push(text.clone());
        }
        i += 1;
    }
    out
}

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            sources(&path, out);
        } else if name.ends_with(".rs")
            && !name.contains("test")
            && name != "behaviour.rs"
            && !name.starts_with("words_guard")
        {
            out.push(path);
        }
    }
}

/// Every sentence-like literal in the core and the machine library, by file, sorted.
fn inventory() -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for dir in ["origami-core/src", "origami-machine/src"] {
        sources(&root.join(dir), &mut files);
    }
    assert!(files.len() > 40, "only {} sources", files.len());
    let mut w = Words::default();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .unwrap()
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let mut found: Vec<String> = literals(&std::fs::read_to_string(&file).unwrap())
            .into_iter()
            .filter(|s| wordy(s))
            .collect();
        found.sort();
        found.dedup();
        if found.is_empty() {
            continue;
        }
        w.section(&rel);
        for text in found {
            w.quoted(&text);
        }
    }
    w.into_text()
}

#[test]
fn the_private_words_and_every_sentence_are_unchanged() {
    snapshot::check(vec![
        ("private.txt".into(), private()),
        ("inventory.txt".into(), inventory()),
    ]);
}

#[test]
fn the_inventory_reads_crlf_sources_like_lf_ones() {
    let source = "let a = \"join \\\r\n   ed\"; // \"not this\"\r\nlet b = \"two\";\r\n";
    assert_eq!(literals(source), ["join ed", "two"]);
}

#[test]
fn the_inventory_reads_strings_the_way_rust_does() {
    let source = "let a = \"one two\"; // \"not this\"\nlet b = r#\"raw \"quoted\" text\"#;\nlet c = '\"'; let d: &'static str = \"after\";\n\"join \\\n   ed\"\n#[cfg(test)]\nmod tests { \"hidden words\" }\n#[cfg(test)]\nmod more;\nlet e = \"kept after\";\n";
    assert_eq!(
        literals(source),
        [
            "one two",
            "raw \"quoted\" text",
            "after",
            "join ed",
            "kept after"
        ]
    );
}
