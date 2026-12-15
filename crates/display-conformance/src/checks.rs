//! The mandatory checks of the conformance suite, one function each.

use crate::client::*;
use crate::ensure;
#[cfg(any(windows, all(unix, not(target_os = "linux"))))]
use origami_display::v4::regions::{Expect, Mapping};
use origami_display::v4::session::FrameLease;
use origami_display::v4::sys::Passed;
use origami_display::v4::testext::{self, echo, kind, op, pattern};
use origami_display::v4::wire::{self, Damage, ToViewer};
use std::time::{Duration, Instant};

pub struct Ctx {
    pub t: Target,
    pub w: u32,
    pub h: u32,
    /// What the producer says it offers (`testext::offers`); a row for a feature
    /// it does not offer is skipped, never passed.
    pub offers: u32,
}

/// The optional feature a row needs, and what its absence means.
pub fn requires(name: &str) -> Option<(u32, &'static str)> {
    use testext::offers::*;
    match name {
        n if n.starts_with("wide/") => Some((WIDE, "the host has no 10-bit pictures")),
        n if n.starts_with("steer/") && n != "steer/offer-versions" => {
            Some((STEERING_LOOP, "the host has no closed steering loop"))
        }
        "gpu/board-lends-the-composed-picture"
        | "gpu/board-compose-failure-ends-the-connection"
        | "gpu/board-adapter-is-matched"
        | "gpu/hardware-buffers-outlive-a-head-that-cannot-lend" => {
            Some((BOARD_GPU, "the host has no board GPU"))
        }
        _ => None,
    }
}

pub type Check = fn(&Ctx) -> R<()>;

pub(crate) const SEED: u64 = 0xC0FFEE;
pub(crate) const WAIT: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(250);

pub const CHECKS: &[(&str, Check)] = &[
    ("framing/fragmented-and-coalesced", framing_split),
    ("framing/unknown-optional-skipped", framing_unknown),
    ("framing/unknown-must-refused", framing_must),
    ("framing/short-message", framing_short),
    ("framing/major-5", framing_major),
    ("framing/reserved-ignored", framing_reserved),
    ("framing/tail-overrun", framing_tail),
    ("framing/version-3-hello-closed", framing_v3),
    ("handles/order-and-trailing-field", handles_order),
    ("handles/window-of-32", handles_window),
    ("handles/viewer-handle-refused", handles_viewer),
    #[cfg(windows)]
    ("handles/orphans-after-broken-connection", handles_orphans),
    #[cfg(windows)]
    (
        "handles/orphans-count-beyond-sent",
        handles_orphans_bad_count,
    ),
    ("handles/bad-handles-seen", handles_bad_seen),
    ("regions/sizes-seals-mappings", regions_seals),
    ("lent/no-write-while-lent", lent_no_write),
    ("credit/ceiling", credit_ceiling),
    ("flow/last-frame", flow_last_frame),
    ("flow/pending-changes", flow_pending),
    ("flow/still-head-on-connect", flow_still_head),
    ("flow/rehome-keeps-the-lease", flow_rehome_lease),
    ("flow/request-racing-a-mark", flow_race_mark),
    ("flow/unchanged-sample-newer-frame", flow_unchanged_newer),
    ("flow/no-unchanged-publish", flow_no_unchanged),
    ("flow/retries-crossing-delivery", flow_retries),
    ("sample-now/step-visible", sn_basic),
    ("sample-now/bound-to-its-sample", sn_bound),
    ("pixels/damage-coverage", pix_damage),
    ("pixels/completeness-two-viewers", pix_complete),
    ("pixels/two-sets-alternating", pix_two_sets),
    ("pixels/publication-versus-fill", pix_concurrent),
    ("sets/slot-list-changes", sets_slot_list),
    (
        "sets/slot-list-head-resets-nothing",
        sets_head_resets_nothing,
    ),
    ("sets/rehoming", sets_rehoming),
    (
        "sets/rehoming-serves-the-recorded-request",
        sets_rehome_recorded,
    ),
    (
        "sets/class-refused-with-no-other-ends-the-session",
        sets_class_refused,
    ),
    (
        "sets/set-storage-needs-shared-memory",
        sets_storage_needs_shm,
    ),
    ("heads/mode-and-heads", heads_mode),
    ("heads/mode-too-large-is-ignored", heads_mode_too_large),
    ("heads/removal-frees-its-slots", heads_removal_frees),
    ("heads/pointer-mode-follows-the-guest", heads_pointer_mode),
    ("heads/disconnect-retires", heads_disconnect),
    ("heads/cancellation", heads_cancel),
    ("heads/cancellation-after-rehome", heads_cancel_rehome),
    ("cursor/records-and-notify", cursor_all),
    ("state/frame-record", state_record),
    ("time/timestamps", time_stamps),
    ("time/input-seq", time_input_seq),
    ("counters/acked-and-replaced", counters_acked_replaced),
    ("input/reports", input_reports),
    ("input/ownership", input_owner),
    ("input/reset-and-disconnect-release", input_release),
    ("limits/queue-overflow", limits_overflow),
    ("limits/held-writes-queue-is-linear", limits_held_linear),
    ("limits/head-too-large", limits_too_large),
    ("limits/zero-means-unlimited", limits_zero_unlimited),
    ("security/silent-connection", security_silent),
    ("wide/depth-and-pixels", wide_pixels),
    ("wide/line-cleared-before-the-first-sample", wide_black_line),
    ("wide/unused-costs-nothing", wide_unused_counters),
    ("steer/offer-versions", steer_versions),
    ("steer/closed-loop-and-block", steer_basic),
    ("steer/no-answer", steer_no_answer),
    ("steer/click-order", steer_click_order),
    ("steer/retarget-without-a-second-packet", steer_retarget),
    ("steer/queue-flushes-at-its-deadline", steer_queue_deadline),
    ("steer/cancelled-by-relative-motion", steer_cancel_rel),
    (
        "steer/cancelled-by-owner-and-mode-change",
        steer_cancel_other,
    ),
    ("gpu/no-extension-no-path", crate::gpu::no_extension),
    #[cfg(unix)]
    ("gpu/join-lends-the-kind", crate::gpu::join_lends),
    #[cfg(unix)]
    (
        "gpu/join-falls-back-with-a-reason",
        crate::gpu::join_falls_back,
    ),
    #[cfg(unix)]
    (
        "gpu/second-viewer-is-shared-then-notified",
        crate::gpu::second_viewer_is_shared,
    ),
    #[cfg(unix)]
    (
        "gpu/mid-stream-failure-ends-the-connection",
        crate::gpu::mid_stream_failure,
    ),
    #[cfg(unix)]
    (
        "gpu/hardware-buffer-is-filled-before-its-frame",
        crate::gpu::buffer_holds_its_frame,
    ),
    #[cfg(unix)]
    (
        "gpu/viewer-import-failed-with-text",
        crate::gpu::viewer_import_failed,
    ),
    ("gpu/first-frame-is-fresh", crate::gpu::first_frame_is_fresh),
    #[cfg(unix)]
    ("gpu/mode-change-sends-a-path", crate::gpu::mode_change_path),
    #[cfg(target_os = "linux")]
    (
        "gpu/board-lends-the-composed-picture",
        crate::gpu::board_lends_the_composed_picture,
    ),
    #[cfg(target_os = "linux")]
    (
        "gpu/hardware-buffers-outlive-a-head-that-cannot-lend",
        crate::gpu::hardware_buffers_outlive_a_head_that_cannot_lend,
    ),
    #[cfg(target_os = "linux")]
    (
        "gpu/board-state-gives-the-reason",
        crate::gpu::board_state_gives_the_reason,
    ),
    #[cfg(target_os = "linux")]
    (
        "gpu/board-compose-failure-ends-the-connection",
        crate::gpu::board_compose_failure_ends_the_connection,
    ),
    #[cfg(target_os = "linux")]
    (
        "gpu/board-adapter-is-matched",
        crate::gpu::board_adapter_is_matched,
    ),
];

// --- pictures ---

/// The frame as `0x00RRGGBB` words, whichever core format the head uses.
fn picture(f: &FrameLease) -> Vec<u32> {
    let (w, h, stride) = (f.width as usize, f.height as usize, f.stride as usize);
    let swap = f.fourcc == origami_display::v4::wire::FOURCC_XB24;
    let px = f.pixels();
    let mut v = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let o = y * stride + x * 4;
            let p = u32::from_le_bytes(px[o..o + 4].try_into().unwrap()) & 0xFF_FFFF;
            v.push(if swap {
                (p & 0xFF) << 16 | p & 0xFF00 | p >> 16
            } else {
                p
            });
        }
    }
    v
}

fn step_of(pic: &[u32]) -> u32 {
    (0..8).map(|i| (pic[i] & 0xF) << (4 * i)).sum()
}

/// Check the frame equals the picture of the step in its first line; return the step.
fn verify(f: &FrameLease, pat: u32, seed: u64) -> R<(u32, Vec<u32>)> {
    let pic = picture(f);
    let step = step_of(&pic);
    let want = testext::pattern_picture(pat, seed, step, f.width, f.height);
    if let Some(i) = (0..pic.len()).find(|&i| pic[i] != want[i]) {
        let (x, y) = (i as u32 % f.width, i as u32 / f.width);
        return Err(format!(
            "serial {} step {step}: pixel ({x},{y}) is {:06x}, expected {:06x}",
            f.frame.serial, pic[i], want[i]
        ));
    }
    Ok((step, pic))
}

fn check_damage(prev: &[u32], cur: &[u32], f: &FrameLease) -> R<()> {
    let w = f.width as usize;
    for y in 0..f.height {
        if !f.frame.damage.covers_line(y, f.height) {
            let r = y as usize * w..(y as usize + 1) * w;
            ensure!(
                prev[r.clone()] == cur[r],
                "serial {}: line {y} changed outside the damage",
                f.frame.serial
            );
        }
    }
    Ok(())
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// --- framing ---

fn framing_split(c: &Ctx) -> R<()> {
    let mut r = Raw::connect(&c.t)?;
    for b in Raw::hello(1).encode() {
        r.send(&[b])?;
    }
    let end = Instant::now() + WAIT;
    while r.count(|m| matches!(m, ToViewer::Ready)) == 0 {
        ensure!(
            Instant::now() < end,
            "no READY after a one-byte-at-a-time HELLO"
        );
        r.read(ms(50))?;
    }
    let req = wire::Request {
        head: 0,
        kinds: wire::REQ_FRAME,
        frame_seen: 0,
        cursor_seen: 0,
        flags: 0,
    }
    .encode();
    let mut two = req.clone();
    two.extend_from_slice(&req);
    r.send(&two)?;
    let end = Instant::now() + WAIT;
    while r.count(|m| matches!(m, ToViewer::Frame(_))) == 0 {
        ensure!(Instant::now() < end, "no FRAME for two coalesced requests");
        r.read(ms(50))?;
    }
    Ok(())
}

fn raw_ready(c: &Ctx) -> R<Raw> {
    let mut r = Raw::connect(&c.t)?;
    r.handshake(1)?;
    Ok(r)
}

fn plain_request() -> Vec<u8> {
    wire::Request {
        head: 0,
        kinds: wire::REQ_FRAME,
        frame_seen: 0,
        cursor_seen: 0,
        flags: 0,
    }
    .encode()
}

fn framing_unknown(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    for ty in [0x0050u16, 0x7F01] {
        let mut m = wire::Out::new(ty, 0);
        m.u64(0).u64(0);
        r.send(&m.finish())?;
    }
    r.send(&plain_request())?;
    r.read(ms(1000))?;
    ensure!(
        r.count(|m| matches!(m, ToViewer::Frame(_))) > 0,
        "no FRAME after unknown optional types"
    );
    ensure!(
        r.count(|m| matches!(m, ToViewer::Error(_))) == 0,
        "unknown optional type caused an ERROR"
    );
    Ok(())
}

fn framing_must(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    let mut m = wire::Out::new(0x0050, wire::F_MUST);
    m.u64(0);
    r.send(&m.finish())?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::UNSUPPORTED,
        "expected UNSUPPORTED, got code {}",
        e.code
    );
    Ok(())
}

fn framing_short(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    let mut m = plain_request();
    m.truncate(16);
    m[4..8].copy_from_slice(&16u32.to_le_bytes());
    r.send(&m)?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "expected PROTOCOL, got code {}",
        e.code
    );
    Ok(())
}

