//! Every setting the core offers in `OrigamiMachineSettings` has a control in each app, so a
//! new field cannot ship in the record and stay out of a Settings pane.

use std::fs;
use std::path::{Path, PathBuf};

/// One app: its settings pane's file, how that file spells a field (`names` where it differs
/// from `spell`), and the fields it leaves out on purpose, each with the reason.
struct App {
    name: &'static str,
    file: &'static str,
    spell: fn(&str) -> String,
    names: &'static [(&'static str, &'static str)],
    exempt: &'static [(&'static str, &'static str)],
}

fn camel(s: &str) -> String {
    let mut parts = s.split('_');
    let first = parts.next().unwrap_or_default().to_string();
    first + &parts.map(capitalize).collect::<String>()
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn pascal(s: &str) -> String {
    s.split('_').map(capitalize).collect()
}

/// How the Linux pane reads a field of its loaded settings.
fn loaded(s: &str) -> String {
    format!("l.{s}")
}

const APPS: &[App] = &[
    App {
        name: "macOS",
        file: "apps/macos/Sources/Views/Windows.swift",
        spell: camel,
        names: &[],
        exempt: &[("memory_choices", "the Android memory admission check")],
    },
    App {
        name: "Windows",
        file: "apps/windows/Origami.App/MachineSettingsDialog.cs",
        spell: pascal,
        // The dialog reads the app's own record, which words some fields differently, and
        // the GPU control is the one place that tests the setting for a value.
        names: &[
            ("cpus_per_node_allowed", "CpusAllowed"),
            ("memory_per_node_mib", "MemoryMiB"),
            ("memory_allowed_mib", "MemoryAllowed"),
            ("console_ports", "ConsoleLines"),
            ("host_gpu", "HostGpu is {"),
        ],
        exempt: &[("memory_choices", "the Android memory admission check")],
    },
    App {
        name: "Android",
        file: "apps/android/app/src/main/java/fans/irix/origami/AndroidSettings.kt",
        spell: camel,
        names: &[],
        exempt: &[],
    },
    App {
        name: "Linux",
        file: "crates/origami-gtk/src/settings.rs",
        spell: loaded,
        // The file mixes loading with the pane, so a field counts only where the pane reads it.
        names: &[
            ("nodes", "f.machine.boards"),
            ("processor", "f.machine.processor"),
            ("cpus_per_node", "f.machine.cpus_per_node"),
            ("cpus_per_node_allowed", "l.cpus"),
            ("memory_allowed_mib", "l.memory"),
            ("drives", "l.rows"),
        ],
        exempt: &[
            ("processor_part", "read from the machine file"),
            ("memory_per_node_mib", "read from the machine file"),
            ("pipes", "read from the machine file"),
            ("forwards", "read from the machine file"),
            ("memory_choices", "the Android memory admission check"),
        ],
    },
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The field names of `OrigamiMachineSettings`, read from its declaration.
fn fields() -> Vec<String> {
    let src = fs::read_to_string(root().join("crates/origami-ffi/src/control/machine.rs")).unwrap();
    let body = src
        .split("pub struct OrigamiMachineSettings {")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("the settings record");
    body.lines()
        .filter_map(|l| l.trim().strip_prefix("pub "))
        .filter_map(|l| l.split(':').next())
        .map(str::to_string)
        .collect()
}

/// `path`'s code with its comments left out: line, doc and block comments.
fn code(path: &str) -> String {
    let text = fs::read_to_string(root().join(path)).unwrap();
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find("/*") {
        out.push_str(&rest[..open]);
        rest = rest[open..].split_once("*/").map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    let lines: Vec<_> = out
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect();
    lines.join("\n")
}

#[test]
fn each_app_has_a_control_for_every_setting_the_core_offers() {
    let fields = fields();
    assert!(fields.len() > 10, "read the record's fields: {fields:?}");
    let mut missing = Vec::new();
    for app in APPS {
        let text = code(app.file);
        assert!(text.len() > 1000, "read {}'s settings pane", app.name);
        for field in &fields {
            let exempt = app.exempt.iter().any(|(f, _)| f == field);
            let name = app
                .names
                .iter()
                .find(|(f, _)| f == field)
                .map_or_else(|| (app.spell)(field), |(_, n)| n.to_string());
            if !exempt && !text.contains(&name) {
                missing.push(format!("{}: {field}", app.name));
            }
        }
    }
    assert!(missing.is_empty(), "no control for: {missing:?}");
}
