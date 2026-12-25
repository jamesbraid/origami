//! The operations against the fake engine: edits are all-or-nothing under
//! the edit lock, and what they say is data that survives a round trip.

use origami_core::{
    apply_change, apply_changes, open, validate, Change, DriveKind, DriveRequest, Kind,
    ModuleChange, ModuleEdit, Report,
};
use origami_engine::fake::{FakeEngine, ID};
use origami_engine::{
    Description, Engine, EngineInfo, EngineStores, LaunchPlan, Report as Findings, Session, Wake,
    Wiring,
};
use origami_machine::dir::MachineDir;
use origami_machine::model::{EngineChoice, Machine};
use origami_machine::stores::FirmwareSet;
use origami_machine::{control, Build, MachineInit, Module, PortForward, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The fake engine, which also says whether the machine's edit lock was
/// held each time it was asked to validate. A machine file does not name its
/// engine yet, so validation tells the fake the machine is its own.
#[derive(Default)]
struct Probe {
    fake: FakeEngine,
    locked: AtomicUsize,
    unlocked: AtomicUsize,
}

impl Engine for Probe {
    fn info(&self) -> EngineInfo {
        self.fake.info()
    }
    fn describe(&self) -> Result<Arc<Description>> {
        self.fake.describe()
    }
    fn firmware(&self, o: &Build, boot: Option<&Path>, io: Option<&Path>) -> Result<FirmwareSet> {
        self.fake.firmware(o, boot, io)
    }
    fn validate(&self, m: &Machine, dir: &MachineDir) -> Findings {
        let counter = if control::is_locked(dir.path()).unwrap() {
            &self.locked
        } else {
            &self.unlocked
        };
        counter.fetch_add(1, Ordering::SeqCst);
        let mut m = m.clone();
        m.engine = EngineChoice {
            id: ID.into(),
            ..Default::default()
        };
        self.fake.validate(&m, dir)
    }
    fn prepare_stores(&self, o: &Build, proms: &FirmwareSet, state: &Path) -> Result<()> {
        self.fake.prepare_stores(o, proms, state)
    }
    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        self.fake.create_disk(stem, size_mib)
    }
    fn plan(&self, m: &Machine, dir: &MachineDir, w: &Wiring) -> Result<LaunchPlan> {
        self.fake.plan(m, dir, w)
    }
    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>> {
        self.fake.launch(plan, wake)
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    engine: Probe,
    dir: PathBuf,
    image: PathBuf,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let engine = Probe::default();
    let prom = root.path().join("prom.bin");
    fs::write(&prom, vec![0; 1024]).unwrap();
    let machines = engine.describe().unwrap();
    let offering = &machines.builds[0];
    let dir = root.path().join("machine");
    origami_machine::create_configured(
        &dir,
        offering,
        &MachineInit {
            stores: &EngineStores(&engine),
            boot_prom: &prom,
            io_prom: None,
        },
        None,
        None,
        vec![],
        BTreeMap::new(),
    )
    .unwrap();
    let image = root.path().join("extra.img");
    fs::write(&image, vec![0; 512]).unwrap();
    Fixture {
        dir: canonical(&dir),
        image,
        engine,
        _root: root,
    }
}

fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap()
}

/// Every file under `dir` with its bytes.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.file_name().is_some_and(|name| name != "machine.lock") {
                // Windows cannot read the lock file a held lock covers.
                out.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, &mut out);
    // The edit lock file is a marker, not machine state.
    out
}

fn attach(image: &Path, target: u32) -> Change {
    Change::AttachDrive(DriveRequest {
        file: image.into(),
        kind: DriveKind::Disk,
        bus: 0,
        target,
        overlay: false,
        vendor: None,
        product: None,
        serial: None,
        vendor_specific: None,
    })
}

#[test]
fn a_failing_second_step_leaves_the_machine_byte_identical() {
    let f = fixture();
    let before = snapshot(&f.dir);
    // The first step is fine; the fake machine has no SCSI target 9.
    let error = apply_changes(
        &f.engine,
        &f.dir,
        &[attach(&f.image, 2), attach(&f.image, 9)],
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("unsupported SCSI target 9"),
        "{error}"
    );
    assert_eq!(snapshot(&f.dir), before);
    // The same first step alone is applied.
    apply_change(&f.engine, &f.dir, &attach(&f.image, 2)).unwrap();
    assert_ne!(snapshot(&f.dir), before);
    assert_eq!(open(&f.engine, &f.dir).unwrap().file.drive.len(), 1);
}

