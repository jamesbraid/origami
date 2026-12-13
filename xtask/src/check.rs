//! `cargo xtask check android-cfg`: Android-only code stays in the adapter files that
//! `xtask/data/android-cfg-allowlist.txt` counts, and the counts only go down (dev/development.md).

use crate::archive::Result;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;
use std::str::FromStr;

enum Pred {
    Atom(String, Option<String>),
    Not(Box<Pred>),
    Any(Vec<Pred>),
    All(Vec<Pred>),
}

type Atoms = Vec<(String, Option<String>)>;

/// More free atoms than this are not enumerated; the predicate is taken to distinguish.
const MAX_FREE: usize = 16;

/// An escape could spell a different name ("\x61ndroid"), so a cfg value may have none.
fn no_escapes(literal: &str) -> std::result::Result<(), String> {
    if literal.contains('\\') {
        return Err("write the cfg value without escapes".into());
    }
    Ok(())
}

fn cfg_value(literal: &str) -> std::result::Result<String, String> {
    no_escapes(literal)?;
    let body = literal
        .strip_prefix('r')
        .map_or(literal, |raw| raw.trim_matches('#'));
    body.strip_prefix('"')
        .and_then(|body| body.strip_suffix('"'))
        .map(String::from)
        .ok_or_else(|| "a cfg value must be a string".into())
}

