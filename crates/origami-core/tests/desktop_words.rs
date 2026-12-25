//! Every desktop-visible word the core can produce, kept as text and compared with
//! committed copies. A reworded alert fails with its line. See `snapshot::check`.

#[allow(dead_code)]
#[path = "support/snapshot.rs"]
mod snapshot;

use origami_core::facade::*;
use origami_core::{Change, NetworkMode};
use origami_engine::fake::{FakeEngine, FakeSession};
use origami_engine::{CpuLoad, Engine};
use snapshot::Words;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

const DESKTOPS: [(&str, Platform); 3] = [
    ("macos", Platform::Macos),
    ("windows", Platform::Windows),
    ("linux", Platform::Linux),
];

/// Every variant, once: a new one fails to compile here until the guard lists it.
fn shown_slot(s: ShownState) -> usize {
    use ShownState::*;
    match s {
        Stopped => 0,
        Starting => 1,
        Running => 2,
        Paused => 3,
        Saving => 4,
        LeftRunning => 5,
        Installing => 6,
        NoPicture => 7,
        Exited => 8,
        NeedsUpgrade => 9,
        CantOpen => 10,
    }
}

fn alert_slot(k: &AlertKind) -> usize {
    match k {
        AlertKind::QuitRunning { .. } => 0,
        AlertKind::PowerOff { .. } => 1,
        AlertKind::Reset { .. } => 2,
        AlertKind::ForceQuit { .. } => 3,
        AlertKind::CloseWindow { .. } => 4,
        AlertKind::PowerOffFailed { .. } => 5,
        AlertKind::Remove { .. } => 6,
        AlertKind::DetachDrive { .. } => 7,
        AlertKind::RemoveDownload { .. } => 8,
        AlertKind::StandIns { .. } => 9,
        AlertKind::FoldDrives { .. } => 10,
        AlertKind::RemoveModule { .. } => 11,
        AlertKind::QuitCopying { .. } => 12,
    }
}

fn toast_slot(k: &ToastKind) -> usize {
    match k {
        ToastKind::Upgraded { .. } => 0,
        ToastKind::Removed { .. } => 1,
        ToastKind::ScreenshotSaved => 2,
        ToastKind::DiscEjected => 3,
        ToastKind::PictureSize { .. } => 4,
        ToastKind::ScreenReady => 5,
        ToastKind::StoppedUnexpectedly { .. } => 6,
    }
}

fn empty_slot(k: EmptyKind) -> usize {
    match k {
        EmptyKind::NoMachines => 0,
        EmptyKind::NoneSelected => 1,
        EmptyKind::NoSharedFolders => 2,
        EmptyKind::NoDownloadedDisks => 3,
    }
}

fn fix_slot(f: ErrorFix) -> usize {
    match f {
        ErrorFix::None => 0,
        ErrorFix::OpenSettings => 1,
        ErrorFix::ChooseFirmware => 2,
        ErrorFix::ChooseDisk => 3,
    }
}

/// `items` must hold one of each variant `slot` knows.
fn covers<T>(items: &[T], slot: impl Fn(&T) -> usize, variants: usize) {
    let mut seen: Vec<usize> = items.iter().map(slot).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(
        seen,
        (0..variants).collect::<Vec<_>>(),
        "a variant is not covered"
    );
}

const SHOWN: [ShownState; 11] = [
    ShownState::Stopped,
    ShownState::Starting,
    ShownState::Running,
    ShownState::Paused,
    ShownState::Saving,
    ShownState::LeftRunning,
    ShownState::Installing,
    ShownState::NoPicture,
    ShownState::Exited,
    ShownState::NeedsUpgrade,
    ShownState::CantOpen,
];

const FIXES: [ErrorFix; 4] = [
    ErrorFix::None,
    ErrorFix::OpenSettings,
    ErrorFix::ChooseFirmware,
    ErrorFix::ChooseDisk,
];

