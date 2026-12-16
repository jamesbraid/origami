//! The GPU-path rows: `qemu.gpu-buffers`, `PATH`, `ERROR GPU_BUFFERS`, the reason codes and the
//! first-frame and retirement rules. The viewer is a raw socket: no importer stands in the way.

// Without a side socket (Windows) most of these rows do not run, and what only they use goes idle.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::checks::{Ctx, SEED, WAIT};
use crate::client::*;
use crate::ensure;
use origami_display::v4::sys::Passed;
use origami_display::v4::testext::{kind, op, pattern};
use origami_display::v4::wire::{self, Damage, ErrorMsg, ToViewer};
use origami_display_wire::gpu_buffers as gb;
use std::time::{Duration, Instant};

const SAMPLED: u64 = 1 << 8;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// What a viewer that can import hardware buffers lists.
fn ahb() -> gb::KindOffer {
    let mut k = gb::KindOffer::new(gb::KIND_AHB, &[wire::FOURCC_AB24]);
    k.usage = SAMPLED;
    k
}

/// A raw viewer that offered `qemu.gpu-buffers`.
struct G {
    r: Raw,
    gix: u8,
    id: u32,
}

impl G {
    fn connect(t: &Target, kinds: &[gb::KindOffer]) -> R<G> {
        let mut r = Raw::connect(t)?;
        let mut storage = [0u32; 8];
        let mut n = 0;
        for k in kinds.iter().filter(|k| k.withheld == 0) {
            storage[n] = k.kind;
            n += 1;
        }
        storage[n] = wire::STORAGE_SHM;
        let mut hello = Raw::hello(2);
        hello.storage = storage;
        hello.offers = vec![wire::Offer {
            name: gb::NAME.into(),
            version_min: gb::VERSION,
            version_max: gb::VERSION,
            payload: gb::encode_offer(kinds),
        }];
        r.send(&hello.encode())?;
        let end = Instant::now() + WAIT;
        while r.count(|m| matches!(m, ToViewer::Ready | ToViewer::Error(_))) == 0 {
            ensure!(Instant::now() < end && !r.closed, "no READY");
            r.read(ms(50))?;
        }
        let w = r
            .received
            .iter()
            .find_map(|(m, ..)| match m {
                ToViewer::Welcome(w) => Some(w.clone()),
                _ => None,
            })
            .ok_or_else(|| {
                let e = r.received.iter().find_map(|(m, ..)| match m {
                    ToViewer::Error(e) => Some(format!("{} {}", e.code, e.text)),
                    _ => None,
                });
                format!("no WELCOME ({e:?})")
            })?;
        let a = w
            .accepts
            .iter()
            .find(|a| a.name == gb::NAME)
            .ok_or("the producer did not accept qemu.gpu-buffers")?;
        Ok(G {
            gix: a.index,
            id: w.viewer_id,
            r,
        })
    }

    fn paths(&self) -> Vec<(usize, gb::Path)> {
        let ty = wire::ext_type(self.gix, gb::PATH);
        self.r
            .received
            .iter()
            .enumerate()
            .filter_map(|(i, (m, h, raw, _))| match m {
                ToViewer::Other { .. } if h.ty == ty => gb::Path::decode(raw)
                    .ok()
                    .filter(|p| p.head == 0)
                    .map(|p| (i, p)),
                _ => None,
            })
            .collect()
    }

    /// `PATH`s of every head, which the counters count one by one.
    fn all_paths(&self) -> usize {
        let ty = wire::ext_type(self.gix, gb::PATH);
        self.r
            .received
            .iter()
            .filter(|(_, h, ..)| h.ty == ty)
            .count()
    }

    fn available(&self) -> Vec<(u32, u32)> {
        let ty = wire::ext_type(self.gix, gb::PATH_AVAILABLE);
        self.r
            .received
            .iter()
            .filter(|(_, h, ..)| h.ty == ty)
            .filter_map(|(_, _, raw, _)| gb::decode_path_available(raw).ok())
            .filter(|(head, _)| *head == 0)
            .collect()
    }

