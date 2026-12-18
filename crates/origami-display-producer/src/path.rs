//! The GPU path: what a viewer offered, which kind a head is lent on and why,
//! the failures that end a GPU connection, and the notice that a temporary
//! cause cleared. Policy here names no kind and no platform.

use crate::engine::*;
use crate::kinds::{self, Failure, Kind, Source};
use origami_display_wire::gpu_buffers::{self as gb, reason, KindAnswer, KindOffer};
use origami_display_wire::wire::{self, Accept, ErrorMsg, Hello};
use std::time::Instant;

/// The board's GPU as a head sees it, for kinds the board fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuState {
    /// The head has no GPU source.
    None,
    Opening,
    Ready,
    Unusable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuFaultKind {
    #[default]
    None,
    Allocate,
    Fill,
    Carriage,
    Unusable,
}

/// A failure made on purpose, for tests: it starts after `after` GPU frames
/// were sent, so zero fails at a start point and more fails mid-stream.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuFault {
    pub kind: GpuFaultKind,
    pub after: u32,
}

#[derive(Default)]
pub(crate) struct Faults {
    cfg: GpuFault,
    frames: u64,
    allocate: bool,
    carriage: bool,
    fill_once: bool,
}

impl Faults {
    pub fn new(cfg: GpuFault) -> Faults {
        Faults {
            cfg,
            ..Default::default()
        }
    }

    fn armed(&self, k: GpuFaultKind) -> bool {
        self.cfg.kind == k && self.frames >= u64::from(self.cfg.after)
    }

    pub fn allocate(&self) -> bool {
        self.allocate || self.armed(GpuFaultKind::Allocate)
    }

    pub fn carriage(&self) -> bool {
        self.carriage || self.armed(GpuFaultKind::Carriage)
    }

    /// Whether the fill about to run fails; the control's failure is spent by it.
    pub fn fill(&mut self) -> bool {
        std::mem::take(&mut self.fill_once) || self.armed(GpuFaultKind::Fill)
    }

    pub fn unusable(&self) -> bool {
        self.armed(GpuFaultKind::Unusable)
    }

    pub fn set_allocate(&mut self, on: bool) {
        self.allocate = on;
    }

    pub fn set_carriage(&mut self, on: bool) {
        self.carriage = on;
    }

    pub fn fail_next_fill(&mut self) {
        self.fill_once = true;
    }

    pub fn frame_sent(&mut self) {
        self.frames += 1;
    }
}

/// What a viewer offered under `qemu.gpu-buffers`.
#[derive(Clone)]
pub(crate) struct GpuNeg {
    pub index: u8,
    pub kinds: Vec<KindOffer>,
    /// What the accept said of each offered kind: the failure, if it cannot be lent.
    pub verdicts: Vec<(u32, Option<Failure>)>,
}

/// A temporary cause the producer will announce the end of.
#[derive(Clone, Copy)]
pub(crate) struct Temp {
    pub kind: u32,
    /// Since when the cause has stayed clear.
    pub clear_since: Option<Instant>,
}

/// Where one viewer's head is, and the timers around it.
pub(crate) struct PathState {
    /// The kind the head's set holds: shared memory until a GPU kind is lent.
    pub kind: u32,
    pub seq: u64,
    pub temp: Option<Temp>,
    pub available_sent: Option<Instant>,
    /// When a temporary reason was last logged, and how many were skipped since.
    pub logged: Option<(Instant, u32)>,
}

impl Default for PathState {
    fn default() -> Self {
        PathState {
            kind: wire::STORAGE_SHM,
            seq: 0,
            temp: None,
            available_sent: None,
            logged: None,
        }
    }
}

const TEMP_LOG_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

fn import_reason_name(code: u32) -> &'static str {
    use wire::import_reason as r;
    match code {
        r::CLASS => "class",
        r::ADAPTER => "adapter",
        r::DEVICE_LOST => "device lost",
        r::OOM => "out of memory",
        r::TOO_LARGE => "too large",
        r::NEEDS_WRITE => "needs write",
        r::REPRESENTATION => "representation",
        _ => "unknown",
    }
}

impl Engine {
    /// A line for the host's log, naming the viewer and head.
    fn log_path(&mut self, level: LogLevel, vi: usize, head: u32, text: &str) {
        let name = self.viewers[vi]
            .hello
            .as_ref()
            .map_or_else(String::new, |h| h.name.clone());
        self.host.log(
            level,
            &format!("display-shm: viewer {name} head {head}: {text}"),
        );
    }

