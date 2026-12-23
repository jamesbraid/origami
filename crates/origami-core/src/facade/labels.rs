//! Text every app shows the same way: names, summary cards, the pointer
//! status and the Diagnostics report.

use super::diagnostics::{ago, command_line, file_size, utc_time};
use super::{CpuUse, MachineFacts, MachineView, Redactor, UiString};
use origami_machine::vocabulary::Shipped;
use std::time::UNIX_EPOCH;

/// The engine as a person knows it; the id stays `qemu` or `iris` in files
/// and on the command line.
pub fn engine_name(id: &str) -> String {
    match id {
        "qemu" => "QEMU (Origami)".into(),
        "iris" => "Iris".into(),
        other => other.into(),
    }
}

/// Whether SGI sold a machine this way, for people.
pub fn shipped_text(shipped: &Shipped) -> String {
    match shipped {
        Shipped::AsShipped => "as SGI sold it".into(),
        Shipped::Beyond(reasons) => format!("more than SGI sold: {}", reasons.join("; ")),
        Shipped::Unknown => "not known whether SGI sold it this way".into(),
    }
}

/// The engine's own name where it stands beside a version: `QEMU`, not `QEMU (Origami)`.
pub(crate) fn component_name(id: &str) -> String {
    match id {
        "qemu" => "QEMU".into(),
        other => engine_name(other),
    }
}

/// Memory as `256 MB`, or `2 GB` where it is a whole number of them.
pub fn memory_label(mib: u32) -> String {
    if mib >= 1024 && mib.is_multiple_of(1024) {
        format!("{} GB", mib / 1024)
    } else {
        format!("{mib} MB")
    }
}

/// One tile of a machine's summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryCard {
    pub title: String,
    pub value: String,
}

/// The tiles under a machine's name: its memory, its nodes where it has
/// several, which model it is, and what its system disk holds once read.
pub fn summary_cards(
    model: &str,
    nodes: u32,
    memory_per_node_mib: u32,
    system: Option<&str>,
) -> Vec<SummaryCard> {
    let card = |title: &str, value: String| SummaryCard {
        title: title.into(),
        value,
    };
    let mut cards = vec![card(
        "Memory",
        memory_label(memory_per_node_mib * nodes.max(1)),
    )];
    if nodes > 1 {
        cards.push(card("Nodes", nodes.to_string()));
    }
    cards.push(card("Model", model.into()));
    cards.extend(system.map(|os| card("System", os.into())));
    cards
}

/// The pointer mode's status line, such as `Follows mouse`.
pub fn pointer_status(follows: bool, captured: bool) -> &'static str {
    match (follows, captured) {
        (true, _) => "Follows mouse",
        (false, true) => "Captured",
        (false, false) => "Click to capture",
    }
}

/// A machine's Diagnostics group: `Label: value` rows and the command line folded away.
/// `updates` and `shown` are the app's frame counts; `redact` turns the home folder into `~`.
pub fn diagnostics_report(
    v: &MachineView,
    model: &str,
    status: &str,
    updates: u64,
    shown: u64,
    facts: &MachineFacts,
    redact: &Redactor,
) -> DiagnosticsGroup {
    diagnostics_report_with_frame_counts(v, model, status, Some((updates, shown)), facts, redact)
}