fn framing_major(c: &Ctx) -> R<()> {
    let mut r = Raw::connect(&c.t)?;
    let mut h = Raw::hello(1);
    h.major = 5;
    r.send(&h.encode())?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::VERSION,
        "expected VERSION, got code {}",
        e.code
    );
    ensure!(
        e.major_min <= 4 && 4 <= e.major_max,
        "range {}..{} does not include 4",
        e.major_min,
        e.major_max
    );
    Ok(())
}

fn framing_reserved(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    let mut k = wire::key(0, 30, 1);
    k[20..24].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    r.send(&k)?;
    r.send(&wire::key(0, 30, 0))?;
    r.send(&plain_request())?;
    r.read(ms(1000))?;
    ensure!(
        r.count(|m| matches!(m, ToViewer::Error(_))) == 0,
        "reserved field caused an ERROR"
    );
    ensure!(
        r.count(|m| matches!(m, ToViewer::Frame(_))) > 0,
        "no FRAME after reserved fields"
    );
    Ok(())
}

fn framing_tail(c: &Ctx) -> R<()> {
    let mut r = Raw::connect(&c.t)?;
    let mut m = Raw::hello(1).encode();
    m[100..104].copy_from_slice(&1000u32.to_le_bytes());
    r.send(&m)?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "expected PROTOCOL, got code {}",
        e.code
    );
    Ok(())
}

/// A version 3 `HELLO` has a zero length field: it is closed, never answered.
fn framing_v3(c: &Ctx) -> R<()> {
    let mut r = Raw::connect(&c.t)?;
    let mut hello = vec![0u8; 48];
    hello[0..2].copy_from_slice(&1u16.to_le_bytes());
    hello[8..12].copy_from_slice(&3u32.to_le_bytes());
    r.send(&hello)?;
    r.read(WAIT)?;
    ensure!(
        r.count(|m| matches!(m, ToViewer::Welcome(_))) == 0,
        "a version 3 HELLO was welcomed"
    );
    ensure!(r.closed, "a version 3 HELLO left the connection open");
    Ok(())
}

// --- handles ---

fn handles_order(c: &Ctx) -> R<()> {
    let r = raw_ready(c)?;
    let mut n = 0;
    for (m, _, raw, fd) in &r.received {
        if let ToViewer::Region(reg) = m {
            n += 1;
            let fd = fd.as_ref().ok_or("REGION without a handle")?;
            let got = handle_size(fd)?;
            ensure!(
                got == reg.size,
                "region {} handle is {got} bytes, message says {}",
                reg.id,
                reg.size
            );
            let tail = u64::from_le_bytes(raw[raw.len() - 8..].try_into().unwrap());
            ensure!(raw.len() >= 16, "HANDLE message under 16 bytes");
            ensure!(
                (tail != 0) == cfg!(windows),
                "trailing handle field is {tail:#x}"
            );
        }
    }
    ensure!(n >= 3, "expected state, feedback and slot regions, saw {n}");
    ensure!(
        r.reader.handles_parsed == n,
        "{} HANDLE messages parsed, {n} regions",
        r.reader.handles_parsed
    );
    Ok(())
}

/// The size of the shared memory `h` names.
fn handle_size(h: &Passed) -> R<u64> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fstat on a descriptor we hold.
        ensure!(
            unsafe { libc::fstat(h.as_raw_fd(), &mut st) } == 0,
            "fstat failed"
        );
        Ok(st.st_size as u64)
    }
    #[cfg(windows)]
    {
        let h = h.try_clone().map_err(|e| e.to_string())?;
        Ok(Mapping::open(h, false).map_err(|e| e.to_string())?.len() as u64)
    }
}

fn handles_window(c: &Ctx) -> R<()> {
    let mut r = Raw::connect(&c.t)?;
    let mut hello = Raw::hello(4);
    hello.features |= wire::feat::RW_PIXELS;
    r.send(&hello.encode())?;
    r.read(ms(500))?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut added = vec![];
    for _ in 0..9 {
        let before = r.reader.handles_parsed;
        let Ok(h) = add_head(&mut ctl) else { break };
        r.read(ms(100))?;
        added.push(h);
        if r.reader.handles_parsed == before && r.reader.handles_parsed >= 32 {
            break;
        }
    }
    r.read(ms(300))?;
    let parsed = r.reader.handles_parsed;
    ensure!(
        parsed <= wire::HANDLE_WINDOW,
        "{parsed} HANDLE messages in flight with none acknowledged"
    );
    let result = if parsed < wire::HANDLE_WINDOW {
        Err(format!(
            "the window never filled ({parsed} handles); the producer has too few heads to test it"
        ))
    } else {
        r.send(&wire::handles_seen(parsed))?;
        r.read(ms(500))?;
        ensure!(
            r.reader.handles_parsed > parsed,
            "no further handles after HANDLES_SEEN"
        );
        Ok(())
    };
    for h in added.into_iter().rev() {
        ctl.restore(h, kind::HEAD, 0, 0, 0);
    }
    result
}

fn handles_viewer(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    let mut m = plain_request();
    m[2] |= wire::F_HANDLE as u8;
    r.send_with_handle(&m)?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "expected PROTOCOL, got code {}",
        e.code
    );
    Ok(())
}

/// A connection ends with handles started but not taken; the next `HELLO`
/// names its taken count and `ORPHANS` lists exactly the rest.
#[cfg(windows)]
fn handles_orphans(c: &Ctx) -> R<()> {
    use std::os::windows::io::IntoRawHandle;
    let mut a = raw_ready(c)?;
    let (viewer_id, session_id) = a
        .received
        .iter()
        .find_map(|(m, ..)| match m {
            ToViewer::Welcome(w) => Some((w.viewer_id, w.session_id)),
            _ => None,
        })
        .ok_or("no WELCOME")?;
    // Region messages in order, each with the value in its trailing field.
    let values: Vec<u64> = a
        .received
        .iter()
        .filter(|(m, ..)| matches!(m, ToViewer::Region(_)))
        .map(|(_, _, raw, _)| u64::from_le_bytes(raw[raw.len() - 8..].try_into().unwrap()))
        .collect();
    let n = values.len();
    ensure!(n >= 4, "expected at least four regions, saw {n}");
    // The last two stand for handles this viewer never took: keep them open
    // so the producer's naming of them can be checked.
    let kept: Vec<_> = a
        .received
        .iter_mut()
        .rev()
        .filter_map(|r| r.3.take())
        .take(2)
        .collect();
    let kept: Vec<u64> = kept
        .into_iter()
        .map(|h| h.into_raw_handle() as usize as u64)
        .collect();
    ensure!(
        kept.len() == 2 && values[n - 2..].iter().all(|v| kept.contains(v)),
        "kept handles are not the last two"
    );
    drop(a);
    std::thread::sleep(Duration::from_millis(200));
    let mut b = Raw::connect(&c.t)?;
    let mut h = Raw::hello(1);
    h.prev_viewer_id = viewer_id;
    h.prev_session_id = session_id;
    h.prev_handles_taken = (n - 2) as u64;
    b.send(&h.encode())?;
    let end = Instant::now() + WAIT;
    while b.count(|m| matches!(m, ToViewer::Ready)) == 0 {
        ensure!(Instant::now() < end, "no READY");
        b.read(ms(50))?;
    }
    let got = b
        .received
        .iter()
        .find_map(|(m, ..)| match m {
            ToViewer::Orphans(o) => Some(o.clone()),
            _ => None,
        })
        .ok_or("no ORPHANS after a HELLO naming a previous connection")?;
    let want = vec![(n as u64 - 1, values[n - 2]), (n as u64, values[n - 1])];
    ensure!(got == want, "ORPHANS {got:?}, expected {want:?}");
    for v in kept {
        origami_display::v4::sys::close_orphan(v);
    }
    Ok(())
}

/// A `HELLO` naming more taken handles than the previous connection was sent is a
/// protocol error, not a recovery.
#[cfg(windows)]
fn handles_orphans_bad_count(c: &Ctx) -> R<()> {
    let a = raw_ready(c)?;
    let (viewer_id, session_id) = a
        .received
        .iter()
        .find_map(|(m, ..)| match m {
            ToViewer::Welcome(w) => Some((w.viewer_id, w.session_id)),
            _ => None,
        })
        .ok_or("no WELCOME")?;
    let sent = a.reader.handles_parsed;
    drop(a);
    std::thread::sleep(ms(200));
    let mut b = Raw::connect(&c.t)?;
    let mut h = Raw::hello(1);
    h.prev_viewer_id = viewer_id;
    h.prev_session_id = session_id;
    h.prev_handles_taken = sent + 1000;
    b.send(&h.encode())?;
    let e = b.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "expected PROTOCOL for {} taken of {sent} sent, got code {}",
        sent + 1000,
        e.code
    );
    Ok(())
}

fn handles_bad_seen(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    r.send(&wire::handles_seen(1_000_000))?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "expected PROTOCOL for a count above the sent, got {}",
        e.code
    );
    let mut r = raw_ready(c)?;
    let n = r.reader.handles_parsed;
    r.send(&wire::handles_seen(n))?;
    r.send(&wire::handles_seen(n - 1))?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "expected PROTOCOL for a count going backwards, got {}",
        e.code
    );
    Ok(())
}

/// The region cannot be resized, and maps writable only when it should.
#[cfg(target_os = "linux")]
fn check_region(reg: &wire::Region, h: &Passed, writable_expected: bool) -> R<()> {
    use std::os::fd::AsRawFd;
    let fd = h.as_raw_fd();
    // SAFETY: fcntl and ftruncate on a descriptor we hold.
    let seals = unsafe { libc::fcntl(fd, libc::F_GET_SEALS) };
    ensure!(seals >= 0, "region {} is not a sealed memfd", reg.id);
    let need = 1 | 2 | 4;
    ensure!(
        seals & need == need,
        "region {} seals {seals:#x} lack SHRINK, GROW or SEAL",
        reg.id
    );
    ensure!(
        unsafe { libc::ftruncate(fd, (reg.size / 2) as libc::off_t) } != 0,
        "region {} can be shrunk",
        reg.id
    );
    ensure!(
        unsafe { libc::ftruncate(fd, (reg.size * 2) as libc::off_t) } != 0,
        "region {} can be grown",
        reg.id
    );
    let ro = seals & 16 != 0;
    ensure!(
        ro != writable_expected,
        "region {} kind {} FUTURE_WRITE seal is {ro}",
        reg.id,
        reg.kind
    );
    // SAFETY: a probe mapping, unmapped at once.
    let writable = unsafe {
        let p = libc::mmap(
            std::ptr::null_mut(),
            reg.size as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd,
            0,
        );
        if p == libc::MAP_FAILED {
            false
        } else {
            libc::munmap(p, reg.size as usize);
            true
        }
    };
    ensure!(
        writable == writable_expected,
        "region {} kind {}: writable mapping {writable} (expected {writable_expected})",
        reg.id,
        reg.kind
    );
    Ok(())
}

/// A section has a fixed size by construction; what is left to check is the
/// handle's access.
#[cfg(windows)]
fn check_region(reg: &wire::Region, h: &Passed, writable_expected: bool) -> R<()> {
    let dup = || h.try_clone().map_err(|e| e.to_string());
    Mapping::map(dup()?, reg.size, false, Expect::Nothing)
        .map_err(|e| format!("region {}: {e}", reg.id))?;
    let writable = Mapping::map(dup()?, reg.size, true, Expect::Nothing).is_ok();
    ensure!(
        writable == writable_expected,
        "region {} kind {}: writable mapping {writable} (expected {writable_expected})",
        reg.id,
        reg.kind
    );
    Ok(())
}

/// A macOS shm object has no seals, so all that can be checked is that it maps.
#[cfg(all(unix, not(target_os = "linux")))]
fn check_region(reg: &wire::Region, h: &Passed, _writable_expected: bool) -> R<()> {
    let dup = h.try_clone().map_err(|e| e.to_string())?;
    Mapping::map(dup, reg.size, false, Expect::Nothing)
        .map(drop)
        .map_err(|e| format!("region {}: {e}", reg.id))
}

