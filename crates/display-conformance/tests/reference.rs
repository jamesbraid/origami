//! The reference producer passes the suite, in the pull style and the push style.

use display_conformance::client::Target;
use display_conformance::{run, Outcome};
use origami_display::v4::sys::UnixListener;
use origami_display_producer::reference;

fn suite(push: bool) {
    let dir = tempfile_dir(push);
    let path = dir.join("display.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let p = reference::start(listener, 1, 256, 128, push).unwrap();
    let t = Target { path };
    let filter = std::env::var("CONF_FILTER").unwrap_or_default();
    let report = run(&t, &filter, true, |name, r, _| match r {
        Outcome::Fail(e) => eprintln!("FAIL {name}: {e}"),
        Outcome::Skip(e) => eprintln!("SKIP {name}: {e}"),
        Outcome::Pass => {}
    })
    .unwrap();
    for d in &report.diagnostics {
        eprintln!("DIAG {d}");
    }
    let skipped = report
        .results
        .iter()
        .filter(|r| matches!(r.1, Outcome::Skip(_)))
        .count();
    assert_eq!(skipped, 0, "the reference producer skipped checks");
    p.stop();
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(report.failures(), 0, "conformance failures");
}

fn tempfile_dir(push: bool) -> std::path::PathBuf {
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("conf-{}-{push}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn pull_reference_producer_passes() {
    suite(false);
}

#[test]
fn push_reference_producer_passes() {
    suite(true);
}

/// The stimuli and controls QEMU's qtests use for GPU images: the ones the
/// kinds here can act on take effect, the rest are refused or ignored, and the
/// connection carries on either way.
#[test]
fn gpu_test_stimuli_and_controls_are_answered_without_ending_the_connection() {
    use display_conformance::client::{Opts, V};
    use origami_display::v4::testext::{kind, op};

    let dir = tempfile_dir(false).join("gpu-test-ops");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("display.sock");
    let p = reference::start(UnixListener::bind(&path).unwrap(), 1, 256, 128, false).unwrap();
    let mut v = V::connect(&Target { path }, &Opts::default().no_input()).unwrap();
    for k in [6, kind::GPU_WAIT, kind::WIDE, kind::GPU_ADAPTER, kind::LEND] {
        v.stim(0, k, 0, 0, 1).unwrap();
    }
    // Hold the threads that fill hardware buffers, and the strict viewer rule:
    // neither exists in this producer.
    for o in [
        op::HOLD_AHB_WORKERS,
        op::RELEASE_AHB_WORKERS,
        op::GPU_STRICT,
    ] {
        assert_eq!(v.control(o, 0, 0, 1).unwrap(), 1, "control {o}");
    }
    for o in [op::GPU_FAILED, op::GPU_ALLOC_FAILS, op::GPU_CARRIAGE_FAILS] {
        assert_eq!(v.control(o, 0, 0, 0).unwrap(), 0, "control {o}");
    }
    v.sync().unwrap();
    p.stop();
    let _ = std::fs::remove_dir_all(dir);
}