#[test]
fn a_disk_made_before_a_failing_step_is_removed() {
    let f = fixture();
    let before = snapshot(&f.dir);
    let error = apply_changes(
        &f.engine,
        &f.dir,
        &[
            Change::CreateDisk { size_mib: 1 },
            Change::DetachDrive("nope".into()),
        ],
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("expected one drive named nope"),
        "{error}"
    );
    assert!(!f.dir.join("drives/system.raw").exists());
    assert_eq!(snapshot(&f.dir), before);
}

#[test]
fn a_batch_is_one_write_and_reports_each_step() {
    let f = fixture();
    let report = apply_changes(
        &f.engine,
        &f.dir,
        &[
            Change::CreateDisk { size_mib: 1 },
            Change::AddForward(PortForward {
                name: "web".into(),
                protocol: "tcp".into(),
                host_port: 8080,
                guest_port: 80,
            }),
        ],
    )
    .unwrap();
    let lines: Vec<_> = report.of(Kind::Result).collect();
    assert!(lines[0].starts_with("created "), "{lines:?}");
    assert_eq!(lines[1], "forward added: web");
    let file = open(&f.engine, &f.dir).unwrap().file;
    assert_eq!(file.drive[0].name, "system");
    assert_eq!(file.network.forward[0].name, "web");
    assert!(!f.dir.join("machine.toml.new").exists());
}

#[test]
fn attaching_an_image_gives_it_to_the_drive_that_came_without_one() {
    let f = fixture();
    apply_change(&f.engine, &f.dir, &attach(&f.image, 2)).unwrap();
    apply_change(&f.engine, &f.dir, &attach(&f.image, 3)).unwrap();
    let mut file = origami_machine::read_machine(&f.dir).unwrap();
    file.drive[0].name = "mine".into();
    file.drive[0].serial = Some("S1".into());
    for drive in &mut file.drive {
        drive.image.clear();
    }
    origami_machine::write_machine(&f.dir, &file).unwrap();
    apply_change(&f.engine, &f.dir, &attach(&f.image, 2)).unwrap();
    let drives = origami_machine::read_machine(&f.dir).unwrap().drive;
    assert_eq!(drives.len(), 2);
    assert_eq!(
        (drives[0].name.as_str(), drives[0].serial.as_deref()),
        ("mine", Some("S1"))
    );
    assert!(!drives[0].image.is_empty() && drives[1].image.is_empty());
}

#[test]
fn the_edit_lock_is_held_while_an_edit_validates_and_released_after() {
    let f = fixture();
    apply_change(&f.engine, &f.dir, &attach(&f.image, 2)).unwrap();
    assert!(f.engine.locked.load(Ordering::SeqCst) > 0);
    assert_eq!(f.engine.unlocked.load(Ordering::SeqCst), 0);
    assert!(!control::is_locked(&f.dir).unwrap());
}

#[test]
fn a_held_lock_refuses_the_edit_and_changes_nothing() {
    let f = fixture();
    let before = snapshot(&f.dir);
    let _running = control::lock_for_edit(&f.dir, "running").unwrap();
    let error = apply_change(&f.engine, &f.dir, &attach(&f.image, 2)).unwrap_err();
    assert_eq!(error.to_string(), "stop the machine before changing drives");
    assert_eq!(snapshot(&f.dir), before);
}

#[test]
fn validate_reports_the_verdict_as_a_result_line() {
    let f = fixture();
    let report = validate(&f.engine, &f.dir).unwrap();
    let result: Vec<_> = report.of(Kind::Result).collect();
    assert_eq!(result.len(), 1);
    assert!(result[0].starts_with("valid: fake (1 CPU"), "{result:?}");
    // What the engine would refuse to run is not valid.
    let image = f.image.with_extension("qcow2");
    fs::copy(&f.image, &image).unwrap();
    apply_change(&f.engine, &f.dir, &attach(&f.image, 2)).unwrap();
    let mut file = origami_machine::read_machine(&f.dir).unwrap();
    file.drive[0].image = image.to_str().unwrap().into();
    origami_machine::write_machine(&f.dir, &file).unwrap();
    let error = validate(&f.engine, &f.dir).unwrap_err().to_string();
    assert!(error.contains("cannot read the qcow2 image"), "{error}");
}

