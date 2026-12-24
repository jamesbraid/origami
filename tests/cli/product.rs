use crate::support;
use origami_machine::read_machine;
use std::path::Path;

fn ok(root: &Path, args: &[&str]) -> String {
    support::schema_5(root, args).unwrap()
}

fn fail(root: &Path, args: &[&str]) -> String {
    support::schema_5(root, args).unwrap_err()
}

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
            "origin2000-deskside",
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
    assert_eq!(file.machine.product, "origin2000-deskside");
    assert_eq!(file.machine.memory_per_node, "128MiB");
    assert_eq!(file.pipe[0].product, "si");

    let nodes = ["--product", "origin3400", "--nodes", "4"];
    let (_, file) = make("o3400", &nodes);
    assert_eq!(file.machine.nodes, vec![4; 4]);

    // Without counts the machine gets those its processor comes in.
    let r12000 = ["--product", "origin200", "--processor", "r12000-270mhz-4mb"];
    let (_, file) = make("o200", &r12000);
    assert_eq!(file.machine.nodes, [2]);

    let dual = [
        "--product",
        "origin200",
        "--nodes",
        "2",
        "--processors",
        "2",
    ];
    let (_, file) = make("dual", &dual);
    assert_eq!(file.machine.nodes, [2, 2]);
}

#[test]
fn a_wrong_part_of_a_product_lists_the_right_ones() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let dir = root.join("machine");
    for (options, message) in [
        (&["--product", "cray"][..], ", indigo (needs --prom), "),
        #[cfg(not(feature = "iris"))]
        (
            &["--product", "indy"],
            "no engine here builds the product indy",
        ),
        (
            &["--product", "origin200", "--processor", "r9"],
            "qemu cannot build it: origin200 has no processor module r9; choose r10000-180mhz-1mb",
        ),
        (
            &["--product", "origin200", "--processors", "4"],
            "qemu cannot build it: ",
        ),
        (
            &["--product", "origin200", "--memory", "7"],
            "choose 64, 128,",
        ),
        (
            &["--product", "origin200", "--graphics", "v6"],
            "no graphics product v6; choose",
        ),
        (
            &["--preset", "o2", "--product", "o2"],
            "cannot be used with",
        ),
        (&[], "--preset <PRESET>"),
    ] {
        let error = fail(root, &create(dir.to_str().unwrap(), "unread", options));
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

#[test]
fn a_machine_is_made_of_the_modules_given_and_they_can_be_changed() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let prom = support::synthetic_prom(root);
    let prom = prom.to_str().unwrap();
    let dir = root.join("o3400");
    let path = dir.to_str().unwrap();
    let with_c04 = [
        "--module",
        "001c10=c-brick:4",
        "--module",
        "001i14=i-brick",
        "--module",
        "001r19=r-brick",
        "--module",
        "001c04=c-brick:2",
    ];
    let args = [&["--product", "origin3400"], &with_c04[..]].concat();
    ok(root, &create(path, prom, &args));
    assert!(dir.join("state/001c04-node0-flash.raw").is_file());
    assert_eq!(
        ok(root, &["config", "modules", "-m", path]),
        "module 001c10=c-brick:4\nmodule 001i14=i-brick\nmodule 001r19=r-brick\n\
         module 001c04=c-brick:2\ncable 001c10/link,001r19/2\ncable 001c04/link,001r19/3\n\
         cable 001c10/xio,001i14/a\n"
    );
    let shown = ok(root, &["config", "show", "-m", path]);
    assert!(
        shown.contains("modules: 001c10 C-brick (4 CPUs), "),
        "{shown}"
    );

    let before = std::fs::read(dir.join("machine.toml")).unwrap();
    let change = |option: &[&str]| {
        let args = [&["config", "modules", "-m", path], option].concat();
        support::schema_5(root, &args)
    };
    for (option, message) in [
        (&["--remove", "001c11"][..], "there is no module at 001c11"),
        (&["--module", "001c04=r-brick"], "has to be removed first"),
        (&["--module", "001c04"], "such as 001c04=c-brick:4"),
        (&["--no-cable", "001c10/link,001c04/link"], "no cable joins"),
        (
            &[
                "--no-cable",
                "001c10/link,001r19/2",
                "--no-cable",
                "001c04/link,001r19/3",
                "--no-cable",
                "001c10/xio,001i14/a",
            ],
            "every cable",
        ),
    ] {
        let error = change(option).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    assert_eq!(std::fs::read(dir.join("machine.toml")).unwrap(), before);
}

/// The examples of docs/usage.md, in its order.
#[test]
fn the_standard_cables_follow_the_modules() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let prom = support::synthetic_prom(root);
    let dir = root.join("my-o3400");
    let path = dir.to_str().unwrap();
    let usage = include_str!("../../docs/usage.md").replace("\r\n", "\n");
    let usage = usage.replace("\\\n", "");
    let (_, section) = usage.split_once("\n## Modules\n").unwrap();
    let (section, _) = section.split_once("\n## ").unwrap();
    let examples = section.lines().filter(|line| line.starts_with("origami "));
    let mut ran = 0;
    for example in examples {
        let words = example.split_whitespace().skip(1);
        let mut args: Vec<_> = words
            .map(|word| if word == "my-o3400" { path } else { word })
            .collect();
        if args[0] == "create" {
            args.extend(["--prom", prom.to_str().unwrap()]);
        }
        ok(root, &args);
        let file = read_machine(&dir).unwrap();
        assert!(file.machine.cables.is_empty(), "{example}");
        ran += 1;
    }
    assert_eq!(ran, 4);
}

/// The released QEMU does not say what a machine is made of.
#[test]
fn the_released_qemu_refuses_a_change_of_modules() {
    let root = tempfile::tempdir().unwrap();
    let dir = support::create(root.path(), "machine", "origin3200", &[]);
    let options = ["--module", "001i11=i-brick"];
    let args = [
        &["config", "modules", "-m", dir.to_str().unwrap()],
        &options[..],
    ]
    .concat();
    let error = support::fail(root.path(), &args);
    assert!(error.contains("needs a newer qemu"), "{error}");
}
