//! Shell-script stand-ins for the init tool, for the unit tests, which
//! cannot reach the fake runtime binary (Cargo builds it for integration
//! tests only). The component tests in `tests/cli` use that binary.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Write a QEMU that answers as the one the test machine list was cut from,
/// and an init tool that creates zero-filled storage for each of its
/// configurations and records its arguments in `qemu-sgi-machine-init.args`.
/// Returns the directory to select with `ORIGAMI_RUNTIME_DIR`.
pub fn fake_runtime(root: &Path) -> PathBuf {
    let runtime = root.join("runtime");
    if runtime.join("qemu-system-mips64").exists() {
        return runtime;
    }
    fs::create_dir_all(&runtime).unwrap();
    let reply = include_str!("../../../tests/fixtures/describe-mips64.json");
    answering(&runtime.join("qemu-system-mips64"), reply);
    let mut tool =
        String::from("printf '%s\\n' \"$@\" > \"$0.args\"\nfor dir; do :; done\ncase \"$2\" in\n");
    for build in crate::test_machines().builds {
        let arguments = crate::launch_data(&build).unwrap().init_arguments;
        let stores = build.stores.iter().filter(|store| !store.is_prom());
        let items: Vec<_> = stores.map(|s| format!("{}:{}", s.name, s.size)).collect();
        writeln!(tool, "'{}') items='{}' ;;", arguments[1], items.join(" ")).unwrap();
    }
    tool.push_str(
        r#"*) exit 9 ;;
esac
mkdir "$dir" || exit 1
for item in $items; do
    dd if=/dev/zero of="$dir/${item%%:*}.raw" bs=1 count=0 seek="${item#*:}" 2>/dev/null || exit 1
done"#,
    );
    script(&runtime.join("qemu-sgi-machine-init"), &tool);
    runtime
}

/// Write a QEMU that says its version and answers `query-sgi-machines` with
/// `reply`, and `check-sgi-machine` with the configurations in it.
pub(crate) fn answering(path: &Path, reply: &str) {
    let mut reply: serde_json::Value = serde_json::from_str(reply).unwrap();
    let configurations = reply.as_object_mut().unwrap().remove("configurations");
    let mut checks = String::new();
    for configuration in configurations.iter().flat_map(|c| c.as_array().unwrap()) {
        let population = configuration["population"].as_array().unwrap();
        let asked = match configuration["listed"] == true {
            true => serde_json::json!({
                "machine": configuration["machine"], "processor": configuration["processor"],
                "modules": configuration["modules"],
            }),
            false => serde_json::json!({
                "machine": configuration["machine"], "processor": configuration["processor"],
                "smp": population.iter().map(|n| n.as_u64().unwrap()).sum::<u64>(),
                "nodes": population.len(),
            }),
        };
        // A pattern for each member, in the order they are written.
        let mut pattern = String::new();
        for (key, end) in [
            ("machine", ""),
            ("smp", ","),
            ("nodes", ","),
            ("processor", ""),
            ("modules", ""),
        ] {
            if let Some(value) = asked.get(key) {
                write!(pattern, "*'\"{key}\":{value}{end}'").unwrap();
            }
        }
        let found = serde_json::json!({"return": {"problems": [], "configuration": configuration}});
        let found = found.to_string().replace('\'', "'\\''");
        writeln!(checks, "    {pattern}*) printf '%s\\n' '{found}' ;;").unwrap();
    }
    let answer = path.with_extension("reply");
    fs::write(&answer, reply.to_string()).unwrap();
    script(
        path,
        &format!(
            r#"[ "$1" = --version ] && {{ echo 'QEMU emulator version 11.1.90 (sgi-origami 11.1.90-5)'; exit 0; }}
case " $* " in *" -qmp stdio "*) ;; *) exit 9 ;; esac
printf '{{"QMP": {{"version": {{"qemu": {{"major": 0, "minor": 0, "micro": 0}}, "package": ""}}, "capabilities": []}}}}\n'
while IFS= read -r line; do
    case "$line" in
    *qmp_capabilities*) printf '{{"return": {{}}}}\n' ;;
    *query-sgi-machines*) printf '{{"return": '; cat '{}'; printf '}}\n' ;;
{checks}    *check-sgi-machine*) printf '%s\n' '{{"return": {{"problems": [{{"code": "population", "part": "processor", "message": "not in the test list"}}]}}}}' ;;
    *quit*) printf '{{"return": {{}}}}\n'; exit 0 ;;
    esac
done"#,
            answer.display()
        ),
    );
}

/// The fake init tool under `root`.
pub fn init_tool(root: &Path) -> PathBuf {
    fake_runtime(root).join("qemu-sgi-machine-init")
}

/// Write an executable script without this process ever holding it open
/// for writing. A child forked meanwhile by another test thread would
/// inherit such a descriptor, and running the script would then fail with
/// "Text file busy" until that child calls exec.
pub(crate) fn script(path: &Path, body: &str) {
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(writer.stdin.take().unwrap(), "#!/bin/sh\n{body}").unwrap();
    assert!(writer.wait().unwrap().success());
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_script_runs_while_other_threads_fork() {
        let dir = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        Command::new("true").status().unwrap();
                    }
                });
            }
            let _stop = Stop(&stop);
            for i in 0..200 {
                let tool = dir.path().join(format!("tool{i}"));
                script(&tool, "exit 0");
                assert!(Command::new(&tool).status().unwrap().success());
            }
        });
    }
}