    /// Record whether the offer names `qemu.gpu-buffers` and answer it.
    pub(crate) fn negotiate_gpu(
        &mut self,
        vi: usize,
        hello: &Hello,
        accepts: &mut Vec<Accept>,
    ) -> Result<(), &'static str> {
        let Some(offer) = hello.offers.iter().find(|o| o.name == gb::NAME) else {
            return Ok(());
        };
        if offer.version_min > gb::VERSION || gb::VERSION > offer.version_max {
            return Ok(());
        }
        let kinds = gb::decode_offer(&offer.payload).map_err(|e| e.0)?;
        let mut answers = vec![];
        let mut verdicts = vec![];
        for k in &kinds {
            let (carriage, fail) = match self.answer_kind(vi, k) {
                Ok(c) => (c, None),
                Err(f) => (vec![], Some(f)),
            };
            answers.push(KindAnswer {
                kind: k.kind,
                status: fail.as_ref().map_or(0, |f| f.reason),
                carriage,
            });
            verdicts.push((k.kind, fail));
        }
        let index = accepts.len() as u8 + 1;
        accepts.push(Accept {
            name: gb::NAME.into(),
            version: gb::VERSION,
            index,
            payload: gb::encode_accept(&answers),
        });
        // A viewer that registers its Mach port by the older name finds the service there.
        let mach = answers
            .iter()
            .find(|a| a.kind == wire::STORAGE_IOSURFACE && a.status == 0 && !a.carriage.is_empty());
        if let (Some(a), true) = (
            mach,
            hello.offers.iter().any(|o| o.name == wire::EXT_IOSURFACE),
        ) {
            accepts.push(Accept {
                name: wire::EXT_IOSURFACE.into(),
                version: 1,
                index: accepts.len() as u8 + 1,
                payload: a.carriage.clone(),
            });
        }
        self.viewers[vi].gpu = Some(GpuNeg {
            index,
            kinds,
            verdicts,
        });
        Ok(())
    }

    /// Whether this producer can lend an offered kind on this host: what the kind needs to
    /// travel, or the failure.
    fn answer_kind(&mut self, vi: usize, offer: &KindOffer) -> Result<Vec<u8>, Failure> {
        if offer.withheld != 0 {
            return Err(Failure::new(
                reason::WITHHELD,
                gb::reason_name(offer.withheld),
            ));
        }
        let Some(kind) = kinds::find(offer.kind) else {
            return Err(Failure::new(
                reason::MISMATCH,
                format!(
                    "kind: {} is not made by this producer",
                    gb::kind_name(offer.kind)
                ),
            ));
        };
        (kind.available)(&self.cfg)
            .map_err(|why| Failure::new(reason::MISMATCH, format!("{}: {why}", kind.name())))?;
        (kind.check)(offer)?;
        (kind.negotiate)(self, vi, offer)
    }

    /// The temporary or head-level cause that stops a kind being lent now.
    fn blocker(&self, vi: usize, head: u32, kind: &Kind) -> Option<Failure> {
        let hd = &self.heads[head as usize];
        if kind.source == Source::BoardGpu {
            match hd.gpu {
                GpuState::None => {
                    return Some(Failure::new(reason::CPU_HEAD, "the head has no GPU source"))
                }
                GpuState::Opening => {
                    return Some(Failure::new(
                        reason::GPU_STARTING,
                        "the board's GPU is still opening",
                    ))
                }
                GpuState::Unusable => {
                    return Some(Failure::new(
                        reason::GPU_NOT_USABLE,
                        "the board cannot compose now",
                    ))
                }
                GpuState::Ready => {}
            }
        }
        let held = self.viewers.iter().enumerate().any(|(j, v)| {
            j != vi
                && v.live
                && v.heads
                    .get(head as usize)
                    .is_some_and(|vh| vh.set.is_some() && vh.path.kind != wire::STORAGE_SHM)
        });
        if held {
            return Some(Failure::new(
                reason::SHARED,
                "another viewer has the head's GPU buffers",
            ));
        }
        (!self.room_for_set(head)).then(|| {
            let live = hd.sets.iter().filter(|s| !s.dead).count();
            Failure::new(
                reason::SET_LIMIT,
                format!("{live} sets on the head, the most it keeps"),
            )
        })
    }

    /// Everything that can stop `kind` before a slot is made.
    fn can_lend(
        &self,
        vi: usize,
        head: u32,
        kind: &Kind,
        offer: &KindOffer,
    ) -> Result<(), Failure> {
        (kind.available)(&self.cfg)
            .map_err(|why| Failure::new(reason::MISMATCH, format!("{}: {why}", kind.name())))?;
        (kind.check)(offer)?;
        let verdict = self.viewers[vi]
            .gpu
            .as_ref()
            .and_then(|g| g.verdicts.iter().find(|(k, _)| *k == kind.class))
            .and_then(|(_, f)| f.clone());
        if let Some(f) = verdict {
            return Err(f);
        }
        if let Some(b) = self.blocker(vi, head, kind) {
            return Err(b);
        }
        if self.faults.unusable() {
            return Err(Failure::new(
                reason::GPU_NOT_USABLE,
                "the board cannot compose now: injected failure",
            ));
        }
        Ok(())
    }

    /// A start point for viewer `vi` on `head`: choose the kind, make the
    /// set, say so in `PATH` before any slot, then announce the slots.
    pub(crate) fn start_head(&mut self, vi: usize, head: u32) {
        let Some(neg) = self.viewers[vi].gpu.clone() else {
            return self.start_shared(vi, head, None);
        };
        let order: Vec<u32> = self.viewers[vi]
            .storage
            .iter()
            .copied()
            .filter(|&c| c != wire::STORAGE_SHM)
            .collect();
        let mut first: Option<(u32, Failure)> = None;
        for class in order {
            let Some(offer) = neg.kinds.iter().find(|k| k.kind == class) else {
                continue;
            };
            match self.try_kind(vi, head, class, offer) {
                Ok((set, grew)) => {
                    let (why, text) = match &first {
                        Some((_, f)) => (f.reason, f.text.clone()),
                        None => (reason::NONE, String::new()),
                    };
                    let temporary = reason::is_temporary(why);
                    let temp_kind = first.as_ref().map(|(c, _)| *c);
                    self.send_path(vi, head, class, why, &text, temporary, temp_kind);
                    return self.commit_set(vi, head, set, grew);
                }
                Err(f) => {
                    self.note_start_failure(vi, head, class, &f);
                    first.get_or_insert((class, f));
                }
            }
        }
        let why = match first {
            Some(f) => f,
            None => match neg.kinds.iter().find(|k| k.withheld != 0) {
                Some(k) => (
                    k.kind,
                    Failure::new(reason::WITHHELD, gb::reason_name(k.withheld)),
                ),
                None => (
                    0,
                    Failure::new(reason::NOT_OFFERED, "the viewer offered no GPU kind"),
                ),
            },
        };
        self.start_shared(vi, head, Some(why));
    }

    /// Put the head on shared memory; `why` is what the viewer is told when it offered GPU kinds.
    fn start_shared(&mut self, vi: usize, head: u32, why: Option<(u32, Failure)>) {
        let (set, grew) = match self.prepare_set(vi, head, &kinds::SHARED_MEMORY, false) {
            Ok(r) => r,
            Err(f) => {
                let text = format!("head {head}: {}", f.text);
                return self.fail(vi, wire::err::LIMIT, &text);
            }
        };
        match why {
            Some((class, f)) => {
                let temporary = reason::is_temporary(f.reason);
                self.send_path(
                    vi,
                    head,
                    wire::STORAGE_SHM,
                    f.reason,
                    &f.text,
                    temporary,
                    Some(class),
                );
            }
            // No PATH to send, but the host still learns this viewer reads shared memory.
            None => {
                let id = self.viewers[vi].id;
                self.host
                    .path_trace(id, head, wire::STORAGE_SHM, reason::NONE);
            }
        }
        self.commit_set(vi, head, set, grew);
    }

    /// The set for `class`, made and ready to announce.
    fn try_kind(
        &mut self,
        vi: usize,
        head: u32,
        class: u32,
        offer: &KindOffer,
    ) -> Result<(u32, bool), Failure> {
        let Some(kind) = kinds::find(class) else {
            return Err(Failure::new(
                reason::MISMATCH,
                format!(
                    "kind: {} ({class}) is not made by this producer",
                    gb::kind_name(class)
                ),
            ));
        };
        self.can_lend(vi, head, kind, offer)?;
        (kind.prepare)(self, vi)?;
        self.prepare_set(vi, head, kind, false)
    }

    /// A kind that failed at a start point: count it and say so.
    fn note_start_failure(&mut self, vi: usize, head: u32, class: u32, f: &Failure) {
        if matches!(
            f.reason,
            reason::MISMATCH | reason::ALLOCATE | reason::CARRIAGE
        ) {
            self.stats.gpu_buffer_failures += 1;
            let text = format!(
                "{} failed, because {}: {}",
                gb::kind_name(class),
                gb::reason_name(f.reason),
                f.text
            );
            self.log_path(LogLevel::Warn, vi, head, &text);
        }
    }

    /// Queue `PATH` for the head and record where it is. `temp_kind` is the
    /// kind to lend when a temporary cause clears.
    #[allow(clippy::too_many_arguments)]
    fn send_path(
        &mut self,
        vi: usize,
        head: u32,
        kind: u32,
        why: u32,
        text: &str,
        temporary: bool,
        temp_kind: Option<u32>,
    ) {
        let hu = head as usize;
        let Some(index) = self.viewers[vi].gpu.as_ref().map(|g| g.index) else {
            return;
        };
        let now = self.clock.now();
        let vh = &mut self.viewers[vi].heads[hu];
        vh.path.seq += 1;
        vh.path.temp = temporary.then_some(temp_kind).flatten().map(|kind| Temp {
            kind,
            clear_since: None,
        });
        let msg = gb::Path {
            head,
            kind,
            reason: why,
            flags: if temporary { gb::FLAG_TEMPORARY } else { 0 },
            path_seq: vh.path.seq,
            text: text.into(),
        };
        let quiet = temporary
            && match &mut vh.path.logged {
                Some((at, skipped)) if now.duration_since(*at) < TEMP_LOG_EVERY => {
                    *skipped += 1;
                    true
                }
                slot => {
                    *slot = Some((now, 0));
                    false
                }
            };
        let viewer_id = self.viewers[vi].id;
        self.plain(vi, msg.encode(index));
        self.host.path_trace(viewer_id, head, kind, why);
        if kind == wire::STORAGE_SHM && (reason::MISMATCH..=reason::WITHHELD).contains(&why) {
            self.stats.path_fallbacks += 1;
        }
        if quiet {
            return;
        }
        let line = if kind != wire::STORAGE_SHM {
            format!("GPU buffers ({})", gb::kind_name(kind))
        } else if why == reason::NONE || why <= reason::CPU_HEAD {
            "shared memory".to_string()
        } else {
            format!("shared memory, because {} ({text})", gb::reason_name(why))
        };
        let level = if kind != wire::STORAGE_SHM || why <= reason::CPU_HEAD {
            LogLevel::Info
        } else {
            LogLevel::Warn
        };
        self.log_path(level, vi, head, &line);
    }

    /// A GPU path failed after its start point: say why and end the
    /// connection, so the viewer reconnects and the next start point falls back.
    pub(crate) fn fail_gpu(&mut self, vi: usize, head: u32, f: Failure) {
        let kind = self.viewers[vi]
            .heads
            .get(head as usize)
            .map_or(wire::STORAGE_SHM, |vh| vh.path.kind);
        let text = format!("{}: {}", gb::kind_name(kind), f.text);
        self.stats.gpu_buffer_failures += 1;
        self.log_path(
            LogLevel::Warn,
            vi,
            head,
            &format!(
                "{} failed, because {}: {}",
                gb::kind_name(kind),
                gb::reason_name(f.reason),
                f.text
            ),
        );
        let v = &mut self.viewers[vi];
        if v.closing.is_none() {
            let mut e = ErrorMsg::new(wire::err::GPU_BUFFERS, gb::clip(&text));
            e.reserved = f.reason;
            v.closing = Some(e);
        }
    }

    /// A message of `qemu.gpu-buffers` from a viewer.
    pub(crate) fn on_gpu_message(&mut self, vi: usize, local: u8, msg: &[u8]) {
        if local != gb::IMPORT_FAILED {
            return;
        }
        match gb::decode_import_failed(msg) {
            Ok((region, why, text)) => self.on_import_failed(vi, region, why, &text),
            Err(e) => self.fail(vi, wire::err::PROTOCOL, e.0),
        }
    }

    /// A viewer could not import a slot. A GPU slot gets one new set after a
    /// lost device; any other failure ends the connection.
    pub(crate) fn on_import_failed(&mut self, vi: usize, region: u32, why: u32, text: &str) {
        let found = (0..self.heads.len() as u32).find_map(|h| {
            self.heads[h as usize]
                .sets
                .iter()
                .find(|s| s.slots.iter().any(|sl| sl.region == region))
                .map(|s| (h, s.kind))
        });
        let Some((h, kind)) = found else { return };
        if !kind.is_gpu() {
            return self.on_shm_import_failed(vi, h, why);
        }
        if why == wire::import_reason::TOO_LARGE {
            return self.mark_too_large(vi, h);
        }
        if why == wire::import_reason::DEVICE_LOST && !self.viewers[vi].dev_lost_used {
            self.viewers[vi].dev_lost_used = true;
            return self.rehome(vi, h, true);
        }
        let name = import_reason_name(why);
        let detail = if text.is_empty() {
            format!("viewer import failed ({name})")
        } else {
            format!("viewer import failed ({name}): {text}")
        };
        self.fail_gpu(vi, h, Failure::new(reason::VIEWER_IMPORT, detail));
    }

    /// The board's GPU for `head` changed. A GPU path on a kind it fills ends
    /// when the board stops being usable.
    pub fn set_gpu_state(&mut self, head: u32, state: GpuState) {
        let Some(hd) = self.heads.get_mut(head as usize) else {
            return;
        };
        hd.gpu = state;
        if state != GpuState::Unusable {
            return;
        }
        for vi in 0..self.viewers.len() {
            let on_board = self.viewers[vi].heads.get(head as usize).is_some_and(|vh| {
                kinds::find(vh.path.kind).is_some_and(|k| k.source == Source::BoardGpu)
            });
            if on_board {
                let f = Failure::new(reason::GPU_NOT_USABLE, "the board cannot compose now");
                self.fail_gpu(vi, head, f);
            }
        }
    }

    /// Whether any viewer of `head` reads the CPU frame, so the host must keep it current. A head
    /// with no GPU source always does: its console and screendump read it too.
    pub fn cpu_wanted(&self, head: u32) -> bool {
        let Some(hd) = self.heads.get(head as usize).filter(|h| h.present) else {
            return false;
        };
        hd.gpu == GpuState::None
            || self.viewers.iter().any(|v| {
                v.live
                    && !v.gone
                    && v.heads
                        .get(head as usize)
                        .and_then(|vh| vh.set)
                        .and_then(|id| self.set_ix(head, id))
                        .is_some_and(|si| hd.sets[si].kind.source == Source::CpuFrame)
            })
    }

    /// Whether a viewer is waiting on a temporary cause: the socket thread then wakes to check it.
    pub(crate) fn has_temporary(&self) -> bool {
        self.viewers
            .iter()
            .any(|v| v.live && v.heads.iter().any(|vh| vh.path.temp.is_some()))
    }

    /// Announce the end of a temporary cause once it has stayed clear.
    pub(crate) fn tick(&mut self) {
        self.board_tick();
        let now = self.clock.now();
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi].live {
                continue;
            }
            for h in 0..self.viewers[vi].heads.len() as u32 {
                self.tick_head(vi, h, now);
            }
        }
    }

    fn tick_head(&mut self, vi: usize, h: u32, now: Instant) {
        let Some(t) = self.viewers[vi].heads[h as usize].path.temp else {
            return;
        };
        let cleared = kinds::find(t.kind)
            .is_some_and(|k| self.blocker(vi, h, k).is_none() && !self.faults.unusable());
        let (settle, every) = (self.cfg.path_settle, self.cfg.path_available_every);
        let vh = &mut self.viewers[vi].heads[h as usize];
        if !cleared {
            if let Some(t) = vh.path.temp.as_mut() {
                t.clear_since = None;
            }
            return;
        }
        let since = *vh
            .path
            .temp
            .as_mut()
            .map(|t| t.clear_since.get_or_insert(now))
            .unwrap();
        let rested = vh
            .path
            .available_sent
            .is_none_or(|at| now.duration_since(at) >= every);
        if now.duration_since(since) < settle || !rested {
            return;
        }
        vh.path.available_sent = Some(now);
        vh.path.temp = None;
        if let Some(index) = self.viewers[vi].gpu.as_ref().map(|g| g.index) {
            self.plain(vi, gb::path_available(index, h, t.kind));
        }
    }
}