fn view(state: MachineState) -> MachineView {
    MachineView {
        key: "k".into(),
        name: "octane2".into(),
        product: "octane2".into(),
        engine: "qemu".into(),
        has_display: true,
        state,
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

fn cpu_report() -> CpuLoadReport {
    CpuLoadReport {
        source: CpuLoadSource::Host,
        cpus: vec![
            CpuLoad {
                cpu: 0,
                user_pct: 30.0,
                sys_pct: 10.0,
            },
            CpuLoad {
                cpu: 1,
                user_pct: 60.0,
                sys_pct: 5.0,
            },
        ],
        unavailable: None,
    }
}

fn facts() -> MachineFacts {
    MachineFacts {
        at: UNIX_EPOCH + Duration::from_secs(1_796_504_602 + 185),
        engine_version: Some("(sgi-origami 11.1.90-6)".into()),
        started: Some(UNIX_EPOCH + Duration::from_secs(1_796_504_602)),
        resets: Some(3),
        cpu: Some(CpuUse {
            emulated: cpu_report(),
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
        ],
    }
}

/// A folder of our own under the target directory, empty.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("desktop-words")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Words that do not depend on the platform.
fn shared() -> String {
    let mut w = Words::default();
    w.section("text");
    for v in UiString::ALL {
        w.item(&format!("{v:?}"), v.text());
    }

    w.section("machine states");
    covers(&SHOWN, |s| shown_slot(*s), 11);
    for s in SHOWN {
        w.item(&format!("{s:?} label"), state_label(s));
        w.item(&format!("{s:?} library line"), library_line_for(s, "Fuel"));
        w.item(
            &format!("{s:?} row description"),
            row_description_for(s, "fuel", "Fuel", Some("IRIX 6.5.30")),
        );
        w.item(&format!("{s:?} showing"), showing("fuel", s));
    }
    w.item("row in own window", row_in_own_window("fuel, Stopped"));
    w.item("own window page", in_own_window("fuel"));
    for follows in [false, true] {
        for captured in [false, true] {
            w.item(
                &format!("pointer status follows={follows} captured={captured}"),
                pointer_status(follows, captured),
            );
        }
    }

    w.section("labels");
    for id in ["qemu", "iris", "other"] {
        w.item(&format!("engine {id}"), engine_name(id));
    }
    for mib in [64, 256, 1024, 2048, 1536] {
        w.item(&format!("memory {mib}"), memory_label(mib));
    }
    w.item("cards one node", summary_cards("Fuel", 1, 256, None));
    w.item(
        "cards many nodes",
        summary_cards("Origin 350", 4, 1024, Some("IRIX 6.5.30")),
    );
    let report = diagnostics_report(
        &view(MachineState::Running),
        "Octane2",
        "Running",
        48,
        47,
        &facts(),
        &Redactor::new(&["/home/jamie"], false),
    );
    w.item("diagnostics group", &report);
    w.block("diagnostics rows", &report.text);
    let versions = "Origami 0.8.0\nQEMU (sgi-origami 11.1.90-5)\nLinux 6.1, x86_64\n";
    let groups = diagnostics_groups(versions, "Architecture:   arm64\n", Some(report));
    w.block("diagnostics copy", &diagnostics_text(&groups));
    w.item("diagnostics reading", diagnostics_groups("", "", None));
    w.item("component lines", component_lines(versions));
    w.item(
        "details with versions",
        details_with_versions("It broke.", versions),
    );
    let mut stopped = cpu_report();
    stopped.cpus.clear();
    stopped.unavailable = Some("The load cannot be read.".into());
    w.item("osview", Osview::from_cpu_load(&cpu_report(), None));
    w.item("osview unavailable", Osview::from_cpu_load(&stopped, None));
    w.item("osview caption", OSVIEW_CAPTION);

    w.section("empty states");
    let empties = [
        EmptyKind::NoMachines,
        EmptyKind::NoneSelected,
        EmptyKind::NoSharedFolders,
        EmptyKind::NoDownloadedDisks,
    ];
    covers(&empties, |k| empty_slot(*k), 4);
    for kind in empties {
        w.item(&format!("{kind:?}"), empty_state(kind));
    }

    w.section("formatted words");
    w.item("machine id caption", machine_id_caption(7));
    w.item("power off", power_off_progress("fuel", false));
    w.item("force quit", power_off_progress("fuel", true));
    w.item("version line", version_line("v0.8.0"));
    w.item("install footer", install_footer("IRIX 6.5.30, 5 discs"));
    w.item("waiting for", waiting_for("Option?"));
    w.item("guide header", guide_header(3, 22));

    w.section("disks");
    for ready in [true, false] {
        w.item(&format!("disk options ready={ready}"), disk_options(ready));
    }
    w.item("disk labels", disk_labels());
    for bytes in [0, 999_999, 4_000_000, 3_300_000_000] {
        w.item(&format!("size {bytes}"), size_label(bytes));
    }
    for kind in [DropKind::CdImage, DropKind::DiskImage, DropKind::Other] {
        w.item(&format!("drop {kind:?}"), drop_caption(kind));
    }
    let check = |bytes, used_by: Option<&str>, problem: Option<&str>| DiskImageCheck {
        bytes,
        is_chd: false,
        free_bytes: 1_000,
        used_by: used_by.map(Into::into),
        problem: problem.map(Into::into),
    };
    for (what, c) in [
        ("fits", check(500, None, None)),
        ("too big", check(5_000, None, None)),
        ("used", check(500, Some("fuel"), None)),
        ("refused", check(500, None, Some("Not a disk image."))),
    ] {
        for copy in [true, false] {
            w.item(
                &format!("verdict {what} copy={copy}"),
                image_verdict(&c, copy),
            );
        }
    }

    w.section("settings and typing");
    for console in [BootConsole::Screen, BootConsole::Serial] {
        w.item(&format!("startup {console:?}"), startup_value(console));
    }
    w.item("share name bad", check_share_name("two words").unwrap_err());
    w.item("share name good", check_share_name("irix-share").is_ok());
    w.item("suggest share", suggest_share_name("/home/jamie/My Files"));
    w.item("suggest share empty", suggest_share_name("/"));
    w.item("typed ok", typed_text_problem("ls -l"));
    w.item("typed bad", typed_text_problem("caf\u{e9}"));
    w.item("typed long", typed_text_problem(&"a".repeat(5000)));

    w.section("install assistant");
    install_words(&mut w);
    w.into_text()
}

fn plan(profile: &str) -> InstallPlan {
    InstallPlan {
        summary: format!("IRIX 6.5.30, {profile}"),
        method: InstallMethod::Automatic,
        release: "6.5.30".into(),
        profile: profile.into(),
        local_media: false,
        addons: vec!["mipspro".into()],
    }
}

/// The assistant walked through every step with every answer it can be given.
fn install_words(w: &mut Words) {
    let releases = install_releases_for_all();
    w.item("releases", &releases);
    let all_apply = [
        ApplyState::Idle,
        ApplyState::Running,
        ApplyState::Done,
        ApplyState::Failed(InstallFailure::Setup),
        ApplyState::Failed(InstallFailure::Conflict),
        ApplyState::Failed(InstallFailure::Lost),
        ApplyState::Failed(InstallFailure::Cancelled),
        ApplyState::Failed(InstallFailure::Login),
        ApplyState::Failed(InstallFailure::Shutdown),
    ];
    let present = DiskState::Present(InstallDisk {
        name: "system".into(),
        bus: 0,
        target: 1,
        text: "Disk 1 on bus 0".into(),
    });
    let checks = [
        CheckState::Ready,
        CheckState::Running,
        CheckState::Passed,
        CheckState::Failed,
    ];
    let folder = MediaFolder {
        found: 1,
        total: 5,
        missing: vec![],
        verdict: "One of five discs.".into(),
        complete: false,
    };
    for (what, serial, resumed) in [
        ("guided", false, false),
        ("serial", true, false),
        ("resumed", true, true),
    ] {
        let mut seen = std::collections::BTreeSet::new();
        let mut flow = InstallFlow::new(releases.clone(), resumed.then(|| plan("standard")), 4);
        flow.set_serial(serial);
        w.item(&format!("{what} steps"), step_titles(&flow));
        for _ in 0..12 {
            let step = flow.step();
            seen.insert(format!("{step:?} title: {}", step.title()));
            for use_folder in [false, true] {
                flow.set_use_folder(use_folder);
                if use_folder {
                    flow.set_folder(PathBuf::from("/media"), &folder);
                }
                for disk in [DiskState::Unknown, DiskState::None, present.clone()] {
                    flow.set_disk(disk);
                    for erase in [false, true] {
                        flow.set_erase(erase);
                        for check in checks {
                            flow.set_check(check);
                            seen.insert(format!(
                                "{step:?} check status: {:?}",
                                flow.check_status()
                            ));
                            for apply in all_apply {
                                flow.set_apply(apply);
                                seen.insert(format!("{step:?} hint: {}", flow.apply_hint()));
                                for up in [false, true] {
                                    seen.insert(format!(
                                        "{step:?} {} reason: {:?}",
                                        flow.continue_label(),
                                        flow.continue_reason(up)
                                    ));
                                    for private in [false, true] {
                                        for prepared in [false, true] {
                                            if prepared {
                                                flow.set_prepared();
                                            }
                                            seen.insert(format!(
                                                "{step:?} questions: {:?} / {:?}",
                                                flow.close_machine_question(up),
                                                flow.close_network_question(up, private)
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            flow.set_use_folder(false);
            flow.set_disk(DiskState::None);
            flow.set_check(CheckState::Passed);
            flow.set_apply(ApplyState::Done);
            flow.next();
        }
        for line in seen {
            w.item(what, line);
        }
    }
    for (name, value) in [
        ("CHECKING", texts::CHECKING),
        ("FINISHED", texts::FINISHED),
        ("QUIT_HEADING", texts::QUIT_HEADING),
        ("QUIT_TEXT", texts::QUIT_TEXT),
        ("WINDOW_TEXT", texts::WINDOW_TEXT),
        ("KEEP", texts::KEEP),
        ("STOP_AND_CLOSE", texts::STOP_AND_CLOSE),
        ("STOP_AND_QUIT", texts::STOP_AND_QUIT),
        ("CHECK_INTRO", texts::CHECK_INTRO),
        ("MEDIA_DOWNLOAD", texts::MEDIA_DOWNLOAD),
        ("MEDIA_FOLDER", texts::MEDIA_FOLDER),
    ] {
        w.item(&format!("texts::{name}"), value);
    }

    // A folder with none, some, and all of the discs the standard profile reads.
    let dir = scratch("media");
    let empty = install_media_folder(&dir, "6.5.30", "standard").unwrap();
    w.item("media folder empty", &empty);
    for (i, name) in empty.missing.iter().enumerate() {
        let file = dir.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"x").unwrap();
        if i == 0 {
            w.item(
                "media folder partial",
                install_media_folder(&dir, "6.5.30", "standard").unwrap(),
            );
        }
    }
    w.item(
        "media folder complete",
        install_media_folder(&dir, "6.5.30", "standard").unwrap(),
    );
    w.item(
        "media folder unknown release",
        install_media_folder(&dir, "0.0", "standard").unwrap_err(),
    );
}

fn install_releases_for_all() -> Vec<InstallRelease> {
    let engine = FakeEngine::new();
    let machines = engine.describe().unwrap();
    let mut releases = install_releases(&machines.builds[0]);
    for r in default_install_releases() {
        if !releases.contains(&r) {
            releases.push(r);
        }
    }
    releases
}

/// Words that name the platform or take its keys.
fn platform(p: Platform) -> String {
    let mut w = Words::default();
    w.section("commands");
    for c in commands_for(p) {
        w.item(
            &c.id,
            (
                &c.title,
                &c.help,
                c.enabled_when,
                c.shortcuts
                    .iter()
                    .filter(|s| s.platform == p)
                    .map(|s| display_keys(p, &s.accelerator))
                    .collect::<Vec<_>>(),
                c.tooltip(p),
            ),
        );
    }
    w.section("shortcut groups");
    for g in shortcut_groups(p) {
        w.item(&g.title, g.items);
    }

    w.section("alerts");
    let one = || vec!["fuel".to_string()];
    let two = || vec!["fuel".to_string(), "indy".to_string()];
    let name = || "fuel".to_string();
    let mut kinds = vec![
        AlertKind::QuitRunning { names: one() },
        AlertKind::QuitRunning { names: two() },
        AlertKind::PowerOff { name: name() },
        AlertKind::Reset { name: name() },
        AlertKind::ForceQuit { name: name() },
        AlertKind::CloseWindow { name: name() },
        AlertKind::PowerOffFailed { names: one() },
        AlertKind::PowerOffFailed { names: two() },
        AlertKind::DetachDrive {
            name: "Disk 2".into(),
        },
        AlertKind::RemoveDownload { name: name() },
        AlertKind::StandIns {
            engine: "Iris".into(),
            parts: vec!["processor 0".into(), "graphics io3".into()],
            moves: false,
        },
        AlertKind::StandIns {
            engine: "Iris".into(),
            parts: vec!["processor 0".into()],
            moves: true,
        },
        AlertKind::FoldDrives {
            engine: "Iris".into(),
            drives: vec!["System disk".into(), "Disk 2".into()],
            moves: true,
        },
        AlertKind::FoldDrives {
            engine: "Iris".into(),
            drives: vec!["System disk".into()],
            moves: false,
        },
        AlertKind::RemoveModule {
            title: "001c04 c-brick (4 CPUs)".into(),
            processors: 4,
            cables: 1,
            remembers: true,
        },
        AlertKind::RemoveModule {
            title: "001r19 r-brick".into(),
            processors: 0,
            cables: 0,
            remembers: false,
        },
        AlertKind::QuitCopying {
            names: vec!["origin2000".into(), "octane".into()],
        },
    ];
    for disk_left in [
        vec![],
        vec!["/d/a.chd".to_string()],
        vec!["/d/a.chd".into(), "/d/b.chd".into()],
    ] {
        kinds.push(AlertKind::Remove {
            name: name(),
            disk_left,
        });
    }
    covers(&kinds, alert_slot, 13);
    for kind in &kinds {
        w.item(&format!("{kind:?}"), alert(kind, p));
    }
    w.section("toasts");
    let toasts = [
        ToastKind::Upgraded { name: name() },
        ToastKind::Removed { name: name() },
        ToastKind::ScreenshotSaved,
        ToastKind::DiscEjected,
        ToastKind::PictureSize { name: "Fit".into() },
        ToastKind::ScreenReady,
        ToastKind::StoppedUnexpectedly { name: name() },
    ];
    covers(&toasts, toast_slot, 7);
    for kind in &toasts {
        w.item(&format!("{kind:?}"), toast(kind, p));
    }

    w.section("platform words");
    w.item("trash name", trash_name(p));
    w.item("show in", show_in_label(p));
    w.item("file manager", file_manager(p));
    w.item("show console", show_console(p));
    w.item("show screen", show_screen(p));
    w.item("console in new window", console_in_new_window(p));
    for shown in [false, true] {
        w.item(
            &format!("console panel shown={shown}"),
            console_panel_title(shown, p),
        );
    }
    w.item("capture hint", capture_hint(p));
    w.item("display keys", display_keys(p, "Alt+Cmd+P"));
    w.item("network modes", host_network_modes_for(p));
    w.item("bridged setup", bridged_setup_for(p, None));

    w.section("cards");
    let engine_says = |fix| {
        CoreError::new(ErrorKind::Invalid, "The machine has no firmware.")
            .with_detail("the engine's own words")
            .with_fix(fix)
    };
    covers(&FIXES, |f| fix_slot(*f), 4);
    for s in SHOWN {
        w.item(&format!("{s:?} card"), machine_card(s, None, "fuel", p));
        if matches!(s, ShownState::Stopped | ShownState::Exited) {
            for fix in FIXES {
                w.item(
                    &format!("{s:?} card error fix={fix:?}"),
                    machine_card(s, Some(&engine_says(fix)), "fuel", p),
                );
            }
        }
    }
    w.item(
        "CantOpen card with error",
        machine_card(
            ShownState::CantOpen,
            Some(&CoreError::new(ErrorKind::Invalid, "bad toml")),
            "fuel",
            p,
        ),
    );

    w.section("status bar");
    for (follows, captured) in [(false, false), (true, false), (false, true)] {
        w.item(
            &format!("running follows={follows} captured={captured}"),
            status_bar(&view(MachineState::Running), follows, captured, p),
        );
    }
    let mut stopped = view(MachineState::NotRunning);
    stopped.heads.clear();
    w.item("stopped", status_bar(&stopped, false, false, p));
    w.into_text()
}

/// The words only Android shows.
fn android() -> String {
    let mut w = Words::default();
    w.section("text");
    macro_rules! all {
        ($($t:ident),*) => {$(
            for v in $t::ALL {
                w.item(&format!("{} {v:?}", stringify!($t)), v.text());
            }
        )*};
    }
    all!(
        AndroidError,
        LibraryLabel,
        GuestLabel,
        SettingsLabel,
        TransferLabel,
        DiagnosticsLabel,
        AlertText
    );
    for v in KeyName::ALL {
        w.item(&format!("KeyName {v:?}"), (v.cap(), v.spoken()));
    }
    // A text enum added to every_text must be listed above, or this fails.
    let listed = UiString::ALL.len()
        + KeyName::ALL.len()
        + AndroidError::ALL.len()
        + LibraryLabel::ALL.len()
        + GuestLabel::ALL.len()
        + SettingsLabel::ALL.len()
        + TransferLabel::ALL.len()
        + DiagnosticsLabel::ALL.len()
        + AlertText::ALL.len();
    assert_eq!(
        listed,
        every_text().len(),
        "a text enum is not in the guard"
    );

    w.section("formatted words");
    w.item("android closed", android_closed_origami("fuel"));
    w.item("battery low", battery_low("fuel"));
    w.item("close other apps", close_other_apps("fuel"));
    w.item("device is hot", device_is_hot("fuel"));
    w.item("exported", exported("fuel"));
    w.item("free left", free_left("120 MB"));
    w.item("key locked", key_locked("Caps Lock"));
    w.item("key on", key_on("Caps Lock"));
    w.item("machine ready", machine_ready("fuel"));
    w.item("machines running", machines_running(3));
    w.item("not enough memory", not_enough_memory("fuel"));
    w.item("paused to cool", paused_to_cool("fuel"));
    w.item("screen name", screen_name("fuel"));
    w.item("screen stopped", screen_stopped("The machine ended."));
    w.item(
        "screenshot file",
        screenshot_file_name("fuel", "2026-12-12", "10.30.00"),
    );
    w.item("stopped by android", stopped_by_android("fuel"));
    w.item("mib", mib(512));
    w.item("model with memory", model_with_memory("Fuel", 512));
    w.item("port forward", port_forward_summary("tcp", 8080, 80));
    w.item("title with colon", title_with_colon("Memory"));
    w.item("title and value", title_and_value("Memory", "512 MB"));
    w.item("function key", function_key(5));

    w.section("platform words");
    let rest = platform(Platform::Android);
    w.block("android as a platform", &rest);
    w.into_text()
}

/// A library of the fake engine's under the target directory.
struct Rig {
    root: PathBuf,
    engine: Arc<FakeEngine>,
    core: Core,
}

impl Rig {
    /// A core that words everything for `platform`, whatever this host is.
    fn new(name: &str, platform: Platform) -> Self {
        let root = scratch(name);
        let engine = Arc::new(FakeEngine::new());
        let config = Config::for_host(
            HostProfile::for_platform(platform),
            &HostLayout::desktop(&root),
        );
        let core = Core::new(config, vec![engine.clone()], None).unwrap();
        Rig { root, engine, core }
    }

    fn create(&self, name: &str) -> String {
        let prom = self.root.join("prom.bin");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let op = self
            .core
            .create_machine(CreateRequest {
                name: name.into(),
                offering: "fake.1".into(),
                boot_prom: Some(prom),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
        op.result_machine().unwrap()
    }

    fn started(&self, name: &str) -> (Machine, Arc<FakeSession>) {
        let key = self.create(name);
        let machine = self.core.start_machine(&key).unwrap();
        let session = self.engine.session_in(Path::new(&key)).unwrap();
        (machine, session)
    }
}

/// How a fake machine is made to end.
type End = fn(&FakeSession);

const WAIT: Duration = Duration::from_secs(60);

fn how_it_ended(w: &mut Words, what: &str, machine: &Machine) {
    let v = machine.view();
    w.item(
        what,
        format!(
            "state={:?} reason={:?} note={:?} exit={:?}/{:?}/{:?} last_error={:?} problem={:?}",
            v.state,
            v.reason,
            v.note(),
            v.exit_code,
            v.exit_reason,
            v.exit_detail,
            v.last_error,
            v.problem
        ),
    );
}

/// Every network mode set and read back on a stopped machine, so what each one keeps
/// and the Bridged words of the rig's platform are guarded.
fn each_network(w: &mut Words, machine: &Machine) {
    for (mode, device, address) in [
        (NetworkMode::None, "", None),
        (NetworkMode::User, "", None),
        (NetworkMode::Private, "", None),
        (NetworkMode::Tap, "", None),
        (NetworkMode::Tap, "tap0", None),
        (NetworkMode::Tap, "tap0", Some("192.168.1.20/24")),
        (NetworkMode::Vmnet, "", None),
        (NetworkMode::Vmnet, "/var/run/socket_vmnet", None),
    ] {
        let label = format!("{mode:?} {device:?} {address:?}");
        w.item(
            &format!("network {label}"),
            machine
                .set_network(mode, device, address, None)
                .map(|r| r.lines),
        );
        w.item(
            &format!("settings under {label}"),
            machine.settings().map(|s| (s.network, s.shares)),
        );
    }
}

/// What a core over the fake engine says as machines are made, run, ended and edited.
fn core_words() -> String {
    let rig = Rig::new("core", Platform::Linux);
    let mut w = Words::default();
    w.section("making a machine");
    let prom = rig.root.join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let op = rig
        .core
        .create_machine(CreateRequest {
            name: "indy".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom.clone()),
            ..Default::default()
        })
        .unwrap();
    w.item("create title", op.title());
    assert_eq!(op.wait(Some(WAIT)), OperationState::Succeeded);
    w.item("create progress", op.progress());
    let key = op.result_machine().unwrap();
    for name in ["indy", "a/b", ""] {
        w.item(
            &format!("name problem {name:?}"),
            rig.core.machine_name_problem(name),
        );
    }
    let again = rig.core.create_machine(CreateRequest {
        name: "indy".into(),
        offering: "fake.1".into(),
        boot_prom: Some(prom),
        ..Default::default()
    });
    w.item("create again", again.err());
    let nothing = rig.core.create_machine(CreateRequest {
        name: "nofw".into(),
        offering: "fake.1".into(),
        ..Default::default()
    });
    w.item(
        "create without firmware",
        nothing.map(|o| o.wait(Some(WAIT))),
    );
    for (id, mac) in [
        ("", None),
        ("abc", None),
        ("99999", None),
        ("1", None),
        ("", Some("nonsense")),
    ] {
        w.item(
            &format!("identity preview {id:?} {mac:?}"),
            rig.core.preview_new_identity("fake.1", None, id, mac).ok(),
        );
    }

    w.section("the library");
    let summaries = rig.core.list_machines().unwrap();
    for s in &summaries {
        w.item("summary line", library_line(s, false));
        w.item("summary row", row(s, false));
        w.item("summary description", row_description(s, false));
        w.item("summary installing", library_line(s, true));
    }

    w.section("a stopped machine");
    let machine = rig.core.open_machine(&key).unwrap();
    how_it_ended(&mut w, "view", &machine);
    for (name, p) in DESKTOPS.into_iter().chain([("android", Platform::Android)]) {
        w.item(&format!("stage {name}"), machine.stage(p));
    }
    w.item(
        "diagnostics stopped",
        machine.diagnostics_report("Stopped", 0, 0),
    );

    w.section("settings");
    let settings = machine.settings().unwrap();
    w.item("settings", &settings);
    w.item("drive rows", machine.drive_rows().unwrap());
    let shared_dir = rig.root.join("shared");
    std::fs::create_dir_all(&shared_dir).unwrap();
    // A shared folder made under Shared, then read under each network.
    machine
        .set_network(NetworkMode::User, "", None, None)
        .unwrap();
    let share = |name: &str| Change::AddShare {
        name: name.into(),
        host_dir: shared_dir.clone(),
    };
    w.item(
        "add share",
        machine.apply_change(&share("irix")).map(|r| r.lines),
    );
    w.item(
        "add share twice",
        machine.apply_change(&share("irix")).err(),
    );
    w.item(
        "add share badly named",
        machine.apply_change(&share("two words")).err(),
    );
    each_network(&mut w, &machine);
    w.item(
        "add share under Bridged",
        machine.apply_change(&share("other")).map(|r| r.lines),
    );
    machine
        .set_network(NetworkMode::None, "", None, None)
        .unwrap();
    w.item(
        "add share under Off",
        machine.apply_change(&share("other")).map(|r| r.lines),
    );
    machine.set_network(NetworkMode::User, "", None, None).ok();
    w.item(
        "bad forward",
        machine
            .apply_change(&Change::RemoveForward("none".into()))
            .err(),
    );
    w.item(
        "bad memory",
        machine.apply_change(&Change::SetMemory(3)).err(),
    );

    w.section("install assistant on a machine");
    w.item("install releases", rig.core.install_releases(&key));
    w.item(
        "addon choices",
        rig.core.install_addon_choices(&key, "standard"),
    );
    w.item("install plan", rig.core.install_plan(&key));
    w.item("install guide", rig.core.install_guide(&key));
    w.item(
        "install restore pending",
        rig.core.install_restore_pending(&key),
    );

    w.section("a running machine");
    let (machine, session) = rig.started("running");
    how_it_ended(&mut w, "running", &machine);
    w.item("start title", machine.start().err());
    machine.control(Control::Pause).unwrap();
    how_it_ended(&mut w, "paused", &machine);
    machine.control(Control::Resume).unwrap();
    session.pause_for_problem(RunProblem::DiskWriteNoSpace);
    how_it_ended(&mut w, "disk full", &machine);
    w.item("settings while running", machine.settings().err());
    w.item(
        "edit while running",
        machine.apply_change(&Change::SetMemory(256)).err(),
    );
    let stop = machine.stop(StopKind::Clean).unwrap();
    w.item("stop title", stop.title());
    stop.wait(Some(WAIT));
    w.item("stop progress", stop.progress());
    how_it_ended(&mut w, "stopped clean", &machine);

    w.section("how machines end");
    let ends: [(&str, End); 5] = [
        ("guest shut down", |s| s.shut_down()),
        ("crash", |s| s.crash(3, "bus error")),
        ("crash without a word", |s| s.crash(3, "")),
        ("signal", |s| s.kill(9)),
        ("vanished", |s| s.vanish()),
    ];
    for (i, (what, end)) in ends.iter().enumerate() {
        let (machine, session) = rig.started(&format!("end{i}"));
        end(&session);
        how_it_ended(&mut w, what, &machine);
        w.item(
            &format!("{what} card"),
            machine_card(
                ShownState::Exited,
                machine.view().start_error.as_ref(),
                "fuel",
                Platform::Linux,
            ),
        );
    }
    let (machine, session) = rig.started("forced");
    machine.stop(StopKind::Force).unwrap().wait(Some(WAIT));
    session.kill(9);
    how_it_ended(&mut w, "force quit", &machine);

    let root = rig.root.display().to_string();
    // Diagnostics hides the home folder, so a library under it shows as ~ and a rest.
    let hidden = Redactor::here().apply(&root);
    neutral(&w.into_text(), &[root, hidden], |code| {
        std::io::Error::from_raw_os_error(code).to_string()
    })
}

/// `s` as `{:?}` writes it inside quotes.
fn escaped(s: &str) -> String {
    let quoted = format!("{s:?}");
    quoted[1..quoted.len() - 1].to_string()
}

/// Spells each of `roots`, plain or Debug-escaped, as `<library>` with `/` under it, and an
/// OS error (`os_text` gives the host's words for a code) as `<os error>`.
fn neutral(text: &str, roots: &[String], os_text: impl Fn(i32) -> String) -> String {
    let mut text = text.to_string();
    for depth in (0..=2).rev() {
        let at = |s: &str| (0..depth).fold(s.to_string(), |s, _| escaped(&s));
        let sep = at("\\");
        for root in roots {
            text = under_library(&text, &at(root), &sep);
        }
    }
    os_errors(&text, os_text)
}

/// Replaces `root` with `<library>` and the path after it, written with `sep` or `/`, with `/`.
fn under_library(text: &str, root: &str, sep: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(root) {
        out += &rest[..i];
        out += "<library>";
        rest = &rest[i + root.len()..];
        while let Some(c) = rest.chars().next() {
            if let Some(after) = rest.strip_prefix(sep) {
                out.push('/');
                rest = after;
            } else if c.is_alphanumeric() || "/._-".contains(c) {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            } else {
                break;
            }
        }
    }
    out + rest
}

/// Replaces each `<words> (os error N)`, where `os_text(N)` is those words, with
/// `<os error>`: Windows words the same failure, and may number it, differently.
fn os_errors(text: &str, os_text: impl Fn(i32) -> String) -> String {
    const MARK: &str = " (os error ";
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(MARK) {
        let tail = &rest[i + MARK.len()..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let end = i + MARK.len() + digits + 1;
        let whole = tail[..digits]
            .parse()
            .ok()
            .filter(|_| tail[digits..].starts_with(')'))
            .map(&os_text);
        match whole.and_then(|w| rest[..end].strip_suffix(w.as_str()).map(str::len)) {
            Some(start) => {
                out += &rest[..start];
                out += "<os error>";
                rest = &rest[end..];
            }
            None => {
                out += &rest[..i + MARK.len()];
                rest = &rest[i + MARK.len()..];
            }
        }
    }
    out + rest
}

/// The Bridged words and defaults of one desktop, which differ by platform.
fn network_words(p: Platform) -> String {
    let rig = Rig::new(&format!("network-{p:?}"), p);
    let key = rig.create("fuel");
    let machine = rig.core.open_machine(&key).unwrap();
    let mut w = Words::default();
    w.section("network");
    each_network(&mut w, &machine);
    w.into_text()
}

#[test]
fn desktop_words_are_unchanged() {
    let mut files = vec![
        ("shared.txt".to_string(), shared()),
        ("core.txt".to_string(), core_words()),
        ("android.txt".to_string(), android()),
    ];
    for (name, p) in DESKTOPS {
        files.push((format!("{name}.txt"), platform(p)));
        files.push((format!("network-{name}.txt"), network_words(p)));
    }
    snapshot::check(files);
}

#[test]
fn a_windows_root_is_neutral_in_debug_text() {
    let root = r"D:\a\sgi\core".to_string();
    let once = r#"host_dir: "D:\\a\\sgi\\core\\shared", text: "Folder: D:\\a\\sgi\\core\\indy\nLogs: none""#;
    let twice = r#"reason="in D:\\\\a\\\\sgi\\\\core\\\\nest\\n""#;
    let plain = "Folder: D:\\a\\sgi\\core\\indy\n";
    assert_eq!(
        neutral(once, std::slice::from_ref(&root), |_| String::new()),
        r#"host_dir: "<library>/shared", text: "Folder: <library>/indy\nLogs: none""#
    );
    assert_eq!(
        neutral(twice, std::slice::from_ref(&root), |_| String::new()),
        r#"reason="in <library>/nest\\n""#
    );
    assert_eq!(
        neutral(plain, std::slice::from_ref(&root), |_| String::new()),
        "Folder: <library>/indy\n"
    );
}

#[test]
fn a_unix_root_and_a_hidden_one_are_neutral() {
    let roots = ["/scratch/core".to_string(), "~/x/core".to_string()];
    let text = "\"/scratch/core/indy\" \"~/x/core/shared\\nnext\" /scratch/core2";
    assert_eq!(
        neutral(text, &roots, |_| String::new()),
        "\"<library>/indy\" \"<library>/shared\\nnext\" <library>2"
    );
}

/// The words an OS gives for error codes 2 and 3, which Windows and Unix word differently.
fn os_words(windows: bool, code: i32) -> String {
    let words = match (windows, code) {
        (true, 2) => "The system cannot find the file specified.",
        (true, 3) => "The system cannot find the path specified.",
        (false, 2) => "No such file or directory",
        _ => "Unknown error",
    };
    format!("{words} (os error {code})")
}

#[test]
fn os_error_words_are_neutral_on_every_platform() {
    for (windows, code) in [(true, 2), (true, 3), (false, 2)] {
        let text = format!("cannot read x: {}. Go on.", os_words(windows, code));
        assert_eq!(
            neutral(&text, &[], |c| os_words(windows, c)),
            "cannot read x: <os error>. Go on."
        );
    }
    // Words that are not the host's for that code stay, so a real change still fails.
    let other = "a: Something else (os error 2). Go on.";
    assert_eq!(neutral(other, &[], |c| os_words(false, c)), other);
}