fn regions_seals(c: &Ctx) -> R<()> {
    for rw in [false, true] {
        let mut r = Raw::connect(&c.t)?;
        let mut h = Raw::hello(1);
        if rw {
            h.features |= wire::feat::RW_PIXELS;
        }
        r.send(&h.encode())?;
        let end = Instant::now() + WAIT;
        while r.count(|m| matches!(m, ToViewer::Ready)) == 0 {
            ensure!(Instant::now() < end, "no READY");
            r.read(ms(50))?;
        }
        let mut slots = 0;
        for (m, _, _, fd) in &r.received {
            let ToViewer::Region(reg) = m else { continue };
            ensure!(
                reg.size % wire::REGION_ALIGN == 0,
                "region {} size {} is not a multiple of 64 KiB",
                reg.id,
                reg.size
            );
            let h = fd.as_ref().ok_or("REGION without a handle")?;
            let writable_expected =
                reg.kind == wire::KIND_FEEDBACK || (reg.kind == wire::KIND_SLOT && rw);
            if reg.kind == wire::KIND_SLOT {
                slots += 1;
            }
            check_region(reg, h, writable_expected)?;
        }
        ensure!(slots >= 2, "fewer than 2 slots");
    }
    Ok(())
}

// --- flow ---

/// Request until a frame shows (`pat`, `step`). A producer that composes
/// asynchronously may first serve the picture from before the stimulus.
fn settle(v: &mut V, pat: u32, step: u32) -> R<FrameLease> {
    let end = Instant::now() + WAIT;
    loop {
        let f = v.get(0, false)?;
        let pic = picture(&f);
        if step_of(&pic) == step
            && pic == testext::pattern_picture(pat, SEED, step, f.width, f.height)
        {
            return Ok(f);
        }
        ensure!(
            Instant::now() < end,
            "the picture never became step {step} of pattern {pat}"
        );
    }
}

/// Apply a stimulus, wait for the producer to settle and return the frame showing it.
fn start_pat(v: &mut V, pat: u32, step: u32) -> R<FrameLease> {
    v.pat(0, pat, SEED, step)?;
    let f = settle(v, pat, step)?;
    std::thread::sleep(ms(60));
    Ok(f)
}

fn lent_no_write(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut b = V::connect(&c.t, &Opts::default().no_input())?;
    let fa = start_pat(&mut a, pattern::LINES, 0)?;
    let hash = |f: &FrameLease| {
        f.pixels()
            .iter()
            .fold(0u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
    };
    let (before, serial) = (hash(&fa), fa.frame.serial);
    for i in 1..=100 {
        b.pat(0, pattern::LINES, SEED, i)?;
        let f = b.get(0, false)?;
        verify(&f, pattern::LINES, SEED)?;
    }
    ensure!(
        hash(&fa) == before,
        "slot of lent frame {serial} changed while another viewer drove 100 steps"
    );
    Ok(())
}

fn credit_ceiling(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default().credit(2))?;
    let mut held = vec![];
    let mut step = 0;
    for _ in 0..12 {
        step += 1;
        v.pat(0, pattern::SOLID, SEED, step)?;
        v.s.request(0, false).map_err(|e| e.to_string())?;
        for f in v.collect(ms(120))? {
            held.push(f);
        }
        ensure!(held.len() <= 2, "{} leases held with credit 2", held.len());
    }
    ensure!(
        held.len() == 2,
        "expected 2 frames, received {}",
        held.len()
    );
    let s = v.stats()?;
    // Frames were queued, so a count of 0 means the counter was read from the wrong bytes.
    ensure!(
        s.max_queued >= 1,
        "STATS max_queued is 0 after {} frames: wrong STATS layout?",
        held.len()
    );
    ensure!(
        s.max_queued <= 1,
        "{} frames were wholly queued at once",
        s.max_queued
    );
    Ok(())
}

fn flow_last_frame(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let f = start_pat(&mut v, pattern::SOLID, 1)?;
    let n = f.frame.serial;
    v.pat(0, pattern::SOLID, SEED, 2)?;
    v.s.request(0, false).map_err(|e| e.to_string())?;
    v.quiet(QUIET, "credit is used up")?;
    f.release();
    let g = v.frame_or_fail("after the release re-sent the request")?;
    ensure!(
        g.frame.serial > n,
        "serial {} is not newer than {n}",
        g.frame.serial
    );
    Ok(())
}

fn flow_pending(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut v, pattern::SOLID, 1)?.release_quiet();
    v.pat(0, pattern::SOLID, SEED, 2)?;
    v.sync()?;
    std::thread::sleep(ms(100));
    let f = v.get(0, false)?;
    // An asynchronous producer may serve the old picture first; it must still catch up.
    let f = if step_of(&picture(&f)) == 2 {
        f
    } else {
        settle(&mut v, pattern::SOLID, 2)?
    };
    verify(&f, pattern::SOLID, SEED)?;
    Ok(())
}

/// Add a test head and return its number, as the producer announces it.
fn add_head(ctl: &mut V) -> R<u32> {
    let n0 = ctl.s.head_count() as u32;
    ctl.stim(n0, kind::HEAD, 0, 0, 1)?;
    ctl.sync()?;
    let n1 = ctl.s.head_count() as u32;
    ensure!(n1 > n0, "no HEAD announced a new test head");
    Ok(n1 - 1)
}

fn flow_still_head(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let h = add_head(&mut ctl)?;
    let r = (|| -> R<()> {
        let mut v = V::connect(&c.t, &Opts::default().no_input())?;
        let f = v.get(h, false)?;
        ensure!(f.frame.serial >= 1, "serial {}", f.frame.serial);
        ensure!(
            f.frame.damage == Damage::Whole,
            "first frame damage is {:?}",
            f.frame.damage
        );
        Ok(())
    })();
    ctl.restore(h, kind::HEAD, 0, 0, 0);
    r
}

fn flow_rehome_lease(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let f = start_pat(&mut v, pattern::SOLID, 1)?;
    let (n, seq) = (f.frame.serial, f.frame.lease_seq);
    f.release_quiet();
    v.send(&wire::import_failed(rehome_region(&v)?, 3))?;
    v.item(WAIT, |i| matches!(i, Item::Head(_)).then_some(()))?
        .ok_or("no HEAD after IMPORT_FAILED")?;
    v.s.request(0, false).map_err(|e| e.to_string())?;
    let g = v.frame_or_fail("the re-homed viewer on a still screen")?;
    ensure!(
        g.frame.serial == n,
        "serial {} after re-home, expected {n}",
        g.frame.serial
    );
    ensure!(
        g.frame.lease_seq > seq,
        "lease_seq {} did not grow past {seq}",
        g.frame.lease_seq
    );
    ensure!(
        g.frame.damage == Damage::Whole,
        "damage {:?}",
        g.frame.damage
    );
    let hash = g.pixels().to_vec();
    v.pat(0, pattern::SOLID, SEED, 2)?;
    v.s.request(0, false).map_err(|e| e.to_string())?;
    v.quiet(QUIET, "the held slot has used the credit")?;
    ensure!(g.pixels() == hash, "held slot changed");
    Ok(())
}

fn rehome_region(v: &V) -> R<u32> {
    v.head(0)?
        .slot_region
        .first()
        .copied()
        .ok_or_else(|| "head 0 has no slots".to_string())
}

fn flow_race_mark(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut v, pattern::LINES, 0)?.release_quiet();
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    ctl.control(op::DELAYED_MARK, 0, 0, 40_000)?;
    ctl.pat(0, pattern::LINES, SEED, 3)?;
    ctl.sync()?;
    v.s.request(0, false).map_err(|e| e.to_string())?;
    let f = v.frame_or_fail("a request that landed between the mark's bit and flag")?;
    let f = if step_of(&picture(&f)) == 3 {
        f
    } else {
        settle(&mut v, pattern::LINES, 3)?
    };
    verify(&f, pattern::LINES, SEED)?;
    Ok(())
}

fn flow_unchanged_newer(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut b = V::connect(&c.t, &Opts::default().no_input())?;
    let fa = start_pat(&mut a, pattern::SOLID, 1)?;
    let n = fa.frame.serial;
    fa.release_quiet();
    b.pat(0, pattern::SOLID, SEED, 2)?;
    let fb = settle(&mut b, pattern::SOLID, 2)?;
    ensure!(
        fb.frame.serial > n,
        "viewer B's frame {} is not newer than {n}",
        fb.frame.serial
    );
    std::thread::sleep(ms(30));
    let g = a.get(0, true)?;
    ensure!(
        g.frame.serial == fb.frame.serial,
        "A got serial {}, expected {}",
        g.frame.serial,
        fb.frame.serial
    );
    Ok(())
}

fn flow_no_unchanged(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut v, pattern::SOLID, 1)?.release_quiet();
    std::thread::sleep(ms(30));
    let s0 = v.stats()?;
    v.s.request(0, true).map_err(|e| e.to_string())?;
    v.quiet(ms(400), "SAMPLE_NOW with nothing changed")?;
    let s1 = v.stats()?;
    ensure!(
        s1.publishes == s0.publishes,
        "N rose from {} to {} with no change",
        s0.publishes,
        s1.publishes
    );
    Ok(())
}

fn flow_retries(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let (mut last_serial, mut last_seq) = (0, 0);
    for i in 1..=45u32 {
        v.pat(0, pattern::LINES, SEED, i)?;
        let f = v.get(0, i % 2 == 0)?;
        ensure!(
            f.frame.serial > last_serial,
            "serial {} after {last_serial}",
            f.frame.serial
        );
        ensure!(
            f.frame.lease_seq > last_seq,
            "lease_seq {} after {last_seq}",
            f.frame.lease_seq
        );
        (last_serial, last_seq) = (f.frame.serial, f.frame.lease_seq);
        match i % 3 {
            0 => {
                f.release_quiet();
                v.s.request(0, false).map_err(|e| e.to_string())?;
            }
            1 => {
                v.s.request(0, false).map_err(|e| e.to_string())?;
                f.release_quiet();
            }
            _ => f.release(),
        }
        for g in v.collect(ms(20))? {
            ensure!(
                g.frame.serial > last_serial && g.frame.lease_seq > last_seq,
                "a retry re-delivered serial {}",
                g.frame.serial
            );
            (last_serial, last_seq) = (g.frame.serial, g.frame.lease_seq);
        }
    }
    Ok(())
}

// --- SAMPLE_NOW ---

fn sn_basic(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut v, pattern::LINES, 0)?.release_quiet();
    for i in 1..=25u32 {
        std::thread::sleep(ms(25));
        v.pat(0, pattern::LINES, SEED, i)?;
        let f = v.get(0, true)?;
        let (step, _) = verify(&f, pattern::LINES, SEED)?;
        ensure!(step >= i, "SAMPLE_NOW after step {i} returned step {step}");
    }
    Ok(())
}

fn sn_bound(c: &Ctx) -> R<()> {
    for credit in [1, 2] {
        let mut a = V::connect(&c.t, &Opts::default().credit(credit))?;
        let mut b = V::connect(&c.t, &Opts::default().no_input())?;
        let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
        start_pat(&mut a, pattern::SOLID, 1)?.release_quiet();
        b.pat(0, pattern::SOLID, SEED, 2)?;
        b.get(0, false)?.release_quiet();
        std::thread::sleep(ms(40));
        ensure!(ctl.control(op::HOLD_SAMPLE, 0, 0, 0)? == 0, "hold refused");
        a.pat(0, pattern::SOLID, SEED, 3)?;
        a.s.request(0, true).map_err(|e| e.to_string())?;
        if credit == 2 {
            a.s.request(0, false).map_err(|e| e.to_string())?;
        }
        a.quiet(ms(300), "SAMPLE_NOW while its sample is held")?;
        ensure!(
            ctl.control(op::RELEASE_SAMPLE, 0, 0, 0)? == 0,
            "no sample was held"
        );
        let f = a.frame_or_fail("after the held sample completed")?;
        let (step, _) = verify(&f, pattern::SOLID, SEED)?;
        ensure!(
            step == 3,
            "frame shows step {step}, expected A's step 3 (credit {credit})"
        );
    }
    // No free credit: nothing is sampled for the request, and it is bound only when credit frees.
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let held = start_pat(&mut a, pattern::SOLID, 4)?;
    let s0 = ctl.stats()?;
    a.pat(0, pattern::SOLID, SEED, 5)?;
    a.s.request(0, true).map_err(|e| e.to_string())?;
    std::thread::sleep(ms(250));
    let s1 = ctl.stats()?;
    ensure!(
        s1.samples == s0.samples,
        "{} samples ran for a viewer with no free credit",
        s1.samples - s0.samples
    );
    ensure!(ctl.control(op::HOLD_SAMPLE, 0, 0, 0)? == 0, "hold refused");
    held.release();
    a.quiet(ms(300), "the bound sample is held")?;
    ctl.control(op::RELEASE_SAMPLE, 0, 0, 0)?;
    let f = a.frame_or_fail("after credit freed and the sample completed")?;
    let (step, _) = verify(&f, pattern::SOLID, SEED)?;
    ensure!(step == 5, "frame shows step {step}, expected 5");
    Ok(())
}

