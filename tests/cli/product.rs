use crate::support::{self, fail, ok};
use origami_machine::read_machine;

fn create<'a>(dir: &'a str, prom: &'a str, options: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["create", dir, "--prom", prom];
    args.extend(options);
    args
}

#[test]
fn a_machine_is_created_by_what_it_is() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let prom = support::synthetic_prom(root);
    let prom = prom.to_str().unwrap();
    let make = |name: &str, options: &[&str]| {
        let dir = root.join(name);
        let said = ok(root, &create(dir.to_str().unwrap(), prom, options));
        (said, read_machine(&dir).unwrap())
    };

    let (said, file) = make(
        "deskside",
        &[
            "--product",
            "origin2000",
            "--processors",
            "2",
            "--memory",
            "128",
            "--graphics",
            "si",
        ],
    );
    assert!(
        said.contains("Origin 2000 deskside, 2 CPUs, on qemu"),
        "{said}"
    );
    assert_eq!(
        file.machine.topology.as_deref(),
        Some("origin2000-deskside")
    );
    assert_eq!(file.machine.memory_per_node, "128MiB");
    assert_eq!(file.pipe[0].product, "si");

    // Without counts the machine gets those its processor comes in.
    let r12000 = ["--product", "origin200", "--processor", "r12000-270mhz-4mb"];
    let (_, file) = make("o200", &r12000);
    assert_eq!(file.machine.population, [2]);

    let dual = ["--product", "origin200", "--arrangement", "origin200-dual"];
    let (_, file) = make("dual", &[&dual[..], &["--processors", "2,2"]].concat());
    assert_eq!(file.machine.population, [2, 2]);
}

#[test]
fn a_wrong_part_of_a_product_lists_the_right_ones() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("machine");
    for (options, message) in [
        (
            &["--product", "cray"][..],
            "choose fuel, indigo (needs --prom), ",
        ),
        #[cfg(not(feature = "iris"))]
        (&["--product", "indy"], "no engine here builds the product indy"),
        (
            &["--product", "origin200", "--arrangement", "rack"],
            "no engine here builds the origin200 arrangement rack; choose origin200, origin200-dual",
        ),
        (
            &["--product", "origin200", "--processor", "r9"],
            "qemu cannot build it: origin200 has no processor module r9; choose r10000-180mhz-1mb",
        ),
        (
            &["--product", "origin200", "--processors", "4"],
            "origin200 with r10000-180mhz-1mb does not take the processors 4; choose 1 or 2",
        ),
        (
            &["--product", "origin200", "--memory", "7"],
            "choose 64, 128,",
        ),
        (&["--product", "origin200", "--graphics", "v6"], "no graphics product v6; choose"),
        (
            &["--preset", "o2", "--product", "o2"],
            "cannot be used with",
        ),
        (&[], "--preset <PRESET>"),
    ] {
        let error = fail(
            root,
            &create(dir.to_str().unwrap(), "unread", options),
        );
        assert!(error.contains(message), "{options:?}: {error}");
        assert!(!dir.exists());
    }
}

/// The Indigo's PROM is read from a file at each start, so the machine keeps
/// it, and nobody can download one.
#[test]
fn a_machine_that_reads_its_prom_at_each_start_keeps_it() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("indigo");
    let path = dir.to_str().unwrap();
    let without = ["create", path, "--product", "indigo"];
    let error = fail(root, &without);
    assert!(error.contains("supply --prom FILE"), "{error}");
    assert!(!dir.exists());

    let prom = root.join("ip20prom.bin");
    std::fs::write(&prom, [7; 524288]).unwrap();
    let prom = prom.to_str().unwrap();
    ok(root, &create(path, prom, &["--product", "indigo"]));
    let record = |dir: &std::path::Path| {
        let firmware = read_machine(dir).unwrap().firmware.unwrap();
        firmware.boot_prom.unwrap()
    };
    let made = record(&dir);
    assert_eq!(made.kind, "ip20-prom");
    assert_eq!(made.sha256, origami_machine::sha256_hex(&[7; 524288]));
    let command = ok(root, &["info", "-m", path, "--command"]).replace('\\', "/");
    assert!(
        command.contains("-bios") && command.contains("state/boot-prom.raw"),
        "{command}"
    );

    let copy = root.join("copy");
    ok(root, &["clone", path, copy.to_str().unwrap()]);
    let kept = copy.join("state/boot-prom.raw");
    assert_eq!(std::fs::read(&kept).unwrap(), [7; 524288]);
    let copy_path = copy.to_str().unwrap();
    ok(root, &["config", "validate", "-m", copy_path]);

    // Not the PROM it was made with, then none, then another given by hand.
    std::fs::write(&kept, [8; 524288]).unwrap();
    let error = fail(root, &["config", "validate", "-m", copy_path]);
    assert!(error.contains("is not the ip20-prom"), "{error}");
    std::fs::remove_file(&kept).unwrap();
    let error = fail(root, &["config", "validate", "-m", copy_path]);
    assert!(error.contains("--prom FILE"), "{error}");
    let error = fail(root, &["config", "upgrade", "-m", copy_path]);
    assert!(error.contains("supply --prom FILE"), "{error}");
    std::fs::write(root.join("other.bin"), [9; 524288]).unwrap();
    let other = root.join("other.bin");
    let other = other.to_str().unwrap();
    ok(
        root,
        &["config", "upgrade", "-m", copy_path, "--prom", other],
    );
    ok(root, &["config", "validate", "-m", copy_path]);
    assert_eq!(
        record(&copy).sha256,
        origami_machine::sha256_hex(&[9; 524288])
    );
}
