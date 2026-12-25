//! Which engine runs a machine, and moving one between two fake engines.

use origami_core::facade;
use origami_core::{create_product, engine_options, put_on_engine};
use origami_core::{EngineOption, MachineSpec, ProductRequest};
use origami_engine::fake::FakeEngine;
use origami_engine::{Description, Engine, EngineStores};
use origami_machine::describe::Firmware;
use origami_machine::settings::PropertyUse;
use origami_machine::{read_machine, write_machine, Build, Drive, MachineFile, MachineInit, Part};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

struct Fixture {
    root: tempfile::TempDir,
    fake: FakeEngine,
    other: FakeEngine,
    dir: PathBuf,
}

/// A machine of the fake engine, and another engine `change` sets apart.
fn fixture(change: impl FnOnce(&mut Description)) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let fake = FakeEngine::new();
    let dir = root.path().join("machine");
    let prom = root.path().join("prom.bin");
    fs::write(&prom, b"prom").unwrap();
    let init = MachineInit {
        stores: &EngineStores(&fake),
        boot_prom: &prom,
        io_prom: None,
    };
    let machines = fake.describe().unwrap();
    let build = &machines.builds[0];
    origami_machine::create_configured(&dir, build, &init, None, None, vec![], Default::default())
        .unwrap();
    Fixture {
        root,
        fake,
        other: FakeEngine::second("other", change),
        dir,
    }
}

/// Give the other engine's machine a store the fake's lacks.
fn extra_store(machines: &mut Description) {
    let stores = &mut machines.builds[0].stores;
    let mut extra = stores[0].clone();
    extra.name = "extra0".into();
    stores.push(extra);
}

impl Fixture {
    fn engines(&self) -> [&dyn Engine; 2] {
        [&self.fake, &self.other]
    }

    fn edit(&self, change: impl FnOnce(&mut MachineFile)) {
        let mut file = read_machine(&self.dir).unwrap();
        change(&mut file);
        write_machine(&self.dir, &file).unwrap();
    }

    fn other_option(&self) -> EngineOption {
        let options = engine_options(&self.engines(), &self.dir, &[]).unwrap();
        assert!(options[0].remembered && !options[1].remembered);
        options.into_iter().nth(1).unwrap()
    }

    fn refused(&self, wanted: Option<&str>, stand_ins: &[String]) -> String {
        let chosen = put_on_engine(&self.engines(), &self.dir, wanted, stand_ins);
        chosen.err().unwrap().to_string()
    }

    /// The one problem the other engine has with the machine.
    fn problem(&self) -> (String, String) {
        let problems = self.other_option().problems;
        assert_eq!(problems.len(), 1, "{problems:?}");
        (problems[0].part.clone(), problems[0].message.clone())
    }

    fn current(&self) -> String {
        read_machine(&self.dir).unwrap().engine.id
    }

    fn disk(&self, image: &str) -> Drive {
        serde_json::from_value(serde_json::json!({
            "name": "system", "type": "disk", "image": image, "bus": 0, "target": 1,
        }))
        .unwrap()
    }
}

#[test]
fn a_switch_adds_the_missing_stores_and_undoes_itself_unless_kept() {
    let f = fixture(extra_store);
    let flash = f.dir.join("state/flash0.raw");
    fs::write(&flash, [7; 4096]).unwrap();
    f.edit(|file| {
        file.engine.private.insert("mine".into(), true.into());
    });
    let notes = f.other_option().differences;
    assert!(notes.iter().any(|d| d.part == "store/extra0"), "{notes:?}");
    assert!(!f.dir.join("state/extra0.raw").exists());

    let chosen = put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap();
    assert_eq!((chosen.engine, f.current().as_str()), (1, "other"));
    assert_eq!(fs::read(&flash).unwrap(), [7; 4096]);
    assert_eq!(
        fs::metadata(f.dir.join("state/extra0.raw")).unwrap().len(),
        256
    );
    assert!(!f.dir.join("state.engine").exists());
    drop(chosen);
    assert_eq!(f.current(), "fake");

    let mut chosen = put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap();
    chosen.keep();
    drop(chosen);
    let engine = read_machine(&f.dir).unwrap().engine;
    assert_eq!(engine.id, "other");
    assert!(engine.private.is_empty());
    assert_eq!(engine.others["fake"]["mine"], true.into());
}

#[test]
fn a_store_the_machine_lost_or_of_another_size_stops_a_switch() {
    let f = fixture(|machines| machines.builds[0].stores[1].size = 8192);
    let (part, message) = f.problem();
    assert_eq!(part, "store/flash0");
    assert!(
        message.contains("is 4096 bytes, and other needs 8192"),
        "{message}"
    );

    let f = fixture(|_| ());
    fs::remove_file(f.dir.join("state/nvram0.raw")).unwrap();
    let (part, message) = f.problem();
    assert_eq!(part, "store/nvram0");
    assert!(message.contains("missing machine state"), "{message}");
}