#[test]
fn a_report_and_a_change_survive_json() {
    let mut report = Report::default();
    report.result("created x");
    report.warning("careful");
    report.push(Kind::GuestNote, "memory changed");
    let text = serde_json::to_string(&report).unwrap();
    assert_eq!(serde_json::from_str::<Report>(&text).unwrap(), report);
    let printed: Vec<_> = report.rendered().map(|(_, text)| text).collect();
    assert_eq!(
        printed,
        [
            "created x",
            "warning: careful",
            "note: memory changed; the guest sees this at its next boot"
        ]
    );

    let change = Change::AddShare {
        name: "src".into(),
        host_dir: "/tmp".into(),
    };
    let text = serde_json::to_string(&change).unwrap();
    assert_eq!(serde_json::from_str::<Change>(&text).unwrap(), change);
}

/// The fixture machine list, whose boards the fake engine cannot give a
/// machine, with a fake engine that runs whatever it is asked to.
struct Listed {
    fake: FakeEngine,
    machines: Arc<Description>,
}

impl Listed {
    fn new() -> Self {
        let reply = include_str!("../../../tests/fixtures/describe-mips64.json");
        let machines = Description::read("qemu", serde_json::from_str(reply).unwrap()).unwrap();
        Self {
            fake: FakeEngine::default(),
            machines: Arc::new(machines),
        }
    }
}

impl Engine for Listed {
    fn info(&self) -> EngineInfo {
        // It stands in for QEMU, whose machines the host GPU is offered to.
        EngineInfo {
            id: origami_machine::model::QEMU_ENGINE.into(),
            ..self.fake.info()
        }
    }
    fn describe(&self) -> Result<Arc<Description>> {
        Ok(self.machines.clone())
    }
    fn firmware(&self, o: &Build, boot: Option<&Path>, io: Option<&Path>) -> Result<FirmwareSet> {
        self.fake.firmware(o, boot, io)
    }
    fn validate(&self, _: &Machine, _: &MachineDir) -> Findings {
        Findings::default()
    }
    fn prepare_stores(&self, o: &Build, proms: &FirmwareSet, state: &Path) -> Result<()> {
        self.fake.prepare_stores(o, proms, state)
    }
    fn with_station_address(
        &self,
        dir: &Path,
        _: &Build,
        mac: &str,
    ) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        Ok(vec![(dir.join("state/nvram0.raw"), mac.into())])
    }
    fn create_disk(&self, stem: &Path, size_mib: u64) -> Result<PathBuf> {
        self.fake.create_disk(stem, size_mib)
    }
    fn plan(&self, m: &Machine, dir: &MachineDir, w: &Wiring) -> Result<LaunchPlan> {
        self.fake.plan(m, dir, w)
    }
    fn launch(&self, plan: LaunchPlan, wake: Wake) -> Result<Arc<dyn Session>> {
        self.fake.launch(plan, wake)
    }
}

/// A machine of `preset` from the fixture list, made with its default pipes.
fn listed_machine(root: &Path, engine: &Listed, preset: &str) -> PathBuf {
    let build = || engine.machines.configuration(&preset.parse().unwrap());
    let offering = origami_machine::preset(&engine.machines, preset);
    let offering = offering.ok().or_else(build).unwrap();
    let pipes = origami_machine::graphics::select(&offering, &Default::default()).unwrap();
    let prom = root.join("prom.bin");
    fs::write(&prom, vec![0; 1024 * 1024]).unwrap();
    let dir = root.join(preset);
    origami_machine::create_configured(
        &dir,
        &offering,
        &MachineInit {
            stores: &EngineStores(engine),
            boot_prom: &prom,
            io_prom: None,
        },
        None,
        None,
        pipes,
        BTreeMap::new(),
    )
    .unwrap();
    canonical(&dir)
}

#[test]
fn the_host_gpu_is_kept_for_a_board_that_can_draw_there_and_refused_for_one_that_cannot() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    // A VPro board names a gpu-property.
    let fuel = listed_machine(root.path(), &engine, "fuel-1");
    assert!(!open(&engine, &fuel).unwrap().file.engine.host_gpu());
    apply_change(&engine, &fuel, &Change::SetHostGpu(true)).unwrap();
    assert!(open(&engine, &fuel).unwrap().file.engine.host_gpu());
    let text = fs::read_to_string(fuel.join("host.toml")).unwrap();
    assert!(text.contains("host-gpu = true"), "{text}");
    apply_change(&engine, &fuel, &Change::SetHostGpu(false)).unwrap();
    let text = fs::read_to_string(fuel.join("host.toml")).unwrap();
    assert!(!text.contains("host-gpu"), "{text}");
    // An Origin 200 with no graphics board has nothing to draw there.
    let origin = listed_machine(root.path(), &engine, "origin200-1");
    let before = snapshot(&origin);
    let error = apply_change(&engine, &origin, &Change::SetHostGpu(true)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("no graphics board that supports GPU-accelerated graphics"),
        "{error}"
    );
    assert_eq!(snapshot(&origin), before);
    // A board that can draw there is no use on an engine that is not QEMU.
    let mut file = origami_machine::read_machine(&fuel).unwrap();
    file.engine.id = "iris".into();
    origami_machine::write_machine(&fuel, &file).unwrap();
    let error = apply_change(&engine, &fuel, &Change::SetHostGpu(true)).unwrap_err();
    assert!(
        error.to_string().contains("needs the QEMU engine"),
        "{error}"
    );
}