fn split_commas(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = vec![Vec::new()];
    for tree in stream {
        match &tree {
            TokenTree::Punct(p) if p.as_char() == ',' => parts.push(Vec::new()),
            _ => parts.last_mut().unwrap().push(tree),
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn parse_pred(tokens: Vec<TokenTree>) -> std::result::Result<Pred, String> {
    let mut it = tokens.into_iter();
    let Some(TokenTree::Ident(name)) = it.next() else {
        return Err("a cfg predicate must start with a name".into());
    };
    let name = name.to_string();
    let pred = match it.next() {
        None => Pred::Atom(name, None),
        Some(TokenTree::Punct(p)) if p.as_char() == '=' => match it.next() {
            Some(TokenTree::Literal(l)) => Pred::Atom(name, Some(cfg_value(&l.to_string())?)),
            _ => return Err(format!("`{name} =` has no string value")),
        },
        Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis => {
            let mut items = split_commas(g.stream())
                .into_iter()
                .map(parse_pred)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            match name.as_str() {
                "not" if items.len() == 1 => Pred::Not(Box::new(items.remove(0))),
                "any" => Pred::Any(items),
                "all" => Pred::All(items),
                _ => return Err(format!("`{name}(..)` is not a cfg predicate")),
            }
        }
        Some(_) => return Err(format!("cannot read the cfg predicate after `{name}`")),
    };
    match it.next() {
        None => Ok(pred),
        Some(_) => Err("trailing tokens in a cfg predicate".into()),
    }
}

fn free_atoms(pred: &Pred, out: &mut Atoms) {
    match pred {
        Pred::Atom(name, _) if name == "target_os" => {}
        Pred::Atom(name, value) => {
            let atom = (name.clone(), value.clone());
            if !out.contains(&atom) {
                out.push(atom);
            }
        }
        Pred::Not(p) => free_atoms(p, out),
        Pred::Any(ps) | Pred::All(ps) => ps.iter().for_each(|p| free_atoms(p, out)),
    }
}

fn names_android(pred: &Pred) -> bool {
    match pred {
        Pred::Atom(name, value) => name == "target_os" && value.as_deref() == Some("android"),
        Pred::Not(p) => names_android(p),
        Pred::Any(ps) | Pred::All(ps) => ps.iter().any(names_android),
    }
}

fn eval(pred: &Pred, os: &str, free: &Atoms, mask: u32) -> bool {
    match pred {
        Pred::Atom(name, value) if name == "target_os" => value.as_deref() == Some(os),
        Pred::Atom(name, value) => free
            .iter()
            .position(|(n, v)| n == name && v == value)
            .is_some_and(|bit| mask >> bit & 1 == 1),
        Pred::Not(p) => !eval(p, os, free, mask),
        Pred::Any(ps) => ps.iter().any(|p| eval(p, os, free, mask)),
        Pred::All(ps) => ps.iter().all(|p| eval(p, os, free, mask)),
    }
}

/// Whether `pred` names Android and differs between Android and Linux for some setting of
/// every other atom.
fn singles_out_android(pred: &Pred) -> bool {
    if !names_android(pred) {
        return false;
    }
    let mut free = Atoms::new();
    free_atoms(pred, &mut free);
    if free.len() > MAX_FREE {
        return true;
    }
    (0..1u32 << free.len())
        .any(|mask| eval(pred, "android", &free, mask) != eval(pred, "linux", &free, mask))
}

fn is_punct(tree: Option<&TokenTree>, c: char) -> bool {
    matches!(tree, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

fn ident_is(tree: Option<&TokenTree>, name: &str) -> bool {
    matches!(tree, Some(TokenTree::Ident(i)) if i == name)
}

fn group(tree: Option<&TokenTree>, delimiter: Delimiter) -> Option<TokenStream> {
    match tree {
        Some(TokenTree::Group(g)) if g.delimiter() == delimiter => Some(g.stream()),
        _ => None,
    }
}

/// A predicate with a macro variable in it (`$meta`) cannot be evaluated; skip it.
fn has_variable(tokens: &TokenStream) -> bool {
    tokens.clone().into_iter().any(|t| match t {
        TokenTree::Punct(p) => p.as_char() == '$',
        TokenTree::Group(g) => has_variable(&g.stream()),
        _ => false,
    })
}

fn predicate(stream: TokenStream, sites: &mut usize) -> Result<()> {
    if has_variable(&stream) {
        return Ok(());
    }
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let pred = parse_pred(tokens).map_err(|e| format!("cfg(..): {e}"))?;
    *sites += usize::from(singles_out_android(&pred));
    Ok(())
}

/// The inside of `#[..]`: `cfg(pred)` or `cfg_attr(pred, attributes..)`.
fn attribute(tokens: &[TokenTree], sites: &mut usize) -> Result<()> {
    if ident_is(tokens.first(), "cfg") {
        if let Some(inner) = group(tokens.get(1), Delimiter::Parenthesis) {
            predicate(inner, sites)?;
        }
    } else if ident_is(tokens.first(), "cfg_attr") {
        if let Some(inner) = group(tokens.get(1), Delimiter::Parenthesis) {
            let mut parts = split_commas(inner).into_iter();
            if let Some(first) = parts.next() {
                predicate(first.into_iter().collect(), sites)?;
            }
            for part in parts {
                attribute(&part, sites)?;
            }
        }
    }
    Ok(())
}

fn scan(stream: TokenStream, sites: &mut usize) -> Result<()> {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        if is_punct(tokens.get(i), '#') {
            let at = i + 1 + usize::from(is_punct(tokens.get(i + 1), '!'));
            if let Some(inner) = group(tokens.get(at), Delimiter::Bracket) {
                let inner: Vec<TokenTree> = inner.into_iter().collect();
                attribute(&inner, sites)?;
                i = at + 1;
                continue;
            }
        }
        if ident_is(tokens.get(i), "cfg") && is_punct(tokens.get(i + 1), '!') {
            if let Some(TokenTree::Group(g)) = tokens.get(i + 2) {
                predicate(g.stream(), sites)?;
                i += 3;
                continue;
            }
        }
        // A macro's arguments may carry a predicate it puts into a cfg of its own.
        if ident_is(tokens.get(i), "target_os") && is_punct(tokens.get(i + 1), '=') {
            if let Some(TokenTree::Literal(l)) = tokens.get(i + 2) {
                let text = l.to_string();
                no_escapes(&text)?;
                *sites += usize::from(cfg_value(&text).is_ok_and(|v| v == "android"));
                i += 3;
                continue;
            }
        }
        if let TokenTree::Group(g) = &tokens[i] {
            scan(g.stream(), sites)?;
        }
        i += 1;
    }
    Ok(())
}

fn rust_sites(text: &str) -> Result<usize> {
    let stream = TokenStream::from_str(text).map_err(|e| format!("cannot lex: {e}"))?;
    let mut sites = 0;
    scan(stream, &mut sites)?;
    Ok(sites)
}

/// `[target.'cfg(..)'.dependencies]` tables, in a manifest or a Cargo config.
fn manifest_sites(text: &str) -> Result<usize> {
    let manifest: toml::Table = text.parse()?;
    let Some(toml::Value::Table(targets)) = manifest.get("target") else {
        return Ok(0);
    };
    let mut sites = 0;
    for key in targets.keys().filter(|key| key.starts_with("cfg(")) {
        let stream = TokenStream::from_str(key).map_err(|e| format!("cannot lex {key}: {e}"))?;
        let tokens: Vec<TokenTree> = stream.into_iter().collect();
        attribute(&tokens, &mut sites)?;
    }
    Ok(sites)
}

fn sites(path: &str, text: &str) -> Result<usize> {
    let counted = if path.ends_with(".rs") {
        rust_sites(text)
    } else {
        manifest_sites(text)
    };
    counted.map_err(|e| format!("{path}: {e}").into())
}

fn parse_list(list: &str) -> Result<BTreeMap<String, usize>> {
    let mut allowed = BTreeMap::new();
    for line in list.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (path, count) = line
            .rsplit_once(' ')
            .ok_or_else(|| format!("allowlist line `{line}` is not `path count`"))?;
        let count: usize = count
            .parse()
            .map_err(|_| format!("allowlist line `{line}` has no count"))?;
        if allowed.insert(path.trim().to_string(), count).is_some() {
            return Err(format!("allowlist names {path} twice").into());
        }
    }
    Ok(allowed)
}

/// What is wrong with `found` (file to site count, nonzero only) against `allowed`.
fn problems(found: &BTreeMap<String, usize>, allowed: &BTreeMap<String, usize>) -> Vec<String> {
    let mut out = Vec::new();
    for (path, &n) in found {
        match allowed.get(path) {
            Some(&m) if n == m => {}
            Some(&m) if n > m => out.push(format!(
                "{path}: {n} Android cfg sites, {m} allowed; Android-only code goes in an adapter file"
            )),
            Some(&m) => out.push(format!(
                "{path}: {n} Android cfg sites left, the list says {m}; lower it to {n}"
            )),
            None => out.push(format!(
                "{path}: {n} Android cfg sites in a file that is not an adapter"
            )),
        }
    }
    for path in allowed.keys().filter(|path| !found.contains_key(*path)) {
        out.push(format!(
            "{path}: no Android cfg sites left; delete its line"
        ));
    }
    out
}

pub fn android_cfg(root: &Path) -> Result<()> {
    let listed = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "-z", "--", "*.rs", "*.toml"])
        .output()?;
    if !listed.status.success() {
        return Err("git ls-files failed".into());
    }
    let mut found = BTreeMap::new();
    for path in listed.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8(path.to_vec())?;
        let text = match std::fs::read_to_string(root.join(&path)) {
            Ok(text) => text,
            // Listed but absent: a sparse checkout, or deleted and not yet staged.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{path}: {e}").into()),
        };
        let n = sites(&path, &text)?;
        if n > 0 {
            found.insert(path, n);
        }
    }
    let list = std::fs::read_to_string(root.join("xtask/data/android-cfg-allowlist.txt"))?;
    let problems = problems(&found, &parse_list(&list)?);
    if problems.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Android cfg sites against xtask/data/android-cfg-allowlist.txt:\n  {}",
        problems.join("\n  ")
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rs(text: &str) -> usize {
        rust_sites(text).unwrap()
    }

    #[test]
    fn a_lone_android_predicate_counts_in_every_spelling() {
        assert_eq!(rs("#[cfg(target_os = \"android\")]\nfn a() {}"), 1);
        assert_eq!(rs("#[cfg(target_os=\"android\")] fn a() {}"), 1);
        assert_eq!(rs("#[cfg(\n    target_os\t=\n\"android\"\n)] fn a() {}"), 1);
        assert_eq!(rs("#![cfg(not(target_os = \"android\"))]"), 1);
        assert_eq!(rs("#[cfg(target_os = r#\"android\"#)] fn a() {}"), 1);
    }

    #[test]
    fn grouping_android_with_linux_does_not_count() {
        assert_eq!(
            rs("#[cfg(any(target_os = \"linux\", target_os = \"android\"))] fn a() {}"),
            0
        );
        assert_eq!(
            rs("#[cfg(any(target_os=\"android\",target_os=\"linux\"))] fn a() {}"),
            0
        );
        assert_eq!(
            rs("#[cfg(not(any(target_os = \"linux\", target_os = \"android\")))] fn a() {}"),
            0
        );
    }

    #[test]
    fn a_group_that_android_is_then_singled_out_of_counts() {
        let all = "#[cfg(all(any(target_os = \"linux\", target_os = \"android\"), not(target_os = \"linux\")))] fn a() {}";
        assert_eq!(rs(all), 1);
        let free = "#[cfg(all(target_os = \"android\", feature = \"x\"))] fn a() {}";
        assert_eq!(rs(free), 1);
    }

    #[test]
    fn predicates_that_do_not_name_android_do_not_count() {
        assert_eq!(rs("#[cfg(target_os = \"linux\")] fn a() {}"), 0);
        assert_eq!(
            rs("#[cfg(all(unix, not(target_os = \"macos\")))] fn a() {}"),
            0
        );
    }

    #[test]
    fn cfg_attr_cfg_macro_and_macro_bodies_are_read() {
        assert_eq!(
            rs("#[cfg_attr(target_os = \"android\", derive(Debug))] struct S;"),
            1
        );
        assert_eq!(
            rs("#[cfg_attr(unix, cfg(target_os = \"android\"))] struct S;"),
            1
        );
        assert_eq!(rs("fn a() -> bool { cfg!(target_os = \"android\") }"), 1);
        assert_eq!(rs("fn a() { assert!(cfg!(target_os = \"android\")); }"), 1);
        assert_eq!(rs("m! { #[cfg(target_os = \"android\")] fn a() {} }"), 1);
        assert_eq!(
            rs("fn a() { #[cfg(target_os = \"android\")] let x = 1; }"),
            1
        );
    }

    #[test]
    fn comments_and_strings_do_not_count() {
        let text = "// #[cfg(target_os = \"android\")]\n/* #[cfg(target_os = \"android\")] */\n\
                    fn a() { let s = \"#[cfg(target_os = \\\"android\\\")]\"; } // trailing target_os = \"android\"\n";
        assert_eq!(rs(text), 0);
    }

    #[test]
    fn a_macro_variable_in_a_predicate_is_skipped() {
        assert_eq!(
            rs("macro_rules! m { ($p:meta) => { #[cfg($p)] fn a() {} } }"),
            0
        );
    }

    #[test]
    fn a_predicate_with_no_name_is_an_error() {
        assert!(rust_sites("#[cfg(= \"x\")] fn a() {}").is_err());
    }

    #[test]
    fn a_predicate_with_no_value_is_an_error() {
        assert!(rust_sites("#[cfg(target_os = )] fn a() {}").is_err());
    }

    #[test]
    fn a_value_that_is_not_a_string_is_an_error() {
        assert!(rust_sites("#[cfg(target_os = android)] fn a() {}").is_err());
    }

    #[test]
    fn an_unknown_predicate_function_is_an_error() {
        assert!(rust_sites("#[cfg(foo(bar))] fn a() {}").is_err());
    }

    #[test]
    fn not_takes_exactly_one_predicate() {
        assert!(rust_sites("#[cfg(not(a, b))] fn a() {}").is_err());
    }

    #[test]
    fn tokens_after_a_predicate_are_an_error() {
        assert!(rust_sites("#[cfg(a b)] fn a() {}").is_err());
    }

    #[test]
    fn an_escape_in_an_attribute_value_is_refused() {
        let error = rust_sites("#[cfg(target_os = \"\\x61ndroid\")] fn a() {}").unwrap_err();
        assert!(error.to_string().contains("without escapes"), "{error}");
    }

    #[test]
    fn an_escape_in_a_macro_argument_is_refused() {
        let error = rust_sites("m!(target_os = \"\\x61ndroid\");").unwrap_err();
        assert!(error.to_string().contains("without escapes"), "{error}");
    }

    #[test]
    fn a_predicate_handed_to_a_macro_counts() {
        assert_eq!(rs("m!(target_os = \"android\"); fn a() {}"), 1);
        assert_eq!(rs("m! { x, target_os=\"android\" }"), 1);
    }

    #[test]
    fn a_macro_argument_for_another_os_does_not_count() {
        assert_eq!(rs("m!(target_os = \"linux\")"), 0);
    }

    #[test]
    fn a_multi_line_group_of_linux_and_android_does_not_count() {
        let text =
            "#[cfg(any(\n    target_os = \"linux\",\n    target_os = \"android\"\n))]\nfn a() {}";
        assert_eq!(rs(text), 0);
    }

    #[test]
    fn manifest_target_tables_are_read() {
        let manifest = "[package]\nname = \"x\"\n[target.'cfg(target_os = \"android\")'.dependencies]\njni = \"1\"\n\
                        [target.'cfg(not(target_os = \"android\"))'.dependencies]\nlibc = \"1\"\n\
                        [target.'cfg(any(target_os = \"linux\", target_os = \"android\"))'.dependencies]\nnix = \"1\"\n\
                        [target.x86_64-pc-windows-gnu.dependencies]\nwinapi = \"1\"\n";
        assert_eq!(manifest_sites(manifest).unwrap(), 2);
        assert_eq!(manifest_sites("[package]\nname = \"x\"\n").unwrap(), 0);
    }

    fn found(entries: &[(&str, usize)]) -> BTreeMap<String, usize> {
        entries.iter().map(|(p, n)| (p.to_string(), *n)).collect()
    }

    #[test]
    fn the_count_only_goes_down() {
        let list = parse_list("# adapters\na.rs 2\nb.rs 1\n").unwrap();
        assert!(problems(&found(&[("a.rs", 2), ("b.rs", 1)]), &list).is_empty());
        let up = problems(&found(&[("a.rs", 3), ("b.rs", 1)]), &list);
        assert_eq!(up.len(), 1);
        assert!(up[0].starts_with("a.rs: 3 Android cfg sites, 2 allowed"));
        let down = problems(&found(&[("a.rs", 1), ("b.rs", 1)]), &list);
        assert!(down[0].contains("lower it to 1"));
        let gone = problems(&found(&[("a.rs", 2)]), &list);
        assert_eq!(gone, ["b.rs: no Android cfg sites left; delete its line"]);
        let new = problems(&found(&[("a.rs", 2), ("b.rs", 1), ("c.rs", 1)]), &list);
        assert!(new[0].starts_with("c.rs: 1 Android cfg sites in a file that is not an adapter"));
    }

    #[test]
    fn the_allowlist_must_be_well_formed() {
        assert!(parse_list("a.rs\n").is_err());
        assert!(parse_list("a.rs two\n").is_err());
        assert!(parse_list("a.rs 1\na.rs 2\n").is_err());
    }

    struct Fixture(std::path::PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(ok.success(), "git {args:?}");
    }

    fn fixture(files: &[(&str, &str)]) -> Fixture {
        let dir = std::env::temp_dir().join(format!(
            "xtask-android-cfg-{}-{}",
            std::process::id(),
            files.len()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let fixture = Fixture(dir.clone());
        git(
            &std::env::temp_dir(),
            &["init", "-q", dir.to_str().unwrap()],
        );
        for (path, text) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        git(&dir, &["add", "-A"]);
        fixture
    }

    #[test]
    fn a_fixture_tree_passes_and_fails_as_the_list_says() {
        let adapter = "#[cfg(target_os = \"android\")]\nfn a() {}\n#[cfg(not(target_os = \"android\"))]\nfn b() {}\n";
        let core = "fn core() {}\n";
        let ok = fixture(&[
            ("crates/net/src/dns.rs", adapter),
            ("crates/core/src/lib.rs", core),
            (
                "xtask/data/android-cfg-allowlist.txt",
                "crates/net/src/dns.rs 2\n",
            ),
        ]);
        android_cfg(&ok.0).unwrap();

        let leak = fixture(&[
            ("crates/net/src/dns.rs", adapter),
            (
                "crates/core/src/lib.rs",
                "#[cfg(target_os = \"android\")]\nfn leak() {}\n",
            ),
            (
                "crates/core/Cargo.toml",
                "[target.'cfg(target_os = \"android\")'.dependencies]\nx = \"1\"\n",
            ),
            (
                "xtask/data/android-cfg-allowlist.txt",
                "crates/net/src/dns.rs 2\n",
            ),
        ]);
        let error = android_cfg(&leak.0).unwrap_err().to_string();
        assert!(error.contains(
            "crates/core/src/lib.rs: 1 Android cfg sites in a file that is not an adapter"
        ));
        assert!(error.contains(
            "crates/core/Cargo.toml: 1 Android cfg sites in a file that is not an adapter"
        ));
        assert!(!error.contains("dns.rs"));

        let stale = fixture(&[
            ("crates/net/src/dns.rs", adapter),
            ("crates/core/src/lib.rs", core),
            (
                "xtask/data/android-cfg-allowlist.txt",
                "crates/net/src/dns.rs 3\ncrates/old.rs 1\n",
            ),
        ]);
        let error = android_cfg(&stale.0).unwrap_err().to_string();
        assert!(error.contains("dns.rs: 2 Android cfg sites left, the list says 3"));
        assert!(error.contains("crates/old.rs: no Android cfg sites left; delete its line"));
    }
}