#[test]
fn a_drive_the_other_engine_cannot_see_whole_stops_a_switch() {
    let f = fixture(|_| ());
    let image = f.root.path().join("disk.img");
    fs::write(&image, [0; 512]).unwrap();
    f.edit(|file| file.drive.push(f.disk(image.to_str().unwrap())));
    assert_eq!(f.other_option().problems, []);

    let overlay = origami_machine::sha256_hex(b"0:1");
    let overlay = f.dir.join("state/fake-overlays").join(overlay);
    fs::create_dir_all(&overlay).unwrap();
    let (part, message) = f.problem();
    assert_eq!(part, "drive/system");
    assert!(
        message.contains("fake holds what the guest wrote"),
        "{message}"
    );
    // Only a Unix host can read that folder.
    let folds = f.other_option().drives_to_fold();
    assert_eq!(!folds.is_empty(), cfg!(unix), "{message}");
    let said = message.ends_with("cannot copy it on this system");
    assert_eq!(said, cfg!(windows), "{message}");
    fs::remove_dir_all(overlay).unwrap();

    let qcow2 = f.root.path().join("disk.qcow2");
    fs::rename(&image, &qcow2).unwrap();
    assert!(f.problem().1.contains("missing drive image"));
    f.edit(|file| file.drive[0].image = qcow2.to_str().unwrap().into());
    assert!(f
        .problem()
        .1
        .contains("cannot read the qcow2 image of system"));
}

