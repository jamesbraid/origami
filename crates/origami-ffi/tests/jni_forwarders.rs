//! Every JNI entry point in `src/jni.rs` calls exactly one function of the C frame plane, and
//! the header declares it, so a rename there breaks the build rather than the app at run time.

use std::collections::HashSet;

fn declared() -> HashSet<String> {
    let header = include_str!("../include/origami_frame.h");
    let mut names = HashSet::new();
    for line in header.lines() {
        // A declaration looks like `origami_status origami_view_resize(struct ...`.
        if let Some(open) = line.find('(') {
            if let Some(name) = line[..open].split_whitespace().last() {
                let name = name.trim_start_matches('*');
                if name.starts_with("origami_") {
                    names.insert(name.to_string());
                }
            }
        }
    }
    names
}

fn calls(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while let Some(at) = body[i..].find("origami_") {
        let start = i + at;
        let mut end = start;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        let ident = &body[start..end];
        // A call, not a type (`origami_surface`) or a constant.
        let after = body[end..].trim_start();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        if before_ok && after.starts_with('(') && !ident.ends_with("surface_of") {
            out.push(ident.to_string());
        }
        i = end;
    }
    out
}

#[test]
fn every_forwarder_names_one_function_the_header_declares() {
    let source = include_str!("../src/jni.rs");
    let declared = declared();
    assert!(
        declared.contains("origami_view_resize"),
        "header parse found nothing"
    );
    let mut checked = 0;
    for part in source.split("extern \"system\" fn ").skip(1) {
        let name = part.split('(').next().unwrap();
        assert!(name.starts_with("Java_fans_irix_origami_"), "{name}");
        let body_start = part.find("{\n").expect("a body");
        let end = part.find("\n}\n").unwrap_or(part.len());
        let called = calls(&part[body_start..end]);
        assert_eq!(
            called.len(),
            1,
            "{name} must forward exactly one C call, found {called:?}"
        );
        assert!(
            declared.contains(&called[0]),
            "{name} calls {} which the header lacks",
            called[0]
        );
        checked += 1;
    }
    assert!(checked == 16, "only {checked} forwarders found");
}
