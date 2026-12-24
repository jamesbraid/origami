//! Settings through the control plane, against the fake engine.
#![cfg(feature = "fake")]

mod common;

use common::*;
use origami_ffi::*;

fn at(target: u32) -> OrigamiScsiAddress {
    OrigamiScsiAddress { bus: 0, target }
}

fn forward(name: &str) -> OrigamiForward {
    OrigamiForward {
        name: name.into(),
        protocol: "tcp".into(),
        host_port: 2222,
        guest_port: 22,
    }
}

#[test]
fn an_engine_is_offered_and_started_on_and_a_stand_in_named() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    machine.set_engine("fake".into()).unwrap();
    assert!(machine.set_engine("other".into()).is_err());
    let path = std::path::Path::new(&lab.key).join("machine.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let part = "\n[[part]]\nat = \"processor/0\"\nrevision = \"2.6\"\n";
    std::fs::write(&path, text + part).unwrap();

    let options = machine.engine_options(vec![]).unwrap();
    let [option] = &options[..] else {
        panic!("{options:?}");
    };
    assert!(option.engine == "fake" && option.current);
    assert_eq!(option.problems[0].part, "processor/0");
    assert!(machine.set_engine("fake".into()).is_err());
    let accepted = option.stand_ins_needed.clone();
    assert_eq!(accepted, ["processor/0"]);
    let options = machine.engine_options(accepted.clone()).unwrap();
    assert!(options[0].problems.is_empty());

    let start = |stand_ins| {
        let operation = machine.start_on(Some("fake".into()), stand_ins).unwrap();
        operation.wait(Some(20_000))
    };
    assert!(matches!(
        start(vec![]),
        OrigamiOperationState::Failed { .. }
    ));
    assert!(matches!(start(accepted), OrigamiOperationState::Succeeded));
    assert_eq!(machine.shipped().unwrap().kind, OrigamiShippedKind::Unknown);
}

#[test]
fn a_modules_page_is_changed_and_says_what_it_refuses() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    assert_eq!(machine.module_pane().unwrap(), None);

    let key = create(&lab.core, lab.root.path(), "rack", "fakerack.1");
    let machine = lab.core.open_machine(key).unwrap();
    let kind = machine.module_pane().unwrap().unwrap().kinds.remove(0);
    let mut entry = OrigamiModuleEntry {
        from: None,
        kind: kind.id.clone(),
        at: "001c07".into(),
        counts: String::new(),
    };
    assert!(!origami_module_complete(kind.clone(), entry.clone()));
    entry.counts = "1".into();
    assert!(origami_module_complete(kind, entry.clone()));
    let save = |entry| machine.change_modules(OrigamiModuleAction::Save { entry });
    let pane = save(entry.clone()).unwrap().unwrap();
    assert_eq!((pane.modules.len(), pane.cables.len()), (3, 2));

    (entry.from, entry.at) = (Some("001c07".into()), "001c04".into());
    let pane = save(entry).unwrap().unwrap();
    assert!(pane.modules[0].refused && !pane.modules[1].refused);
}

#[test]
fn every_change_kind_edits_the_stopped_machine() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    let share_dir = lab.root.path().join("shared");
    std::fs::create_dir(&share_dir).unwrap();
    let image = lab.root.path().join("disc.iso");
    std::fs::write(&image, [0u8; 512]).unwrap();
    machine
        .apply_change(OrigamiChange::SetMemory { mib: 256 })
        .unwrap();
    machine
        .apply_change(OrigamiChange::SetProcessor { cpus_per_node: 1 })
        .unwrap();
    machine
        .set_network(OrigamiNetworkMode::Private, String::new(), None, None)
        .unwrap();
    machine
        .apply_change(OrigamiChange::AddForward {
            forward: forward("ssh"),
        })
        .unwrap();
    machine
        .apply_change(OrigamiChange::AddShare {
            name: "src".into(),
            host_dir: share_dir.to_str().unwrap().into(),
        })
        .unwrap();
    let s = machine.settings().unwrap();
    assert_eq!(
        (s.memory_per_node_mib, s.network.mode),
        (256, OrigamiNetworkMode::Private)
    );
    assert_eq!((s.forwards.len(), s.shares.len()), (1, 1));
    machine
        .apply_change(OrigamiChange::RemoveForward { name: "ssh".into() })
        .unwrap();
    machine
        .apply_change(OrigamiChange::RemoveShare { name: "src".into() })
        .unwrap();
    machine
        .set_network(OrigamiNetworkMode::None, String::new(), None, None)
        .unwrap();
    let s = machine.settings().unwrap();
    assert_eq!(s.network.mode, OrigamiNetworkMode::None);
    assert!(s.forwards.is_empty() && s.shares.is_empty());
    // There is no change to attach with, so give the file a drive by hand.
    let append = |file: &str, drive: String| {
        let path = std::path::Path::new(&lab.key).join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            format!("{text}\n[[drive]]\nname = \"cdrom2\"\n{drive}\n"),
        )
        .unwrap();
    };
    append(
        "machine.toml",
        "type = \"cdrom\"\nbus = 0\ntarget = 2".into(),
    );
    append("host.toml", format!("image = {image:?}\nread_only = true"));
    assert_eq!(machine.settings().unwrap().drives.len(), 1);
    machine
        .apply_change(OrigamiChange::DetachDrive {
            name: "cdrom2".into(),
        })
        .unwrap();
    assert!(machine.settings().unwrap().drives.is_empty());
}