#[cfg(test)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod tests {
    use super::*;
    use crate::reference_board::FakeBoard;
    use crate::{Config, HeadSpec, Producer};
    use origami_display_wire::sys::{AsSock, UnixStream};
    use origami_display_wire::transport::Reader;
    use origami_display_wire::wire::{ToViewer, FOURCC_AB24};
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    type Logs = Arc<Mutex<Vec<(LogLevel, String)>>>;
    /// What the host was asked for: path traces as (head, kind, reason), samples begun.
    #[derive(Default)]
    struct Asked {
        traces: Vec<(u32, u32, u32)>,
        frames: u32,
    }

    struct Quiet(Logs, Arc<Mutex<FakeBoard>>, Arc<Mutex<Asked>>);

    impl Host for Quiet {
        fn log(&mut self, level: LogLevel, text: &str) {
            self.0.lock().unwrap().push((level, text.to_string()));
        }
        fn path_trace(&mut self, _viewer: u32, head: u32, kind: u32, reason: u32) {
            self.2.lock().unwrap().traces.push((head, kind, reason));
        }
        fn request_frame(&mut self, _head: u32) {
            self.2.lock().unwrap().frames += 1;
        }
        fn gpu_completer(&mut self, c: crate::Completer) {
            self.1.lock().unwrap().set_completer(c);
        }
        fn gpu_image_new(
            &mut self,
            _head: u32,
            id: u32,
            kind: u32,
            w: u32,
            h: u32,
        ) -> Result<crate::GpuImage, String> {
            self.1.lock().unwrap().image_new(id, kind, w, h)
        }
        fn gpu_image_free(&mut self, _head: u32, id: u32) {
            self.1.lock().unwrap().image_free(id);
        }
        fn gpu_compose(&mut self, _head: u32, id: u32, token: u64) -> bool {
            let mut b = self.1.lock().unwrap();
            b.compose(id, token, |y, row| row.fill(0x40_00_00 | y))
        }
    }

    /// An engine, and the viewer ends of the connections made to it.
    struct Rig {
        e: Engine,
        logs: Logs,
        board: Arc<Mutex<FakeBoard>>,
        asked: Arc<Mutex<Asked>>,
        /// The core features the next viewers say in their `HELLO`.
        features: u32,
    }

    struct Conn {
        sock: UnixStream,
        reader: Reader,
        got: Vec<ToViewer>,
        index: u8,
        /// The handles that came with messages, kept open as a viewer would.
        kept: Vec<origami_display_wire::sys::Passed>,
    }

    impl Conn {
        fn paths(&self) -> Vec<gb::Path> {
            let ty = wire::ext_type(self.index, gb::PATH);
            self.got
                .iter()
                .filter_map(|m| match m {
                    ToViewer::Other { ty: t, msg, .. } if *t == ty => gb::Path::decode(msg).ok(),
                    _ => None,
                })
                .collect()
        }

        fn error(&self) -> Option<ErrorMsg> {
            self.got.iter().find_map(|m| match m {
                ToViewer::Error(e) => Some(e.clone()),
                _ => None,
            })
        }

        fn count_available(&self) -> usize {
            let ty = wire::ext_type(self.index, gb::PATH_AVAILABLE);
            self.got
                .iter()
                .filter(|m| matches!(m, ToViewer::Other { ty: t, .. } if *t == ty))
                .count()
        }
    }

    impl Rig {
        fn new(cfg: Config) -> Rig {
            let logs = Logs::default();
            let board = Arc::new(Mutex::new(FakeBoard::default()));
            let asked = Arc::new(Mutex::new(Asked::default()));
            let mut e = Engine::new(
                cfg,
                Box::new(Quiet(logs.clone(), board.clone(), asked.clone())),
                Producer::waker().unwrap(),
            )
            .unwrap();
            // Time stands still until `advance`, so no test waits on a real clock.
            e.clock.frozen = Some(Instant::now());
            e.add_head(HeadSpec {
                width: 64,
                height: 8,
                pull: false,
                ..HeadSpec::default()
            })
            .unwrap();
            Rig {
                e,
                logs,
                board,
                asked,
                features: 0,
            }
        }

        fn advance(&mut self, by: Duration) {
            *self.e.clock.frozen.as_mut().unwrap() += by;
        }

        fn pump(&mut self, c: &mut Conn, vi: usize) {
            if vi < self.e.viewers.len() {
                self.e.flush(vi);
            }
            c.sock.set_nonblocking(true).unwrap();
            while c.reader.fill(c.sock.sock()).is_ok_and(|n| n > 0) {}
            while let Ok(Some((m, fd))) = c
                .reader
                .next_with(|h, m, fd| (ToViewer::decode(h, m).unwrap(), fd))
            {
                c.kept.extend(fd);
                if let ToViewer::Welcome(w) = &m {
                    if let Some(a) = w.accepts.iter().find(|a| a.name == gb::NAME) {
                        c.index = a.index;
                    }
                }
                c.got.push(m);
            }
        }

        /// Connect a viewer that lists `kinds`, and read what it is sent.
        fn join(&mut self, kinds: &[KindOffer]) -> (Conn, usize) {
            self.join_limited(kinds, 4096, 4096)
        }

        /// A viewer that does not know `qemu.gpu-buffers` at all.
        fn join_plain(&mut self) -> (Conn, usize) {
            self.join_as(&[], 4096, 4096, false)
        }

        fn join_limited(&mut self, kinds: &[KindOffer], max_w: u32, max_h: u32) -> (Conn, usize) {
            self.join_as(kinds, max_w, max_h, true)
        }

        fn join_as(
            &mut self,
            kinds: &[KindOffer],
            max_w: u32,
            max_h: u32,
            offer: bool,
        ) -> (Conn, usize) {
            let (mut c, vi) = self.connect_as(kinds, max_w, max_h, offer);
            self.pump(&mut c, vi);
            (c, vi)
        }

        /// Say `HELLO` and leave what the producer sends unread.
        fn connect_as(
            &mut self,
            kinds: &[KindOffer],
            max_w: u32,
            max_h: u32,
            offer: bool,
        ) -> (Conn, usize) {
            let (viewer, producer) = UnixStream::pair().unwrap();
            self.e.accept(producer);
            let vi = self.e.viewers.len() - 1;
            let mut storage = [0u32; 8];
            let mut n = 0;
            for k in kinds.iter().filter(|k| k.withheld == 0) {
                storage[n] = k.kind;
                n += 1;
            }
            storage[n] = wire::STORAGE_SHM;
            let hello = Hello {
                major: wire::MAJOR,
                minor: wire::MINOR,
                features: self.features,
                name: "unit".into(),
                storage,
                credit: 2,
                max_width: max_w,
                max_height: max_h,
                prev_viewer_id: 0,
                max_slot_bytes: 0,
                prev_handles_taken: 0,
                prev_session_id: 0,
                offers: if offer {
                    vec![wire::Offer {
                        name: gb::NAME.into(),
                        version_min: 1,
                        version_max: 1,
                        payload: gb::encode_offer(kinds),
                    }]
                } else {
                    vec![]
                },
            };
            (&viewer).write_all(&hello.encode()).unwrap();
            self.e.on_readable(vi);
            let c = Conn {
                sock: viewer,
                reader: Reader::new(),
                got: vec![],
                index: 0,
                kept: vec![],
            };
            (c, vi)
        }

        fn lines(&self) -> Vec<String> {
            self.logs
                .lock()
                .unwrap()
                .iter()
                .map(|(_, t)| t.clone())
                .collect()
        }
    }

    fn cfg() -> Config {
        Config {
            test: true,
            ..Config::default()
        }
    }

    /// The stand-in hardware buffer, carried on a Unix side socket: a test that
    /// needs it to be lent is `cfg(unix)`.
    fn ahb() -> KindOffer {
        KindOffer::new(gb::KIND_AHB, &[FOURCC_AB24])
    }

    /// The test kind the board's GPU would fill, listed as a dma-buf.
    fn board() -> KindOffer {
        KindOffer::new(gb::KIND_DMABUF, &[wire::FOURCC_XR24])
    }

    fn request(rig: &mut Rig, c: &mut Conn, vi: usize) {
        request_with(rig, c, vi, 7);
    }

    fn request_with(rig: &mut Rig, c: &mut Conn, vi: usize, fill: u8) {
        (&c.sock)
            .write_all(
                &wire::Request {
                    head: 0,
                    kinds: wire::REQ_FRAME,
                    frame_seen: 0,
                    cursor_seen: 0,
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
        rig.e.on_readable(vi);
        let (id, _) = rig.e.push_begin(0).unwrap();
        rig.e.push_complete(0, id, Some(&[fill; 256 * 8]));
        rig.pump(c, vi);
    }

    #[test]
    #[cfg(unix)]
    fn a_viewer_holding_its_first_gpu_buffer_is_sent_the_next_picture_in_another_slot() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = rig.join(&[ahb()]);
        assert_eq!(c.paths()[0].kind, gb::KIND_AHB);
        let frames = |c: &Conn| -> Vec<(u32, u64)> {
            c.got
                .iter()
                .filter_map(|m| match m {
                    ToViewer::Frame(f) => Some((f.region, f.serial)),
                    _ => None,
                })
                .collect()
        };
        // The viewer never releases the first lease, as while it still samples that buffer.
        request_with(&mut rig, &mut c, vi, 7);
        request_with(&mut rig, &mut c, vi, 9);
        let sent = frames(&c);
        assert_eq!(
            sent.len(),
            2,
            "the second picture waited for the first lease"
        );
        assert_ne!(sent[0].0, sent[1].0, "the held buffer was written again");
        assert!(sent[1].1 > sent[0].1);
        // Credit 2 is now used up: a third picture waits for a release.
        request_with(&mut rig, &mut c, vi, 11);
        assert_eq!(frames(&c).len(), 2);
    }

    /// Freeing any Unix socket runs XNU's collector over descriptors in flight, which flushes
    /// the side socket on its way to the viewer if the producer no longer holds it.
    #[test]
    #[cfg(unix)]
    fn the_side_socket_survives_the_kernel_collector_while_it_is_in_flight() {
        use std::io::Read;
        use std::os::unix::fs::FileTypeExt;
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = rig.connect_as(&[ahb()], 4096, 4096, true);
        rig.e.flush(vi);
        drop(UnixStream::pair().unwrap());
        std::thread::sleep(Duration::from_millis(50));
        rig.pump(&mut c, vi);
        request(&mut rig, &mut c, vi);
        let is_socket = |fd: &origami_display_wire::sys::Passed| {
            let f = std::fs::File::from(fd.try_clone().unwrap());
            f.metadata().unwrap().file_type().is_socket()
        };
        let side = c
            .kept
            .iter()
            .find(|fd| is_socket(fd))
            .expect("no side socket");
        let mut side = UnixStream::from(side.try_clone().unwrap());
        side.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut header = [0u8; 8];
        side.read_exact(&mut header)
            .expect("the slot's header on the side socket");
        assert_eq!(header[..4], wire::AHB_MAGIC.to_le_bytes());
    }

    fn sample_now(rig: &mut Rig, c: &mut Conn, vi: usize, frame_seen: u64) {
        (&c.sock)
            .write_all(
                &wire::Request {
                    head: 0,
                    kinds: wire::REQ_FRAME,
                    frame_seen,
                    cursor_seen: 0,
                    flags: wire::REQ_SAMPLE_NOW,
                }
                .encode(),
            )
            .unwrap();
        rig.e.on_readable(vi);
        rig.pump(c, vi);
    }

    fn frames(c: &Conn) -> usize {
        c.got
            .iter()
            .filter(|m| matches!(m, ToViewer::Frame(_)))
            .count()
    }

    /// A rig whose head is slow enough that a quarter period outlasts the test.
    fn slow_rig() -> Rig {
        let mut rig = Rig::new(cfg());
        rig.e.heads[0].spec.refresh_mhz = 1000;
        rig
    }

    #[test]
    fn a_sample_now_after_a_cancelled_composition_asks_for_a_new_one() {
        let mut rig = slow_rig();
        let (mut c, vi) = rig.join(&[]);
        request(&mut rig, &mut c, vi);
        assert_eq!(frames(&c), 1);
        // The last sample is older than a quarter period, so SAMPLE_NOW starts its own.
        let (id, start) = rig.e.heads[0].latest.unwrap();
        rig.e.heads[0].latest = Some((id, start.saturating_sub(10_000_000_000)));
        // The viewer's SAMPLE_NOW reserves a composition, then the machine pauses.
        sample_now(&mut rig, &mut c, vi, 1);
        assert!(rig.e.heads[0].reserved.is_some());
        rig.e.set_paused(true);
        assert!(rig.e.heads[0].reserved.is_none());
        rig.e.set_paused(false);
        // Nothing was composed for the cancelled one, so it cannot answer this request.
        sample_now(&mut rig, &mut c, vi, 1);
        assert!(
            rig.e.heads[0].reserved.is_some(),
            "the request shared a composition that never ran"
        );
        let (id, _) = rig.e.push_begin(0).unwrap();
        rig.e.push_complete(0, id, Some(&[9; 256 * 8]));
        rig.pump(&mut c, vi);
        assert_eq!(frames(&c), 2);
    }

    #[test]
    fn a_sample_now_does_not_share_a_sample_older_than_a_recorded_change() {
        let mut rig = slow_rig();
        let (mut c, vi) = rig.join(&[]);
        request(&mut rig, &mut c, vi);
        assert_eq!(frames(&c), 1);
        // A change after the last sample began: that sample cannot answer a SAMPLE_NOW.
        rig.e.heads[0].marks.mark_all();
        sample_now(&mut rig, &mut c, vi, 1);
        assert!(
            rig.e.heads[0].reserved.is_some(),
            "the request shared a sample that predates a recorded change"
        );
    }

    fn ask(rig: &mut Rig, c: &mut Conn, vi: usize) {
        (&c.sock)
            .write_all(
                &wire::Request {
                    head: 0,
                    kinds: wire::REQ_FRAME,
                    frame_seen: 0,
                    cursor_seen: 0,
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
        rig.e.on_readable(vi);
    }

    #[test]
    fn a_viewer_asking_again_before_its_first_frame_keeps_the_sample_it_waits_for() {
        let mut rig = slow_rig();
        let (mut c, vi) = rig.join(&[]);
        ask(&mut rig, &mut c, vi);
        let (id, _) = rig.e.push_begin(0).unwrap();
        // A HEAD or a show makes the viewer ask again while the sample is composing.
        ask(&mut rig, &mut c, vi);
        rig.e.push_complete(0, id, Some(&[5; 256 * 8]));
        rig.pump(&mut c, vi);
        assert_eq!(
            frames(&c),
            1,
            "the second request dropped the sample's binding"
        );
    }

    /// Rows for every line of `s`, each pixel `fill`.
    fn rows_of(s: &RowSample, fill: u32) -> Vec<(u32, Vec<u32>)> {
        s.lines()
            .iter()
            .map(|y| (y, vec![fill; s.width() as usize]))
            .collect()
    }

    fn last_head_width(c: &Conn) -> Option<u32> {
        c.got.iter().rev().find_map(|m| match m {
            ToViewer::Head(h) => Some(h.width),
            _ => None,
        })
    }

    #[test]
    fn a_sample_now_bound_to_a_deferred_sample_is_served_by_a_sample_of_the_new_mode() {
        let mut rig = slow_rig();
        // The machine runs: a sample the marks call for waits for a retrace that never comes here.
        rig.e.set_retrace_hook(0, true);
        let (mut c, vi) = rig.join(&[]);
        request(&mut rig, &mut c, vi);
        assert_eq!(frames(&c), 1);
        let (id, start) = rig.e.heads[0].latest.unwrap();
        rig.e.heads[0].latest = Some((id, start.saturating_sub(10_000_000_000)));
        sample_now(&mut rig, &mut c, vi, 1);
        // The host defers the sample the request is bound to; the mode changes under it.
        let stale = rig.e.rows_begin_deferred(0).unwrap();
        let asked = rig.asked.lock().unwrap().frames;
        rig.e.set_mode(0, 32, 4);
        rig.e.heads[0].marks.mark_all();
        rig.e.rows_complete(0, stale, &[]);
        rig.e.bottom_half();
        assert!(
            rig.asked.lock().unwrap().frames > asked,
            "the viewer's request was dropped with the old mode"
        );
        let fresh = rig.e.rows_begin(0).unwrap();
        assert_eq!(fresh.width(), 32);
        let rows = rows_of(&fresh, 9);
        rig.e.rows_complete(0, fresh, &rows);
        rig.pump(&mut c, vi);
        assert_eq!(last_head_width(&c), Some(32));
        assert_eq!(frames(&c), 2, "no frame of the new mode");
    }

    #[test]
    fn marks_that_arrive_while_a_sample_is_deferred_are_taken_by_it() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = rig.join(&[]);
        request(&mut rig, &mut c, vi);
        let marks = rig.e.heads[0].marks.clone();
        marks.mark(1);
        let mut s = rig.e.rows_begin_deferred(0).unwrap();
        // The source is still reading back; it marks another line.
        marks.mark(5);
        rig.e.rows_take(0, &mut s);
        assert_eq!(s.lines().iter().collect::<Vec<_>>(), vec![1, 5]);
        let rows = rows_of(&s, 3);
        rig.e.rows_complete(0, s, &rows);
        assert!(!marks.pending(), "a second sample is owed for one change");
    }

    #[test]
    fn a_first_frame_comes_from_a_sample_begun_after_the_viewer_joined() {
        let mut rig = slow_rig();
        let (mut a, va) = rig.join(&[]);
        request(&mut rig, &mut a, va);
        assert_eq!(frames(&a), 1);
        // A sample just finished, within a quarter period of B's join.
        let (mut b, vb) = rig.join(&[]);
        sample_now(&mut rig, &mut b, vb, 0);
        assert_eq!(frames(&b), 0, "B was given a sample from before it joined");
        assert!(rig.e.heads[0].reserved.is_some());
        let (id, _) = rig.e.push_begin(0).unwrap();
        rig.e.push_complete(0, id, Some(&[9; 256 * 8]));
        rig.pump(&mut b, vb);
        assert_eq!(frames(&b), 1);
    }

    #[test]
    fn a_viewer_limit_of_zero_means_no_limit() {
        for (w, h, too_large) in [(0, 0, false), (0, 4096, false), (63, 0, true)] {
            let mut rig = Rig::new(cfg());
            let (c, _) = rig.join_limited(&[], w, h);
            let head = c.got.iter().find_map(|m| match m {
                ToViewer::Head(x) => Some(x),
                _ => None,
            });
            let head = head.unwrap();
            assert_eq!(
                head.flags & wire::HEAD_TOO_LARGE != 0,
                too_large,
                "limits {w}x{h}"
            );
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_board_kind_waits_for_its_gpu_and_the_reason_says_why() {
        let mut rig = Rig::new(cfg());
        // No GPU source: no CPU-filled kind offered either.
        let (c, _) = rig.join(&[board()]);
        let p = c.paths();
        assert_eq!((p[0].kind, p[0].reason, p[0].temporary()), (1, 2, false));
        // Opening is temporary, and a CPU-filled kind in the same list still wins.
        rig.e.set_gpu_state(0, GpuState::Opening);
        let (c, _) = rig.join(&[board()]);
        let p = c.paths();
        assert_eq!((p[0].kind, p[0].reason, p[0].temporary()), (1, 8, true));
        let (c, _) = rig.join(&[board(), ahb()]);
        let p = c.paths();
        assert_eq!((p[0].kind, p[0].reason, p[0].temporary()), (6, 8, true));
        // Unusable is temporary too.
        rig.e.set_gpu_state(0, GpuState::Unusable);
        let (c, _) = rig.join(&[board()]);
        let p = c.paths();
        assert_eq!((p[0].kind, p[0].reason, p[0].temporary()), (1, 9, true));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_board_kind_is_lent_when_ready_and_the_board_going_unusable_ends_the_connection() {
        let mut rig = Rig::new(cfg());
        rig.e.set_gpu_state(0, GpuState::Ready);
        let (mut c, vi) = rig.join(&[board()]);
        let p = c.paths();
        assert_eq!((p[0].kind, p[0].reason), (2, 0));
        rig.e.set_gpu_state(0, GpuState::Unusable);
        rig.pump(&mut c, vi);
        let e = c.error().expect("the board stopping ends the connection");
        assert_eq!((e.code, e.reserved), (wire::err::GPU_BUFFERS, 9));
        assert_eq!(rig.e.stats.gpu_buffer_failures, 1);
    }

    fn ready_board(rig: &mut Rig) -> (Conn, usize) {
        rig.e.set_gpu_state(0, GpuState::Ready);
        let (c, vi) = rig.join(&[board()]);
        assert_eq!(c.paths()[0].kind, gb::KIND_DMABUF);
        (c, vi)
    }

    fn lent(c: &Conn) -> Vec<(u32, u32)> {
        c.got
            .iter()
            .filter_map(|m| match m {
                ToViewer::Frame(f) => Some((f.region, f.serial as u32)),
                _ => None,
            })
            .collect()
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_board_picture_is_composed_into_an_image_and_lent_whole_once_the_board_finishes() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request(&mut rig, &mut c, vi);
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert_eq!(rig.board.lock().unwrap().composed, 1);
        assert!(
            lent(&c).is_empty(),
            "a frame went out before the compose ended"
        );
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        let sent = lent(&c);
        assert_eq!(sent.len(), 1);
        let slot = c
            .got
            .iter()
            .find_map(|m| match m {
                ToViewer::Region(r) if r.id == sent[0].0 => Some(r.clone()),
                _ => None,
            })
            .expect("the frame names an announced slot");
        assert_eq!(slot.storage, wire::STORAGE_DMABUF);
        let plane = wire::GpuRegion::decode(&slot.payload).unwrap();
        assert_eq!((plane.width, plane.height, plane.modifier), (64, 8, 0));
        assert_eq!(slot.size, u64::from(plane.stride) * 8);
        let f = c.got.iter().find_map(|m| match m {
            ToViewer::Frame(f) => Some(f.clone()),
            _ => None,
        });
        assert_eq!(f.unwrap().damage, wire::Damage::Whole);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_compose_that_fails_ends_the_connection_with_reason_5_and_frees_the_image_once_idle() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request(&mut rig, &mut c, vi);
        rig.e.tick();
        rig.board.lock().unwrap().release(false, "queue lost");
        rig.e.tick();
        rig.pump(&mut c, vi);
        let e = c.error().expect("a failed compose ends the connection");
        assert_eq!((e.code, e.reserved), (wire::err::GPU_BUFFERS, 5));
        assert!(e.text.contains("queue lost"), "{}", e.text);
        assert!(lent(&c).is_empty());
        assert_eq!(rig.e.stats.gpu_buffer_failures, 1);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_cpu_frame_is_wanted_only_while_a_viewer_reads_it() {
        let mut rig = Rig::new(cfg());
        // A head with no GPU source is read by its console, viewers or not.
        assert!(rig.e.cpu_wanted(0));
        rig.e.set_gpu_state(0, GpuState::Ready);
        assert!(!rig.e.cpu_wanted(0), "no viewer at all");
        let (c, vi) = ready_board(&mut rig);
        assert!(!rig.e.cpu_wanted(0), "a viewer on lent images");
        let (_shm, _) = rig.join(&[]);
        assert!(rig.e.cpu_wanted(0), "a viewer on shared memory");
        // It stops being wanted when that viewer goes.
        rig.e.viewers[vi + 1].gone = true;
        rig.e.drop_viewer(vi + 1);
        assert!(!rig.e.cpu_wanted(0), "the shared-memory viewer left");
        let (_ahb, _) = rig.join(&[ahb()]);
        assert!(rig.e.cpu_wanted(0), "a viewer on hardware buffers");
        drop(c);
    }

    #[test]
    fn a_viewer_that_never_offered_gpu_buffers_is_traced_on_shared_memory() {
        let mut rig = Rig::new(cfg());
        let (_c, _) = rig.join_plain();
        assert_eq!(rig.asked.lock().unwrap().traces, vec![(0, 1, 0)]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_compose_is_no_error_and_the_next_sample_composes_again() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        let first = lent(&c);
        assert_eq!(first.len(), 1);
        // The board refuses the next picture, as it does while its mode changes.
        request_with(&mut rig, &mut c, vi, 9);
        rig.e.tick();
        assert_eq!(rig.board.lock().unwrap().composed, 2);
        rig.board
            .lock()
            .unwrap()
            .release_refused("the mode is changing");
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert!(c.error().is_none(), "a refusal ended the connection");
        assert_eq!(rig.e.stats.gpu_buffer_failures, 0);
        // The same picture again: nothing changed, yet the owed compose is made.
        request_with(&mut rig, &mut c, vi, 9);
        rig.e.tick();
        assert_eq!(rig.board.lock().unwrap().composed, 3, "no retry");
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert!(c.error().is_none());
        // The viewer still holds both leases, so the retried picture waits; the refused sample
        // went out on the image the viewer already had.
        let sent = lent(&c);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].0, first[0].0, "the previous picture stands");
    }

    /// The depth head 0 was last announced to this viewer in.
    fn announced_fourcc(c: &Conn) -> u32 {
        c.got
            .iter()
            .rev()
            .find_map(|m| match m {
                ToViewer::Head(h) if h.head == 0 => Some(h.fourcc),
                _ => None,
            })
            .expect("a HEAD")
    }

    /// Four viewers on a wide head need four sets (plain, writable, wide writable, wide plain);
    /// the last gets 8 bits when the head keeps three sets, 10 when it keeps four.
    fn fourth_set_on_a_wide_head(max_sets_per_head: usize) -> u32 {
        let mut rig = Rig::new(Config {
            max_viewers: 8,
            max_sets_per_head,
            ..cfg()
        });
        let (_plain, _) = rig.join(&[]);
        rig.features = wire::feat::RW_PIXELS;
        let (_rw, _) = rig.join(&[]);
        rig.e.set_wide(0, true);
        rig.features = wire::feat::WIDE | wire::feat::RW_PIXELS;
        let (wide_rw, _) = rig.join(&[]);
        assert_eq!(announced_fourcc(&wide_rw), wire::FOURCC_XB30);
        rig.features = wire::feat::WIDE;
        let (wide, _) = rig.join(&[]);
        assert!(wide.error().is_none(), "no room for a set is not an error");
        announced_fourcc(&wide)
    }

    #[test]
    fn a_wide_viewer_with_no_set_to_spare_gets_8_bits_not_an_error() {
        assert_eq!(fourth_set_on_a_wide_head(3), wire::FOURCC_XR24);
    }

    /// The plain set died with its last viewer, and the others filled every other place.
    #[test]
    fn a_plain_viewer_never_pushes_a_head_past_its_set_cap() {
        let mut rig = Rig::new(Config {
            max_viewers: 8,
            max_sets_per_head: 3,
            ..cfg()
        });
        let (_plain, plain_vi) = rig.join(&[]);
        rig.features = wire::feat::RW_PIXELS;
        let (_rw, _) = rig.join(&[]);
        rig.e.set_wide(0, true);
        rig.features = wire::feat::WIDE | wire::feat::RW_PIXELS;
        let (_wide_rw, _) = rig.join(&[]);
        rig.e.drop_viewer(plain_vi);
        rig.features = wire::feat::WIDE;
        let (wide, _) = rig.join(&[]);
        assert!(wide.error().is_none(), "no room for a set is not an error");
        // The place left for the plain set is the wide viewer's 8-bit set.
        assert_eq!(announced_fourcc(&wide), wire::FOURCC_XR24);
        rig.features = 0;
        let (plain, _) = rig.join(&[]);
        assert!(plain.error().is_none());
        let live = rig.e.heads[0].sets.iter().filter(|s| !s.dead).count();
        assert_eq!(live, 3, "live sets on a head that keeps three");
    }

    #[test]
    fn a_wide_viewer_with_a_set_to_spare_gets_10_bits() {
        assert_eq!(fourth_set_on_a_wide_head(4), wire::FOURCC_XB30);
    }

    /// Wait out a refresh period of a fast head, then run the socket thread's per-pass work.
    fn pass_after_a_period(rig: &mut Rig) {
        rig.advance(Duration::from_millis(40));
        rig.e.bottom_half();
        rig.e.tick();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_refusal_samples_again_with_no_new_request_or_draw() {
        let mut rig = Rig::new(cfg());
        rig.e.heads[0].spec.refresh_mhz = 120_000;
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert_eq!(lent(&c).len(), 1);
        // The board draws something the CPU frame does not show and refuses to compose it.
        rig.e.heads[0].marks.mark(3);
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        rig.board.lock().unwrap().release_refused("mode change");
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert_eq!(lent(&c).len(), 1, "a refusal lent a picture");
        assert!(c.error().is_none());
        let asked = rig.asked.lock().unwrap().frames;
        // The board composes again: the viewer's standing request gets a picture.
        rig.board.lock().unwrap().hold = false;
        pass_after_a_period(&mut rig);
        assert_eq!(rig.asked.lock().unwrap().frames, asked + 1, "no sample");
        let (id, _) = rig.e.push_begin(0).unwrap();
        rig.e.push_complete(0, id, Some(&[7; 256 * 8]));
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert!(c.error().is_none());
        assert_eq!(lent(&c).len(), 2, "the retried picture was never lent");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_board_that_keeps_refusing_is_sampled_once_a_period_not_in_a_loop() {
        let mut rig = Rig::new(cfg());
        rig.e.heads[0].spec.refresh_mhz = 20_000; // 50 ms
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        rig.board.lock().unwrap().release_refused("mode change");
        rig.e.tick();
        let before = rig.asked.lock().unwrap().frames;
        for _ in 0..50 {
            rig.e.bottom_half();
            rig.e.tick();
        }
        assert_eq!(rig.asked.lock().unwrap().frames, before, "retried at once");
        assert!(rig
            .e
            .board_retry_in()
            .is_some_and(|d| d <= Duration::from_millis(50)));
        rig.advance(Duration::from_millis(60));
        rig.e.bottom_half();
        assert_eq!(rig.asked.lock().unwrap().frames, before + 1);
        // That retry is refused too: the next waits a period again.
        let (id, _) = rig.e.push_begin(0).unwrap();
        rig.e.push_complete(0, id, Some(&[7; 256 * 8]));
        rig.e.tick();
        rig.board.lock().unwrap().release_refused("mode change");
        rig.e.tick();
        for _ in 0..50 {
            rig.e.bottom_half();
            rig.e.tick();
        }
        assert_eq!(rig.asked.lock().unwrap().frames, before + 1, "a busy loop");
        drop(c);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_second_compose_before_the_first_ends_does_not_leak_the_first_image() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick(); // compose 1 held
        rig.e.set_mode(0, 64, 8); // host repeats the mode
        request_with(&mut rig, &mut c, vi, 9);
        rig.e.tick(); // compose 2 starts
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        // Only the viewer's lease on the delivered picture may hold an image.
        let held: Vec<_> = rig.e.heads[0]
            .sets
            .iter()
            .flat_map(|s| s.slots.iter().map(|sl| (sl.region, sl.lent)))
            .filter(|&(_, l)| l > 0)
            .collect();
        let sent = lent(&c);
        assert_eq!(held, vec![(sent[0].0, 1)], "{held:?} after {sent:?}");
    }

    /// The viewer asks for the next frame, having seen frame `seen`.
    fn request_seen(rig: &mut Rig, vi: usize, c: &Conn, seen: u64) {
        (&c.sock)
            .write_all(
                &wire::Request {
                    head: 0,
                    kinds: wire::REQ_FRAME,
                    frame_seen: seen,
                    cursor_seen: 0,
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
        rig.e.on_readable(vi);
    }

    /// The viewer lets go of every picture but the newest it was lent, as it does once it has
    /// drawn the newer one.
    fn release_old_leases(rig: &mut Rig, vi: usize) {
        let leases = &mut rig.e.viewers[vi].heads[0].leases;
        let newest = leases.iter().flatten().map(|l| l.seq).max();
        let old: Vec<_> = leases
            .iter_mut()
            .filter(|l| l.as_ref().is_some_and(|l| Some(l.seq) != newest))
            .filter_map(|l| l.take())
            .collect();
        for l in old {
            rig.e.unlend(0, l.set, l.region);
        }
    }

    /// The host composes a picture filled with `fill`.
    fn push_fill(rig: &mut Rig, fill: u8) {
        let (id, _) = rig.e.push_begin(0).unwrap();
        rig.e.push_complete(0, id, Some(&[fill; 256 * 8]));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn marks_made_during_a_compose_are_composed_after_it_not_dropped() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        assert_eq!(rig.board.lock().unwrap().composed, 1);
        // The board draws while that compose is out; the CPU frame is the same as before.
        rig.e.heads[0].marks.mark(3);
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        assert_eq!(
            rig.board.lock().unwrap().composed,
            1,
            "a second compose began"
        );
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        assert_eq!(
            rig.board.lock().unwrap().composed,
            2,
            "the marks were dropped"
        );
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert!(c.error().is_none());
        // The second request kept the first sample, so that picture is the one frame sent; the
        // marks' picture waits for the next request.
        let sent = lent(&c);
        assert_eq!(
            sent.iter().map(|f| f.1).collect::<Vec<_>>(),
            [1],
            "{sent:?}"
        );
    }

    /// The host owns a compose's end: with no answer, later samples stay parked, and only a
    /// new mode frees the head.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_compose_that_is_never_answered_holds_the_head_until_its_mode_changes() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        assert_eq!(rig.board.lock().unwrap().composed, 1);
        for _ in 0..3 {
            rig.e.heads[0].marks.mark(3);
            request_with(&mut rig, &mut c, vi, 7);
            rig.e.tick();
        }
        assert_eq!(
            rig.board.lock().unwrap().composed,
            1,
            "a second compose began with the first unanswered"
        );
        rig.e.set_mode(0, 64, 16);
        rig.pump(&mut c, vi);
        request_with(&mut rig, &mut c, vi, 7);
        rig.e.tick();
        assert_eq!(
            rig.board.lock().unwrap().composed,
            2,
            "the new mode composed nothing"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_head_asked_again_while_it_composes_keeps_updating() {
        let mut rig = Rig::new(cfg());
        let (mut c, vi) = ready_board(&mut rig);
        rig.board.lock().unwrap().hold = true;
        let (mut seen, mut asked) = (0, false);
        for round in 0..16u8 {
            if !asked {
                request_seen(&mut rig, vi, &c, seen);
                asked = true;
            }
            push_fill(&mut rig, round + 1);
            rig.e.tick();
            // A compose lands every other round, so one is nearly always out.
            if round % 2 == 1 {
                rig.board.lock().unwrap().release(true, "");
                rig.e.tick();
            }
            rig.pump(&mut c, vi);
            let latest = lent(&c).last().map_or(0, |f| u64::from(f.1));
            if latest > seen {
                (seen, asked) = (latest, false);
                release_old_leases(&mut rig, vi);
            }
        }
        rig.board.lock().unwrap().release(true, "");
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert!(c.error().is_none());
        let frames = lent(&c).len();
        assert!(frames >= 8, "the head froze after {frames} frames");
        // With every compose landed, only the viewer's leases hold images.
        let held: u32 = rig.e.heads[0]
            .sets
            .iter()
            .flat_map(|s| s.slots.iter().map(|sl| sl.lent))
            .sum();
        let leases = rig.e.viewers[vi].heads[0].leases.iter().flatten().count();
        assert_eq!(held as usize, leases, "images are stuck in use");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_viewer_whose_adapter_is_not_the_producers_gets_shared_memory_naming_the_field() {
        let mut rig = Rig::new(cfg());
        rig.e.set_gpu_state(0, GpuState::Ready);
        let ours = crate::GpuAdapter {
            device_uuid: [1; 16],
            driver_uuid: [2; 16],
            ..Default::default()
        };
        rig.e.set_gpu_adapter(&ours);
        let mut theirs = board();
        theirs.adapter = [9; 32];
        let (c, _) = rig.join(&[theirs.clone()]);
        let p = &c.paths()[0];
        assert_eq!((p.kind, p.reason), (1, reason::MISMATCH));
        assert!(p.text.starts_with("adapter"), "{}", p.text);
        theirs.adapter = ours.uuids();
        let (c, _) = rig.join(&[theirs]);
        assert_eq!(c.paths()[0].kind, gb::KIND_DMABUF);
        // The accept carries the producer's adapter id for the viewer to match.
        let w = c.got.iter().find_map(|m| match m {
            ToViewer::Welcome(w) => Some(w.clone()),
            _ => None,
        });
        let a = w.unwrap().accepts.into_iter().find(|a| a.name == gb::NAME);
        let answers = gb::decode_accept(&a.unwrap().payload).unwrap();
        assert_eq!(answers[0].carriage, ours.uuids().to_vec());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_producer_with_no_adapter_lends_only_to_a_viewer_with_none() {
        let mut rig = Rig::new(cfg());
        rig.e.set_gpu_state(0, GpuState::Ready);
        let mut named = board();
        named.adapter = [9; 32];
        let (c, _) = rig.join(&[named]);
        let p = &c.paths()[0];
        assert_eq!((p.kind, p.reason), (1, reason::MISMATCH));
        assert!(p.text.starts_with("adapter"), "{}", p.text);
        let (c, _) = rig.join(&[board()]);
        assert_eq!(c.paths()[0].kind, gb::KIND_DMABUF);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_board_kind_this_host_cannot_make_is_a_mismatch_naming_it() {
        let mut rig = Rig::new(cfg());
        rig.e.set_gpu_state(0, GpuState::Ready);
        let mut offer = board();
        offer.kind = gb::KIND_D3D12;
        let (c, _) = rig.join(&[offer]);
        let p = &c.paths()[0];
        assert_eq!((p.kind, p.reason), (1, reason::MISMATCH));
        assert!(p.text.contains("D3D12"), "{}", p.text);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_temporary_cause_is_announced_once_after_it_has_stayed_clear() {
        let mut rig = Rig::new(Config {
            path_settle: Duration::from_millis(30),
            path_available_every: Duration::from_secs(60),
            ..cfg()
        });
        rig.e.set_gpu_state(0, GpuState::Opening);
        let (mut c, vi) = rig.join(&[board()]);
        assert!(rig.e.has_temporary());
        rig.e.tick();
        rig.e.set_gpu_state(0, GpuState::Ready);
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert_eq!(c.count_available(), 0, "not before the settle time");
        rig.advance(Duration::from_millis(20));
        // The cause comes back and clears again: the clock starts over.
        rig.e.set_gpu_state(0, GpuState::Opening);
        rig.e.tick();
        rig.e.set_gpu_state(0, GpuState::Ready);
        rig.e.tick();
        rig.advance(Duration::from_millis(20));
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert_eq!(c.count_available(), 0, "the clock started over");
        rig.advance(Duration::from_millis(20));
        rig.e.tick();
        rig.e.tick();
        rig.pump(&mut c, vi);
        assert_eq!(c.count_available(), 1);
        assert!(!rig.e.has_temporary());
        assert_eq!(c.paths().len(), 1, "the path never moves mid-stream");
    }

    #[test]
    fn no_room_for_another_set_is_a_temporary_reason_for_a_gpu_kind_only() {
        let mut rig = Rig::new(Config {
            max_sets_per_head: 1,
            ..cfg()
        });
        let (a, _) = rig.join(&[]);
        assert_eq!(a.paths()[0].reason, 1);
        // The shared-memory set is the only one: a GPU set has no room, and
        // another shared-memory viewer still joins it.
        let (b, _) = rig.join(&[ahb()]);
        let p = b.paths();
        assert_eq!((p[0].kind, p[0].reason, p[0].temporary()), (1, 11, true));
        assert!(b
            .got
            .iter()
            .any(|m| matches!(m, ToViewer::Region(r) if r.storage == wire::STORAGE_SHM)));
    }

    #[test]
    #[cfg(unix)]
    fn a_shared_memory_set_that_cannot_be_fitted_is_error_limit_with_the_size() {
        let mut rig = Rig::new(Config {
            max_head_bytes: 65_536,
            ..cfg()
        });
        rig.e.set_mode(0, 512, 512);
        let (c, _) = rig.join(&[ahb()]);
        let e = c.error().expect("an error, not an empty head");
        assert_eq!(e.code, wire::err::LIMIT);
        assert!(e.text.contains("max-head-bytes"), "{}", e.text);
        // The hardware buffer was tried first and said why it failed.
        assert!(rig
            .lines()
            .iter()
            .any(|l| l.contains("hardware buffer failed, because allocate")));
    }

    #[test]
    #[cfg(unix)]
    fn an_allocation_that_fails_mid_stream_ends_the_connection_with_reason_4() {
        let mut rig = Rig::new(Config {
            fault: GpuFault {
                kind: GpuFaultKind::Allocate,
                after: 1,
            },
            ..cfg()
        });
        let (mut c, vi) = rig.join(&[ahb()]);
        assert_eq!(c.paths()[0].kind, 6);
        request(&mut rig, &mut c, vi);
        let (set, region) = {
            let s = &rig.e.heads[0].sets[0];
            (s.id, s.slots[0].region)
        };
        // Retiring a slot makes the set grow a new one, which now fails.
        rig.e.retire_slot(0, set, region);
        rig.pump(&mut c, vi);
        let e = c
            .error()
            .expect("the failed allocation ends the connection");
        assert_eq!((e.code, e.reserved), (wire::err::GPU_BUFFERS, 4));
        assert!(e.text.starts_with("hardware buffer: "), "{}", e.text);
    }

    #[test]
    #[cfg(unix)]
    fn a_handle_that_cannot_be_carried_mid_stream_ends_the_connection_with_reason_7() {
        let mut rig = Rig::new(Config {
            fault: GpuFault {
                kind: GpuFaultKind::Carriage,
                after: 1,
            },
            ..cfg()
        });
        let (mut c, vi) = rig.join(&[ahb()]);
        assert_eq!(c.paths()[0].kind, 6);
        request(&mut rig, &mut c, vi);
        let (set, region) = {
            let s = &rig.e.heads[0].sets[0];
            (s.id, s.slots[0].region)
        };
        rig.e.retire_slot(0, set, region);
        rig.pump(&mut c, vi);
        let e = c.error().expect("the failed carriage ends the connection");
        assert_eq!((e.code, e.reserved), (wire::err::GPU_BUFFERS, 7));
    }

    #[test]
    fn the_unusable_fault_starts_at_a_start_point_or_after_its_frames() {
        let mut rig = Rig::new(Config {
            fault: GpuFault {
                kind: GpuFaultKind::Unusable,
                after: 0,
            },
            ..cfg()
        });
        let (c, _) = rig.join(&[ahb()]);
        let p = c.paths();
        assert_eq!((p[0].kind, p[0].reason, p[0].temporary()), (1, 9, true));
    }

    #[test]
    #[cfg(unix)]
    fn each_path_and_each_failure_is_one_log_line_naming_the_viewer_and_head() {
        let mut rig = Rig::new(cfg());
        let (_c, _) = rig.join(&[ahb()]);
        let mut held = ahb();
        held.withheld = reason::FILL;
        let (_d, _) = rig.join(&[held]);
        let lines = rig.lines();
        assert!(
            lines
                .contains(&"display-shm: viewer unit head 0: GPU buffers (hardware buffer)".into()),
            "{lines:?}"
        );
        assert!(
            lines.contains(
                &"display-shm: viewer unit head 0: shared memory, because withheld (fill)".into()
            ),
            "{lines:?}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_temporary_reason_is_logged_once_a_minute_and_counted_every_time() {
        let mut rig = Rig::new(cfg());
        let (_a, _) = rig.join(&[ahb()]);
        let (mut b, vi) = rig.join(&[ahb()]);
        let shared = |rig: &Rig| {
            rig.lines()
                .iter()
                .filter(|l| l.contains("because shared"))
                .count()
        };
        assert_eq!(shared(&rig), 1);
        // Another start point for the same viewer and head within the minute.
        rig.e.set_mode(0, 32, 8);
        rig.pump(&mut b, vi);
        assert_eq!(b.paths().len(), 2);
        assert_eq!(shared(&rig), 1, "the second line was held back");
        assert_eq!(rig.e.stats.path_fallbacks, 2);
    }

    #[test]
    fn every_slot_a_closed_connection_was_sent_is_retired_whatever_its_kind() {
        for offer in [vec![ahb()], vec![]] {
            let mut rig = Rig::new(cfg());
            let (mut c, vi) = rig.join(&offer);
            request(&mut rig, &mut c, vi);
            assert!(rig.e.heads[0].sets[0].slots.iter().any(|s| s.lent > 0));
            rig.e.viewers[vi].gone = true;
            rig.e.drop_viewer(vi);
            assert!(
                rig.e.heads[0].sets.is_empty(),
                "a set outlived its only viewer, with its slots"
            );
        }
    }
}