fn module(at: &str, kind: &str, nodes: &[u32]) -> Module {
    Module {
        at: at.into(),
        kind: kind.into(),
        nodes: nodes.to_vec(),
        partition: None,
    }
}

fn change_modules(engine: &Listed, dir: &Path, edits: &[ModuleEdit]) -> Result<Report> {
    let change = ModuleChange {
        edits: edits.to_vec(),
        boot_prom: Some(dir.with_file_name("prom.bin")),
        io_prom: None,
    };
    apply_change(engine, dir, &Change::EditModules(change))
}

/// The first byte of `state/NAME.raw`, or none where there is no such file.
fn mark(dir: &Path, name: &str) -> Option<u8> {
    let bytes = fs::read(dir.join("state").join(format!("{name}.raw"))).ok()?;
    Some(bytes[0])
}

fn set_mark(dir: &Path, name: &str, value: u8) {
    let path = dir.join("state").join(format!("{name}.raw"));
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] = value;
    fs::write(path, bytes).unwrap();
}

#[test]
fn only_a_module_that_keeps_state_says_so_when_removed() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin3400");
    let config = origami_core::facade::Config::new(root.path());
    let core = origami_core::facade::Core::new(config, vec![Arc::new(engine)], None).unwrap();
    let machine = core.open_machine(dir.to_str().unwrap()).unwrap();
    let pane = machine.module_pane().unwrap().unwrap();
    let keeps = |kind: &str| {
        let row = pane.modules.iter().find(|row| row.kind == kind);
        row.unwrap().remembers
    };
    assert!(keeps("c-brick") && keeps("i-brick") && !keeps("r-brick"));
}

#[test]
fn what_a_module_held_comes_back_with_it() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let remove = |at: &str| ModuleEdit::Remove(at.into());

    // A machine nobody listed the modules of has its files by number until then.
    let dir = listed_machine(root.path(), &engine, "origin3400");
    let text = || fs::read_to_string(dir.join("machine.toml")).unwrap();
    set_mark(&dir, "node1-flash", 7);
    set_mark(&dir, "node2-flash", 8);
    let report = change_modules(&engine, &dir, &[remove("001c07")]).unwrap();
    let notes = report.lines.iter().filter(|line| line.kind == Kind::Note);
    let kept = "what the firmware at 001c07 remembers stays in the machine's folder for when it comes back";
    assert!(notes.map(|line| &*line.text).any(|text| text == kept));
    assert_eq!(mark(&dir, "001c07-node0-flash"), Some(7));
    assert_eq!(mark(&dir, "001c10-node0-flash"), Some(8));
    assert_eq!(mark(&dir, "node1-flash"), None);
    let back = [ModuleEdit::Set(module("001c07", "c-brick", &[4]))];
    change_modules(&engine, &dir, &back).unwrap();
    assert_eq!(mark(&dir, "001c07-node0-flash"), Some(7));
    // Its modules stay listed, in the order that numbers the node boards.
    let listed = open(&engine, &dir).unwrap().file.machine.modules;
    let standard = engine
        .machines
        .configuration(&"origin3400.4-4-4-4".parse().unwrap());
    assert_eq!(listed, standard.unwrap().modules, "{}", text());

    let dir = listed_machine(root.path(), &engine, "origin3200");
    set_mark(&dir, "nvram0", 9);
    let i_brick = |at: &str| ModuleEdit::Set(module(at, "i-brick", &[]));
    let swap = [remove("001i14"), i_brick("001i11")];
    change_modules(&engine, &dir, &swap).unwrap();
    assert_eq!(mark(&dir, "001i11-nvram0"), Some(0));
    let back = [remove("001i11"), i_brick("001i14")];
    change_modules(&engine, &dir, &back).unwrap();
    assert_eq!(mark(&dir, "001i14-nvram0"), Some(9));
}