// --- pixels ---

fn pix_damage(c: &Ctx) -> R<()> {
    for pat in [pattern::SOLID, pattern::BAR, pattern::LINES] {
        let mut v = V::connect(&c.t, &Opts::default())?;
        let first = v.get(0, false)?;
        ensure!(
            first.frame.damage == Damage::Whole,
            "a new viewer's first frame has damage {:?}",
            first.frame.damage
        );
        first.release_quiet();
        let f = start_pat(&mut v, pat, 0)?;
        let (_, mut prev) = verify(&f, pat, SEED)?;
        f.release();
        for i in 1..=30u32 {
            v.pat(0, pat, SEED, i * if pat == pattern::LINES { 1 } else { 3 })?;
            let f = v.get(0, false)?;
            let (_, cur) = verify(&f, pat, SEED)?;
            check_damage(&prev, &cur, &f)?;
            prev = cur;
        }
    }
    Ok(())
}

fn pix_complete(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut a, pattern::LINES, 99)?.release_quiet();
    let mut b = V::connect(&c.t, &Opts::default().credit(2).no_input())?;
    let (mut pa, mut pb): (Option<Vec<u32>>, Option<Vec<u32>>) = (None, None);
    let mut held = std::collections::VecDeque::new();
    for i in 0..60u32 {
        a.pat(0, pattern::LINES, SEED, i)?;
        let f = a.get(0, false)?;
        let (_, cur) = verify(&f, pattern::LINES, SEED)?;
        if let Some(p) = &pa {
            check_damage(p, &cur, &f)?;
        }
        pa = Some(cur);
        f.release();
        if i % 2 == 0 {
            let g = b.get(0, false)?;
            let (_, cur) = verify(&g, pattern::LINES, SEED)?;
            if let Some(p) = &pb {
                check_damage(p, &cur, &g)?;
            }
            pb = Some(cur);
            held.push_back(g);
            if held.len() > 1 {
                held.pop_front();
            }
        }
    }
    Ok(())
}

fn pix_two_sets(c: &Ctx) -> R<()> {
    let mut ro = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut ro, pattern::LINES, 99)?.release_quiet();
    let mut rw = V::connect(&c.t, &Opts::default().rw().no_input())?;
    let steps = [
        0u32, 1, 2, 3, 9, 10, 4, 5, 3, 11, 12, 2, 13, 14, 6, 7, 20, 21, 8, 22,
    ];
    let (mut p1, mut p2): (Option<Vec<u32>>, Option<Vec<u32>>) = (None, None);
    for (k, &s) in steps.iter().enumerate() {
        ro.pat(0, pattern::LINES, SEED, s)?;
        let (v, prev) = if k % 2 == 0 {
            (&mut ro, &mut p1)
        } else {
            (&mut rw, &mut p2)
        };
        let f = v.get(0, false)?;
        let (_, cur) = verify(&f, pattern::LINES, SEED)?;
        if let Some(p) = prev {
            check_damage(p, &cur, &f)?;
        }
        *prev = Some(cur);
    }
    Ok(())
}

fn pix_concurrent(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut b = V::connect(&c.t, &Opts::default().rw().no_input())?;
    let mut d = V::connect(&c.t, &Opts::default().credit(2).no_input())?;
    start_pat(&mut a, pattern::LINES, 99)?.release_quiet();
    let t = c.t.clone();
    let stepper = std::thread::spawn(move || -> R<()> {
        let s = V::connect(&t, &Opts::default().no_input())?;
        let end = Instant::now() + ms(1000);
        let mut i = 0u32;
        while Instant::now() < end {
            s.pat(0, pattern::LINES, SEED, i)?;
            i += 1;
            if i.is_multiple_of(8) {
                std::thread::sleep(ms(1));
            }
        }
        s.s.socket().shutdown(std::net::Shutdown::Both).ok();
        Ok(())
    });
    // Frames come as the stepper pauses and after it stops, which a loaded
    // runner can delay; keep asking until three arrive, within a bound.
    let floor = Instant::now() + ms(1200);
    let end = Instant::now() + ms(10_000);
    let mut seen = 0;
    while Instant::now() < floor || (seen < 3 && Instant::now() < end) {
        for v in [&mut a, &mut b, &mut d] {
            v.s.request(0, false).map_err(|e| e.to_string())?;
            if let Some(f) = v.frame(ms(40))? {
                verify(&f, pattern::LINES, SEED)?;
                seen += 1;
            }
        }
    }
    ensure!(
        seen >= 3,
        "only {seen} frames reached three viewers in 10 s"
    );
    stepper
        .join()
        .map_err(|_| "stepper panicked".to_string())??;
    Ok(())
}

// --- sets ---

fn sets_slot_list(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default().credit(2))?;
    let f1 = start_pat(&mut a, pattern::SOLID, 1)?;
    a.pat(0, pattern::SOLID, SEED, 2)?;
    let f2 = a.get(0, false)?;
    let (h1, h2) = (f1.pixels().to_vec(), f2.pixels().to_vec());
    let before = a.head(0)?.mode_serial;
    {
        let b = V::connect(&c.t, &Opts::default().no_input())?;
        b.s.socket().shutdown(std::net::Shutdown::Both).ok();
    }
    std::thread::sleep(ms(200));
    a.collect(ms(100))?;
    ensure!(
        f1.pixels() == h1 && f2.pixels() == h2,
        "a held slot changed when another viewer joined and left"
    );
    ensure!(
        a.head(0)?.mode_serial == before,
        "mode_serial changed with the slot list"
    );
    f2.release();
    f1.release();
    a.pat(0, pattern::SOLID, SEED, 3)?;
    verify(&a.get(0, false)?, pattern::SOLID, SEED)?;
    Ok(())
}

fn sets_head_resets_nothing(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut a, pattern::SOLID, 1)?.release_quiet();
    a.s.request(0, false).map_err(|e| e.to_string())?;
    a.sync()?;
    a.quiet(QUIET, "nothing changed")?;
    let _b = V::connect(&c.t, &Opts::default().credit(2).no_input())?;
    a.quiet(ms(500), "a second viewer joined and resized the set")?;
    Ok(())
}

fn sets_rehoming(c: &Ctx) -> R<()> {
    for reason in [3u32, 7] {
        let mut v = V::connect(&c.t, &Opts::default())?;
        let f = start_pat(&mut v, pattern::SOLID, 1)?;
        let old = v.head(0)?.slot_region.clone();
        let n = f.frame.serial;
        f.release_quiet();
        v.send(&wire::import_failed(old[0], reason))?;
        let h = v
            .item(WAIT, |i| {
                if let Item::Head(h) = i {
                    Some(h.clone())
                } else {
                    None
                }
            })?
            .ok_or("no HEAD")?;
        if reason == 3 {
            ensure!(
                h.slot_region.iter().all(|r| !old.contains(r)),
                "reason 3 kept the old regions"
            );
        }
        v.s.request(0, false).map_err(|e| e.to_string())?;
        let g = v.frame_or_fail("after re-homing on a still screen")?;
        ensure!(
            g.frame.serial == n && g.frame.damage == Damage::Whole,
            "reason {reason}: serial {} damage {:?}",
            g.frame.serial,
            g.frame.damage
        );
        verify(&g, pattern::SOLID, SEED)?;
        g.release_quiet();
        v.send(&wire::set_storage(0, [1, 0, 0, 0, 0, 0, 0, 0]))?;
        v.item(WAIT, |i| matches!(i, Item::Head(_)).then_some(()))?
            .ok_or("no HEAD after SET_STORAGE")?;
        v.s.request(0, false).map_err(|e| e.to_string())?;
        v.frame_or_fail("after SET_STORAGE")?;
    }
    let mut v = V::connect(&c.t, &Opts::default())?;
    let f = start_pat(&mut v, pattern::SOLID, 1)?;
    let r = f.frame.region;
    f.release_quiet();
    v.send(&wire::import_failed(r, 5))?;
    let h = v
        .item(WAIT, |i| {
            if let Item::Head(h) = i {
                Some(h.clone())
            } else {
                None
            }
        })?
        .ok_or("no HEAD after reason 5")?;
    ensure!(
        h.flags & wire::HEAD_TOO_LARGE != 0 && h.slot_region.is_empty(),
        "reason 5 did not mark the head too large"
    );
    Ok(())
}

/// The first slot region the producer lists for head 0 to a raw viewer.
fn raw_slot(r: &Raw) -> R<u32> {
    r.received
        .iter()
        .find_map(|(m, ..)| match m {
            ToViewer::Head(h) if h.head == 0 => h.slot_region.first().copied(),
            _ => None,
        })
        .ok_or_else(|| "no slot listed for head 0".to_string())
}

/// A request recorded on a still screen survives a re-home and is answered by it.
fn sets_rehome_recorded(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let f = start_pat(&mut v, pattern::SOLID, 1)?;
    let n = f.frame.serial;
    f.release_quiet();
    v.s.request(0, false).map_err(|e| e.to_string())?;
    v.quiet(QUIET, "a still screen has nothing new")?;
    v.send(&wire::import_failed(rehome_region(&v)?, 3))?;
    v.item(WAIT, |i| matches!(i, Item::Head(_)).then_some(()))?
        .ok_or("no HEAD after IMPORT_FAILED")?;
    let g = v.frame_or_fail("the recorded request after the re-home")?;
    ensure!(
        g.frame.serial == n && g.frame.damage == Damage::Whole,
        "serial {} damage {:?}, expected whole serial {n}",
        g.frame.serial,
        g.frame.damage
    );
    Ok(())
}

/// A storage class refused with no other class to move to ends the session.
fn sets_class_refused(c: &Ctx) -> R<()> {
    let mut r = raw_ready(c)?;
    let region = raw_slot(&r)?;
    r.send(&wire::import_failed(region, wire::import_reason::CLASS))?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::UNSUPPORTED,
        "expected UNSUPPORTED, got code {}",
        e.code
    );
    Ok(())
}

/// `SET_STORAGE` for every head re-homes; a list without shared memory is refused.
fn sets_storage_needs_shm(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let f = start_pat(&mut v, pattern::SOLID, 1)?;
    let n = f.frame.serial;
    f.release_quiet();
    v.send(&wire::set_storage(u32::MAX, [1, 0, 0, 0, 0, 0, 0, 0]))?;
    v.item(WAIT, |i| matches!(i, Item::Head(_)).then_some(()))?
        .ok_or("no HEAD after SET_STORAGE for every head")?;
    v.s.request(0, false).map_err(|e| e.to_string())?;
    let g = v.frame_or_fail("after SET_STORAGE for every head")?;
    ensure!(
        g.frame.serial == n && g.frame.damage == Damage::Whole,
        "serial {} damage {:?}, expected whole serial {n}",
        g.frame.serial,
        g.frame.damage
    );
    let mut r = raw_ready(c)?;
    r.send(&wire::set_storage(u32::MAX, [2, 0, 0, 0, 0, 0, 0, 0]))?;
    let e = r.error(WAIT)?;
    ensure!(
        e.code == wire::err::PROTOCOL,
        "a list without shared memory: expected PROTOCOL, got code {}",
        e.code
    );
    Ok(())
}

// --- heads ---