/// A qcow2 of two 64 KiB clusters over the raw `base`, with a second one of `N`s.
#[cfg(unix)]
fn qcow2_over(base: &std::path::Path) -> Vec<u8> {
    let base = base.to_str().unwrap().as_bytes();
    let mut image = vec![0; 3 << 16];
    image[..4].copy_from_slice(b"QFI\xfb");
    for (at, value) in [(4, 2), (12, 80), (16, base.len() as u32), (20, 16)] {
        image[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }
    for (at, value) in [(28, 2 << 16), (36, 1), (44, 4096)] {
        image[at..at + 4].copy_from_slice(&u32::to_be_bytes(value));
    }
    image[80..80 + base.len()].copy_from_slice(base);
    image[4096..4104].copy_from_slice(&(1u64 << 16).to_be_bytes());
    image[(1 << 16) + 8..(1 << 16) + 16].copy_from_slice(&(2u64 << 16).to_be_bytes());
    image[2 << 16..].fill(b'N');
    image
}

/// A machine whose engine keeps what the guest wrote in an overlay over `disk.img`.
#[cfg(unix)]
fn with_overlay() -> (Fixture, PathBuf, PathBuf) {
    let f = fixture(|_| ());
    let image = f.root.path().join("disk.img");
    fs::write(&image, [b'B'; 2 << 16]).unwrap();
    f.edit(|file| {
        let mut drive = f.disk(image.to_str().unwrap());
        drive.overlay = true;
        drive.vendor = Some("SGI".into());
        drive.product = Some("ST39103LC".into());
        drive.serial = Some("LS123".into());
        drive.vendor_specific = Some("SGI-1".into());
        file.drive.push(drive);
    });
    let slot = origami_machine::sha256_hex(b"0:1");
    let overlay = f.dir.join("state/fake-overlays").join(slot);
    fs::create_dir_all(&overlay).unwrap();
    let base = origami_machine::protected_media::BaseIdentity::read(&image).unwrap();
    fs::write(
        overlay.join("base.json"),
        serde_json::to_vec(&base).unwrap(),
    )
    .unwrap();
    fs::write(overlay.join("disk.qcow2"), qcow2_over(&base.path)).unwrap();
    (f, image, overlay)
}

#[cfg(unix)]
fn fold(f: &Fixture) -> origami_machine::Result<origami_core::Report> {
    let fold = origami_core::Change::FoldDrive("system".into());
    origami_core::apply_change(&f.fake, &f.dir, &fold)
}

#[cfg(unix)]
#[test]
fn a_folded_disk_goes_to_the_other_engine_with_the_guests_writes() {
    let (f, image, overlay) = with_overlay();
    let (_, message) = f.problem();
    assert!(!message.contains("origami drive fold"), "{message}");
    assert_eq!(f.other_option().drives_to_fold(), ["system"]);

    let mut wanted = read_machine(&f.dir).unwrap().drive.remove(0);
    wanted.image = "drives/system-folded.raw".into();
    wanted.overlay = false;
    fold(&f).unwrap();
    let drive = read_machine(&f.dir).unwrap().drive.remove(0);
    assert_eq!(drive, wanted);
    let both = [[b'B'; 1 << 16], [b'N'; 1 << 16]].concat();
    assert!(fs::read(f.dir.join(&drive.image)).unwrap() == both);
    assert!(fs::read(image).unwrap() == [b'B'; 2 << 16]);
    assert!(!overlay.exists());
    assert_eq!(f.other_option().problems, []);
}

/// Two disks with overlays, in a library the apps' core has open.
#[cfg(unix)]
fn two_overlays() -> (Fixture, PathBuf, facade::Core, facade::Machine) {
    let (f, _, _) = with_overlay();
    let image = f.root.path().join("second.img");
    fs::write(&image, [b'B'; 2 << 16]).unwrap();
    f.edit(|file| {
        let mut drive = f.disk(image.to_str().unwrap());
        (drive.name, drive.target, drive.overlay) = ("second".into(), 2, true);
        file.drive.push(drive);
    });
    let slot = origami_machine::sha256_hex(b"0:2");
    let overlay = f.dir.join("state/fake-overlays").join(slot);
    fs::create_dir_all(&overlay).unwrap();
    let base = origami_machine::protected_media::BaseIdentity::read(&image).unwrap();
    let identity = serde_json::to_vec(&base).unwrap();
    fs::write(overlay.join("base.json"), identity).unwrap();
    fs::write(overlay.join("disk.qcow2"), qcow2_over(&base.path)).unwrap();
    let engines: Vec<Arc<dyn Engine>> = vec![
        Arc::new(FakeEngine::new()),
        Arc::new(FakeEngine::second("other", |_| ())),
    ];
    let config = facade::Config::new(f.root.path());
    let core = facade::Core::new(config, engines, None).unwrap();
    let machine = core.open_machine(f.dir.to_str().unwrap()).unwrap();
    (f, overlay, core, machine)
}

#[cfg(unix)]
#[test]
fn disks_are_all_copied_before_a_move_or_none_is() {
    let wait = Some(std::time::Duration::from_secs(20));
    let (f, overlay, core, machine) = two_overlays();
    let before = read_machine(&f.dir).unwrap();
    let rows = machine.engine_rows().unwrap();
    assert!(rows[0].selectable && !rows[1].selectable);
    let titles: Vec<_> = rows[1].drives.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, ["System disk", "Disk 2"]);
    let drives: Vec<_> = rows[1].drives.iter().map(|d| d.id.clone()).collect();

    // The second cannot be read.
    let good = fs::read(overlay.join("disk.qcow2")).unwrap();
    fs::write(overlay.join("disk.qcow2"), b"broken").unwrap();
    let failed = machine.fold_and_move("other", &drives).unwrap().wait(wait);
    let facade::OperationState::Failed(error) = failed else {
        panic!("{failed:?}");
    };
    assert!(error.message.starts_with("No disk was changed"), "{error}");
    let shown = machine.view().start_error.unwrap();
    assert_eq!(shown.kind, facade::ErrorKind::NotMoved);

    // The first is copied and the second, a large one, is not yet.
    let mut large = good.clone();
    large[24..32].copy_from_slice(&(64u64 << 30).to_be_bytes());
    large[36..40].copy_from_slice(&128u32.to_be_bytes());
    fs::write(overlay.join("disk.qcow2"), large).unwrap();
    let moving = machine.fold_and_move("other", &drives).unwrap();
    assert!(machine.start().is_err(), "the machine is taken throughout");
    while !moving.progress().starts_with("Disk 2") {
        assert!(!moving.state().is_finished(), "{:?}", moving.state());
        std::thread::yield_now();
    }
    assert!(moving.fraction().unwrap() >= 0.5);
    assert_eq!(core.copying(), ["machine"]);
    core.stop_copying();
    assert_eq!(moving.state(), facade::OperationState::Cancelled);
    assert!(core.copying().is_empty());
    assert_eq!(machine.view().start_error, None);
    assert!(read_machine(&f.dir).unwrap() == before);
    let left = fs::read_dir(f.dir.join("drives")).unwrap();
    assert_eq!(left.count(), 0);

    fs::write(overlay.join("disk.qcow2"), good).unwrap();
    let moved = machine.fold_and_move("other", &drives).unwrap().wait(wait);
    assert_eq!(moved, facade::OperationState::Succeeded);
    let file = read_machine(&f.dir).unwrap();
    assert_eq!(file.engine.id, "other");
    let both = [[b'B'; 1 << 16], [b'N'; 1 << 16]].concat();
    for drive in &file.drive {
        assert!(fs::read(f.dir.join(&drive.image)).unwrap() == both);
    }
}