    /// The `REGION`s of head 0's slots, with their position in the stream. Other
    /// heads, which earlier rows may have left, are not this row's business.
    fn slots(&self) -> Vec<(usize, wire::Region)> {
        let mine: Vec<u32> = self
            .r
            .received
            .iter()
            .filter_map(|(m, ..)| match m {
                ToViewer::Head(h) if h.head == 0 => Some(h.slot_region.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        self.r
            .received
            .iter()
            .enumerate()
            .filter_map(|(i, (m, ..))| match m {
                ToViewer::Region(r) if r.kind == wire::KIND_SLOT && mine.contains(&r.id) => {
                    Some((i, r.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// The only `PATH`, which must come before the first slot `REGION`.
    fn only_path(&self) -> R<gb::Path> {
        let paths = self.paths();
        ensure!(
            paths.len() == 1,
            "{} PATH messages, expected 1: {:?}",
            paths.len(),
            paths.iter().map(|p| &p.1).collect::<Vec<_>>()
        );
        if let Some((first, _)) = self.slots().first() {
            ensure!(paths[0].0 < *first, "PATH came after a slot REGION");
        }
        Ok(paths[0].1.clone())
    }

    fn error(&mut self) -> R<ErrorMsg> {
        self.r.error(WAIT)
    }

    fn request(&self, sample_now: bool) -> R<()> {
        self.r.send(
            &wire::Request {
                head: 0,
                kinds: wire::REQ_FRAME,
                frame_seen: 0,
                cursor_seen: 0,
                flags: if sample_now { wire::REQ_SAMPLE_NOW } else { 0 },
            }
            .encode(),
        )
    }

    fn frames(&self) -> Vec<wire::Frame> {
        self.r
            .received
            .iter()
            .filter_map(|(m, ..)| match m {
                ToViewer::Frame(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    }

    fn wait_for(&mut self, what: &str, f: impl Fn(&G) -> bool) -> R<()> {
        let end = Instant::now() + WAIT;
        while !f(self) {
            ensure!(Instant::now() < end && !self.r.closed, "no {what}");
            self.r.read(ms(50))?;
        }
        Ok(())
    }

    /// The side socket of hardware buffers, once its message arrived.
    fn side(&mut self) -> R<Passed> {
        let ty = wire::ext_type(self.gix, gb::SIDE_SOCKET);
        self.r
            .received
            .iter_mut()
            .find(|(_, h, ..)| h.ty == ty)
            .and_then(|(.., fd)| fd.take())
            .ok_or_else(|| "no side socket".to_string())
    }

    /// Every slot's memory, in `REGION` order, read from the side socket.
    #[cfg(unix)]
    fn buffers(&mut self) -> R<Vec<(u32, Buffer)>> {
        let side = self.side()?;
        let slots = self.slots();
        let mut out = Vec::with_capacity(slots.len());
        for (n, (_, r)) in slots.iter().enumerate() {
            match side_buffer(&side, r) {
                Ok(b) => out.push((r.id, b)),
                Err(e) => return Err(self.side_failure(&e, n, slots.len(), r.id)),
            }
        }
        Ok(out)
    }

    /// A side-socket failure with what the main stream says: a producer that ended the
    /// connection names its reason there, and the side socket only shows it closed.
    #[cfg(unix)]
    fn side_failure(&mut self, e: &str, n: usize, of: usize, region: u32) -> String {
        let _ = self.r.read(ms(200));
        let ended = self.r.received.iter().find_map(|(m, ..)| match m {
            ToViewer::Error(e) => Some(format!("ERROR {} {}", e.code, e.text)),
            _ => None,
        });
        format!(
            "{e} (slot {} of {of}, region {region}; main stream closed: {}, {})",
            n + 1,
            self.r.closed,
            ended.unwrap_or_else(|| "no ERROR".into())
        )
    }
}

/// A hardware-buffer slot as the viewer maps it, for reading.
#[cfg(unix)]
struct Buffer {
    map: origami_display::v4::regions::Mapping,
    stride: usize,
}

#[cfg(unix)]
impl Buffer {
    /// The pixels as `0x00RRGGBB` words.
    fn picture(&self, w: usize, h: usize) -> Vec<u32> {
        // SAFETY: only a read, and the mapping covers every row.
        let bytes = unsafe { self.map.bytes(0, self.stride * h) };
        let mut v = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let p = &bytes[y * self.stride + x * 4..][..4];
                v.push((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32);
            }
        }
        v
    }

    fn hash(&self) -> u64 {
        // SAFETY: only a read of the whole mapping.
        unsafe { self.map.bytes(0, self.map.len()) }
            .iter()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
                (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
            })
    }
}

/// The eight header bytes, however the kernel splits them: BSD's `recv` with `MSG_WAITALL` returns a
/// short count, with a stale `errno`, when a signal or the receive timeout cuts it off.
#[cfg(unix)]
fn side_header(fd: std::os::fd::RawFd) -> R<[u8; 8]> {
    let mut header = [0u8; 8];
    let mut got = 0;
    let end = Instant::now() + Duration::from_secs(5);
    while got < header.len() {
        // SAFETY: the slice past `got` is writable for the length given.
        let n = unsafe { libc::recv(fd, header[got..].as_mut_ptr().cast(), header.len() - got, 0) };
        match n {
            n if n > 0 => got += n as usize,
            0 => return Err(format!("side socket header: closed after {got} of 8 bytes")),
            _ => {
                let e = std::io::Error::last_os_error();
                ensure!(
                    e.kind() == std::io::ErrorKind::Interrupted && Instant::now() < end,
                    "side socket header: {e} after {got} of 8 bytes"
                );
            }
        }
    }
    Ok(header)
}

/// Read one slot's header and descriptor from the side socket and map it.
#[cfg(unix)]
fn side_buffer(side: &Passed, region: &wire::Region) -> R<Buffer> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let fd = side.as_raw_fd();
    let tv = libc::timeval {
        tv_sec: 5,
        tv_usec: 0,
    };
    // SAFETY: a plain socket option on our own descriptor.
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&tv as *const libc::timeval).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    let header = side_header(fd)?;
    ensure!(
        header[..4] == wire::AHB_MAGIC.to_le_bytes(),
        "side socket header magic"
    );
    ensure!(
        u32::from_le_bytes(header[4..8].try_into().unwrap()) == region.id,
        "side socket names another region"
    );
    let mut byte = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut ctl = [0u8; 64];
    // SAFETY: a zeroed msghdr is valid and the buffers outlive the call.
    let (got, descriptor) = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = ctl.as_mut_ptr().cast();
        msg.msg_controllen = ctl.len() as _;
        let got = libc::recvmsg(fd, &mut msg, 0);
        let c = libc::CMSG_FIRSTHDR(&msg);
        let descriptor = (!c.is_null()
            && (*c).cmsg_level == libc::SOL_SOCKET
            && (*c).cmsg_type == libc::SCM_RIGHTS)
            .then(|| *(libc::CMSG_DATA(c) as *const i32));
        (got, descriptor)
    };
    ensure!(
        got == 1,
        "side socket handle: {}",
        if got < 0 {
            std::io::Error::last_os_error().to_string()
        } else {
            format!("{got} bytes")
        }
    );
    let descriptor = descriptor.ok_or("side socket message carried no handle")?;
    // SAFETY: the kernel gave us this descriptor.
    let fd = unsafe { Passed::from_raw_fd(descriptor) };
    let plane = wire::GpuRegion::decode(&region.payload).map_err(|e| e.0.to_string())?;
    let len = std::fs::File::from(fd.try_clone().map_err(|e| e.to_string())?)
        .metadata()
        .map_err(|e| e.to_string())?
        .len();
    let map = origami_display::v4::regions::Mapping::map(
        fd,
        len,
        false,
        origami_display::v4::regions::Expect::Nothing,
    )
    .map_err(|e| e.to_string())?;
    Ok(Buffer {
        map,
        stride: plane.stride as usize,
    })
}

#[cfg(not(unix))]
struct Buffer;

fn control(t: &Target) -> R<V> {
    V::connect(t, &Opts::default().no_input())
}

/// A producer's `PATH` shape for a head that is on shared memory.
#[cfg(unix)]
fn on_shm(p: &gb::Path, reason: u32) -> R<()> {
    ensure!(
        p.kind == gb::KIND_SHM && p.reason == reason,
        "PATH is kind {} reason {} ({}), expected shared memory reason {reason} ({})",
        p.kind,
        p.reason,
        p.text,
        gb::reason_name(reason)
    );
    Ok(())
}

/// After a fall back the head carries shared-memory slots and a whole first
/// frame from a fresh sample.
#[cfg(unix)]
fn shm_frame(g: &mut G, ctl: &mut V, step: u32) -> R<()> {
    ensure!(
        g.slots()
            .iter()
            .all(|(_, r)| r.storage == wire::STORAGE_SHM),
        "a slot is not shared memory after the fall back"
    );
    ctl.pat(0, pattern::SOLID, SEED, step)?;
    ctl.sync()?;
    g.request(false)?;
    g.wait_for("FRAME", |g| !g.frames().is_empty())?;
    let f = &g.frames()[0];
    ensure!(
        f.damage == Damage::Whole,
        "first frame damage {:?}",
        f.damage
    );
    Ok(())
}

pub fn no_extension(c: &Ctx) -> R<()> {
    let mut r = Raw::connect(&c.t)?;
    r.handshake(1)?;
    r.send(
        &wire::Request {
            head: 0,
            kinds: wire::REQ_FRAME,
            frame_seen: 0,
            cursor_seen: 0,
            flags: 0,
        }
        .encode(),
    )?;
    r.read(ms(400))?;
    ensure!(
        r.count(|m| matches!(m, ToViewer::Error(_))) == 0,
        "an ERROR reached a viewer that offered nothing"
    );
    ensure!(
        r.count(|m| matches!(m, ToViewer::Other { ty, .. } if *ty >= 0x0100)) == 0,
        "an extension message reached a viewer that offered no extension"
    );
    ensure!(
        r.received.iter().all(|(m, ..)| match m {
            ToViewer::Region(g) => g.storage == wire::STORAGE_SHM,
            _ => true,
        }),
        "a GPU region reached a viewer that offered none"
    );
    Ok(())
}

#[cfg(unix)]
pub fn join_lends(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    ctl.pat(0, pattern::SOLID, SEED, 3)?;
    ctl.sync()?;
    let mut g = G::connect(&c.t, &[ahb()])?;
    let p = g.only_path()?;
    ensure!(
        p.kind == gb::KIND_AHB && p.reason == gb::reason::NONE && !p.temporary(),
        "PATH {p:?}, expected the hardware buffer kind with reason 0"
    );
    let slots = g.slots();
    ensure!(slots.len() >= 2, "{} slots", slots.len());
    ensure!(
        slots
            .iter()
            .all(|(_, r)| r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER),
        "a slot is not a hardware buffer"
    );
    g.request(false)?;
    g.wait_for("FRAME", |g| !g.frames().is_empty())?;
    let f = g.frames()[0].clone();
    ensure!(
        f.damage == Damage::Whole,
        "first frame damage {:?}",
        f.damage
    );
    ensure!(
        slots.iter().any(|(_, r)| r.id == f.region),
        "FRAME names a region that is no slot"
    );
    let bufs = g.buffers()?;
    let (_, buf) = bufs
        .iter()
        .find(|(id, _)| *id == f.region)
        .ok_or("no buffer for the FRAME's region")?;
    let want = origami_display::v4::testext::pattern_picture(pattern::SOLID, SEED, 3, c.w, c.h);
    let got = buf.picture(c.w as usize, c.h as usize);
    ensure!(got == want, "the lent buffer does not hold step 3");
    Ok(())
}

#[cfg(unix)]
pub fn join_falls_back(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    // A format the producer does not make.
    {
        let mut other = ahb();
        other.fourcc = vec![wire::FOURCC_XR24];
        let mut g = G::connect(&c.t, &[other])?;
        let p = g.only_path()?;
        on_shm(&p, gb::reason::MISMATCH)?;
        ensure!(
            p.text.contains("format"),
            "text {:?} names no field",
            p.text
        );
        shm_frame(&mut g, &mut ctl, 1)?;
    }
    // A usage it cannot give.
    {
        let mut other = ahb();
        other.usage = 1 << 40;
        let g = G::connect(&c.t, &[other])?;
        let p = g.only_path()?;
        on_shm(&p, gb::reason::MISMATCH)?;
        ensure!(p.text.contains("usage"), "text {:?} names no field", p.text);
    }
    // No kind at all.
    {
        let mut g = G::connect(&c.t, &[])?;
        on_shm(&g.only_path()?, gb::reason::NOT_OFFERED)?;
        shm_frame(&mut g, &mut ctl, 2)?;
    }
    // A kind the viewer withheld after it failed.
    {
        let mut held = ahb();
        held.withheld = gb::reason::FILL;
        let mut g = G::connect(&c.t, &[held])?;
        let p = g.only_path()?;
        on_shm(&p, gb::reason::WITHHELD)?;
        ensure!(
            p.text.contains("fill") && !p.temporary(),
            "PATH {p:?} does not name the earlier reason"
        );
        shm_frame(&mut g, &mut ctl, 3)?;
    }
    // The buffer cannot be made, then cannot be carried.
    for (control_op, reason) in [
        (op::GPU_ALLOC_FAILS, gb::reason::ALLOCATE),
        (op::GPU_CARRIAGE_FAILS, gb::reason::CARRIAGE),
    ] {
        ensure!(
            ctl.control(control_op, 0, 0, 1)? == 0,
            "control {control_op} refused"
        );
        let res = (|| -> R<()> {
            let mut g = G::connect(&c.t, &[ahb()])?;
            let p = g.only_path()?;
            on_shm(&p, reason)?;
            ensure!(!p.text.is_empty(), "reason {reason} comes with no text");
            shm_frame(&mut g, &mut ctl, 4)
        })();
        ctl.control(control_op, 0, 0, 0)?;
        res?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn second_viewer_is_shared(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    let a = G::connect(&c.t, &[ahb()])?;
    ensure!(a.only_path()?.kind == gb::KIND_AHB, "the first viewer");
    let mut b = G::connect(&c.t, &[ahb()])?;
    let p = b.only_path()?;
    on_shm(&p, gb::reason::SHARED)?;
    ensure!(p.temporary(), "reason 10 is not marked temporary");
    shm_frame(&mut b, &mut ctl, 1)?;
    // The cause clears when the first viewer leaves: one notice after two
    // seconds, and no PATH or region change on this connection.
    let regions = b.slots().len();
    drop(a);
    b.r.read(ms(1500))?;
    ensure!(
        b.available().is_empty(),
        "PATH_AVAILABLE before the cause stayed clear for two seconds"
    );
    b.wait_for("PATH_AVAILABLE", |g| !g.available().is_empty())?;
    ensure!(
        b.available() == [(0, gb::KIND_AHB)],
        "notice {:?}",
        b.available()
    );
    b.r.read(ms(600))?;
    ensure!(
        b.available().len() == 1 && b.paths().len() == 1 && b.slots().len() == regions,
        "the notice repeated, or the path moved mid-stream"
    );
    // The mode change is the next start point.
    ctl.stim(
        0,
        kind::MODE,
        (c.w as u64 + 8) | ((c.h as u64 + 8) << 16),
        0,
        0,
    )?;
    let res = b.wait_for("a second PATH", |g| g.paths().len() == 2);
    ctl.restore(0, kind::MODE, c.w as u64 | (c.h as u64) << 16, 0, 0);
    res?;
    let p = &b.paths()[1].1;
    ensure!(
        p.kind == gb::KIND_AHB && p.reason == 0 && p.path_seq == 2,
        "the PATH at the mode change is {p:?}"
    );
    Ok(())
}

#[cfg(unix)]
pub fn mid_stream_failure(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    let s0 = ctl.stats()?;
    let mut g = G::connect(&c.t, &[ahb()])?;
    ensure!(g.only_path()?.kind == gb::KIND_AHB, "no hardware buffers");
    g.request(false)?;
    g.wait_for("FRAME", |g| !g.frames().is_empty())?;
    let bufs = g.buffers()?;
    let before: Vec<u64> = bufs.iter().map(|(_, b)| b.hash()).collect();
    let paths = g.paths().len();
    ensure!(
        ctl.control(op::GPU_FAILED, 0, 0, 0)? == 0,
        "control refused"
    );
    ctl.pat(0, pattern::SOLID, SEED, 5)?;
    g.request(false)?;
    let e = g.error()?;
    ensure!(
        e.code == wire::err::GPU_BUFFERS && e.reserved == gb::reason::FILL,
        "ERROR code {} reserved {}: {}",
        e.code,
        e.reserved,
        e.text
    );
    ensure!(
        e.text.starts_with(gb::kind_name(gb::KIND_AHB)),
        "text {:?} does not start with the kind",
        e.text
    );
    ensure!(
        g.paths().len() == paths
            && g.slots()
                .iter()
                .all(|(_, r)| r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER),
        "a PATH or a shared-memory REGION followed the failure"
    );
    let s1 = ctl.stats()?;
    ensure!(
        s1.gpu_buffer_failures == s0.gpu_buffer_failures + 1,
        "gpu-buffer-failures moved by {}",
        s1.gpu_buffer_failures - s0.gpu_buffer_failures
    );
    // The slots were retired: other viewers' steps never reach them.
    let mut other = V::connect(&c.t, &Opts::default().no_input())?;
    for step in 6..30 {
        ctl.pat(0, pattern::LINES, SEED, step)?;
        other.get(0, false)?.release_quiet();
    }
    let after: Vec<u64> = bufs.iter().map(|(_, b)| b.hash()).collect();
    ensure!(
        before == after,
        "a retired slot was written after the failure: {before:x?} then {after:x?}"
    );
    // The reconnect withholds the kind and falls back with the reason.
    let mut held = ahb();
    held.withheld = e.reserved;
    let mut again = G::connect(&c.t, &[held])?;
    on_shm(&again.only_path()?, gb::reason::WITHHELD)?;
    shm_frame(&mut again, &mut ctl, 31)?;
    let s2 = ctl.stats()?;
    ensure!(
        s2.path_fallbacks == s1.path_fallbacks + again.all_paths() as u64,
        "path-fallbacks moved by {} for {} PATHs",
        s2.path_fallbacks - s1.path_fallbacks,
        again.all_paths()
    );
    Ok(())
}

/// A hardware buffer is filled from the CPU frame before its `FRAME` goes out; a host with
/// fill workers that accepts `HOLD_AHB_WORKERS` sends nothing while they are held.
#[cfg(unix)]
pub fn buffer_holds_its_frame(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    let mut g = G::connect(&c.t, &[ahb()])?;
    ensure!(g.only_path()?.kind == gb::KIND_AHB, "no hardware buffers");
    let bufs = g.buffers()?;
    let held = ctl.control(op::HOLD_AHB_WORKERS, 0, 0, 0)? == 0;
    let res = (|| -> R<()> {
        for (n, step) in [3u32, 4].into_iter().enumerate() {
            ctl.pat(0, pattern::SOLID, SEED, step)?;
            ctl.sync()?;
            g.request(true)?;
            if held && n == 0 {
                g.r.read(ms(300))?;
                ensure!(
                    g.frames().is_empty(),
                    "a FRAME went out while the fill workers were held"
                );
                ensure!(
                    ctl.control(op::RELEASE_AHB_WORKERS, 0, 0, 0)? == 0,
                    "release refused"
                );
            }
            g.wait_for("FRAME", |g| g.frames().len() > n)?;
            let f = g.frames()[n].clone();
            let (_, buf) = bufs
                .iter()
                .find(|(id, _)| *id == f.region)
                .ok_or("no buffer for the FRAME's region")?;
            let want =
                origami_display::v4::testext::pattern_picture(pattern::SOLID, SEED, step, c.w, c.h);
            ensure!(
                buf.picture(c.w as usize, c.h as usize) == want,
                "the buffer of FRAME {n} did not hold step {step} when the FRAME arrived"
            );
        }
        Ok(())
    })();
    if held {
        let _ = ctl.control(op::RELEASE_AHB_WORKERS, 0, 0, 0);
    }
    res
}

#[cfg(unix)]
pub fn viewer_import_failed(c: &Ctx) -> R<()> {
    // A device lost once re-creates the set on the same kind.
    {
        let mut g = G::connect(&c.t, &[ahb()])?;
        ensure!(g.only_path()?.kind == gb::KIND_AHB, "no hardware buffers");
        let old = g.slots();
        g.r.send(&gb::import_failed(
            g.gix,
            old[0].1.id,
            wire::import_reason::DEVICE_LOST,
            "the device was lost",
        ))?;
        let n = old.len();
        g.wait_for("new slots", |g| g.slots().len() > n)?;
        ensure!(g.paths().len() == 1, "the kind moved without a start point");
        let fresh = g.slots();
        ensure!(
            fresh[n..]
                .iter()
                .all(|(_, r)| old.iter().all(|(_, o)| o.id != r.id)
                    && r.storage == wire::STORAGE_ANDROID_HARDWARE_BUFFER),
            "the re-created set is not new hardware buffers"
        );
    }
    // A second one, and any other reason, end the connection with reason 6.
    for (reason, text) in [
        (wire::import_reason::DEVICE_LOST, "lost again"),
        (wire::import_reason::ADAPTER, "another adapter"),
    ] {
        let mut g = G::connect(&c.t, &[ahb()])?;
        ensure!(g.only_path()?.kind == gb::KIND_AHB, "no hardware buffers");
        let region = g.slots()[0].1.id;
        if reason == wire::import_reason::DEVICE_LOST {
            let before = g.slots().len();
            g.r.send(&gb::import_failed(g.gix, region, reason, "first"))?;
            g.wait_for("the re-created set", |g| g.slots().len() > before)?;
        }
        let region = g.slots().last().unwrap().1.id;
        g.r.send(&gb::import_failed(g.gix, region, reason, text))?;
        let e = g.error()?;
        ensure!(
            e.code == wire::err::GPU_BUFFERS
                && e.reserved == gb::reason::VIEWER_IMPORT
                && e.text.contains(text),
            "import reason {reason}: ERROR {} reserved {}: {}",
            e.code,
            e.reserved,
            e.text
        );
    }
    Ok(())
}

pub fn first_frame_is_fresh(c: &Ctx) -> R<()> {
    // A viewer that never asks for SAMPLE_NOW still gets, as its first
    // frame, a picture sampled after it joined.
    for gpu in [false, true] {
        let mut ctl = control(&c.t)?;
        ctl.pat(0, pattern::SOLID, SEED, 7)?;
        ctl.sync()?;
        ensure!(ctl.control(op::HOLD_SAMPLE, 0, 0, 0)? == 0, "hold refused");
        let offer = if gpu { vec![ahb()] } else { vec![] };
        let mut g = G::connect(&c.t, &offer)?;
        g.request(false)?;
        g.r.read(ms(300))?;
        let held = g.frames().is_empty();
        ctl.control(op::RELEASE_SAMPLE, 0, 0, 0)?;
        ensure!(
            held,
            "a frame was served before the sample that began after the join"
        );
        g.wait_for("FRAME", |g| !g.frames().is_empty())?;
        ensure!(
            g.frames()[0].damage == Damage::Whole,
            "first frame is not whole"
        );
    }
    Ok(())
}

#[cfg(unix)]
pub fn mode_change_path(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    let mut g = G::connect(&c.t, &[ahb()])?;
    ensure!(g.only_path()?.kind == gb::KIND_AHB, "no hardware buffers");
    ctl.stim(
        0,
        kind::MODE,
        (c.w as u64 + 8) | ((c.h as u64 + 8) << 16),
        0,
        0,
    )?;
    let res = g.wait_for("a second PATH", |g| g.paths().len() == 2);
    ctl.restore(0, kind::MODE, c.w as u64 | (c.h as u64) << 16, 0, 0);
    res?;
    let paths = g.paths();
    let (at, p) = &paths[1];
    ensure!(
        p.kind == gb::KIND_AHB && p.reason == 0 && p.path_seq == 2,
        "PATH at the mode change {p:?}"
    );
    let regions = g.slots();
    ensure!(
        regions.iter().any(|(i, _)| i > at),
        "no slot REGION follows the PATH at the mode change"
    );
    ensure!(
        g.available().is_empty() && g.id != 0,
        "an unexpected PATH_AVAILABLE"
    );
    Ok(())
}

// --- board-GPU kinds, on a producer whose board is the test's ---

/// What a viewer that can import dma-bufs lists.
#[cfg(target_os = "linux")]
fn board() -> gb::KindOffer {
    let mut k = gb::KindOffer::new(gb::KIND_DMABUF, &[wire::FOURCC_XR24]);
    k.modifier = vec![0];
    k
}

/// The board is ready (`LEND` 1), or cannot compose (0).
#[cfg(target_os = "linux")]
fn lend(ctl: &mut V, on: bool) -> R<()> {
    ctl.stim(0, kind::LEND, 0, 0, on as u32)?;
    ctl.sync()
}

#[cfg(target_os = "linux")]
impl G {
    /// A dma-buf slot's picture as `0x00RRGGBB` words, read through its descriptor.
    fn dmabuf_picture(&self, region: u32, w: u32, h: u32) -> R<Vec<u32>> {
        use origami_display::v4::regions::{Expect, Mapping};
        let (r, fd) = self
            .r
            .received
            .iter()
            .find_map(|(m, _, _, fd)| match m {
                ToViewer::Region(r) if r.id == region => Some((r, fd)),
                _ => None,
            })
            .ok_or("no such region")?;
        ensure!(
            r.storage == wire::STORAGE_DMABUF,
            "region {region} is storage {}, not a dma-buf",
            r.storage
        );
        let plane = wire::GpuRegion::decode(&r.payload).map_err(|e| e.0.to_string())?;
        ensure!(
            plane.fourcc == wire::FOURCC_XR24 && plane.modifier == 0 && plane.offset == 0,
            "plane {plane:?} is not linear XRGB8888"
        );
        let fd = fd
            .as_ref()
            .ok_or("the slot came without a descriptor")?
            .try_clone()
            .map_err(|e| e.to_string())?;
        let len = std::fs::File::from(fd.try_clone().map_err(|e| e.to_string())?)
            .metadata()
            .map_err(|e| e.to_string())?
            .len();
        let map = Mapping::map(fd, len, false, Expect::Nothing).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity((w * h) as usize);
        let mut row = vec![0u8; w as usize * 4];
        for y in 0..h {
            map.copy_out(y as usize * plane.stride as usize, &mut row);
            out.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| u32::from_le_bytes(*p) & 0xFF_FFFF),
            );
        }
        Ok(out)
    }

    /// The accept's carriage for `kind`.
    fn carriage(&self, kind: u32) -> R<Vec<u8>> {
        let w = self
            .r
            .received
            .iter()
            .find_map(|(m, ..)| match m {
                ToViewer::Welcome(w) => Some(w),
                _ => None,
            })
            .ok_or("no WELCOME")?;
        let a = w
            .accepts
            .iter()
            .find(|a| a.name == gb::NAME)
            .ok_or("no accept")?;
        gb::decode_accept(&a.payload)
            .map_err(|e| e.0.to_string())?
            .into_iter()
            .find(|k| k.kind == kind)
            .map(|k| k.carriage)
            .ok_or_else(|| "the accept does not answer the kind".to_string())
    }
}

/// A board that composes into a dma-buf lends the picture whole, then each change in another
/// image, and never rewrites an image a viewer still holds.
#[cfg(target_os = "linux")]
pub fn board_lends_the_composed_picture(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    ctl.pat(0, pattern::SOLID, SEED, 3)?;
    lend(&mut ctl, true)?;
    let res = (|| -> R<()> {
        let mut g = G::connect(&c.t, &[board()])?;
        let p = g.only_path()?;
        ensure!(
            p.kind == gb::KIND_DMABUF && p.reason == gb::reason::NONE && !p.temporary(),
            "PATH {p:?}, expected dma-buf with reason 0"
        );
        let slots = g.slots();
        ensure!(slots.len() >= 2, "{} slots", slots.len());
        ensure!(
            slots.iter().all(|(_, r)| r.storage == wire::STORAGE_DMABUF),
            "a slot is not a dma-buf"
        );
        g.request(false)?;
        g.wait_for("FRAME", |g| !g.frames().is_empty())?;
        let first = g.frames()[0].clone();
        ensure!(
            first.damage == Damage::Whole,
            "first frame damage {:?}",
            first.damage
        );
        let want = origami_display::v4::testext::pattern_picture(pattern::SOLID, SEED, 3, c.w, c.h);
        ensure!(
            g.dmabuf_picture(first.region, c.w, c.h)? == want,
            "the first image does not hold step 3"
        );
        // The viewer keeps its first lease; the next picture goes to another image.
        ctl.pat(0, pattern::SOLID, SEED, 4)?;
        g.request(false)?;
        g.wait_for("a second FRAME", |g| g.frames().len() >= 2)?;
        let second = g.frames()[1].clone();
        ensure!(
            second.region != first.region,
            "the held image was composed into again"
        );
        let want = origami_display::v4::testext::pattern_picture(pattern::SOLID, SEED, 4, c.w, c.h);
        ensure!(
            g.dmabuf_picture(second.region, c.w, c.h)? == want,
            "the second image does not hold step 4"
        );
        let held = origami_display::v4::testext::pattern_picture(pattern::SOLID, SEED, 3, c.w, c.h);
        ensure!(
            g.dmabuf_picture(first.region, c.w, c.h)? == held,
            "the held image changed under the viewer"
        );
        Ok(())
    })();
    let _ = lend(&mut ctl, false);
    res
}

/// The board's state decides the reason, and a temporary one ends in a notice.
#[cfg(target_os = "linux")]
pub fn board_state_gives_the_reason(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    // Cannot compose: temporary, shared memory.
    lend(&mut ctl, false)?;
    let mut g = G::connect(&c.t, &[board()])?;
    let p = g.only_path()?;
    on_shm(&p, gb::reason::GPU_NOT_USABLE)?;
    ensure!(p.temporary(), "reason 9 is not marked temporary");
    shm_frame(&mut g, &mut ctl, 1)?;
    // Still opening: temporary, and the notice follows once it has opened and stayed so.
    ctl.stim(0, kind::GPU_WAIT, 0, 0, 1)?;
    ctl.sync()?;
    let mut g = G::connect(&c.t, &[board()])?;
    let p = g.only_path()?;
    on_shm(&p, gb::reason::GPU_STARTING)?;
    ensure!(p.temporary(), "reason 8 is not marked temporary");
    ctl.stim(0, kind::GPU_WAIT, 0, 0, 0)?;
    ctl.sync()?;
    let res = g.wait_for("PATH_AVAILABLE", |g| !g.available().is_empty());
    let _ = lend(&mut ctl, false);
    res?;
    ensure!(
        g.available() == [(0, gb::KIND_DMABUF)],
        "notice {:?}",
        g.available()
    );
    Ok(())
}

/// A hardware buffer draws from the CPU frame, so a head whose board cannot compose keeps it.
#[cfg(target_os = "linux")]
pub fn hardware_buffers_outlive_a_head_that_cannot_lend(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    let mut g = G::connect(&c.t, &[ahb()])?;
    ensure!(g.only_path()?.kind == gb::KIND_AHB, "no hardware buffers");
    let paths = g.paths().len();
    let bufs = g.buffers()?;
    lend(&mut ctl, false)?;
    let res = (|| -> R<()> {
        g.r.read(ms(300))?;
        ensure!(
            g.r.count(|m| matches!(m, ToViewer::Error(_))) == 0 && !g.r.closed,
            "the connection ended when the board stopped lending"
        );
        ensure!(
            g.paths().len() == paths,
            "a PATH followed the board's change"
        );
        ctl.pat(0, pattern::SOLID, SEED, 2)?;
        ctl.sync()?;
        g.request(true)?;
        g.wait_for("FRAME", |g| !g.frames().is_empty())?;
        let f = g.frames()[0].clone();
        let (_, buf) = bufs
            .iter()
            .find(|(id, _)| *id == f.region)
            .ok_or("no buffer for the FRAME's region")?;
        let want = origami_display::v4::testext::pattern_picture(pattern::SOLID, SEED, 2, c.w, c.h);
        ensure!(
            buf.picture(c.w as usize, c.h as usize) == want,
            "the hardware buffer does not hold step 2"
        );
        Ok(())
    })();
    let _ = lend(&mut ctl, true);
    res
}

/// A compose that fails ends the connection with reason 5, and the images are not written again.
#[cfg(target_os = "linux")]
pub fn board_compose_failure_ends_the_connection(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    let s0 = ctl.stats()?;
    lend(&mut ctl, true)?;
    let res = (|| -> R<()> {
        let mut g = G::connect(&c.t, &[board()])?;
        ensure!(g.only_path()?.kind == gb::KIND_DMABUF, "no dma-bufs");
        g.request(false)?;
        g.wait_for("FRAME", |g| !g.frames().is_empty())?;
        let shown = g.frames()[0].region;
        let before = g.dmabuf_picture(shown, c.w, c.h)?;
        ensure!(
            ctl.control(op::GPU_FAILED, 0, 0, 0)? == 0,
            "control refused"
        );
        ctl.pat(0, pattern::SOLID, SEED, 5)?;
        g.request(false)?;
        let e = g.error()?;
        ensure!(
            e.code == wire::err::GPU_BUFFERS && e.reserved == gb::reason::FILL,
            "ERROR code {} reserved {}: {}",
            e.code,
            e.reserved,
            e.text
        );
        ensure!(
            e.text.starts_with(gb::kind_name(gb::KIND_DMABUF)),
            "text {:?} does not start with the kind",
            e.text
        );
        ensure!(
            g.slots()
                .iter()
                .all(|(_, r)| r.storage == wire::STORAGE_DMABUF),
            "a shared-memory REGION followed the failure"
        );
        ensure!(
            g.dmabuf_picture(shown, c.w, c.h)? == before,
            "the lent image changed after the failure"
        );
        let s1 = ctl.stats()?;
        ensure!(
            s1.gpu_buffer_failures == s0.gpu_buffer_failures + 1,
            "gpu-buffer-failures moved by {}",
            s1.gpu_buffer_failures - s0.gpu_buffer_failures
        );
        Ok(())
    })();
    let _ = lend(&mut ctl, false);
    res
}

/// A viewer lists its adapter; a producer that knows its own lends only to a match.
#[cfg(target_os = "linux")]
pub fn board_adapter_is_matched(c: &Ctx) -> R<()> {
    let mut ctl = control(&c.t)?;
    lend(&mut ctl, true)?;
    // The test's own identity: bytes 0x10.. and 0xa0.. in each half.
    ctl.stim(0, kind::GPU_ADAPTER, 0, 0, 0)?;
    ctl.sync()?;
    let res = (|| -> R<()> {
        let mut other = board();
        other.adapter = [9; 32];
        let g = G::connect(&c.t, &[other])?;
        let p = g.only_path()?;
        on_shm(&p, gb::reason::MISMATCH)?;
        ensure!(
            p.text.contains("adapter"),
            "text {:?} names no field",
            p.text
        );
        let mut ours = board();
        for i in 0..16 {
            ours.adapter[i] = 0x10 + i as u8;
            ours.adapter[16 + i] = 0xa0 + i as u8;
        }
        let g = G::connect(&c.t, &[ours.clone()])?;
        let p = g.only_path()?;
        ensure!(
            p.kind == gb::KIND_DMABUF && p.reason == 0,
            "a matching adapter got PATH {p:?}"
        );
        ensure!(
            g.carriage(gb::KIND_DMABUF)? == ours.adapter,
            "the accept does not carry the producer's adapter id"
        );
        Ok(())
    })();
    ctl.restore(0, kind::GPU_ADAPTER, 0, 0, 1);
    let _ = lend(&mut ctl, false);
    res
}
