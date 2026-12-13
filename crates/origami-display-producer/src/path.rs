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
        let answers: Vec<KindAnswer> = kinds
            .iter()
            .map(|k| KindAnswer {
                kind: k.kind,
                status: self.kind_status(k),
                carriage: vec![],
            })
            .collect();
        let index = accepts.len() as u8 + 1;
        accepts.push(Accept {
            name: gb::NAME.into(),
            version: gb::VERSION,
            index,
            payload: gb::encode_accept(&answers),
        });
        self.viewers[vi].gpu = Some(GpuNeg { index, kinds });
        Ok(())
    }

    /// Whether this producer can lend an offered kind on this host: zero, or a reason.
    fn kind_status(&self, offer: &KindOffer) -> u32 {
        if offer.withheld != 0 {
            return reason::WITHHELD;
        }
        match kinds::find(offer.kind) {
            Some(k) if (k.available)(&self.cfg).is_ok() && (k.check)(offer).is_ok() => 0,
            _ => reason::MISMATCH,
        }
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
        let live = hd.sets.iter().filter(|s| !s.dead).count();
        (live >= self.cfg.max_sets_per_head).then(|| {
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
                    Failure::new(
                        reason::WITHHELD,
                        format!("{}: {}", gb::kind_name(k.kind), gb::reason_name(k.withheld)),
                    ),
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
        if let Some((class, f)) = why {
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
        let now = Instant::now();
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

    /// Whether a viewer is waiting on a temporary cause: the socket thread then wakes to check it.
    pub(crate) fn has_temporary(&self) -> bool {
        self.viewers
            .iter()
            .any(|v| v.live && v.heads.iter().any(|vh| vh.path.temp.is_some()))
    }

    /// Announce the end of a temporary cause once it has stayed clear.
    pub(crate) fn tick(&mut self) {
        let now = Instant::now();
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
