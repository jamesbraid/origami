//! The redesign's words and cards through the control plane.
#![cfg(feature = "fake")]

mod common;

use common::*;
use origami_ffi::*;

#[test]
fn state_words_cards_and_alerts_come_from_the_core() {
    let lab = Lab::new(None);
    let summary = lab.core.list_machines().unwrap().remove(0);
    assert_eq!(
        origami_state_label(OrigamiShownState::Saving).word,
        "Saving"
    );
    let row = origami_row(summary.clone(), false);
    assert_eq!(
        (row.state, row.word.as_str()),
        (OrigamiShownState::Stopped, "Stopped")
    );
    assert_eq!(row.line.tone, OrigamiTone::None);
    assert!(row.description.starts_with(&summary.name));
    // A stopped machine is not installing, whatever the guide says.
    assert_eq!(origami_row(summary, true).line.text, row.line.text);
    let no_picture = origami_library_line_for(OrigamiShownState::NoPicture, "Fuel".into());
    assert_eq!(
        (no_picture.text.as_str(), no_picture.tone),
        ("No picture", OrigamiTone::Critical)
    );

    let error = OrigamiErrorInfo {
        kind: OrigamiErrorKind::Invalid,
        message: "Fuel has no disk.".into(),
        detail: Some("drive 1".into()),
        fix: OrigamiErrorFix::ChooseDisk,
    };
    let card = origami_machine_card(
        OrigamiShownState::Stopped,
        Some(error),
        "Fuel".into(),
        OrigamiPlatform::Linux,
    )
    .unwrap();
    assert_eq!(card.title, "Fuel couldn't start");
    assert_eq!(card.actions[0].kind, OrigamiActionKind::ChooseDisk);

    let alert = origami_alert(
        OrigamiAlertKind::Remove {
            name: "Fuel".into(),
            disk_left: vec![],
        },
        OrigamiPlatform::Windows,
    );
    assert_eq!(alert.title, "Delete Fuel?");
    assert_eq!(alert.buttons[0].role, OrigamiButtonRole::Cancel);
    let detach = origami_alert(
        OrigamiAlertKind::DetachDrive {
            name: "Disk 2".into(),
        },
        OrigamiPlatform::Linux,
    );
    assert_eq!(detach.title, "Detach Disk 2?");
    assert_eq!(detach.buttons[1].role, OrigamiButtonRole::Destructive);
    let stand_ins = origami_alert(
        OrigamiAlertKind::StandIns {
            engine: "Iris".into(),
            parts: vec!["processor 0".into()],
            moves: true,
        },
        OrigamiPlatform::Linux,
    );
    assert!(stand_ins.body.contains("it moves to Iris and stays there"));
    assert_eq!(
        origami_toast(OrigamiToastKind::DiscEjected, OrigamiPlatform::Macos).text,
        "Disc ejected"
    );
    assert_eq!(
        origami_command_tooltip("machine.start".into(), OrigamiPlatform::Macos).as_deref(),
        Some("Start the machine (⌘R)")
    );
    assert_eq!(
        origami_shortcut_groups(OrigamiPlatform::Linux)[0].items[0].keys,
        "Ctrl+Alt"
    );
}

#[test]
fn a_running_machine_has_a_status_bar_and_is_not_removed() {
    let lab = Lab::new(None);
    let machine = lab.core.start_machine(lab.key.clone()).unwrap();
    assert_eq!(machine.shown_state(false), OrigamiShownState::Running);
    let bar = machine
        .status_bar(false, true, OrigamiPlatform::Windows)
        .unwrap();
    assert_eq!(
        bar.pointer.as_deref(),
        Some("Captured, press Ctrl+Alt to release")
    );
    assert!(matches!(
        lab.core.remove_machine(lab.key.clone()),
        Err(CoreError::Busy { .. })
    ));
}

