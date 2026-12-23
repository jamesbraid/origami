use super::*;
use crate::facade::{Config, Core, CreateRequest, OperationState};
use origami_engine::fake::FakeEngine;
use std::sync::Arc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

fn cd_request(file: &Path, target: u32) -> crate::DriveRequest {
    crate::DriveRequest {
        file: file.into(),
        kind: crate::DriveKind::Cdrom,
        bus: 0,
        target,
        overlay: false,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    }
}

/// Whether the core says a CD change must wait for the machine to stop.
fn blocked(machine: &Machine) -> bool {
    machine
        .cd_change()
        .unwrap()
        .problem
        .is_some_and(|p| p.kind == crate::facade::CdProblemKind::PowerOff)
}

#[test]
fn live_android_cd_replacement_owns_its_source_until_stop() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(FakeEngine::new());
    let mut config = Config::new(root.path());
    config.profile.media_copied_in = true;
    let core = Core::new(config, vec![engine.clone()], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let create = core
        .create_machine(CreateRequest {
            name: "cd".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(Some(WAIT)), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let first = root.path().join("first.iso");
    let next = root.path().join("next.iso");
    std::fs::write(&first, [1u8; 2048]).unwrap();
    std::fs::write(&next, [2u8; 2048]).unwrap();
    assert_eq!(
        machine
            .import_drive(cd_request(&first, 4), true)
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let interrupted = Path::new(&key).join("drives/.android-live-cd-4");
    std::fs::create_dir(&interrupted).unwrap();
    std::fs::write(interrupted.join("owner"), b"unrelated").unwrap();
    assert!(matches!(
        machine
            .change_media("cdrom4", Some(&next))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Failed(_)
    ));
    assert_eq!(
        std::fs::read(interrupted.join("owner")).unwrap(),
        b"unrelated"
    );
    std::fs::write(interrupted.join("owner"), b"origami-android-live").unwrap();
    assert!(!blocked(&machine));
    assert_eq!(
        machine
            .change_media("cdrom4", Some(&next))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let session = engine.session_in(Path::new(&key)).unwrap();
    let image = session.media_changes().last().unwrap().1.clone().unwrap();
    std::fs::remove_file(&next).unwrap();
    assert_eq!(std::fs::read(&image).unwrap(), [2u8; 2048]);
    std::fs::write(&next, [3u8; 2048]).unwrap();
    std::fs::create_dir(interrupted.join("b")).unwrap();
    std::fs::write(interrupted.join("b/owner"), b"origami-android-cd").unwrap();
    assert!(!blocked(&machine));
    std::fs::create_dir(interrupted.join("b")).unwrap();
    std::fs::write(interrupted.join("b/owner"), b"origami-android-cd-v1\n").unwrap();
    assert!(!blocked(&machine));
    assert_eq!(
        machine
            .change_media("cdrom4", Some(&next))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let second = session.media_changes().last().unwrap().1.clone().unwrap();
    assert!(!image.exists());
    assert!(second.is_file());
    machine.change_media("cdrom4", None).unwrap();
    assert!(!second.exists());
    assert_eq!(session.media_changes().last().unwrap().1, None);
    assert_eq!(machine.settings().unwrap().drives.len(), 1);
    assert_eq!(
        machine.stop(StopKind::Force).unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert!(!image.exists());
}

#[test]
fn stopped_android_cd_replacement_keeps_shared_old_copy_and_reclaims_unshared_copies() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(FakeEngine::new());
    let mut config = Config::new(root.path());
    config.profile.media_copied_in = true;
    let core = Core::new(config, vec![engine], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let create = core
        .create_machine(CreateRequest {
            name: "shared".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(Some(WAIT)), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let a = root.path().join("a.iso");
    let b = root.path().join("b.iso");
    let c = root.path().join("c.iso");
    for (path, byte) in [(&a, 1), (&b, 2), (&c, 3)] {
        std::fs::write(path, [byte; 2048]).unwrap();
    }
    assert_eq!(
        machine
            .import_drive(cd_request(&a, 4), true)
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let old = origami_machine::resolve(
        Path::new(&key),
        &machine.settings().unwrap().drives[0].image,
    );
    machine
        .apply_change(&Change::AttachDrive(crate::DriveRequest {
            file: old.clone(),
            kind: crate::DriveKind::Cdrom,
            bus: 0,
            target: 2,
            overlay: false,
            vendor: None,
            product: None,
            serial: None,
            vendor_specific: None,
        }))
        .unwrap();
    let interrupted = Path::new(&key).join("drives/.android-cd-4-replacement-a");
    std::fs::create_dir(&interrupted).unwrap();
    std::fs::write(interrupted.join("owner"), b"origami-android-cd").unwrap();
    let order = machine
        .settings()
        .unwrap()
        .drives
        .iter()
        .map(|d| d.name.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        machine
            .change_media("cdrom4", Some(&b))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert!(old.is_file());
    assert_eq!(
        machine
            .settings()
            .unwrap()
            .drives
            .iter()
            .map(|d| d.name.clone())
            .collect::<Vec<_>>(),
        order
    );
    let first_replacement = machine
        .settings()
        .unwrap()
        .drives
        .into_iter()
        .find(|d| d.target == 4)
        .unwrap()
        .image;
    let first_replacement = origami_machine::resolve(Path::new(&key), &first_replacement);
    assert_eq!(
        machine
            .change_media("cdrom4", Some(&c))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert!(!first_replacement.exists());
    assert!(old.exists());
    assert!(a.exists() && b.exists() && c.exists());
}

struct LostReply(Arc<origami_engine::fake::FakeSession>);

impl Session for LostReply {
    fn id(&self) -> origami_engine::MachineId {
        self.0.id()
    }
    fn display(&self) -> DisplayEndpoint {
        self.0.display()
    }
    fn consoles(&self) -> Vec<origami_engine::ConsoleInfo> {
        self.0.consoles()
    }
    fn open_console(&self, name: &str) -> origami_engine::Result<Box<dyn ConsoleIo>> {
        self.0.open_console(name)
    }
    fn control(&self, c: Control) -> origami_engine::Result<()> {
        self.0.control(c)
    }
    fn media(&self, drive: &str, image: Option<&Path>) -> origami_engine::Result<()> {
        self.0.media(drive, image)?;
        Err("the reply was lost".into())
    }
    fn screendump(&self, head: usize, path: &Path) -> origami_engine::Result<()> {
        self.0.screendump(head, path)
    }
    fn stop(&self, how: Stop) -> origami_engine::Result<()> {
        self.0.stop(how)
    }
    fn status(&self) -> origami_engine::Facts {
        self.0.status()
    }
}

#[test]
fn a_lost_live_cd_reply_retains_the_possible_medium_and_blocks_retries() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(FakeEngine::new());
    let mut config = Config::new(root.path());
    config.profile.media_copied_in = true;
    let core = Core::new(config, vec![engine.clone()], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let create = core
        .create_machine(CreateRequest {
            name: "lost-reply".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(Some(WAIT)), OperationState::Succeeded);
    let key = create.result_machine().unwrap();
    let machine = core.open_machine(&key).unwrap();
    let original = root.path().join("original.iso");
    let replacement = root.path().join("replacement.iso");
    std::fs::write(&original, [1u8; 2048]).unwrap();
    std::fs::write(&replacement, [2u8; 2048]).unwrap();
    assert_eq!(
        machine
            .import_drive(cd_request(&original, 4), true)
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert_eq!(
        machine.start().unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let session = engine.session_in(Path::new(&key)).unwrap();
    assert_eq!(
        machine
            .change_media("cdrom4", Some(&original))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Succeeded
    );
    let previous_medium = session.media_changes().last().unwrap().1.clone().unwrap();
    machine.inner.run.lock().unwrap().session = Some(Arc::new(LostReply(session.clone())));
    let result = machine
        .change_media("cdrom4", Some(&replacement))
        .unwrap()
        .unwrap();
    assert!(matches!(result.wait(Some(WAIT)), OperationState::Failed(_)));
    let possible_medium = session.media_changes().last().unwrap().1.clone().unwrap();
    assert!(possible_medium.is_file());
    assert!(previous_medium.is_file());
    assert!(blocked(&machine));
    assert!(matches!(
        machine
            .change_media("cdrom4", Some(&replacement))
            .unwrap()
            .unwrap()
            .wait(Some(WAIT)),
        OperationState::Failed(_)
    ));
    assert_eq!(session.media_changes().len(), 2);
    assert!(machine.change_media("cdrom4", None).is_err());
    std::fs::remove_file(Path::new(&key).join("drives/.android-live-cd-4/pending")).unwrap();
    assert!(blocked(&machine));
    assert!(machine.change_media("cdrom4", None).is_err());
    assert!(possible_medium.is_file());
    assert!(previous_medium.is_file());
    assert_eq!(
        machine.stop(StopKind::Force).unwrap().wait(Some(WAIT)),
        OperationState::Succeeded
    );
    assert!(!blocked(&machine));
    assert!(!possible_medium.exists());
    assert!(!previous_medium.exists());
    assert!(original.exists() && replacement.exists());
}

/// A child forked by another thread holds the lock's descriptor until it execs.
#[cfg(unix)]
#[test]
fn a_cd_slot_lock_is_released_while_a_forked_child_holds_its_descriptor() {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    let root = tempfile::tempdir().unwrap();
    let held = lock_android_cd(root.path(), 4).unwrap();
    let (mut forked, forked_tx) = std::io::pipe().unwrap();
    let (go_rx, mut go) = std::io::pipe().unwrap();
    let mut command = std::process::Command::new("true");
    // SAFETY: the hook only reads and writes pipes.
    unsafe {
        command.pre_exec(move || {
            (&forked_tx).write_all(b"x")?;
            (&go_rx).read_exact(&mut [0])
        });
    }
    let child = std::thread::spawn(move || command.status());
    forked.read_exact(&mut [0]).unwrap();
    drop(held);
    let again = lock_android_cd(root.path(), 4);
    go.write_all(b"x").unwrap();
    assert!(child.join().unwrap().unwrap().success());
    again.unwrap();
}

#[test]
fn the_cd_change_says_why_there_is_no_drive_and_why_to_wait() {
    let root = tempfile::tempdir().unwrap();
    let engine = Arc::new(FakeEngine::new());
    let mut config = Config::new(root.path());
    config.profile.media_copied_in = true;
    let core = Core::new(config, vec![engine], None).unwrap();
    let prom = root.path().join("prom.bin");
    std::fs::write(&prom, [0u8; 16]).unwrap();
    let create = core
        .create_machine(CreateRequest {
            name: "plain".into(),
            offering: "fake.1".into(),
            boot_prom: Some(prom),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(create.wait(Some(WAIT)), OperationState::Succeeded);
    let machine = core
        .open_machine(&create.result_machine().unwrap())
        .unwrap();
    let kind = |m: &Machine| m.cd_change().unwrap().problem.map(|p| p.kind);
    // With a free target a drive can be added.
    let open = machine.cd_change().unwrap();
    assert!(open.drive.is_none() && open.can_insert && !open.can_eject && open.problem.is_none());
    // With every target taken by disks it cannot.
    let disk = root.path().join("d.img");
    std::fs::write(&disk, vec![0u8; 1 << 20]).unwrap();
    for _ in 0..16 {
        let Some(target) = machine.settings().unwrap().cd_target else {
            break;
        };
        machine
            .apply_change(&Change::AttachDrive(crate::DriveRequest {
                file: disk.clone(),
                kind: crate::DriveKind::Disk,
                bus: 0,
                target,
                overlay: false,
                vendor: None,
                product: None,
                serial: None,
                vendor_specific: None,
            }))
            .unwrap();
    }
    let full = machine.cd_change().unwrap();
    assert!(full.target.is_none() && !full.can_insert);
    assert_eq!(kind(&machine), Some(crate::facade::CdProblemKind::NoDrive));
    // A change under way wins over every other answer.
    machine.inner.run.lock().unwrap().phase = Phase::Editing;
    assert_eq!(kind(&machine), Some(crate::facade::CdProblemKind::Busy));
    let busy = machine.cd_change().unwrap();
    assert!(!busy.can_insert && !busy.can_eject);
    assert_eq!(
        busy.problem.unwrap().message,
        AndroidError::WaitForTheCurrentCdChange.text()
    );
    // Some other long call: wait, but not "for the current CD change".
    {
        let mut run = machine.inner.run.lock().unwrap();
        run.phase = Phase::Idle;
        run.operation = Some(1);
    }
    let other = machine.cd_change().unwrap().problem.unwrap();
    assert_eq!(other.kind, crate::facade::CdProblemKind::Busy);
    assert_eq!(other.message, WAIT_FOR_THE_MACHINE);
}