fn heads_mode(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    start_pat(&mut v, pattern::SOLID, 1)?.release_quiet();
    let ms0 = v.head(0)?.mode_serial;
    let (nw, nh) = (c.w + 8, c.h + 8);
    let res = (|| -> R<()> {
        ensure!(ctl.control(op::HOLD_SAMPLE, 0, 0, 0)? == 0, "hold refused");
        ctl.stim(0, kind::MODE, nw as u64 | (nh as u64) << 16, 0, 0)?;
        ctl.sync()?;
        v.s.request(0, false).map_err(|e| e.to_string())?;
        v.quiet(ms(300), "the new mode's first sample is held")?;
        ensure!(
            ctl.control(op::RELEASE_SAMPLE, 0, 0, 0)? == 0,
            "no sample held"
        );
        let h = v.head(0)?;
        ensure!(
            h.mode_serial == ms0 + 1 && h.width == nw && h.height == nh,
            "HEAD did not change by one mode: {h:?}, was serial {ms0}"
        );
        let f = v.frame_or_fail("the new mode's first frame")?;
        ensure!(
            f.frame.mode_serial == h.mode_serial,
            "FRAME carries the old mode"
        );
        ensure!(
            f.frame.damage == Damage::Whole,
            "damage {:?}",
            f.frame.damage
        );
        ensure!(
            f.width == nw && f.pixels().chunks(4).take(1).all(|p| p[..3] == [0, 0, 0]),
            "new mode is not black"
        );
        Ok(())
    })();
    ctl.restore(0, kind::MODE, c.w as u64 | (c.h as u64) << 16, 0, 0);
    res?;
    // A removed head's requests are dropped.
    let mut a = V::connect(&c.t, &Opts::default().no_input())?;
    let hn = add_head(&mut a)?;
    let mut b = V::connect(&c.t, &Opts::default().no_input())?;
    b.get(hn, false)?.release_quiet();
    b.s.request(hn, false).map_err(|e| e.to_string())?;
    a.stim(hn, kind::HEAD, 0, 0, 0)?;
    a.sync()?;
    b.quiet(ms(300), "the head was removed")?;
    Ok(())
}

/// A mode past what a head can be is nothing: no head that size is announced, and a valid
/// mode still works afterwards.
fn heads_mode_too_large(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default().no_input())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    start_pat(&mut v, pattern::SOLID, 1)?.release_quiet();
    let res = (|| -> R<()> {
        for (w, h) in [(20_000u64, 8u64), (8, 20_000)] {
            ctl.stim(0, kind::MODE, w | h << 16, 0, 0)?;
            ctl.sync()?;
            v.collect(ms(150))?;
            let head = v.head(0)?;
            ensure!(
                head.width <= 16384 && head.height <= 16384,
                "a {w}x{h} mode was announced as {}x{}",
                head.width,
                head.height
            );
        }
        ctl.stim(0, kind::MODE, 64 | 32 << 16, 0, 0)?;
        ctl.sync()?;
        let f = v.get(0, false)?;
        ensure!(
            (f.width, f.height) == (64, 32),
            "{}x{} after a valid mode",
            f.width,
            f.height
        );
        Ok(())
    })();
    ctl.restore(0, kind::MODE, c.w as u64 | (c.h as u64) << 16, 0, 0);
    res
}

/// A removed head's slots go once the last lease on them is released.
fn heads_removal_frees(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default().no_input())?;
    let hn = add_head(&mut a)?;
    let res = (|| -> R<()> {
        let mut v = V::connect(&c.t, &Opts::default().no_input())?;
        let f = v.get(hn, false)?;
        let before = v.stats()?.retained_bytes;
        a.stim(hn, kind::HEAD, 0, 0, 0)?;
        a.sync()?;
        v.collect(ms(200))?;
        ensure!(
            v.head(hn)?.flags & wire::HEAD_PRESENT == 0,
            "the head is still present"
        );
        let held = v.stats()?.retained_bytes;
        ensure!(
            held == before,
            "retained {held} bytes with a lease held, {before} before the removal"
        );
        f.release_quiet();
        // The release is noticed when the viewer next speaks.
        v.stats()?;
        let after = v.stats()?.retained_bytes;
        ensure!(
            after < before,
            "retained {after} bytes after the release, {before} before"
        );
        Ok(())
    })();
    if res.is_err() {
        a.restore(hn, kind::HEAD, 0, 0, 0);
    }
    res
}

fn heads_disconnect(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default().credit(2))?;
    let mut b = V::connect(&c.t, &Opts::default().no_input())?;
    let f = start_pat(&mut a, pattern::LINES, 0)?;
    let kept = f.shm().unwrap().clone();
    let len = f.stride as usize * f.height as usize;
    // SAFETY: the lease is still alive here.
    let snap: Vec<u8> = unsafe { kept.bytes(0, len) }.to_vec();
    std::mem::forget(f);
    b.pat(0, pattern::LINES, SEED, 1)?;
    b.get(0, false)?.release_quiet();
    let s0 = b.stats()?;
    a.s.socket().shutdown(std::net::Shutdown::Both).ok();
    drop(a);
    std::thread::sleep(ms(100));
    for i in 2..40u32 {
        b.pat(0, pattern::LINES, SEED, i)?;
        verify(&b.get(0, false)?, pattern::LINES, SEED)?;
    }
    // SAFETY: only our own read of a retired mapping.
    ensure!(
        unsafe { kept.bytes(0, len) } == &snap[..],
        "a retired slot changed after its viewer left"
    );
    let s1 = b.stats()?;
    let per = (s1.lines_stored - s0.lines_stored) / (s1.publishes - s0.publishes).max(1);
    ensure!(
        per < c.h as u64,
        "{per} lines stored per publish: every publish rewrote the whole head"
    );
    Ok(())
}

fn heads_cancel(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let f = start_pat(&mut a, pattern::LINES, 0)?;
    let (_, prev) = verify(&f, pattern::LINES, SEED)?;
    f.release_quiet();
    ensure!(
        ctl.control(op::HOLD_WRITES, 0, a.id, 0)? == 0,
        "hold refused"
    );
    ctl.pat(0, pattern::LINES, SEED, 5)?;
    ctl.sync()?;
    a.s.request(0, false).map_err(|e| e.to_string())?;
    std::thread::sleep(ms(150));
    ensure!(
        ctl.control(op::RETIRE_QUEUED, 0, a.id, 0)? == 0,
        "no wholly queued FRAME to retire"
    );
    a.s.request(0, false).map_err(|e| e.to_string())?;
    a.sync_blind();
    ensure!(
        ctl.control(op::RESUME_WRITES, 0, a.id, 0)? == 0,
        "resume refused"
    );
    let g = a.frame_or_fail("a fresh frame after the cancelled one")?;
    let (step, cur) = verify(&g, pattern::LINES, SEED)?;
    ensure!(step == 5, "step {step}");
    check_damage(&prev, &cur, &g)?;
    a.quiet(QUIET, "one frame answers both requests")?;
    Ok(())
}

fn heads_cancel_rehome(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let f = start_pat(&mut a, pattern::SOLID, 1)?;
    let (n, seq) = (f.frame.serial, f.frame.lease_seq);
    let r = f.frame.region;
    f.release_quiet();
    a.send(&wire::import_failed(r, 3))?;
    a.item(WAIT, |i| matches!(i, Item::Head(_)).then_some(()))?
        .ok_or("no HEAD after IMPORT_FAILED")?;
    ensure!(
        ctl.control(op::HOLD_WRITES, 0, a.id, 0)? == 0,
        "hold refused"
    );
    a.s.request(0, false).map_err(|e| e.to_string())?;
    a.sync_blind();
    ensure!(
        ctl.control(op::RETIRE_QUEUED, 0, a.id, 0)? == 0,
        "no wholly queued FRAME to retire"
    );
    ensure!(
        ctl.control(op::RESUME_WRITES, 0, a.id, 0)? == 0,
        "resume refused"
    );
    let g = a.frame_or_fail("the re-homed viewer after a cancelled first frame")?;
    ensure!(
        g.frame.serial == n && g.frame.lease_seq > seq,
        "serial {} lease_seq {}",
        g.frame.serial,
        g.frame.lease_seq
    );
    ensure!(
        g.frame.damage == Damage::Whole,
        "damage {:?}",
        g.frame.damage
    );
    Ok(())
}

// --- cursor, state, time ---