#[test]
fn a_new_address_is_in_the_nvram_once_every_change_is_made() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "fuel-1");
    let nvram = || fs::read(dir.join("state/nvram0.raw")).unwrap();
    let blank = nvram();
    let refused = [
        Change::SetMac("08:00:69:01:02:03".into()),
        Change::RemoveShare("none".into()),
    ];
    apply_changes(&engine, &dir, &refused).unwrap_err();
    assert!(nvram() == blank);
    // The file is replaced whole, so a second name for the old one keeps the old bytes.
    let old = root.path().join("old-nvram");
    fs::hard_link(dir.join("state/nvram0.raw"), &old).unwrap();

    let network = origami_core::NetworkChange {
        mode: origami_core::NetworkMode::User,
        endpoint: None,
        interface: None,
        share_address: None,
        subnet: None,
        mac: Some("08:00:69:01:02:04".into()),
    };
    let report = apply_change(&engine, &dir, &Change::SetNetwork(network)).unwrap();
    assert_eq!(nvram(), b"08:00:69:01:02:04");
    assert!(fs::read(old).unwrap() == blank);
    let licences = |line: &origami_core::Line| line.text.contains("licences tied to the old one");
    assert!(report.lines.iter().any(licences));
}

#[test]
fn what_is_in_the_first_module_stays_there_with_one_module_or_two() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "onyx2-rack.2-2");
    set_mark(&dir, "io3-kona-flash", 3);
    set_mark(&dir, "io7-kona-flash", 7);
    let marks = || ["1-io3-kona-flash", "1-io7-kona-flash"].map(|name| mark(&dir, name));
    let image = root.path().join("disk.img");
    fs::write(&image, vec![0; 512]).unwrap();
    apply_change(&engine, &dir, &attach(&image, 3)).unwrap();
    let drive = || format!("{:?}", open(&engine, &dir).unwrap().file.drive);
    let attached = drive();

    let add = [ModuleEdit::Set(module("2", "onyx2", &[2, 2]))];
    change_modules(&engine, &dir, &add).unwrap();
    assert_eq!(marks(), [Some(3), Some(7)]);
    assert_eq!(mark(&dir, "2-io3-kona-flash"), Some(0));
    change_modules(&engine, &dir, &[ModuleEdit::Remove("2".into())]).unwrap();
    assert_eq!(marks(), [Some(3), Some(7)]);
    assert_eq!(drive(), attached);
}

#[test]
fn a_module_keeps_its_files_when_one_between_goes_and_comes_back() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "onyx2-rack.2-2");
    let add = |at: &str| ModuleEdit::Set(module(at, "onyx2", &[2, 2]));
    change_modules(&engine, &dir, &[add("2"), add("3")]).unwrap();
    set_mark(&dir, "3-io0-flash", 3);
    set_mark(&dir, "3-io7-kona-flash", 7);
    let marks = || ["3-io0-flash", "3-io7-kona-flash"].map(|name| mark(&dir, name));
    change_modules(&engine, &dir, &[ModuleEdit::Remove("2".into())]).unwrap();
    assert_eq!(marks(), [Some(3), Some(7)]);
    assert_eq!(mark(&dir, "3-io1-flash"), None);
    change_modules(&engine, &dir, &[add("2")]).unwrap();
    assert_eq!(marks(), [Some(3), Some(7)]);
}

#[test]
fn a_new_module_takes_the_place_of_one_that_moves_in_the_same_change() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin3200");
    let i_brick = |at: &str| ModuleEdit::Set(module(at, "i-brick", &[]));
    let swap = [ModuleEdit::Remove("001i14".into()), i_brick("001i11")];
    change_modules(&engine, &dir, &swap).unwrap();
    set_mark(&dir, "001i11-nvram0", 9);
    let (from, to) = ("001i11".into(), "001i17".into());
    let change = [ModuleEdit::Move { from, to }, i_brick("001i11")];
    change_modules(&engine, &dir, &change).unwrap();
    assert_eq!(mark(&dir, "001i17-nvram0"), Some(9));
    assert_eq!(mark(&dir, "001i11-nvram0"), Some(0));
}