#[test]
fn a_stage_names_its_toggle_and_the_console_panel_is_worded_by_platform() {
    let lab = Lab::new(None);
    let machine = lab.core.start_machine(lab.key.clone()).unwrap();
    // The fake machine has a head and prints on the console, so it starts there.
    let stage = machine.stage(OrigamiPlatform::Macos);
    assert_eq!(stage.surface, OrigamiSurface::Console);
    assert!(stage.has_screen);
    assert_eq!(
        (stage.toggle.as_str(), stage.tooltip.as_str()),
        ("Show Screen", "Show the screen (⌥⌘C)")
    );
    machine.set_console_use(true, false, false, false);
    machine.console_keyed();
    machine.show_surface(OrigamiSurface::Console);
    assert_eq!(
        origami_console_panel_title(false, OrigamiPlatform::Macos),
        "Show Console Panel"
    );
    assert_eq!(
        origami_console_panel_title(true, OrigamiPlatform::Linux),
        "Hide console panel"
    );
}

#[test]
fn a_drop_is_classified() {
    let lab = Lab::new(None);
    let iso = lab.root.path().join("disc.iso");
    std::fs::write(&iso, [0u8; 16]).unwrap();
    let kind = origami_classify_drop(iso.to_str().unwrap().into());
    assert_eq!(kind, OrigamiDropKind::CdImage);
    assert_eq!(origami_drop_caption(kind).as_deref(), Some("Change CD"));
    assert_eq!(
        origami_disk_options(true)[0].choice,
        OrigamiDiskChoice::Ready
    );
}

#[test]
fn any_error_reads_as_message_detail_and_fix() {
    let lab = Lab::new(None);
    let error = lab
        .core
        .open_machine("no-such-machine".into())
        .err()
        .unwrap();
    let info = origami_error_info(error);
    assert_eq!(info.kind, OrigamiErrorKind::NotFound);
    assert!(info.message.contains("no-such-machine"));
    assert_eq!(info.fix, OrigamiErrorFix::None);
}