#[cfg(unix)]
#[test]
fn a_start_refuses_a_machine_that_changed_since_it_was_read() {
    use origami_core::Change;
    let wait = Some(std::time::Duration::from_secs(20));
    let changes = [
        Change::FoldDrive("system".into()),
        Change::DetachDrive("system".into()),
    ];
    for change in changes {
        let (f, _, _) = with_overlay();
        let before = read_machine(&f.dir).unwrap();
        let engine = Arc::new(FakeEngine::new());
        let dir = f.dir.clone();
        engine.set_launch_hook(Arc::new(move || {
            // Nothing is left to change at the second start.
            let _ = origami_core::apply_change(&FakeEngine::new(), &dir, &change);
        }));
        let config = facade::Config::new(f.root.path());
        let core = facade::Core::new(config, vec![engine], None).unwrap();
        let machine = core.open_machine(f.dir.to_str().unwrap()).unwrap();
        let ended = machine.start().unwrap().wait(wait);
        let facade::OperationState::Failed(error) = ended else {
            panic!("{ended:?}");
        };
        assert!(
            error.message.contains("changed while it was starting"),
            "{error}"
        );
        assert!(read_machine(&f.dir).unwrap() != before);
        let again = machine.start().unwrap().wait(wait);
        assert_eq!(again, facade::OperationState::Succeeded);
    }
}

#[cfg(unix)]
#[test]
fn a_cancel_after_the_last_block_is_refused_or_leaves_the_disks() {
    let wait = Some(std::time::Duration::from_secs(20));
    let (mut accepted, mut late) = (0, 0);
    for _ in 0..20 {
        let (f, _, _core, machine) = two_overlays();
        let before = read_machine(&f.dir).unwrap();
        let drives = ["system".to_string(), "second".to_string()];
        let moving = machine.fold_and_move("other", &drives).unwrap();
        while moving.fraction() != Some(1.0) && !moving.state().is_finished() {
            std::hint::spin_loop();
        }
        let cancelled = moving.cancel();
        let ended = moving.wait(wait);
        let after = read_machine(&f.dir).unwrap();
        if cancelled {
            assert_eq!(ended, facade::OperationState::Cancelled);
            assert!(after == before, "the disks were switched");
            assert_eq!(fs::read_dir(f.dir.join("drives")).unwrap().count(), 0);
            accepted += 1;
        } else {
            assert_eq!(ended, facade::OperationState::Succeeded);
            assert_eq!(after.engine.id, "other");
            late += 1;
        }
    }
    eprintln!("{accepted} cancelled, {late} too late");
}

#[cfg(unix)]
#[test]
fn disks_copied_for_a_move_that_is_then_refused_are_in_use() {
    let (f, _, _core, machine) = two_overlays();
    f.edit(|file| {
        file.part.push(Part {
            at: "processor/0".into(),
            revision: Some("9.9".into()),
            ..Default::default()
        })
    });
    let drives = ["system".to_string(), "second".to_string()];
    let moving = machine.fold_and_move("other", &drives).unwrap();
    let ended = moving.wait(Some(std::time::Duration::from_secs(20)));
    let facade::OperationState::Failed(error) = ended else {
        panic!("{ended:?}");
    };
    let said = "The machine now uses the copies of System disk, Disk 2, but it stays on ";
    assert!(error.message.starts_with(said), "{error}");
    let file = read_machine(&f.dir).unwrap();
    assert_eq!(file.engine.id, "fake");
    let both = [[b'B'; 1 << 16], [b'N'; 1 << 16]].concat();
    for drive in &file.drive {
        assert!(!drive.overlay);
        assert!(fs::read(f.dir.join(&drive.image)).unwrap() == both);
    }
    assert!(machine.view().start_error.is_some());
}

#[cfg(unix)]
#[test]
fn a_fold_cut_short_is_finished_or_made_again() {
    let (f, _, overlay) = with_overlay();
    let folded = f.dir.join("drives/system-folded.raw");
    fs::write(overlay.join("folded"), "drives/system-folded.raw").unwrap();
    fs::write(&folded, b"never used").unwrap();
    fold(&f).unwrap();
    assert_eq!(fs::metadata(&folded).unwrap().len(), 2 << 16);

    // The disk was full when the first run noted the image.
    let (f, _, overlay) = with_overlay();
    fs::write(overlay.join("folded"), "").unwrap();
    fold(&f).unwrap();
    assert!(!overlay.exists());

    // The machine has its new image, and the overlay was not removed yet.
    let folded = f.dir.join("drives/system-folded.raw");
    fs::create_dir_all(&overlay).unwrap();
    fs::write(overlay.join("folded"), "drives/system-folded.raw").unwrap();
    fold(&f).unwrap();
    assert_eq!(fs::metadata(&folded).unwrap().len(), 2 << 16);
    assert!(!overlay.exists());
}

/// A machine with what an iris of the user's own wrote to its disk: the image, and
/// the writes and the sectors they are for.
#[cfg(unix)]
fn with_external_writes() -> (Fixture, [PathBuf; 3]) {
    let f = fixture(|_| ());
    let image = f.root.path().join("disk.raw");
    fs::write(&image, [b'B'; 3 * 512]).unwrap();
    f.edit(|file| {
        let mut drive = f.disk(image.to_str().unwrap());
        drive.overlay = true;
        file.drive.push(drive);
    });
    let link = f.dir.join("state/disks/disk-1.raw");
    let overlay = link.with_extension("raw.overlay");
    let listed = link.with_extension("raw.overlay.dirty");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&image, &link).unwrap();
    fs::write(&overlay, [b'N'; 2 * 512]).unwrap();
    fs::write(&listed, [1u64, 1].map(u64::to_le_bytes).concat()).unwrap();
    (f, [image, overlay, listed])
}