#[test]
fn a_setting_for_a_board_stays_with_its_module() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin300.2-2");
    let record = |name: &str| {
        let path = root.path().join(name);
        fs::write(&path, vec![0; 512]).unwrap();
        dunce::canonicalize(path).unwrap().display().to_string()
    };
    let (first, second) = (record("first"), record("second"));
    let settings = [
        ("board-eeprom.0", &first),
        ("chassis-eeprom.0", &first),
        ("board-eeprom.3", &second),
        ("chassis-eeprom.3", &second),
        ("spd-eeprom.2", &second),
    ];
    let settings = settings.map(|(name, value)| (name.to_string(), value.clone()));
    apply_change(&engine, &dir, &Change::SetSettings(settings.into())).unwrap();

    let report = change_modules(&engine, &dir, &[ModuleEdit::Remove("1".into())]).unwrap();
    let inputs = open(&engine, &dir).unwrap().file.machine.inputs;
    let kept = ["board-eeprom.1", "chassis-eeprom.1", "spd-eeprom.0"];
    assert!(inputs.keys().eq(kept), "{inputs:?}");
    assert!(inputs.values().all(|value| *value == second), "{inputs:?}");
    let text: Vec<_> = report.lines.iter().map(|line| &*line.text).collect();
    let gone = format!("board-eeprom.0={first} went with its module");
    assert!(text.contains(&&*gone), "{text:?}");
}

#[test]
fn two_modules_that_swap_places_take_their_files_along() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin3200");
    set_mark(&dir, "node0-flash", 4);
    set_mark(&dir, "node1-flash", 7);
    let go = |from: &str, to: &str| ModuleEdit::Move {
        from: from.into(),
        to: to.into(),
    };
    let error = change_modules(&engine, &dir, &[go("001c04", "001c07")]).unwrap_err();
    assert!(error.to_string().contains("to a free location"), "{error}");
    let swap = [
        go("001c04", "001c30"),
        go("001c07", "001c04"),
        go("001c30", "001c07"),
    ];
    change_modules(&engine, &dir, &swap).unwrap();
    assert_eq!(mark(&dir, "001c07-node0-flash"), Some(4));
    assert_eq!(mark(&dir, "001c04-node0-flash"), Some(7));
}

#[test]
fn all_cables_of_a_machine_can_be_replaced_in_one_change() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin3200");
    let cables = open(&engine, &dir).unwrap().build().unwrap().cables;
    let ends = || cables.iter().map(|cable| cable.ends.clone());
    let out: Vec<_> = ends().map(ModuleEdit::Disconnect).collect();
    let error = change_modules(&engine, &dir, &out).unwrap_err();
    assert!(error.to_string().contains("every cable"), "{error}");
    let replaced: Vec<_> = out
        .into_iter()
        .chain(ends().map(ModuleEdit::Connect))
        .collect();
    change_modules(&engine, &dir, &replaced).unwrap();
    assert_eq!(open(&engine, &dir).unwrap().file.machine.cables, cables);
}

#[test]
fn a_module_that_moves_keeps_its_files_and_the_console_on_it() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin3200");
    let add = [ModuleEdit::Set(module("001i11", "i-brick", &[]))];
    change_modules(&engine, &dir, &add).unwrap();
    set_mark(&dir, "001i14-nvram0", 9);
    let console = |at: &str| Some(format!("{at}/ioc3_a"));
    apply_change(&engine, &dir, &Change::SetConsole(console("001i14"))).unwrap();

    let (from, to) = ("001i14".into(), "001i17".into());
    change_modules(&engine, &dir, &[ModuleEdit::Move { from, to }]).unwrap();
    assert_eq!(mark(&dir, "001i17-nvram0"), Some(9));
    assert_eq!(mark(&dir, "001i14-nvram0"), None);
    let file = open(&engine, &dir).unwrap().file;
    assert_eq!(file.machine.console, console("001i17"));
}

#[test]
fn a_module_with_a_drive_in_it_is_not_taken_out() {
    let root = tempfile::tempdir().unwrap();
    let engine = Listed::new();
    let dir = listed_machine(root.path(), &engine, "origin3200");
    let add = [ModuleEdit::Set(module("001i11", "i-brick", &[]))];
    change_modules(&engine, &dir, &add).unwrap();
    let image = root.path().join("extra.img");
    fs::write(&image, vec![0; 512]).unwrap();
    apply_change(&engine, &dir, &attach(&image, 1)).unwrap();
    let before = snapshot(&dir);
    // The first bus would then be the other brick's.
    let error = change_modules(&engine, &dir, &[ModuleEdit::Remove("001i14".into())]).unwrap_err();
    assert!(
        error.to_string().contains("is in the module at 001i14"),
        "{error}"
    );
    assert_eq!(snapshot(&dir), before);
}
