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
            "magnum (not supported yet), o2, o2plus,",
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