/// The engine the machine is on does not see them, and gets them without a move.
#[cfg(unix)]
#[test]
fn the_disks_are_copied_for_the_engine_the_machine_is_on() {
    let (f, [_, overlay, _]) = with_external_writes();
    let engines: Vec<Arc<dyn Engine>> = vec![Arc::new(FakeEngine::new())];
    let config = facade::Config::new(f.root.path());
    let core = facade::Core::new(config, engines, None).unwrap();
    let machine = core.open_machine(f.dir.to_str().unwrap()).unwrap();
    let row = machine.engine_rows().unwrap().remove(0);
    assert!(row.current && row.selectable);
    assert_eq!(row.copy_label, "Copy the disks…");
    let drives: Vec<_> = row.drives.into_iter().map(|drive| drive.id).collect();
    assert_eq!(drives, ["system"]);
    let copy = || {
        let copying = machine.fold_and_move("fake", &drives).unwrap();
        copying.wait(Some(std::time::Duration::from_secs(20)))
    };

    // A failed copy is no failed move, which the machine's page would report.
    let unfinished = overlay.with_extension("overlay.new");
    fs::write(&unfinished, b"").unwrap();
    let failed = copy();
    let facade::OperationState::Failed(error) = failed else {
        panic!("{failed:?}");
    };
    assert!(
        error.message.starts_with("No disk was changed: "),
        "{error}"
    );
    assert_eq!(machine.view().start_error, None);

    fs::remove_file(unfinished).unwrap();
    assert_eq!(copy(), facade::OperationState::Succeeded);
    assert_eq!(f.current(), "fake");
    let row = machine.engine_rows().unwrap().remove(0);
    assert!(row.drives.is_empty() && row.notes.is_empty(), "{row:?}");
    let image = read_machine(&f.dir).unwrap().drive.remove(0).image;
    assert_eq!(fs::read(f.dir.join(image)).unwrap()[512..1024], [b'N'; 512]);
}

#[cfg(unix)]
#[test]
fn what_an_iris_of_the_users_own_wrote_is_folded_too() {
    let (f, [image, overlay, listed]) = with_external_writes();
    let link = f.dir.join("state/disks/disk-1.raw");

    let options = engine_options(&f.engines(), &f.dir, &[]).unwrap();
    let said = "An iris of your own (--iris) holds what the guest wrote";
    assert!(options[0].differences[0].message.starts_with(said));
    assert!(options[1].problems[0].message.starts_with(said));

    // The iris built into Origami does not see them either; that iris itself does.
    let iris = FakeEngine::second("iris", |_| ());
    let engines: [&dyn Engine; 2] = [&f.fake, &iris];
    let to_iris = || put_on_engine(&engines, &f.dir, Some("iris"), &[]);
    let option = engine_options(&engines, &f.dir, &[]).unwrap().remove(1);
    assert_eq!(option.drives_to_fold(), ["system"]);
    let refused = to_iris().err().unwrap().to_string();
    assert!(refused.contains(said), "{refused}");
    origami_core::check_guest_writes(&engines, &f.dir, "iris").unwrap();
    // Nor do they keep a machine on it after a start that failed.
    let aside = overlay.with_extension("aside");
    fs::rename(&overlay, &aside).unwrap();
    let chosen = to_iris().unwrap();
    assert_eq!(f.current(), "iris");
    fs::rename(&aside, &overlay).unwrap();
    drop(chosen);
    assert_eq!(f.current(), "fake");

    // iris would put them over any image the drive has.
    let other = f.root.path().join("other.raw");
    fs::write(&other, [b'X'; 3 * 512]).unwrap();
    let use_image = |image: &PathBuf| {
        f.edit(|file| file.drive[0].image = image.to_str().unwrap().into());
    };
    use_image(&other);
    let error = fold(&f).unwrap_err().to_string();
    assert!(error.contains("holds writes to"), "{error}");
    use_image(&image);

    fold(&f).unwrap();
    let file = read_machine(&f.dir).unwrap();
    let folded = fs::read(f.dir.join(&file.drive[0].image)).unwrap();
    assert!(folded == [[b'B'; 512], [b'N'; 512], [b'B'; 512]].concat());
    assert!(fs::read(&image).unwrap() == [b'B'; 3 * 512]);
    assert!(!overlay.exists() && !listed.exists() && !link.is_symlink());
    assert_eq!(f.other_option().problems, []);
}