fn cursor_all(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default().no_input())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    start_pat(&mut v, pattern::SOLID, 1)?.release_quiet();
    let cur = v.s.state.cursor(0).ok_or("no cursor record")?;
    v.s.request_cursor(0, cur.seq).map_err(|e| e.to_string())?;
    v.sync()?;
    ctl.stim(0, kind::CURSOR_MOVE, 0x0010_0010, 0, 1)?;
    let seq = v
        .item(WAIT, |i| {
            if let Item::CursorNotify { seq, .. } = i {
                Some(*seq)
            } else {
                None
            }
        })?
        .ok_or("no CURSOR_NOTIFY after a move")?;
    // A request naming a stale sequence is answered at once, and once.
    v.s.request_cursor(0, cur.seq).map_err(|e| e.to_string())?;
    let told = v
        .item(WAIT, |i| match i {
            Item::CursorNotify { seq, .. } => Some(*seq),
            _ => None,
        })?
        .ok_or("no CURSOR_NOTIFY for a request naming a stale sequence")?;
    ensure!(told == seq, "notified of {told}, the record is at {seq}");
    ensure!(
        v.item(QUIET, |i| matches!(i, Item::CursorNotify { .. })
            .then_some(()))?
            .is_none(),
        "a stale-sequence request was answered twice"
    );
    let rec = v.s.state.cursor(0).unwrap();
    ensure!(
        rec.seq == seq && rec.x == 16 && rec.y == 16 && rec.flags & 1 != 0,
        "cursor record {rec:?}"
    );
    ctl.stim(0, kind::CURSOR_MOVE, 0x0020_0020, 0, 1)?;
    ctl.sync()?;
    ensure!(
        v.item(ms(300), |i| matches!(i, Item::CursorNotify { .. })
            .then_some(()))?
            .is_none(),
        "a second notify without a new request"
    );
    ctl.stim(0, kind::CURSOR_IMAGE, 0xAABB_CCDD, 0, 4)?;
    let img = v
        .item(WAIT, |i| {
            if let Item::CursorImage(c) = i {
                Some(c.clone())
            } else {
                None
            }
        })?
        .ok_or("no CURSOR_IMAGE")?;
    ensure!(
        img.width == 4
            && img.height == 4
            && img.pixels.chunks(4).all(|p| p == [0xDD, 0xCC, 0xBB, 0xAA]),
        "image {img:?}"
    );
    // A seqlock reader never sees x != y while the source writes x == y.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let t = c.t.clone();
    let s2 = stop.clone();
    let writer = std::thread::spawn(move || -> R<()> {
        let w = V::connect(&t, &Opts::default().no_input())?;
        let mut i = 0u32;
        while !s2.load(std::sync::atomic::Ordering::Relaxed) {
            let p = (i & 0x3FF) as u64;
            w.stim(0, kind::CURSOR_MOVE, p | p << 16, 0, 1)?;
            i += 1;
        }
        Ok(())
    });
    let end = Instant::now() + ms(500);
    let mut bad = None;
    while Instant::now() < end {
        let r = v.s.state.cursor(0).unwrap();
        if r.x != r.y {
            bad = Some(r);
            break;
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    writer.join().map_err(|_| "writer panicked")??;
    ensure!(bad.is_none(), "torn cursor record {bad:?}");
    Ok(())
}

fn state_record(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let t = c.t.clone();
    let writer = std::thread::spawn(move || -> R<()> {
        let w = V::connect(&t, &Opts::default().no_input())?;
        for i in 0..300u32 {
            w.pat(0, pattern::SOLID, SEED, i)?;
            std::thread::sleep(ms(1));
        }
        Ok(())
    });
    let mut last = 0;
    let end = Instant::now() + ms(600);
    while Instant::now() < end {
        v.s.request(0, false).map_err(|e| e.to_string())?;
        if let Some(f) = v.frame(ms(50))? {
            let r = v.s.state.frame(0).ok_or("no frame record")?;
            ensure!(
                r.serial >= f.frame.serial,
                "state serial {} behind FRAME {}",
                r.serial,
                f.frame.serial
            );
            ensure!(
                r.sample_ns <= r.publish_ns,
                "torn record: sample {} after publish {}",
                r.sample_ns,
                r.publish_ns
            );
            ensure!(
                r.serial >= last,
                "state serial went back from {last} to {}",
                r.serial
            );
            last = r.serial;
        }
    }
    writer.join().map_err(|_| "writer panicked")??;
    Ok(())
}

use origami_display::v4::sys::now_ns;

fn time_stamps(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    let (mut serial, mut seq) = (0, 0);
    for i in 0..20u32 {
        v.pat(0, pattern::SOLID, SEED, i)?;
        let f = v.get(0, false)?;
        let rx = now_ns();
        let fr = &f.frame;
        ensure!(
            fr.sample_ns <= fr.publish_ns && fr.publish_ns <= rx,
            "sample {} publish {} receipt {rx}",
            fr.sample_ns,
            fr.publish_ns
        );
        ensure!(
            fr.serial >= serial && fr.lease_seq > seq,
            "serial {} (was {serial}), lease_seq {} (was {seq})",
            fr.serial,
            fr.lease_seq
        );
        (serial, seq) = (fr.serial, fr.lease_seq);
    }
    Ok(())
}

/// `FRAME.input_seq` is the newest input echo number when the sample began.
fn time_input_seq(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    v.send(&wire::input_claim(true))?;
    v.ack(1)?;
    let f = start_pat(&mut v, pattern::SOLID, 1)?;
    let before = f.frame.input_seq;
    f.release_quiet();
    v.echoes();
    v.send(&wire::key(0, 30, 1))?;
    v.ack(2)?;
    let last = v.echoes().last().ok_or("no input echo")?.seq;
    ensure!(
        before < last,
        "input_seq {before} before the input, whose echo is {last}"
    );
    v.pat(0, pattern::SOLID, SEED, 2)?;
    let g = v.get(0, false)?;
    ensure!(
        g.frame.input_seq == last,
        "input_seq {} for a sample after echo {last}",
        g.frame.input_seq
    );
    Ok(())
}

/// `STATS` counts a released lease as acknowledged and an unsent `FRAME`
/// that a newer one took over as replaced.
fn counters_acked_replaced(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let f = start_pat(&mut a, pattern::SOLID, 1)?;
    let s0 = ctl.stats()?;
    f.release();
    // The producer reads the release table when the next request arrives.
    ctl.pat(0, pattern::SOLID, SEED, 2)?;
    let g = a.get(0, false)?;
    let acked = ctl.stats()?.frames_acked;
    ensure!(
        acked > s0.frames_acked,
        "frames_acked stayed {acked} after a released lease"
    );
    g.release_quiet();
    ensure!(
        ctl.control(op::HOLD_WRITES, 0, a.id, 0)? == 0,
        "hold refused"
    );
    let r0 = ctl.stats()?.frames_replaced;
    for step in 3..=4 {
        ctl.pat(0, pattern::SOLID, SEED, step)?;
        ctl.sync()?;
        a.s.request(0, false).map_err(|e| e.to_string())?;
        a.sync_blind();
    }
    let r1 = ctl.stats()?.frames_replaced;
    ensure!(
        ctl.control(op::RESUME_WRITES, 0, a.id, 0)? == 0,
        "resume refused"
    );
    ensure!(
        r1 > r0,
        "frames_replaced stayed {r0} when a queued FRAME was replaced"
    );
    a.frame_or_fail("the newer frame after the hold")?;
    Ok(())
}

// --- input ---

impl V {
    /// Send a `SYNC` asking for an acknowledgement and wait for it.
    fn ack(&mut self, serial: u32) -> R<()> {
        self.send(&wire::sync(1, serial))?;
        self.item(WAIT, |i| {
            matches!(i, Item::InputAck(s) if *s == serial).then_some(())
        })?
        .ok_or_else(|| "no INPUT_ACK".to_string())
    }

    pub fn sync_blind(&mut self) {
        std::thread::sleep(ms(120));
    }

    fn echoes(&mut self) -> Vec<testext::InputEcho> {
        let v: Vec<_> = self
            .log
            .iter()
            .filter_map(|i| {
                if let Item::Echo(e) = i {
                    Some(*e)
                } else {
                    None
                }
            })
            .collect();
        self.log.clear();
        v
    }
}

fn kinds(e: &[testext::InputEcho]) -> Vec<u32> {
    e.iter().map(|x| x.kind).collect()
}

fn input_reports(c: &Ctx) -> R<()> {
    let mut v = V::connect(&c.t, &Opts::default())?;
    v.send(&wire::input_claim(true))?;
    v.ack(1)?;
    v.echoes();
    // A press and a release are two reports.
    v.send(&wire::button(0, 0, 1))?;
    v.send(&wire::button(0, 0, 0))?;
    v.ack(2)?;
    let e = v.echoes();
    ensure!(
        kinds(&e)
            == [
                echo::BUTTON,
                echo::REPORT_END,
                echo::BUTTON,
                echo::REPORT_END
            ],
        "button echoes {:?}",
        kinds(&e)
    );
    // 300 events split at 256.
    for i in 0..300u32 {
        v.send(&wire::key(0, 30, (i % 2 == 0) as u32))?;
    }
    v.ack(3)?;
    let e = v.echoes();
    let ends: Vec<usize> = e
        .iter()
        .enumerate()
        .filter(|(_, x)| x.kind == echo::REPORT_END)
        .map(|(i, _)| i)
        .collect();
    ensure!(
        ends == [256, 301],
        "report ends at {ends:?} in {} echoes",
        e.len()
    );
    // Relative motion sums, clamps and keeps order around a key.
    v.send(&wire::rel(0, 10, 0))?;
    v.send(&wire::rel(0, 20, 5))?;
    v.send(&wire::key(0, 31, 1))?;
    v.send(&wire::rel(0, 40_000, -40_000))?;
    v.send(&wire::rel(0, 40_000, -40_000))?;
    v.send(&wire::key(0, 31, 0))?;
    v.ack(4)?;
    let e = v.echoes();
    let s: Vec<(u32, i32, i32)> = e
        .iter()
        .filter(|x| x.kind != echo::REPORT_END)
        .map(|x| (x.kind, x.a, x.b))
        .collect();
    ensure!(
        s.len() == 4
            && s[..2] == [(echo::REL, 30, 5), (echo::KEY, 1, 0)]
            && s[3] == (echo::KEY, 0, 0),
        "relative motion echoes {s:?}"
    );
    // The sum clamps at 32767; a producer that rate-limits relative motion
    // (QEMU forwards at most 4096 counts per 10 ms, section 13.2) may give less.
    let (k, a, b) = s[2];
    ensure!(
        k == echo::REL
            && (a == 32767 || (1..=4096).contains(&a))
            && (b == -32767 || (-4096..=-1).contains(&b)),
        "clamped relative motion echoed {s:?}"
    );
    // Extremes and invalid values are dropped, not fatal.
    for m in [
        wire::key(0, 0x300, 1),
        wire::key(0, 0, 1),
        wire::key(0, 30, 2),
        wire::key(999, 30, 1),
        wire::button(0, 9, 1),
        wire::rel(0, i32::MIN, i32::MAX),
        wire::abs(0, i32::MIN, i32::MAX),
        wire::abs(0, i32::MAX, i32::MIN),
    ] {
        v.send(&m)?;
    }
    v.ack(5)?;
    let e = v.echoes();
    ensure!(
        !e.iter()
            .any(|x| x.kind == echo::KEY || x.kind == echo::BUTTON),
        "invalid key or button events were injected: {e:?}"
    );
    for x in e.iter().filter(|x| x.kind == echo::ABS) {
        ensure!(
            x.a >= 0 && x.a < c.w as i32 && x.b >= 0 && x.b < c.h as i32,
            "ABS {},{} outside the head",
            x.a,
            x.b
        );
    }
    Ok(())
}

fn input_owner(c: &Ctx) -> R<()> {
    let mut a = V::connect(&c.t, &Opts::default())?;
    a.send(&wire::input_claim(true))?;
    a.ack(1)?;
    let mut b = V::connect(&c.t, &Opts::default())?;
    b.send(&wire::key(0, 40, 1))?;
    b.send(&wire::sync(0, 0))?;
    b.sync()?;
    a.collect(ms(100))?;
    a.echoes();
    a.send(&wire::key(0, 41, 1))?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let hn = add_head(&mut ctl)?;
    a.collect(ms(100))?;
    a.send(&wire::key(hn, 42, 1))?;
    a.ack(2)?;
    let e = a.echoes();
    ensure!(
        e.iter().all(|x| x.code != 40),
        "the non-owner's key reached the guest"
    );
    ensure!(
        e.iter().any(|x| x.kind == echo::KEY && x.code == 41),
        "the owner's key did not"
    );
    // Owner change releases what the old owner held.
    b.send(&wire::input_claim(true))?;
    b.ack(3)?;
    a.collect(ms(300))?;
    let e = a.echoes();
    ensure!(
        e.iter()
            .any(|x| x.kind == echo::KEY && x.code == 41 && x.a == 0),
        "owner change did not release the held key: {e:?}"
    );
    ensure!(
        e.iter()
            .any(|x| x.kind == echo::KEY && x.code == 42 && x.a == 0 && x.head == hn),
        "a key held on head {hn} was not released on that head: {e:?}"
    );
    ctl.restore(hn, kind::HEAD, 0, 0, 0);
    Ok(())
}

/// `INPUT_RESET` and a disconnect release what the owner held, on the head it went to.
fn input_release(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let hn = add_head(&mut ctl)?;
    let res = (|| -> R<()> {
        let mut a = V::connect(&c.t, &Opts::default())?;
        a.send(&wire::input_claim(true))?;
        a.ack(1)?;
        a.send(&wire::key(hn, 30, 1))?;
        a.ack(2)?;
        a.echoes();
        a.send(&wire::input_reset())?;
        a.ack(3)?;
        let e = a.echoes();
        ensure!(
            e.iter()
                .any(|x| x.kind == echo::KEY && x.code == 30 && x.a == 0 && x.head == hn),
            "INPUT_RESET did not release the key on head {hn}: {e:?}"
        );
        // A key held when the viewer goes is released too, as seen by the next owner.
        let mut b = V::connect(&c.t, &Opts::default())?;
        b.send(&wire::input_claim(true))?;
        b.ack(1)?;
        b.send(&wire::key(0, 44, 1))?;
        b.ack(2)?;
        // Keep the observer's log clear of earlier echoes.
        let mut seen = V::connect(&c.t, &Opts::default())?;
        seen.collect(ms(100))?;
        seen.echoes();
        b.s.socket().shutdown(std::net::Shutdown::Both).ok();
        drop(b);
        seen.item(WAIT, |i| {
            matches!(i, Item::Echo(x) if x.kind == echo::KEY && x.code == 44 && x.a == 0)
                .then_some(())
        })?
        .ok_or("a disconnect did not release the owner's held key")?;
        Ok(())
    })();
    ctl.restore(hn, kind::HEAD, 0, 0, 0);
    res
}

// --- limits and security ---

fn limits_overflow(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut r = Raw::connect(&c.t)?;
    r.handshake(1)?;
    let id = r
        .received
        .iter()
        .find_map(|(m, ..)| {
            if let ToViewer::Welcome(w) = m {
                Some(w.viewer_id)
            } else {
                None
            }
        })
        .unwrap();
    ensure!(ctl.control(op::HOLD_WRITES, 0, id, 0)? == 0, "hold refused");
    r.send(&wire::input_claim(true))?;
    let mut burst = Vec::new();
    for i in 0..4096u32 {
        burst.extend_from_slice(&wire::sync(1, i));
    }
    // 4 MiB of 16-byte acknowledgements is 262,144 reports.
    let budget: u64 = std::env::var("CONF_OVERFLOW_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(45);
    let end = Instant::now() + Duration::from_secs(budget);
    let mut sent = 0u32;
    while Instant::now() < end && sent < 200 {
        if r.send(&burst).is_err() {
            break;
        }
        sent += 1;
        r.read(Duration::ZERO)?;
        if r.count(|m| matches!(m, ToViewer::Error(_))) > 0 {
            break;
        }
    }
    let timed_out = Instant::now() >= end;
    let _ = ctl.control(op::RESUME_WRITES, 0, id, 0);
    let err = match r.error(WAIT) {
        Ok(e) => e,
        // Windows resets a connection closed with unread input, losing the ERROR.
        Err(_) if cfg!(windows) && r.closed => return Ok(()),
        Err(_) if timed_out => {
            return Err(format!(
                "skip: {} reports in {budget} s did not reach the 4 MiB queue limit (set CONF_OVERFLOW_SECS)",
                sent * 4096
            ))
        }
        Err(e) => return Err(format!("{e} (after {sent} bursts of 4096 reports)")),
    };
    ensure!(
        err.code == wire::err::LIMIT,
        "expected LIMIT, got code {}",
        err.code
    );
    Ok(())
}

/// What a host queues for one viewer before it ends the connection with LIMIT.
const QUEUE_LIMIT: usize = 4 << 20;

/// Replies the held-writes row queues: half the limit, so a host that counts
/// more than the payload per message does not reach it. The smallest reply
/// gives the most messages to walk.
fn held_replies(reply_len: usize) -> usize {
    QUEUE_LIMIT / 2 / reply_len
}

/// Writes held while many messages queue: each queued answer is not found by walking the queue.
fn limits_held_linear(c: &Ctx) -> R<()> {
    let n = held_replies(wire::input_ack(0).len());
    let mut v = V::connect(&c.t, &Opts::default())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    v.send(&wire::input_claim(true))?;
    v.ack(1)?;
    let t0 = Instant::now();
    ensure!(
        ctl.control(op::HOLD_WRITES, 0, v.id, 0)? == 0,
        "hold refused"
    );
    let res = (|| -> R<()> {
        for chunk in (0..n as u32).collect::<Vec<_>>().chunks(4096) {
            let burst: Vec<u8> = chunk.iter().flat_map(|&i| wire::sync(1, i + 2)).collect();
            v.send(&burst)?;
        }
        v.s.socket().set_nonblocking(false).ok();
        ensure!(
            ctl.control(op::RESUME_WRITES, 0, v.id, 0)? == 0,
            "resume refused"
        );
        let mut got = 0;
        let end = Instant::now() + Duration::from_secs(20);
        while got < n {
            ensure!(
                Instant::now() < end,
                "{got} of {n} answers after 20 s: the held queue is walked each time"
            );
            if v.item(WAIT, |i| matches!(i, Item::InputAck(_)).then_some(()))?
                .is_none()
            {
                return Err(format!("only {got} of {n} answers arrived"));
            }
            got += 1;
        }
        Ok(())
    })();
    let _ = ctl.control(op::RESUME_WRITES, 0, v.id, 0);
    res?;
    ensure!(
        t0.elapsed() < Duration::from_secs(20),
        "{n} held answers took {:?}",
        t0.elapsed()
    );
    Ok(())
}

fn limits_too_large(c: &Ctx) -> R<()> {
    let mut v = V::connect(
        &c.t,
        &Opts {
            max_w: 4,
            ..Opts::default()
        },
    )?;
    let h = v.head(0)?;
    ensure!(
        h.flags & wire::HEAD_TOO_LARGE != 0 && h.slot_region.is_empty(),
        "HEAD {h:?} is not TOO_LARGE"
    );
    v.s.request(0, false).map_err(|e| e.to_string())?;
    v.quiet(QUIET, "head beyond max_width")?;
    Ok(())
}

fn limits_zero_unlimited(c: &Ctx) -> R<()> {
    let v = V::connect(
        &c.t,
        &Opts {
            max_w: 0,
            max_h: 0,
            ..Opts::default()
        },
    )?;
    let h = v.head(0)?;
    ensure!(
        h.flags & wire::HEAD_TOO_LARGE == 0 && !h.slot_region.is_empty(),
        "HEAD {h:?} is TOO_LARGE for a viewer with no limit"
    );
    Ok(())
}

fn security_silent(c: &Ctx) -> R<()> {
    let idle = Raw::connect(&c.t)?;
    let mut v = V::connect(&c.t, &Opts::default())?;
    start_pat(&mut v, pattern::SOLID, 1)?;
    v.pat(0, pattern::SOLID, SEED, 2)?;
    std::thread::sleep(ms(100));
    drop(idle);
    Ok(())
}

// --- wide pictures ---

/// The frame's `XB30` words, red low.
fn picture10(f: &FrameLease) -> Vec<u32> {
    let (w, h, stride) = (f.width as usize, f.height as usize, f.stride as usize);
    let px = f.pixels();
    (0..h)
        .flat_map(|y| (0..w).map(move |x| y * stride + x * 4))
        .map(|o| u32::from_le_bytes(px[o..o + 4].try_into().unwrap()) & 0x3FFF_FFFF)
        .collect()
}

/// Wait for a frame of `v` in the depth `fourcc` showing `step` of `pat`.
fn settle_depth(v: &mut V, fourcc: u32, pat: u32, step: u32) -> R<FrameLease> {
    let end = Instant::now() + WAIT;
    loop {
        let f = v.get(0, false)?;
        if f.fourcc == fourcc {
            let words = if fourcc == wire::FOURCC_XB30 {
                picture10(&f)
            } else {
                picture(&f)
            };
            let step_seen = if fourcc == wire::FOURCC_XB30 {
                // The 8-bit picture is the top bits of each channel.
                let narrow: Vec<u32> = words
                    .iter()
                    .map(|p| (p >> 22 & 0xFF) | (p >> 12 & 0xFF) << 8 | (p >> 2 & 0xFF) << 16)
                    .collect();
                step_of(&narrow)
            } else {
                step_of(&words)
            };
            if step_seen == step {
                let want = testext::pattern_picture(pat, SEED, step, f.width, f.height);
                let want: Vec<u32> = if fourcc == wire::FOURCC_XB30 {
                    want.iter().map(|&p| testext::widen(p)).collect()
                } else {
                    want
                };
                if let Some(i) = (0..want.len()).find(|&i| words[i] != want[i]) {
                    return Err(format!(
                        "depth {fourcc:#x} step {step}: word {i} is {:08x}, expected {:08x}",
                        words[i], want[i]
                    ));
                }
                return Ok(f);
            }
        }
        ensure!(
            Instant::now() < end,
            "no frame in depth {fourcc:#x} showing step {step}"
        );
    }
}

fn wide_pixels(c: &Ctx) -> R<()> {
    let mut w = V::connect(&c.t, &Opts::default().no_input().wide())?;
    let mut n = V::connect(&c.t, &Opts::default().no_input())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let res = (|| -> R<()> {
        start_pat(&mut w, pattern::LINES, 1)?.release_quiet();
        let (ms_w, ms_n) = (w.head(0)?.mode_serial, n.head(0)?.mode_serial);
        ensure!(
            w.head(0)?.fourcc == wire::FOURCC_XR24,
            "a head that is not wide came as {:#x}",
            w.head(0)?.fourcc
        );
        ctl.stim(0, kind::WIDE, 0, 0, 1)?;
        ctl.pat(0, pattern::LINES, SEED, 3)?;
        ctl.sync()?;
        settle_depth(&mut w, wire::FOURCC_XB30, pattern::LINES, 3)?.release_quiet();
        ensure!(
            w.head(0)?.mode_serial != ms_w,
            "the depth change was not a new mode"
        );
        // A viewer that did not set WIDE is never given XB30 and sees no new mode.
        settle_depth(&mut n, wire::FOURCC_XR24, pattern::LINES, 3)?.release_quiet();
        ensure!(
            n.head(0)?.mode_serial == ms_n && n.head(0)?.fourcc == wire::FOURCC_XR24,
            "a viewer without WIDE saw the depth change"
        );
        // A viewer that cannot draw XB30 says so and gets 8 bits for the connection.
        let mut refuser = V::connect(&c.t, &Opts::default().no_input().wide())?;
        let f = settle_depth(&mut refuser, wire::FOURCC_XB30, pattern::LINES, 3)?;
        let region = *refuser
            .head(0)?
            .slot_region
            .first()
            .ok_or("a wide head lists no slots")?;
        f.release_quiet();
        refuser.send(&wire::import_failed(
            region,
            wire::import_reason::REPRESENTATION,
        ))?;
        ctl.pat(0, pattern::LINES, SEED, 5)?;
        settle_depth(&mut refuser, wire::FOURCC_XR24, pattern::LINES, 5)?.release_quiet();
        settle_depth(&mut w, wire::FOURCC_XB30, pattern::LINES, 5)?.release_quiet();
        ctl.stim(0, kind::WIDE, 0, 0, 0)?;
        ctl.pat(0, pattern::LINES, SEED, 4)?;
        ctl.sync()?;
        settle_depth(&mut w, wire::FOURCC_XR24, pattern::LINES, 4)?.release_quiet();
        Ok(())
    })();
    ctl.restore(0, kind::WIDE, 0, 0, 0);
    res
}

/// A line that clears before a wide viewer's first sample still reaches it, in both depths.
fn wide_black_line(c: &Ctx) -> R<()> {
    let mut n = V::connect(&c.t, &Opts::default().no_input())?;
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    ctl.stim(0, kind::WIDE, 0, 0, 1)?;
    let res = (|| -> R<()> {
        ctl.pat(0, pattern::BAR, SEED, 0)?;
        ctl.sync()?;
        settle_depth(&mut n, wire::FOURCC_XR24, pattern::BAR, 0)?.release_quiet();
        let mut w = V::connect(&c.t, &Opts::default().no_input().wide())?;
        // The picture changes before anything samples it for the new viewer.
        ctl.pat(0, pattern::BAR, SEED, 1)?;
        ctl.sync()?;
        settle_depth(&mut n, wire::FOURCC_XR24, pattern::BAR, 1)?.release_quiet();
        settle_depth(&mut w, wire::FOURCC_XB30, pattern::BAR, 1)?.release_quiet();
        Ok(())
    })();
    ctl.restore(0, kind::WIDE, 0, 0, 0);
    res
}

/// With no wide viewer on a wide head the producer does what it does for an 8-bit one.
fn wide_unused_counters(c: &Ctx) -> R<()> {
    fn run(c: &Ctx, wide: bool) -> R<testext::Stats> {
        let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
        let mut v = V::connect(&c.t, &Opts::default().no_input())?;
        if wide {
            ctl.stim(0, kind::WIDE, 0, 0, 1)?;
        }
        let res = (|| -> R<testext::Stats> {
            ctl.pat(0, pattern::LINES, SEED, 100)?;
            ctl.sync()?;
            settle(&mut v, pattern::LINES, 100)?.release_quiet();
            std::thread::sleep(ms(150));
            let s0 = ctl.stats()?;
            for step in 0..6 {
                ctl.pat(0, pattern::LINES, SEED, step)?;
                ctl.sync()?;
                settle(&mut v, pattern::LINES, step)?.release_quiet();
            }
            let s1 = ctl.stats()?;
            Ok(testext::Stats {
                publishes: s1.publishes - s0.publishes,
                fills: s1.fills - s0.fills,
                lines_produced: s1.lines_produced - s0.lines_produced,
                lines_stored: s1.lines_stored - s0.lines_stored,
                lines_copied: s1.lines_copied - s0.lines_copied,
                bytes_copied: s1.bytes_copied - s0.bytes_copied,
                ..Default::default()
            })
        })();
        if wide {
            ctl.restore(0, kind::WIDE, 0, 0, 0);
            let _ = ctl.sync();
        }
        res
    }
    let plain = run(c, false)?;
    let wide = run(c, true)?;
    ensure!(
        plain == wide,
        "a wide head with no wide viewer cost {wide:?}, an 8-bit one {plain:?}"
    );
    Ok(())
}

// --- pointer steering ---

fn steer_viewer(c: &Ctx, min: u16, max: u16) -> R<V> {
    let mut v = V::connect(&c.t, &Opts::default().steer(min, max))?;
    v.send(&wire::input_claim(true))?;
    v.ack(1)?;
    Ok(v)
}

/// Where the test cursor, standing for the guest's, is drawn.
fn guest_cursor(ctl: &mut V, x: u64, y: u64) -> R<()> {
    ctl.stim(0, kind::CURSOR_MOVE, x | y << 16, 0, 1)?;
    ctl.sync()
}

fn next_echo(v: &mut V, what: &str) -> R<testext::InputEcho> {
    v.item(WAIT, |i| match i {
        Item::Echo(e) => Some(*e),
        _ => None,
    })?
    .ok_or_else(|| format!("no echo: {what}"))
}

fn expect_echo(v: &mut V, kind: u32, code: u32, a: i32, b: i32) -> R<()> {
    let e = next_echo(v, &format!("kind {kind}"))?;
    ensure!(
        e.kind == kind && (kind == echo::REPORT_END || (e.code, e.a, e.b) == (code, a, b)),
        "echo {e:?}, expected kind {kind} code {code} ({a}, {b})"
    );
    Ok(())
}

/// A steering packet and the end of its report.
fn expect_step(v: &mut V, dx: i32, dy: i32) -> R<()> {
    expect_echo(v, echo::STEERING, 0, dx, dy)?;
    expect_echo(v, echo::REPORT_END, 0, 0, 0)
}

fn expect_done(v: &mut V, reason: u32, at: Option<(i32, i32)>) -> R<()> {
    let (r, x, y) = v
        .item(WAIT, |i| match i {
            Item::SteerDone { reason, x, y, .. } => Some((*reason, *x, *y)),
            _ => None,
        })?
        .ok_or("no STEER_DONE")?;
    ensure!(r == reason, "STEER_DONE reason {r}, expected {reason}");
    ensure!(
        at.is_none_or(|a| a == (x, y)),
        "STEER_DONE at ({x}, {y}), expected {at:?}"
    );
    Ok(())
}

fn steer_versions(c: &Ctx) -> R<()> {
    // Version 2 is the closed loop; a host without it speaks version 1.
    let top: u16 = if c.offers & testext::offers::STEERING_LOOP != 0 {
        2
    } else {
        1
    };
    // Which version each offered range is accepted at, 0 for none.
    for (min, max) in [(1, 1), (1, 2), (2, 2), (1, 65535), (3, 4), (2, 1), (0, 2)] {
        let want = if min <= max.min(top) { max.min(top) } else { 0 };
        let v = V::connect(&c.t, &Opts::default().no_input().steer(min, max))?;
        ensure!(
            v.steer_ver == want,
            "offer {min}..{max} accepted at {}, expected {want}",
            v.steer_ver
        );
    }
    Ok(())
}

fn steer_basic(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut v = steer_viewer(c, 1, 2)?;
    let one = V::connect(&c.t, &Opts::default().no_input().steer(1, 1))?;
    let plain = V::connect(&c.t, &Opts::default().no_input())?;
    let (h, o) = (v.head(0)?, one.head(0)?);
    ensure!(
        h.pointer_mode == wire::POINTER_STEERED && h.flags & wire::HEAD_STEERABLE != 0,
        "version 2 viewer: pointer mode {}, flags {:#x}",
        h.pointer_mode,
        h.flags
    );
    ensure!(
        o.pointer_mode == wire::POINTER_STEERED && o.flags & wire::HEAD_STEERABLE == 0,
        "version 1 viewer: pointer mode {}, flags {:#x}",
        o.pointer_mode,
        o.flags
    );
    ensure!(
        plain.head(0)?.pointer_mode == wire::POINTER_RELATIVE,
        "a viewer without steering got pointer mode {}",
        plain.head(0)?.pointer_mode
    );
    guest_cursor(&mut ctl, 10, 10)?;
    v.send(&wire::abs(0, 110, 60))?;
    v.send(&wire::sync(0, 0))?;
    // One packet, sized from a gain of one.
    expect_step(&mut v, 100, 50)?;
    guest_cursor(&mut ctl, 110, 60)?;
    expect_done(&mut v, 1, Some((110, 60)))?;
    let (_, kind_seen, x, y) =
        v.s.state
            .steer(
                v.s.welcome
                    .accepts
                    .iter()
                    .find(|a| a.name == wire::STEERING_EXT)
                    .map_or(0, |a| {
                        u32::from_le_bytes(a.payload[..4].try_into().unwrap()) as usize
                    }),
            )
            .ok_or("no steering block")?;
    ensure!(
        (kind_seen, x, y) == (1, 110, 60),
        "block holds kind {kind_seen} at ({x}, {y})"
    );
    Ok(())
}

fn steer_no_answer(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut v = steer_viewer(c, 1, 2)?;
    guest_cursor(&mut ctl, 0, 0)?;
    v.send(&wire::abs(0, 50, 50))?;
    expect_step(&mut v, 50, 50)?;
    // A guest that never answers ends the move in 250 ms of its time.
    expect_done(&mut v, 3, None)
}

fn steer_click_order(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut v = steer_viewer(c, 1, 2)?;
    guest_cursor(&mut ctl, 0, 0)?;
    // A stopped clock keeps the queue's 150 ms deadline from passing in a stalled viewer.
    ensure!(
        ctl.control(op::FREEZE_CLOCK, 0, 0, 1)? == 0,
        "the steering clock cannot be stopped"
    );
    let res = (|| -> R<()> {
        v.send(&wire::abs(0, 90, 50))?;
        expect_step(&mut v, 90, 50)?;
        // A click waits for the move; a key behind it waits for the click.
        v.send(&wire::button(0, 0, 1))?;
        v.send(&wire::key(0, 30, 1))?;
        v.send(&wire::button(0, 0, 0))?;
        v.sync()?;
        ensure!(
            !echo_within(&mut v, ms(100))?,
            "a click reached the guest during the move"
        );
        guest_cursor(&mut ctl, 90, 50)?;
        // The cursor is done once it has been still for the settle time.
        ensure!(ctl.control(op::STEP_CLOCK, 0, 0, 40)? == 0, "step refused");
        expect_done(&mut v, 1, Some((90, 50)))?;
        for (kind, code, a) in [
            (echo::BUTTON, 0, 1),
            (echo::REPORT_END, 0, 0),
            (echo::KEY, 30, 1),
            (echo::REPORT_END, 0, 0),
            (echo::BUTTON, 0, 0),
            (echo::REPORT_END, 0, 0),
        ] {
            expect_echo(&mut v, kind, code, a, 0)?;
        }
        Ok(())
    })();
    let _ = ctl.control(op::FREEZE_CLOCK, 0, 0, 0);
    res
}

/// A guest whose pointer device turns absolute or relative later reaches viewers in a new HEAD,
/// which is not a mode change.
fn heads_pointer_mode(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    // A steering viewer is told the head's own mode, so restoring what it saw restores the head.
    let mut v = V::connect(&c.t, &Opts::default().no_input().steer(1, 2))?;
    let first = v.head(0)?;
    let other = if first.pointer_mode == wire::POINTER_ABSOLUTE {
        wire::POINTER_RELATIVE
    } else {
        wire::POINTER_ABSOLUTE
    };
    let res = (|| -> R<()> {
        for mode in [other, first.pointer_mode] {
            ctl.stim(0, kind::POINTER_MODE, 0, 0, mode)?;
            let h = v
                .item(WAIT, |i| match i {
                    Item::Head(h) if h.pointer_mode == mode => Some(h.clone()),
                    _ => None,
                })?
                .ok_or_else(|| format!("no HEAD with pointer mode {mode}"))?;
            ensure!(
                h.mode_serial == first.mode_serial,
                "a pointer mode change raised mode_serial from {} to {}",
                first.mode_serial,
                h.mode_serial
            );
        }
        Ok(())
    })();
    ctl.restore(0, kind::POINTER_MODE, 0, 0, first.pointer_mode);
    res
}

fn steer_cancel_rel(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut v = steer_viewer(c, 1, 2)?;
    guest_cursor(&mut ctl, 0, 0)?;
    v.send(&wire::abs(0, 90, 50))?;
    expect_step(&mut v, 90, 50)?;
    v.send(&wire::button(0, 0, 1))?;
    v.send(&wire::rel(0, 3, 4))?;
    v.send(&wire::sync(0, 0))?;
    // Relative motion ends the move, the click goes first and the motion follows.
    expect_done(&mut v, 4, None)?;
    expect_echo(&mut v, echo::BUTTON, 0, 1, 0)?;
    expect_echo(&mut v, echo::REPORT_END, 0, 0, 0)?;
    expect_echo(&mut v, echo::REL, 0, 3, 4)?;
    expect_echo(&mut v, echo::REPORT_END, 0, 0, 0)
}

/// Whether the guest sees an echo within `d`.
fn echo_within(v: &mut V, d: Duration) -> R<bool> {
    // An earlier round trip may already have logged it.
    if v.log.iter().any(|i| matches!(i, Item::Echo(_))) {
        return Ok(true);
    }
    Ok(v.item(d, |i| matches!(i, Item::Echo(_)).then_some(()))?
        .is_some())
}

fn steer_retarget(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut v = steer_viewer(c, 1, 2)?;
    guest_cursor(&mut ctl, 0, 0)?;
    v.send(&wire::abs(0, 40, 40))?;
    expect_step(&mut v, 40, 40)?;
    // New targets while the packet is out queue no second packet.
    v.send(&wire::abs(0, 60, 20))?;
    v.send(&wire::abs(0, 80, 30))?;
    v.sync()?;
    ensure!(
        !echo_within(&mut v, ms(100))?,
        "a second packet went out while the first was unanswered"
    );
    guest_cursor(&mut ctl, 40, 40)?;
    // The next packet is sized toward the newest target.
    let e = next_echo(&mut v, "the packet after the retarget")?;
    ensure!(
        e.kind == echo::STEERING && e.a > 0 && e.b < 0,
        "next packet {e:?}, expected one toward (80, 30) from (40, 40)"
    );
    Ok(())
}

fn steer_queue_deadline(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut v = steer_viewer(c, 1, 2)?;
    guest_cursor(&mut ctl, 0, 0)?;
    ensure!(
        ctl.control(op::FREEZE_CLOCK, 0, 0, 1)? == 0,
        "the steering clock cannot be stopped"
    );
    let res = (|| -> R<()> {
        v.send(&wire::abs(0, 90, 50))?;
        expect_step(&mut v, 90, 50)?;
        v.send(&wire::button(0, 0, 1))?;
        v.sync()?;
        // Real time does not count: only the stepped clock does.
        ensure!(
            !echo_within(&mut v, ms(200))?,
            "a click reached the guest during the move"
        );
        ensure!(ctl.control(op::STEP_CLOCK, 0, 0, 149)? == 0, "step refused");
        v.sync()?;
        ensure!(
            !echo_within(&mut v, ms(0))?,
            "the queue flushed 149 ms after the click"
        );
        // A queue that has waited 150 ms flushes while the move is still going (it ends at 250 ms).
        ensure!(ctl.control(op::STEP_CLOCK, 0, 0, 1)? == 0, "step refused");
        let got = v
            .item(WAIT, |i| match i {
                Item::Echo(e) => Some(Ok(*e)),
                Item::SteerDone { .. } => Some(Err(())),
                _ => None,
            })?
            .ok_or("the queued click never reached the guest")?;
        let e = got.map_err(|()| "the move ended before the queue flushed".to_string())?;
        ensure!(
            e.kind == echo::BUTTON && e.a == 1,
            "flushed {e:?}, expected the click"
        );
        Ok(())
    })();
    let _ = ctl.control(op::FREEZE_CLOCK, 0, 0, 0);
    res
}

fn steer_cancel_other(c: &Ctx) -> R<()> {
    let mut ctl = V::connect(&c.t, &Opts::default().no_input())?;
    let mut a = steer_viewer(c, 1, 2)?;
    let mut b = V::connect(&c.t, &Opts::default().steer(1, 2))?;
    guest_cursor(&mut ctl, 0, 0)?;
    a.send(&wire::abs(0, 90, 50))?;
    expect_step(&mut a, 90, 50)?;
    expect_step(&mut b, 90, 50)?;
    a.send(&wire::button(0, 0, 1))?;
    a.sync()?;
    // The new owner: the old one's move ends and its queue is dropped.
    b.send(&wire::input_claim(true))?;
    expect_done(&mut a, 4, None)?;
    b.collect(ms(300))?;
    b.echoes();
    a.sync()?;
    ensure!(
        !echo_within(&mut b, ms(300))?,
        "the old owner's queued click reached the guest after the owner change"
    );
    // A mode change ends the new owner's move too.
    let res = (|| -> R<()> {
        guest_cursor(&mut ctl, 5, 5)?;
        b.send(&wire::abs(0, 60, 60))?;
        expect_step(&mut b, 55, 55)?;
        ctl.stim(
            0,
            kind::MODE,
            (c.w as u64 + 8) | (c.h as u64 + 8) << 16,
            0,
            0,
        )?;
        expect_done(&mut b, 4, None)
    })();
    ctl.restore(0, kind::MODE, c.w as u64 | (c.h as u64) << 16, 0, 0);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_held_replies_stay_well_inside_the_queue_limit() {
        let len = wire::input_ack(0).len();
        assert!(held_replies(len) * len <= QUEUE_LIMIT / 2);
    }
}