pub(super) fn diagnostics_report_with_frame_counts(
    v: &MachineView,
    model: &str,
    status: &str,
    counts: Option<(u64, u64)>,
    facts: &MachineFacts,
    redact: &Redactor,
) -> DiagnosticsGroup {
    let engine = match &facts.engine_version {
        Some(version) => format!("{} {version}", component_name(&v.engine)),
        None => engine_name(&v.engine),
    };
    let mut rows: Vec<(String, String)> = vec![
        ("Machine".into(), v.name.clone()),
        ("Model".into(), model.into()),
        ("Engine".into(), engine),
        ("Status".into(), status.into()),
        ("Details".into(), v.reason.clone()),
        (
            "Last error".into(),
            v.last_error.clone().unwrap_or_else(|| "none".into()),
        ),
    ];
    if v.heads.is_empty() {
        rows.push(("Display".into(), "none".into()));
    }
    for h in &v.heads {
        rows.push((
            format!("Display {}", h.index),
            format!(
                "{} x {}, picture {}, frame {}",
                h.width,
                h.height,
                if h.active { "yes" } else { "no" },
                h.seq
            ),
        ));
    }
    let c = &v.console;
    let link = match (c.connected, c.down_reason.as_deref()) {
        (true, _) => "connected".to_string(),
        (false, Some(why)) => format!("not connected ({why})"),
        (false, None) => "not connected".to_string(),
    };
    rows.push(("Console".into(), format!("{link}, {} bytes", c.total)));
    if let Some((updates, shown)) = counts {
        rows.push((
            "Frame updates".into(),
            format!("{updates} received, {shown} shown"),
        ));
    }
    if let Some(at) = facts.started {
        let secs =
            |t: std::time::SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        rows.push((
            UiString::Started.text().into(),
            format!(
                "{}, {}",
                utc_time(secs(at)),
                ago(secs(facts.at).saturating_sub(secs(at)))
            ),
        ));
    }
    if let Some(resets) = facts.resets {
        rows.push((UiString::Resets.text().into(), resets.to_string()));
    }
    if let Some(cpu) = &facts.cpu {
        rows.push((UiString::CpuUse.text().into(), cpu_row(cpu)));
    }
    rows.push((
        UiString::MachineFolder.text().into(),
        dunce::simplified(&facts.folder).display().to_string(),
    ));
    let logs = facts
        .logs
        .iter()
        .map(|(name, bytes)| format!("{name} {}", file_size(*bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    rows.push((
        UiString::Logs.text().into(),
        if logs.is_empty() {
            "none yet".into()
        } else {
            logs
        },
    ));
    for (_, value) in rows.iter_mut() {
        *value = redact.apply(value);
    }
    DiagnosticsGroup {
        title: v.name.clone(),
        text: aligned(&rows),
        folded: (!facts.command_line.is_empty()).then(|| DiagnosticsFold {
            title: UiString::CommandLine.text().into(),
            text: redact.apply(&command_line(&facts.command_line)),
        }),
    }
}

/// How many host cores the machine keeps busy, such as `1.1 cores`: the whole engine
/// process where it can be measured, else the emulated CPUs' threads alone, which leave
/// out the rest of the engine, and say so.
fn cpu_row(cpu: &CpuUse) -> String {
    let report = &cpu.emulated;
    match (cpu.process_pct, &report.unavailable, report.cpus.is_empty()) {
        (Some(pct), _, _) => cores(f64::from(pct)),
        (None, Some(why), _) => why.clone(),
        (None, None, true) => UiString::Reading.text().to_string(),
        (None, None, false) => {
            let total: f64 = report
                .cpus
                .iter()
                .map(|c| f64::from(c.user_pct + c.sys_pct))
                .sum();
            format!("{} ({})", cores(total), UiString::EmulatedCpusOnly.text())
        }
    }
}

/// `pct` percent of one CPU as cores in tenths.
fn cores(pct: f64) -> String {
    let tenths = (pct / 10.0).round() as u64;
    if tenths == 0 {
        return UiString::LessThanATenthOfACore.text().to_string();
    }
    format!("{}.{} {}", tenths / 10, tenths % 10, UiString::Cores.text())
}

/// One titled block of the Diagnostics window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsGroup {
    pub title: String,
    pub text: String,
    /// Shown collapsed under the rows, such as the command line.
    pub folded: Option<DiagnosticsFold>,
}

/// A long value kept out of the way until asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsFold {
    pub title: String,
    pub text: String,
}

/// The Diagnostics window's groups: the versions, this computer, then the
/// machine ([`diagnostics_report`]) when one is selected. `version_text` and
/// `host_text` are the core's own, read once.
pub fn diagnostics_groups(
    version_text: &str,
    host_text: &str,
    machine: Option<DiagnosticsGroup>,
) -> Vec<DiagnosticsGroup> {
    // Until the programs have been run there is nothing to list: say so.
    let group = |title: &str, text: &str| DiagnosticsGroup {
        title: title.into(),
        text: if text.trim().is_empty() {
            UiString::Reading.text().to_string() + "\n"
        } else {
            text.into()
        },
        folded: None,
    };
    let mut groups = vec![
        group(
            UiString::Versions.text(),
            &super::versions::component_lines(version_text),
        ),
        group(UiString::ThisComputer.text(), host_text),
    ];
    groups.extend(machine);
    groups
}

/// The groups as text for Copy report: each title, its lines, a folded value
/// as one more line, a blank line.
pub fn diagnostics_text(groups: &[DiagnosticsGroup]) -> String {
    let blocks: Vec<String> = groups
        .iter()
        .map(|g| match &g.folded {
            Some(f) => format!("{}\n{}{}: {}\n", g.title, g.text, f.title, f.text),
            None => format!("{}\n{}", g.title, g.text),
        })
        .collect();
    blocks.join("\n")
}

/// One `Label:   value` line per row, the values in a column.
pub(crate) fn aligned(rows: &[(String, String)]) -> String {
    let width = rows.iter().map(|(l, _)| l.len()).max().unwrap_or(0) + 3;
    rows.iter()
        .map(|(label, value)| format!("{:<width$}{value}\n", format!("{label}:")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::{ConsoleView, CpuLoadReport, HeadView, MachineState};

    fn view() -> MachineView {
        MachineView {
            key: "k".into(),
            name: "octane2".into(),
            product: "octane2".into(),
            engine: "qemu".into(),
            has_display: true,
            state: MachineState::Running,
            no_picture: false,
            exit_code: None,
            exit_reason: None,
            exit_detail: None,
            last_error: None,
            problem: None,
            start_error: None,
            reason: "The machine is running.".into(),
            heads: vec![HeadView {
                index: 0,
                width: 1280,
                height: 1024,
                seq: 47,
                active: true,
            }],
            console: ConsoleView {
                connected: true,
                down_reason: None,
                total: 143,
            },
            host_audio_muted: false,
            operation: None,
        }
    }

    fn facts() -> MachineFacts {
        MachineFacts {
            at: UNIX_EPOCH + std::time::Duration::from_secs(1_796_504_602 + 185),
            engine_version: Some("(sgi-origami 11.1.90-6)".into()),
            started: Some(UNIX_EPOCH + std::time::Duration::from_secs(1_796_504_602)),
            resets: Some(3),
            cpu: Some(CpuUse {
                emulated: CpuLoadReport {
                    source: crate::facade::CpuLoadSource::Host,
                    cpus: vec![
                        origami_engine::CpuLoad {
                            cpu: 0,
                            user_pct: 30.0,
                            sys_pct: 10.0,
                        },
                        origami_engine::CpuLoad {
                            cpu: 1,
                            user_pct: 60.0,
                            sys_pct: 5.0,
                        },
                    ],
                    unavailable: None,
                },
                process_pct: Some(112.0),
            }),
            folder: "/home/jamie/Origami/octane2".into(),
            logs: vec![
                ("runner.log".into(), 41_000_000),
                ("serial.log".into(), 3_000),
            ],
            command_line: vec![
                "/home/jamie/qemu".into(),
                "-drive".into(),
                "file=/home/jamie/Origami/octane2/d.img".into(),
                "-netdev".into(),
                "user,net=10.98.0.0/24,hostfwd=tcp:127.0.0.1:2222-:22".into(),
            ],
        }
    }

    fn redactor() -> Redactor {
        Redactor::new(&["/home/jamie"], false)
    }

    fn report(f: &MachineFacts) -> DiagnosticsGroup {
        diagnostics_report(&view(), "Octane2", "Running", 48, 47, f, &redactor())
    }

    #[test]
    fn diagnostics_opens_with_no_machine_and_adds_the_machine_last() {
        let versions = "Origami 0.7.0\nQEMU (sgi-origami 11.1.90-5)\nmacOS 26.1, arm64\n";
        let host = "Architecture:   arm64\n";
        let none = diagnostics_groups(versions, host, None);
        let titles = |g: &[DiagnosticsGroup]| g.iter().map(|g| g.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&none), ["Versions", "This computer"]);
        assert!(
            !none[0].text.contains("arm64"),
            "the system line is in the host group"
        );
        let fuel = DiagnosticsGroup {
            title: "Fuel".into(),
            text: "Engine:   QEMU (Origami)\n".into(),
            folded: Some(DiagnosticsFold {
                title: "Command line".into(),
                text: "qemu -S".into(),
            }),
        };
        let one = diagnostics_groups(versions, host, Some(fuel));
        assert_eq!(titles(&one), ["Versions", "This computer", "Fuel"]);
        assert_eq!(
            diagnostics_text(&one),
            "Versions\nOrigami 0.7.0\nQEMU (sgi-origami 11.1.90-5)\n\nThis computer\n\
             Architecture:   arm64\n\nFuel\nEngine:   QEMU (Origami)\nCommand line: qemu -S\n"
        );
    }

    #[test]
    fn groups_say_reading_until_the_versions_and_host_are_read() {
        let groups = diagnostics_groups("", "", None);
        assert_eq!(groups[0].text, "Reading…\n");
        assert_eq!(groups[1].text, "Reading…\n");
    }

    #[test]
    fn the_report_is_one_set_of_plain_lines() {
        let group = report(&facts());
        assert_eq!(group.title, "octane2");
        assert_eq!(
            group.text,
            "Machine:         octane2\n\
             Model:           Octane2\n\
             Engine:          QEMU (sgi-origami 11.1.90-6)\n\
             Status:          Running\n\
             Details:         The machine is running.\n\
             Last error:      none\n\
             Display 0:       1280 x 1024, picture yes, frame 47\n\
             Console:         connected, 143 bytes\n\
             Frame updates:   48 received, 47 shown\n\
             Started:         2026-12-05 21:03:22 UTC, 3 minutes ago\n\
             Resets:          3\n\
             CPU use:         1.1 cores\n\
             Machine folder:  ~/Origami/octane2\n\
             Logs:            runner.log 41 MB, serial.log 3 KB\n"
        );
    }

    #[test]
    fn report_without_frame_counts_preserves_other_facts() {
        let facts = facts();
        let actual = diagnostics_report_with_frame_counts(
            &view(),
            "Octane2",
            "Running",
            None,
            &facts,
            &redactor(),
        );
        let mut expected = report(&facts);
        expected.text = expected
            .text
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("Frame updates:"))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn the_command_line_is_folded_with_the_home_folder_as_a_tilde() {
        let folded = report(&facts()).folded.unwrap();
        assert_eq!(folded.title, "Command line");
        assert_eq!(
            folded.text,
            "~/qemu -drive file=~/Origami/octane2/d.img -netdev \
             user,net=10.98.0.0/24,hostfwd=tcp:127.0.0.1:2222-:22"
        );
    }

    #[test]
    fn copy_report_has_every_row_and_the_command_line_last() {
        let one = diagnostics_groups("Origami 1\n", "Architecture:   x\n", Some(report(&facts())));
        let text = diagnostics_text(&one);
        assert!(text.ends_with(
            "Logs:            runner.log 41 MB, serial.log 3 KB\n\
             Command line: ~/qemu -drive file=~/Origami/octane2/d.img -netdev \
             user,net=10.98.0.0/24,hostfwd=tcp:127.0.0.1:2222-:22\n"
        ));
        assert!(!text.contains("/home/jamie"), "{text}");
    }

    #[test]
    fn the_engine_is_named_alone_until_the_run_says_its_version() {
        let mut f = facts();
        f.engine_version = None;
        assert!(report(&f)
            .text
            .contains("Engine:          QEMU (Origami)\n"));
        f.engine_version = Some("7c40a3b".into());
        let mut v = view();
        v.engine = "iris".into();
        let text = diagnostics_report(&v, "Octane2", "Running", 0, 0, &f, &redactor()).text;
        assert!(text.contains("Engine:          Iris 7c40a3b\n"), "{text}");
    }

    #[test]
    fn a_machine_that_is_not_running_has_its_folder_and_logs_and_nothing_of_a_run() {
        let f = MachineFacts {
            at: UNIX_EPOCH,
            engine_version: None,
            started: None,
            resets: None,
            cpu: None,
            folder: "/home/jamie/Origami/octane2".into(),
            logs: vec![],
            command_line: vec![],
        };
        let group = report(&f);
        for gone in ["Started", "Resets", "CPU use"] {
            assert!(!group.text.contains(gone), "{gone} in {}", group.text);
        }
        assert!(group.text.contains("Machine folder:  ~/Origami/octane2\n"));
        assert!(group.text.ends_with("Logs:            none yet\n"));
        assert_eq!(group.folded, None);
    }

    #[test]
    fn the_cpu_use_is_cores_in_tenths_and_says_when_it_is_less_or_not_yet_known() {
        let cpu_use = |f: &MachineFacts| {
            let text = report(f).text;
            let line = text.lines().find(|l| l.starts_with("CPU use:")).unwrap();
            line.trim_start_matches("CPU use:").trim().to_string()
        };
        let mut f = facts();
        for (pct, want) in [
            (0.0, "less than 0.1 cores"),
            (4.9, "less than 0.1 cores"),
            (5.0, "0.1 cores"),
            (100.0, "1.0 cores"),
            (112.0, "1.1 cores"),
            (1_234.0, "12.3 cores"),
        ] {
            f.cpu.as_mut().unwrap().process_pct = Some(pct);
            assert_eq!(cpu_use(&f), want, "{pct}");
        }
        // Without the process, the emulated CPUs stand in and say they are only part.
        f.cpu.as_mut().unwrap().process_pct = None;
        assert_eq!(cpu_use(&f), "1.1 cores (emulated CPUs only)");
        let mut empty = f.cpu.clone().unwrap();
        empty.emulated.cpus.clear();
        f.cpu = Some(empty.clone());
        assert_eq!(cpu_use(&f), "Reading…");
        empty.emulated = CpuLoadReport::none("this engine does not report CPU load");
        f.cpu = Some(empty);
        assert_eq!(cpu_use(&f), "this engine does not report CPU load");
    }

    #[test]
    fn a_machine_without_a_display_or_console_says_so() {
        let mut v = view();
        v.heads.clear();
        v.console.connected = false;
        v.console.down_reason = Some("no serial port".into());
        let report = diagnostics_report(&v, "Octane2", "Stopped", 0, 0, &facts(), &redactor()).text;
        assert!(report.contains("Display:         none\n"), "{report}");
        assert!(
            report.contains("not connected (no serial port), 143 bytes"),
            "{report}"
        );
    }

    #[test]
    fn a_path_in_an_error_shows_the_home_folder_as_a_tilde() {
        let mut v = view();
        v.last_error = Some("cannot open /home/jamie/Origami/octane2/d.img".into());
        let text = diagnostics_report(&v, "Octane2", "Stopped", 0, 0, &facts(), &redactor()).text;
        assert!(
            text.contains("cannot open ~/Origami/octane2/d.img"),
            "{text}"
        );
    }

    #[test]
    fn nodes_show_only_where_there_are_several() {
        let titles = |nodes| {
            summary_cards("Octane2", nodes, 256, None)
                .into_iter()
                .map(|c| c.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(1), ["Memory", "Model"]);
        assert_eq!(titles(2), ["Memory", "Nodes", "Model"]);
        assert_eq!(summary_cards("O", 2, 512, None)[0].value, "1 GB");
    }

    #[test]
    fn no_card_or_name_shows_an_id() {
        use origami_machine::{listing::looks_like_id, vocabulary};
        let reply = include_str!("../../../../tests/fixtures/describe-mips64.json");
        let machines =
            origami_machine::Description::read("qemu", serde_json::from_str(reply).unwrap())
                .unwrap();
        for o in &machines.configurations() {
            let model = vocabulary::get().arrangement_label(&o.topology);
            let cards = summary_cards(model, o.nodes, 256, None);
            for card in cards
                .iter()
                .map(|c| c.value.as_str())
                .chain([vocabulary::get().product_label(&o.product, Some(&o.topology))])
            {
                assert!(!looks_like_id(card), "{card}");
                assert!(
                    ![&o.id.to_string(), &o.product, &o.topology].contains(&&card.to_string()),
                    "{card}"
                );
            }
            assert_eq!(
                cards.iter().any(|c| c.title == "Nodes"),
                o.nodes > 1,
                "{}",
                o.id
            );
        }
        for id in ["qemu", "iris"] {
            assert!(![id].contains(&engine_name(id).as_str()) && !looks_like_id(&engine_name(id)));
        }
    }

    #[test]
    fn the_pointer_status_has_three_words() {
        assert_eq!(pointer_status(true, false), "Follows mouse");
        assert_eq!(pointer_status(false, true), "Captured");
        assert_eq!(pointer_status(false, false), "Click to capture");
    }

    #[test]
    fn a_reason_that_repeats_the_pill_is_no_note() {
        let mut v = view();
        assert_eq!(v.note(), None);
        v.reason = "The machine is running, with no picture: no head.".into();
        assert!(v.note().is_some());
    }

    /// Words that keep their capital in the middle of a sentence.
    const PROPER: &[&str] = &[
        "IRIX", "CD", "CPU", "CPUs", "QEMU", "Origami", "PROM", "NFS", "ID", "MIPSpro", "RAD4",
        "GB", "MB", "I", "SGI", "OK", "Iris", "Trash", "Recycle", "Bin", "Finder", "Explorer",
        "Files", "Ethernet", "Settings", "Standard", "Fuel",
    ];
    /// Words that mean nothing to a person using the app.
    const JARGON: &[&str] = &["qmp", "emu-id", "runner", "wake-ups", "presents"];

    /// What is wrong with `text` as a label or sentence, if anything: a
    /// separator dot, a lowercase start, Title Case or jargon.
    pub(crate) fn problem(text: &str) -> Option<String> {
        if text.contains('·') {
            return Some("has a separator dot".into());
        }
        let lower = text.to_lowercase();
        if let Some(word) = JARGON.iter().find(|w| lower.contains(*w)) {
            return Some(format!("says {word}"));
        }
        let mut starts = true;
        for word in text.split_whitespace() {
            let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
            let bare = bare.strip_suffix("'s").unwrap_or(bare);
            let first = bare.chars().next();
            let capital = first.is_some_and(char::is_uppercase);
            if starts && first.is_some_and(char::is_alphabetic) && !capital {
                return Some(format!("starts with lowercase {bare:?}"));
            }
            if !starts && capital && !PROPER.contains(&bare) && bare.chars().any(char::is_lowercase)
            {
                return Some(format!("capitalises {bare:?}"));
            }
            starts = word.ends_with(['.', '?', '!', ':']);
        }
        None
    }

    #[test]
    fn the_rule_catches_what_it_is_for() {
        assert!(problem("Power Off").is_some());
        assert_eq!(engine_name("qemu"), "QEMU (Origami)");
        assert_eq!(engine_name("iris"), "Iris");
        assert_eq!(problem("QEMU (Origami)"), None);
        assert!(problem("power off").is_some());
        assert!(problem("Fuel · 1 CPU").is_some());
        assert!(problem("Wake-ups received").is_some());
        assert_eq!(problem("Install IRIX…"), None);
        assert_eq!(problem("IRIX is installed. Start the machine."), None);
    }

    /// The words the redesign added, from every call that makes them.
    fn new_words() -> Vec<String> {
        use crate::facade::*;
        let mut all: Vec<String> = Vec::new();
        let platforms = [Platform::Macos, Platform::Windows, Platform::Linux];
        all.extend(ShownState::ALL.map(|s| state_label(s).word.to_string()));
        all.push(machine_id_caption(7));
        let own = in_own_window("Fuel");
        all.extend([own.title, own.show.into(), own.bring_back.into()]);
        all.push(showing("Fuel", ShownState::Running));
        let error = CoreError::new(ErrorKind::Invalid, "Fuel has no disk.")
            .with_fix(ErrorFix::ChooseFirmware);
        for platform in platforms {
            for state in ShownState::ALL {
                for error in [None, Some(&error)] {
                    if let Some(c) = machine_card(state, error, "Fuel", platform) {
                        all.extend([c.title, c.body]);
                        all.extend(c.actions.into_iter().map(|a| a.label));
                    }
                }
            }
            let kinds = [
                AlertKind::QuitRunning {
                    names: vec!["Fuel".into()],
                },
                AlertKind::QuitRunning {
                    names: vec!["a".into(), "b".into()],
                },
                AlertKind::PowerOff {
                    name: "Fuel".into(),
                },
                AlertKind::Reset {
                    name: "Fuel".into(),
                },
                AlertKind::ForceQuit {
                    name: "Fuel".into(),
                },
                AlertKind::CloseWindow {
                    name: "Fuel".into(),
                },
                AlertKind::PowerOffFailed {
                    names: vec!["Fuel".into()],
                },
                AlertKind::Remove {
                    name: "Fuel".into(),
                    disk_left: vec![],
                },
            ];
            for kind in kinds {
                let a = alert(&kind, platform);
                all.extend([a.title, a.body]);
                all.extend(a.buttons.into_iter().map(|b| b.label));
            }
            for kind in [
                ToastKind::Upgraded {
                    name: "Fuel".into(),
                },
                ToastKind::Removed {
                    name: "Fuel".into(),
                },
                ToastKind::ScreenshotSaved,
                ToastKind::DiscEjected,
                ToastKind::PictureSize { name: "Fit".into() },
                ToastKind::StoppedUnexpectedly {
                    name: "Fuel".into(),
                },
            ] {
                let t = toast(&kind, platform);
                all.extend(std::iter::once(t.text).chain(t.action));
            }
            for g in shortcut_groups(platform) {
                all.push(g.title);
                all.extend(g.items.into_iter().map(|i| i.label));
            }
            for c in commands_for(platform) {
                all.extend([c.title, c.help]);
            }
        }
        for kind in [
            EmptyKind::NoMachines,
            EmptyKind::NoneSelected,
            EmptyKind::NoSharedFolders,
            EmptyKind::NoDownloadedDisks,
        ] {
            let e = empty_state(kind);
            all.extend([e.title, e.sentence].map(String::from));
            all.extend(e.button.map(String::from));
        }
        for o in disk_options(true) {
            all.extend([o.title, o.caption]);
        }
        all.extend([
            guide_header(3, 22),
            waiting_for("login:"),
            install_footer("IRIX 6.5.30, Standard"),
        ]);
        all.extend(
            host_network_modes()
                .into_iter()
                .flat_map(|c| [c.label, c.detail]),
        );
        all.extend(
            [
                startup_value(BootConsole::Screen),
                startup_value(BootConsole::Serial),
            ]
            .map(String::from),
        );
        all.extend(
            step_titles(&InstallFlow::new(
                crate::facade::install::every_release(),
                None,
                4,
            ))
            .into_iter()
            .map(|t| t.title.to_string()),
        );
        all.extend(
            [
                UiString::Custom,
                UiString::Disk,
                UiString::DiskSize,
                UiString::Done,
                UiString::DownloadThem,
                UiString::FromTheMachineId,
                UiString::KeyboardShortcuts,
                UiString::OpenInNewWindow,
                UiString::Machine,
                UiString::MachineId,
                UiString::More,
                UiString::NeedsAnInternetConnection,
                UiString::NewMachineFromThisDisk,
                UiString::PowerOffToChangeHardwareSettings,
                UiString::Recommended,
                UiString::Screen,
                UiString::Seen,
                UiString::ShowDetails,
                UiString::ChangeCd,
                UiString::CaptureMouse,
                UiString::ShowOrHideTheLibrary,
                UiString::StartupMessagesOn,
                UiString::TypeIt,
                UiString::TypeLabel,
                UiString::UseDiscsIAlreadyHave,
                UiString::WatchFor,
                UiString::WhereShouldTheDiscsComeFrom,
            ]
            .map(|s| s.text().to_string()),
        );
        all
    }

    #[test]
    fn every_string_the_core_owns_follows_the_rules() {
        use crate::facade::{disk_labels, flow, texts};
        let mut all: Vec<String> = crate::facade::commands::table()
            .into_iter()
            .map(|c| c.title)
            .collect();
        all.extend(flow::ALL.iter().map(|s| s.title().to_string()));
        all.extend(
            [
                texts::CHECKING,
                texts::FINISHED,
                texts::QUIT_HEADING,
                texts::QUIT_TEXT,
                texts::WINDOW_TEXT,
                texts::KEEP,
                texts::STOP_AND_CLOSE,
                texts::STOP_AND_QUIT,
                texts::CHECK_INTRO,
                texts::MEDIA_DOWNLOAD,
                texts::MEDIA_FOLDER,
            ]
            .map(String::from),
        );
        let disks = disk_labels();
        all.extend(
            disks
                .choices
                .iter()
                .chain(&disks.place)
                .chain(&disks.keep)
                .cloned(),
        );
        all.extend([disks.same_kind, disks.ready, disks.release]);
        all.extend(
            [(true, false), (false, true), (false, false)]
                .map(|(f, c)| pointer_status(f, c).to_string()),
        );
        all.extend(
            summary_cards("Octane2", 2, 512, Some("IRIX 6.5.30"))
                .into_iter()
                .map(|c| c.title),
        );
        all.extend(new_words());
        let report = diagnostics_report(&view(), "Octane2", "Running", 1, 1, &facts(), &redactor());
        all.push(report.folded.unwrap().title);
        all.extend(
            report
                .text
                .lines()
                .filter_map(|l| l.split_once(':').map(|(label, _)| label.to_string())),
        );
        // Apple's menus and buttons use Title Case.
        const MAC: [&str; 6] = [
            "Show Console",
            "Show Screen",
            "Console in New Window",
            "Show Console Panel",
            "Hide Console Panel",
            "Show the console",
        ];
        let mut bad: Vec<_> = all
            .iter()
            .filter(|t| !MAC.contains(&t.as_str()))
            .filter_map(|t| problem(t).map(|p| format!("{t:?} {p}")))
            .collect();
        bad.sort();
        bad.dedup();
        assert!(bad.is_empty(), "{bad:#?}");
    }
}
