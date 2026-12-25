//! Live-guest black-box workflow tests driving the compiled `origami` CLI and
//! `origami mcp` binary against real booted SGI disks.
//!
//! Tier A runs headless stock IRIX trials against a single shared `--ephemeral`
//! `origin200-1` boot when `ORIGAMI_WORKFLOW_DISK` is set (or when
//! `ORIGAMI_FUNCTIONAL_DISKS` already contains the cached stock IP27 CHD).
//! Without a disk every trial is listed as ignored.
//!
//! Optional env vars:
//! - `ORIGAMI_WORKFLOW_DISK`: local raw/qcow2/chd IP27 disk (read-only)
//! - `ORIGAMI_WORKFLOW_PROM`: local IP27 boot PROM image
//! - `ORIGAMI_RUNTIME_DIR`: directory containing `qemu-system-mips64` and tools
//! - `ORIGAMI_WORKFLOW_GFX_DISK`: local graphical IRIX disk for Tier B desktop/VNC
//! - `ORIGAMI_WORKFLOW_QEMU_BUILD`: a QEMU Meson build directory to boot with `--qemu`
//! - `ORIGAMI_IRIS`: path to an external `iris` binary for dual-engine comparison
//! - `ORIGAMI_PRODUCT`: optional product tree providing `bin/origami`

mod support;
mod tier_a;
mod tier_b;

use std::sync::{Arc, Mutex};

use libtest_mimic::{Arguments, Failed, Trial};

use support::{resolve_config, SharedTierA, WorkflowConfig};

fn main() {
    let mut args = Arguments::from_args();
    args.test_threads = Some(1);

    let cfg: Option<Arc<WorkflowConfig>> = resolve_config().map(Arc::new);
    let shared_slot: Arc<Mutex<Option<SharedTierA>>> = Arc::new(Mutex::new(None));
    let mut skipped = Vec::new();

    let tier_a_skip = cfg.as_ref().map_or_else(
        || Some("ORIGAMI_WORKFLOW_DISK (or cached ORIGAMI_FUNCTIONAL_DISKS) is not set".into()),
        |c| c.skip_tier_a(),
    );
    let build_skip = cfg.as_ref().map_or_else(
        || Some("ORIGAMI_WORKFLOW_QEMU_BUILD is not set".into()),
        |c| c.skip_qemu_build(),
    );
    let gfx_skip = cfg.as_ref().map_or_else(
        || Some("ORIGAMI_WORKFLOW_GFX_DISK is not set".into()),
        |c| c.skip_gfx(),
    );
    let iris_skip = cfg.as_ref().map_or_else(
        || Some("ORIGAMI_WORKFLOW_DISK and ORIGAMI_IRIS are not set".into()),
        |c| c.skip_iris(),
    );

    let mut trials = Vec::new();

    let add_trial = |trials: &mut Vec<Trial>,
                     skipped: &mut Vec<(String, String)>,
                     name: &str,
                     kind: &str,
                     reason: Option<String>,
                     f: Box<dyn FnOnce() -> Result<(), String> + Send>| {
        let ignored = reason.is_some();
        if let Some(r) = &reason {
            skipped.push((name.to_owned(), r.clone()));
        }
        trials.push(
            Trial::test(name, move || {
                if let Some(r) = reason {
                    return Err(Failed::from(format!("skipped: {r}")));
                }
                f().map_err(Failed::from)
            })
            .with_ignored_flag(ignored)
            .with_kind(kind),
        );
    };

    {
        let c = cfg.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::sandbox_and_concurrency",
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || tier_a::sandbox_and_concurrency(c.as_deref().unwrap())),
        );
    }
    {
        let c = cfg.clone();
        let s = shared_slot.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::boot_and_exec_stock_irix",
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || tier_a::boot_and_exec_stock_irix(c.as_deref().unwrap(), &s)),
        );
    }
    {
        let c = cfg.clone();
        let s = shared_slot.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::data_movement_networked_and_airgapped",
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || {
                tier_a::data_movement_networked_and_airgapped(c.as_deref().unwrap(), &s)
            }),
        );
    }
    {
        let c = cfg.clone();
        let s = shared_slot.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::peripheral_dongle_and_identity",
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || tier_a::peripheral_dongle_and_identity(c.as_deref().unwrap(), &s)),
        );
    }
    {
        let c = cfg.clone();
        let s = shared_slot.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::live_triage_and_nonlocking_gdb",
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || tier_a::live_triage_and_nonlocking_gdb(c.as_deref().unwrap(), &s)),
        );
    }
    {
        let c = cfg.clone();
        let s = shared_slot.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::agent_mcp_end_to_end",
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || tier_a::agent_mcp_end_to_end(c.as_deref().unwrap(), &s)),
        );
    }
    {
        let c = cfg.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::graphical_desktop_input_and_vnc",
            "tier-b",
            gfx_skip,
            Box::new(move || tier_b::graphical_desktop_input_and_vnc(c.as_deref().unwrap())),
        );
    }
    {
        let c = cfg.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::dual_engine_qemu_vs_iris",
            "tier-b",
            iris_skip,
            Box::new(move || tier_b::dual_engine_qemu_vs_iris(c.as_deref().unwrap())),
        );
    }
    for (name, mode) in [
        ("workflow::overlay_leaves_the_image_unchanged", "--overlay"),
        (
            "workflow::ephemeral_leaves_the_image_unchanged",
            "--ephemeral",
        ),
    ] {
        let c = cfg.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            name,
            "tier-a",
            tier_a_skip.clone(),
            Box::new(move || tier_a::image_is_unchanged(c.as_deref().unwrap(), mode)),
        );
    }
    {
        let c = cfg.clone();
        add_trial(
            &mut trials,
            &mut skipped,
            "workflow::boots_on_a_qemu_build_directory",
            "tier-a",
            build_skip,
            Box::new(move || tier_a::boots_on_a_qemu_build_directory(c.as_deref().unwrap())),
        );
    }

    if !args.list {
        for (name, reason) in &skipped {
            if args
                .filter
                .as_ref()
                .is_none_or(|f| name.contains(f.as_str()))
            {
                eprintln!("- skipped `{name}`: {reason}");
            }
        }
    }

    let conclusion = libtest_mimic::run(&args, trials);
    // Explicitly tear down the shared VM before exit so QEMU never leaks.
    if let Ok(mut guard) = shared_slot.lock() {
        drop(guard.take());
    }
    conclusion.exit();
}