#[test]
fn the_console_line_is_listed_chosen_and_put_back() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    let s = machine.settings().unwrap();
    assert_eq!(s.console_port, "ttyS0");
    assert_eq!(s.console_ports.len(), 2);
    assert!(s.console_ports[0].is_default && !s.console_ports[1].is_default);
    machine
        .apply_change(OrigamiChange::SetConsole {
            port: Some("ttyS1".into()),
        })
        .unwrap();
    assert_eq!(machine.settings().unwrap().console_port, "ttyS1");
    machine
        .apply_change(OrigamiChange::SetConsole { port: None })
        .unwrap();
    assert_eq!(machine.settings().unwrap().console_port, "ttyS0");
}

#[test]
fn host_gpu_is_left_out_for_a_machine_on_an_engine_that_is_not_qemu() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    assert_eq!(machine.settings().unwrap().host_gpu, None);
    let error = machine
        .apply_change(OrigamiChange::SetHostGpu { on: true })
        .unwrap_err();
    assert!(
        error.to_string().contains("needs the QEMU engine"),
        "{error}"
    );
}

#[test]
fn a_running_machine_refuses_an_edit_with_busy() {
    let lab = Lab::new(None);
    let machine = lab.core.start_machine(lab.key.clone()).unwrap();
    let error = machine
        .apply_change(OrigamiChange::SetMemory { mib: 256 })
        .unwrap_err();
    assert!(matches!(error, CoreError::Busy { .. }), "{error}");
}

#[test]
fn another_library_root_lists_at_once_and_the_old_one_comes_back() {
    let lab = Lab::new(None);
    let other = tempfile::tempdir().unwrap();
    let names = |lab: &Lab| -> Vec<String> {
        lab.core
            .list_machines()
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect()
    };
    assert_eq!(names(&lab), ["m"]);
    lab.core
        .set_library_root(other.path().to_str().unwrap().into());
    assert_eq!(lab.core.library_root(), other.path().to_str().unwrap());
    assert!(names(&lab).is_empty());
    lab.core
        .set_library_root(lab.root.path().to_str().unwrap().into());
    assert_eq!(names(&lab), ["m"]);
}

#[test]
fn disks_are_imported_swapped_and_named() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    let image = lab.root.path().join("disc.iso");
    std::fs::write(&image, [0u8; 512]).unwrap();
    let path = image.to_str().unwrap().to_string();
    let check = lab.core.check_disk_image(path.clone(), None).unwrap();
    assert_eq!((check.bytes, check.used_by), (512, None));
    let op = machine
        .import_drive(path.clone(), OrigamiDriveKind::Disk, at(2), false, true)
        .unwrap();
    assert_eq!(op.wait(Some(WAIT_MS)), OrigamiOperationState::Succeeded);
    assert_eq!(op.fraction(), Some(1.0));
    let s = machine.settings().unwrap();
    assert_eq!(
        (s.drives.len(), s.disk_target, s.cd_target),
        (1, Some(at(1)), Some(at(4)))
    );
    assert_eq!(machine.drive_os("disk2".into()).unwrap(), None);
    machine
        .apply_change(OrigamiChange::AttachDrive {
            path,
            kind: OrigamiDriveKind::Cdrom,
            target: at(4),
            overlay: false,
        })
        .unwrap();
    let cd = machine.cd_change().unwrap();
    assert_eq!(cd.drive.as_deref(), Some("cdrom4"));
    assert!(cd.can_insert && cd.can_eject && cd.problem.is_none());
    // A desktop host uses the file in place, so there is no copy to wait for.
    assert!(machine
        .change_media("cdrom4".into(), None)
        .unwrap()
        .is_none());
    assert_eq!(machine.settings().unwrap().drives.len(), 1);
    let none = machine.cd_change().unwrap();
    assert_eq!((none.drive, none.target), (None, Some(at(4))));
}