/// A machine with a raw disk, what an iris wrote to it and the record of the image.
#[cfg(unix)]
fn with_iris_writes() -> (Fixture, PathBuf) {
    let f = fixture(|_| ());
    fs::create_dir_all(f.dir.join("drives")).unwrap();
    let image = f.dir.join("drives/disk.raw");
    fs::write(&image, [b'B'; 2 * 512]).unwrap();
    f.edit(|file| {
        let mut drive = f.disk("drives/disk.raw");
        drive.overlay = true;
        file.drive.push(drive);
    });
    let writes = f.dir.join("state/disks/disk-1.raw.overlay");
    let record = f.dir.join("state/disks/disk-1.raw.base");
    fs::create_dir_all(&record).unwrap();
    let base = origami_machine::protected_media::BaseIdentity::read(&image).unwrap();
    let base = serde_json::to_vec(&base).unwrap();
    fs::write(record.join("base.json"), base).unwrap();
    fs::write(&writes, [b'N'; 2 * 512]).unwrap();
    let list = [1u64, 1].map(u64::to_le_bytes).concat();
    fs::write(writes.with_extension("overlay.dirty"), list).unwrap();
    (f, writes)
}

#[cfg(unix)]
#[test]
fn a_fold_goes_by_the_record_of_the_image_iris_wrote_to() {
    let (f, writes) = with_iris_writes();
    let record = f.dir.join("state/disks/disk-1.raw.base");
    let copy = |name: &str| {
        let dir = f.root.path().join(name);
        origami_core::clone_machine(&f.fake, &f.dir, &dir, true).unwrap();
        dir
    };
    let fold_in = |dir: &PathBuf| {
        let fold = origami_core::Change::FoldDrive("system".into());
        origami_core::apply_change(&f.fake, dir, &fold)
    };
    let folded = |dir: &PathBuf| {
        fold_in(dir).unwrap();
        let file = read_machine(dir).unwrap();
        fs::read(dir.join(&file.drive[0].image)).unwrap()
    };
    let both = [[b'B'; 512], [b'N'; 512]].concat();
    assert!(folded(&copy("same")) == both);

    // The drive has another image now, and a copy has no link to say so.
    fs::write(f.dir.join("drives/other.raw"), [b'X'; 2 * 512]).unwrap();
    f.edit(|file| file.drive[0].image = "drives/other.raw".into());
    for dir in [&f.dir, &copy("other")] {
        let error = fold_in(dir).unwrap_err().to_string();
        assert!(error.contains("holds writes to"), "{error}");
    }
    // Nor does one that an iris wrote before Origami kept a record.
    let kept = f.root.path().join("record");
    fs::rename(&record, &kept).unwrap();
    let error = fold_in(&copy("unknown")).unwrap_err().to_string();
    assert!(error.contains("does not say which image"), "{error}");
    assert!(writes.exists());

    // A folded disk leaves no record of an image that may go.
    fs::rename(&kept, &record).unwrap();
    f.edit(|file| file.drive[0].image = "drives/disk.raw".into());
    assert!(folded(&f.dir) == both);
    assert!(!writes.exists() && !record.exists());
    fs::remove_file(f.dir.join("drives/disk.raw")).unwrap();
    copy("after");
}

/// A build without iris has no engine that reports them.
#[cfg(unix)]
#[test]
fn iriss_writes_are_seen_where_no_engine_is_iris() {
    let (f, _) = with_iris_writes();
    let said = "An iris of your own (--iris) holds what the guest wrote";
    let options = engine_options(&f.engines(), &f.dir, &[]).unwrap();
    assert!(options[0].differences[0].message.starts_with(said));
    assert!(options[1].problems[0].message.starts_with(said));
}

/// The image was renamed, with another extension.
#[cfg(unix)]
#[test]
fn iriss_writes_are_seen_whatever_the_image_is_called() {
    let (f, writes) = with_iris_writes();
    let drives = f.dir.join("drives");
    fs::rename(drives.join("disk.raw"), drives.join("disk.img")).unwrap();
    f.edit(|file| file.drive[0].image = "drives/disk.img".into());
    let said = "An iris of your own (--iris) holds what the guest wrote";
    assert!(f.problem().1.starts_with(said));
    let error = fold(&f).unwrap_err().to_string();
    assert!(error.contains("disk.raw"), "{error}");
    assert!(writes.exists());
    // No iris puts them over a disk that has no overlay.
    f.edit(|file| file.drive[0].overlay = false);
    assert_eq!(f.other_option().problems, []);
}

#[cfg(unix)]
#[test]
fn a_fold_refuses_writes_to_another_image() {
    let (f, image, overlay) = with_overlay();
    fs::write(&image, [b'X'; 2 << 16]).unwrap();
    let error = fold(&f).unwrap_err().to_string();
    assert!(error.contains("as it was when they were made"), "{error}");
    assert!(overlay.join("disk.qcow2").exists());
    let drives = fs::read_dir(f.dir.join("drives")).unwrap();
    assert_eq!(drives.count(), 0);
}