#[test]
fn the_console_marks_a_guide_step_seen() {
    let lab = Lab::new(None);
    let machine = lab.core.start_machine(lab.key.clone()).unwrap();
    let step = |confirm: &str| OrigamiGuideStep {
        send: None,
        title: "Open the command monitor".into(),
        watch: None,
        typed: vec![],
        note: None,
        confirm: Some(confirm.into()),
    };
    assert_eq!(machine.guide_seen(vec![step("Option? ")]), 0);
    lab.core
        .fake_say(lab.key.clone(), "Option? ".into())
        .unwrap();
    for _ in 0..500 {
        if machine.guide_seen(vec![step("Option? ")]) == 1 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the prompt was never seen");
}

#[test]
fn a_fixture_machine_is_removed_without_the_real_trash() {
    let lab = Lab::new(None);
    let plan = lab.core.remove_plan(lab.key.clone()).unwrap();
    assert!(plan.disk_left.is_empty() && std::path::Path::new(&lab.key).exists());
    let removed = lab.core.remove_machine(lab.key.clone()).unwrap();
    assert_eq!(removed.name, plan.name);
    assert!(lab.core.list_machines().unwrap().is_empty());
    assert!(lab
        .core
        .fake_trashed()
        .iter()
        .any(|p| p.ends_with(&removed.name)));
}

#[test]
fn the_apps_ask_the_core_for_the_words_they_wrote_themselves() {
    let flow = OrigamiInstallFlow::new(None);
    assert_eq!(flow.continue_reason(false), None);
    assert_eq!(flow.check_status(), None);
    assert_eq!(
        origami_ui_string(OrigamiUiString::SelectAMachineFirst),
        "Select a machine first."
    );
    assert_eq!(
        origami_capture_hint(OrigamiPlatform::Macos),
        "Mouse captured. Press ⌃⌥ to release."
    );
    assert_eq!(
        origami_power_off_progress("Fuel".into(), false),
        "Powering off Fuel…"
    );
    assert_eq!(
        origami_show_in_label(OrigamiPlatform::Windows),
        "Show in Explorer"
    );
    let failed = origami_alert(
        OrigamiAlertKind::PowerOffFailed {
            names: vec!["Fuel".into()],
        },
        OrigamiPlatform::Linux,
    );
    assert_eq!(failed.buttons[1].role, OrigamiButtonRole::Destructive);
    let toast = origami_toast(
        OrigamiToastKind::PictureSize { name: "Fit".into() },
        OrigamiPlatform::Linux,
    );
    assert_eq!(toast.text, "Picture size: Fit");
    let close = origami_alert(
        OrigamiAlertKind::CloseWindow { name: "a".into() },
        OrigamiPlatform::Linux,
    );
    assert_eq!(close.title, "Close a's window?");
    assert_eq!(close.buttons[1].label, "Power off");
    assert_eq!(
        origami_row_description_for(
            OrigamiShownState::NoPicture,
            "fuel".into(),
            "Fuel".into(),
            None
        ),
        "fuel, Fuel, No picture"
    );
    let cancel = origami_ui_string(OrigamiUiString::CancelStart);
    assert_eq!(cancel, "Cancel start");
}

/// Each enum's variants through its FFI mirror, with the text its export gives.
macro_rules! every_word_reaches {
    ($($core:ident, $ffi:ident, $export:ident;)*) => {
        $(for core in origami_core::facade::$core::ALL {
            let id = $ffi::from(*core);
            assert_eq!($export(id), core.text(), "{core:?}");
        })*
    };
}

#[test]
fn every_shared_word_reaches_the_apps_with_its_core_text() {
    every_word_reaches! {
        UiString, OrigamiUiString, origami_ui_string;
    }
}

#[cfg(target_os = "android")]
#[test]
fn every_android_word_reaches_the_app_with_its_core_text() {
    every_word_reaches! {
        AndroidError, OrigamiAndroidError, origami_android_error;
        LibraryLabel, OrigamiLibraryLabel, origami_library_label;
        GuestLabel, OrigamiGuestLabel, origami_guest_label;
        SettingsLabel, OrigamiSettingsLabel, origami_settings_label;
        TransferLabel, OrigamiTransferLabel, origami_transfer_label;
        DiagnosticsLabel, OrigamiDiagnosticsLabel, origami_diagnostics_label;
        AlertText, OrigamiAlertText, origami_alert_text;
    }
    for core in origami_core::facade::KeyName::ALL {
        let id = OrigamiKeyName::from(*core);
        assert_eq!(origami_key_cap(id), core.cap(), "{core:?}");
        assert_eq!(origami_key_spoken(id), core.spoken(), "{core:?}");
    }
}

#[cfg(target_os = "android")]
#[test]
fn the_filled_in_words_come_through_with_no_placeholder() {
    assert_eq!(origami_exported("Fuel".into()), "Exported Fuel");
    assert_eq!(origami_machines_running(3), "3 machines running");
    assert_eq!(origami_mib(512), "512 MiB");
    assert_eq!(
        origami_port_forward_summary("tcp".into(), 8080, 80),
        "TCP 8080 → 80"
    );
    assert_eq!(origami_function_key(5), "F5");
    assert!(!origami_requires_local_prom("iris".into()));
    assert!(!origami_requires_local_prom("qemu".into()));
}

#[test]
fn the_command_table_is_readable_without_a_core() {
    let fit = |t: &[OrigamiCommand]| t.iter().find(|c| c.id == "view.fit").unwrap().title.clone();
    assert_eq!(
        fit(&origami_command_table(OrigamiPlatform::Macos)),
        "Fit to window"
    );
    // The tests run on Linux, so the opened core words the table as the Linux one.
    let lab = Lab::new(None);
    let from_core: Vec<_> = lab.core.commands().into_iter().map(|c| c.title).collect();
    let table: Vec<_> = origami_command_table(OrigamiPlatform::Linux)
        .into_iter()
        .map(|c| c.title)
        .collect();
    assert_eq!(table, from_core);
}