#[test]
fn a_bridged_network_is_set_by_the_core_and_returns_advice_to_copy() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    let set = |mode, device: &str, subnet: Option<&str>| {
        machine.set_network(mode, device.into(), None, subnet.map(Into::into))
    };
    set(OrigamiNetworkMode::Tap, "tap0", None).unwrap();
    let n = machine.settings().unwrap().network;
    assert_eq!(
        (n.mode, n.device.as_str()),
        (OrigamiNetworkMode::Tap, "tap0")
    );
    let lines = set(OrigamiNetworkMode::User, "", Some("10.42.0.0/24")).unwrap();
    let advice = lines
        .iter()
        .find(|l| l.kind == OrigamiLineKind::Advice)
        .unwrap();
    assert!(advice.shown.is_some());
    assert_eq!(
        advice.copy.as_deref(),
        Some("rm /var/adm/proclaim.lease_info* /etc/resolv.conf")
    );
    let bad = lab
        .core
        .preview_new_identity("fake.1".into(), None, "x".into(), None)
        .unwrap();
    assert_eq!(
        bad.problem.as_deref(),
        Some("Choose a number from 1 to 2999.")
    );
}

#[test]
fn a_share_carries_its_mount_commands_and_names_are_checked() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    let dir = lab.root.path().join("shared");
    std::fs::create_dir(&dir).unwrap();
    let name = origami_suggest_share_name(dir.to_str().unwrap().into());
    assert_eq!(name, "shared");
    machine
        .apply_change(OrigamiChange::AddShare {
            name,
            host_dir: dir.to_str().unwrap().into(),
        })
        .unwrap();
    let share = machine.settings().unwrap().shares.remove(0);
    assert_eq!(
        share.mount_lines,
        [
            "mkdir -p /mnt/shared",
            "mount 10.98.0.4:/shared /mnt/shared"
        ]
    );
    assert!(share.mount_problem.is_none() && !share.needs_address);
    assert!(origami_check_share_name("a/b".into()).is_err());
}

#[cfg(target_os = "android")]
#[test]
fn interruption_receipt_survives_a_read_through_ffi() {
    let lab = Lab::new(None);
    let machine = lab.core.open_machine(lab.key.clone()).unwrap();
    assert!(machine.interruption().unwrap().is_none());
    let dir = std::path::Path::new(&lab.key);
    let lock = ::origami_machine::control::lock_for_edit(dir, "testing").unwrap();
    ::origami_machine::control::write(
        dir,
        &::origami_machine::control::Record {
            name: "old".into(),
            control_socket: Some(dir.join("socket")),
            ..Default::default()
        },
    )
    .unwrap();
    drop(lock);
    let receipt = machine.interruption().unwrap().unwrap();
    assert!(receipt.detail.contains("interrupted"));
    assert_eq!(
        machine.interruption().unwrap().unwrap().detail,
        receipt.detail
    );
}

#[test]
fn opening_a_core_for_a_host_uses_its_platform_profile() {
    use origami_ffi::{OrigamiHostSetup, OrigamiPlatform};
    let root = tempfile::tempdir().unwrap();
    for platform in [
        OrigamiPlatform::Linux,
        OrigamiPlatform::Macos,
        OrigamiPlatform::Windows,
    ] {
        let core = OrigamiCore::open(
            OrigamiHostSetup {
                platform,
                library_root: root.path().to_string_lossy().into_owned(),
                installed: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(core.library_root(), root.path().to_string_lossy());
    }
}