#[test]
fn a_refusal_names_an_engine_that_can_run_the_machine() {
    let f = fixture(|machines| machines.machines.retain(|m| m.name != "fake"));
    let error = f.refused(Some("other"), &[]);
    assert!(
        error.starts_with("other cannot run it: other has no fake"),
        "{error}"
    );
    assert!(error.ends_with("\nfake can run it"), "{error}");
    let error = f.refused(Some("third"), &[]);
    assert!(error.contains("it has fake, other"), "{error}");
    assert_eq!(f.current(), "fake");
}

#[test]
fn a_machine_whose_engine_is_missing_stays_where_it_is() {
    let f = fixture(|_| ());
    f.edit(|file| file.engine.switch("gone"));
    let options = engine_options(&f.engines(), &f.dir, &[]).unwrap();
    assert!(options.iter().all(|option| !option.problems.is_empty()));
    for wanted in [None, Some("fake")] {
        let error = f.refused(wanted, &[]);
        assert!(error.contains("last ran on gone"), "{error}");
    }
    assert_eq!(f.current(), "gone");

    // One that has run nowhere goes to the first that can run it.
    f.edit(|file| file.engine.switch(""));
    let chosen = put_on_engine(&f.engines(), &f.dir, None, &[]).unwrap();
    assert_eq!((chosen.engine, f.current().as_str()), (0, "fake"));
}

/// Take the processor `id` too, which `selects` says is not the default.
fn take_processor(machines: &mut Description, id: &str, selects: bool) {
    let processors = &mut machines.machines[0].processors;
    let mut own = processors[0].clone();
    own.id = id.into();
    own.default = !selects;
    processors[0].default = selects;
    processors.push(own);
    let mut build = machines.builds[0].clone();
    build.processor.id = id.into();
    build.selects_processor = selects;
    machines.builds[0].selects_processor = !selects;
    machines.builds.push(build);
}

/// Fit another processor by default, and still take the fake's.
fn another_default_processor(machines: &mut Description) {
    take_processor(machines, "other-cpu", false);
}

#[test]
fn a_switch_keeps_the_processor_the_machine_had() {
    let f = fixture(another_default_processor);
    let named = read_machine(&f.dir).unwrap().machine.processor;
    assert_eq!(named.as_deref(), Some("fake-cpu"));

    // An earlier Origami left the default out.
    f.edit(|file| file.machine.processor = None);
    assert_eq!(f.other_option().differences, []);
    let mut chosen = put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap();
    chosen.keep();
    assert_eq!(read_machine(&f.dir).unwrap().machine.processor, named);

    let f = fixture(|machines| {
        another_default_processor(machines);
        machines.machines[0].processors.remove(0);
        machines
            .builds
            .retain(|build| build.processor.id == "other-cpu");
    });
    f.edit(|file| file.machine.processor = None);
    let (part, message) = f.problem();
    assert_eq!(part, "processor");
    assert!(message.contains("fake-cpu"), "{message}");

    // One they both have is named.
    let mut f = fixture(|machines| {
        machines.machines[0].processors[0].id = "shared-cpu".into();
        machines.builds[0].processor.id = "shared-cpu".into();
    });
    f.fake = FakeEngine::second("fake", |machines| {
        take_processor(machines, "shared-cpu", true);
    });
    let message = f.problem().1;
    assert!(message.contains("both have shared-cpu"), "{message}");
}

/// Only the fake takes `password-clear-input`, which goes with it when the
/// machine leaves and comes back with it.
#[test]
fn a_setting_only_one_engine_takes_stays_with_that_engine() {
    let jumper = || {
        let taken = serde_json::json!({"name": "password-clear-input"});
        serde_json::from_value(taken).unwrap()
    };
    let mut f = fixture(|_| ());
    f.fake = FakeEngine::second("fake", |machines| {
        let kind = serde_json::json!({"name": "password-clear-input", "kind": "text"});
        machines.properties = vec![serde_json::from_value(kind).unwrap()];
        machines.builds[0].settings.push(jumper());
    });
    let inputs = || read_machine(&f.dir).unwrap().machine.inputs;
    f.edit(|file| {
        let inputs = &mut file.machine.inputs;
        inputs.insert("password-clear-input".into(), "1".into());
    });

    let option = f.other_option();
    assert_eq!(option.problems, []);
    let said = &option.differences[0].message;
    assert!(said.contains("password-clear-input=1"), "{said}");

    let mut chosen = put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap();
    assert!(inputs().is_empty());
    chosen.keep();
    let mut chosen = put_on_engine(&f.engines(), &f.dir, Some("fake"), &[]).unwrap();
    assert_eq!(inputs()["password-clear-input"], "1");
    chosen.keep();
    assert!(read_machine(&f.dir).unwrap().engine.private.is_empty());

    // A start that fails puts it back, and a name neither knows is refused.
    drop(put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap());
    assert_eq!(inputs()["password-clear-input"], "1");
    f.edit(|file| {
        file.machine.inputs.insert("typo".into(), "1".into());
    });
    assert!(f.problem().1.contains("typo"));
}

#[test]
fn a_failed_start_leaves_the_machine_with_what_the_guest_wrote() {
    let f = fixture(|_| ());
    let image = f.root.path().join("disk.img");
    fs::write(&image, [0; 512]).unwrap();
    f.edit(|file| file.drive.push(f.disk(image.to_str().unwrap())));
    let chosen = put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap();
    let overlay = origami_machine::sha256_hex(b"0:1");
    fs::create_dir_all(f.dir.join("state/other-overlays").join(overlay)).unwrap();
    drop(chosen);
    assert_eq!(f.current(), "other");

    // It had those before this start, which wrote nothing.
    f.edit(|file| file.engine.switch("fake"));
    drop(put_on_engine(&f.engines(), &f.dir, Some("other"), &[]).unwrap());
    assert_eq!(f.current(), "fake");

    // Put on the first by hand, it says what it does not see.
    f.edit(|file| file.engine.switch("fake"));
    let chosen = put_on_engine(&f.engines(), &f.dir, None, &[]).unwrap();
    let said = &chosen.differences[0].message;
    assert!(said.contains("other holds what the guest wrote"), "{said}");
}

#[test]
fn a_recorded_part_needs_a_stand_in_and_a_serial_does_not() {
    let f = fixture(|_| ());
    f.edit(|file| {
        file.part.push(Part {
            at: "processor/0".into(),
            revision: Some("2.6".into()),
            serial: Some("ABC123".into()),
            ..Default::default()
        });
    });
    let error = f.refused(None, &[]);
    assert!(error.contains("processor 0 with revision 2.6"), "{error}");
    let options = |f: &Fixture| engine_options(&f.engines(), &f.dir, &[]).unwrap();
    assert_eq!(options(&f)[0].stand_ins_needed(), ["processor/0"]);
    let stand_ins = ["processor/0".to_string()];
    let chosen = put_on_engine(&f.engines(), &f.dir, None, &stand_ins).unwrap();
    let parts: Vec<_> = chosen.differences.iter().map(|d| d.part.as_str()).collect();
    assert_eq!(parts, ["processor/0", "processor/0"]);
    let error = f.refused(None, &["memory/0".into()]);
    assert!(error.contains("needs no stand-in"), "{error}");

    // A stand-in would not make up for a store of the wrong size.
    fs::write(f.dir.join("state/flash0.raw"), [0; 8]).unwrap();
    assert!(options(&f)[0].stand_ins_needed().is_empty());
}

#[test]
fn a_new_machine_goes_to_the_first_engine_that_can_build_it() {
    let f = fixture(|machines| {
        machines.builds[0].cpus_per_node = vec![2];
    });
    let create = |name: &str, processors| {
        let mut spec = MachineSpec::new(f.root.path().join(name), "");
        spec.firmware.boot_prom = Some(f.root.path().join("prom.bin"));
        let request = ProductRequest {
            product: "fake".into(),
            processors,
            ..Default::default()
        };
        create_product(&f.engines(), &spec, &request)?;
        origami_machine::read_machine(&spec.dir)
    };
    assert_eq!(create("one", None).unwrap().engine.id, "fake");
    let two = create("two", Some(vec![2])).unwrap();
    assert_eq!((&*two.engine.id, two.machine.nodes), ("other", vec![2]));
    let error = create("three", Some(vec![3])).unwrap_err().to_string();
    assert!(
        error.contains("fake cannot build it") && error.contains("\nother cannot build it"),
        "{error}"
    );
}

fn rare_prom() -> Firmware {
    let prom = serde_json::json!({"name": "boot-prom", "kind": "rare-prom", "required": true});
    serde_json::from_value(prom).unwrap()
}

fn required(name: &str) -> PropertyUse {
    serde_json::from_value(serde_json::json!({"name": name, "required": true})).unwrap()
}

#[test]
fn an_unknown_product_lists_what_each_known_one_needs() {
    let f = fixture(|machines| {
        let mut change = |name: &str, change: fn(&mut Build)| {
            let build = machines.builds.iter_mut().find(|b| b.product == name);
            change(build.unwrap());
        };
        change("fake", |t| {
            t.firmware.push(rare_prom());
            t.settings.push(required("rom-code"));
        });
        change("origin200", |t| {
            t.settings.push(required("l1-type-code"));
        });
    });
    let request = ProductRequest {
        product: "cray".into(),
        ..Default::default()
    };
    let spec = MachineSpec::new(f.root.path().join("cray"), "");
    let ask = |engines: &[&dyn Engine]| {
        let error = create_product(engines, &spec, &request).unwrap_err();
        error.to_string()
    };
    let error = ask(&[&f.other]);
    for product in [
        "fake (needs --prom and --set rom-code)",
        "origin200 (needs --set l1-type-code)",
    ] {
        assert!(error.contains(product), "{error}");
    }
    assert!(!ask(&f.engines()).contains('('));
}
