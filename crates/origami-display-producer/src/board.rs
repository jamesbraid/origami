//! Images the board's GPU draws, lent to one viewer. The host makes each image and composes into it;
//! a sample waits for the compose, and the composed image is the head's current picture.

use crate::engine::*;
use crate::kinds::{Failure, Kind, Source};
use crate::lines::{Lines, Waker};
use origami_display_wire::gpu_buffers::reason;
use origami_display_wire::sys::Passed;
use origami_display_wire::wire::{self, GpuRegion};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What a host hands over for one image, by what the platform shares.
pub enum GpuHandle {
    /// A dma-buf descriptor (Linux).
    #[cfg(unix)]
    DmaBuf(Passed),
    /// An NT handle to the shared buffer, and the shared fence, if any (Windows).
    #[cfg(windows)]
    Win32 {
        buffer: Passed,
        fence: Option<Passed>,
        luid: u64,
    },
    /// A send right to the IOSurface (macOS).
    #[cfg(target_os = "macos")]
    Mach(crate::mach::MachPort),
}

/// An image the host made for a head: its handle, which the producer now owns, and its layout.
pub struct GpuImage {
    pub handle: GpuHandle,
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    pub fourcc: u32,
    pub modifier: u64,
}

impl GpuAdapter {
    /// A dma-buf viewer's adapter id: device then driver UUID.
    pub(crate) fn uuids(&self) -> [u8; 32] {
        let mut id = [0u8; 32];
        id[..16].copy_from_slice(&self.device_uuid);
        id[16..].copy_from_slice(&self.driver_uuid);
        id
    }

    /// A D3D12 viewer's adapter id: the LUID in the first eight bytes.
    pub(crate) fn luid_id(&self) -> [u8; 32] {
        let mut id = [0u8; 32];
        id[..8].copy_from_slice(&self.luid.to_le_bytes());
        id
    }
}

/// How a compose ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Done,
    /// The board would not compose now: keep the previous picture, say nothing.
    Refused,
    Failed,
}

struct Done {
    token: u64,
    outcome: Outcome,
    why: String,
}

/// Ends a compose from any thread: the engine takes it up on its next pass.
#[derive(Clone)]
pub struct Completer {
    done: Arc<Mutex<Vec<Done>>>,
    waker: Arc<Waker>,
}

impl Completer {
    pub fn done(&self, token: u64, ok: bool, why: &str) {
        let outcome = if ok { Outcome::Done } else { Outcome::Failed };
        self.finish(token, outcome, why);
    }

    /// The board would not compose now (a mode change under way). The head keeps its previous
    /// picture, no viewer is told, and a sample composes again a refresh period later.
    pub fn refused(&self, token: u64, why: &str) {
        self.finish(token, Outcome::Refused, why);
    }

    /// Poison the completion list, as a panic while it was held would.
    #[cfg(test)]
    pub(crate) fn poison(&self) {
        let done = self.done.clone();
        let _ = std::thread::spawn(move || {
            let _held = done.lock().unwrap();
            panic!("poison");
        })
        .join();
    }

    fn finish(&self, token: u64, outcome: Outcome, why: &str) {
        // A push cannot leave the list half-written, and a panic here would reach the engine lock
        // that a compose answering from inside itself holds.
        self.done
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Done {
                token,
                outcome,
                why: why.to_string(),
            });
        self.waker.wake();
    }
}

/// A shared fence and the region it is announced as.
#[cfg(windows)]
pub(crate) type FenceHandle = (u32, Arc<Passed>);

/// What the producer keeps of an image the viewers hold.
enum Held {
    #[cfg(unix)]
    Fd(Arc<Passed>),
    #[cfg(windows)]
    Win32 {
        buffer: Arc<Passed>,
        fence: Option<FenceHandle>,
        luid: u64,
    },
    #[cfg(target_os = "macos")]
    Mach(crate::mach::MachPort),
}

/// A slot of a board-GPU kind. Dropping it tells the host to free the image.
pub(crate) struct Image {
    pub kind: &'static Kind,
    id: u32,
    head: u32,
    held: Held,
    width: u32,
    height: u32,
    stride: u32,
    fourcc: u32,
    modifier: u64,
    freed: Arc<Mutex<Vec<(u32, u32)>>>,
}

impl Image {
    pub(crate) fn size(&self) -> u64 {
        u64::from(self.stride) * u64::from(self.height)
    }

    pub(crate) fn plane(&self) -> GpuRegion {
        GpuRegion {
            fourcc: self.fourcc,
            flags: wire::GPU_WRITTEN,
            modifier: self.modifier,
            offset: 0,
            stride: self.stride,
            width: self.width,
            height: self.height,
        }
    }

    #[cfg(unix)]
    pub(crate) fn fd(&self) -> Option<&Arc<Passed>> {
        match &self.held {
            Held::Fd(fd) => Some(fd),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    #[cfg(windows)]
    pub(crate) fn win32(&self) -> Option<(&Arc<Passed>, Option<&FenceHandle>, u64)> {
        match &self.held {
            Held::Win32 {
                buffer,
                fence,
                luid,
            } => Some((buffer, fence.as_ref(), *luid)),
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn mach(&self) -> Option<&crate::mach::MachPort> {
        match &self.held {
            Held::Mach(p) => Some(p),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        self.freed.lock().unwrap().push((self.head, self.id));
    }
}

struct Pending {
    head: u32,
    set: u32,
    /// The head's mode when the compose began: a landing from an older mode is dropped.
    mode_gen: u32,
    region: u32,
    sample: u64,
    start: u64,
    changed: Lines,
    /// The sample took marks: the board changed something the CPU frame may not show.
    marked: bool,
}

/// Samples that finished while a compose of their head was out: composed after it, as one.
struct Parked {
    sample: u64,
    start: u64,
    changed: Lines,
}

#[derive(Default)]
pub(crate) struct Board {
    next_token: u64,
    /// Composes in flight by token: one per head, but a mode change leaves its old one to land.
    pending: HashMap<u64, Pending>,
    parked: HashMap<u32, Parked>,
    /// Heads whose last sample took marks: the board's picture changed whatever the CPU frame says.
    marked: std::collections::HashSet<u32>,
    /// Each set's current picture: the region of the image composed last.
    cur: HashMap<u32, u32>,
    freed: Arc<Mutex<Vec<(u32, u32)>>>,
    done: Arc<Mutex<Vec<Done>>>,
    /// Heads whose last compose was refused: when to sample them again.
    retry: HashMap<u32, Instant>,
    /// Windows: each slot's fence region, announced to a viewer before the slot.
    fences: HashMap<u32, u32>,
    #[cfg(target_os = "macos")]
    pub mach: crate::mach::MachState,
}

impl Board {
    pub(crate) fn completer(&self, waker: &Arc<Waker>) -> Completer {
        Completer {
            done: self.done.clone(),
            waker: waker.clone(),
        }
    }

    /// The head's mode changed: samples parked for the old one are dropped.
    pub(crate) fn drop_parked(&mut self, head: u32) {
        self.parked.remove(&head);
    }

    pub(crate) fn note_marks(&mut self, head: u32, any: bool) {
        if any {
            self.marked.insert(head);
        }
    }

    #[cfg(windows)]
    pub(crate) fn note_fence(&mut self, slot: u32, fence: u32) {
        self.fences.insert(slot, fence);
    }
}

/// A new image for `kind` on `head`, from the host.
pub(crate) fn make(kind: &'static Kind, e: &mut Engine, head: u32) -> Result<Slot, Failure> {
    let (w, h) = (e.heads[head as usize].w, e.heads[head as usize].h);
    let describe = |why: &dyn std::fmt::Display| {
        Failure::new(reason::ALLOCATE, format!("{w}x{h} {}: {why}", kind.name()))
    };
    if e.faults.allocate() {
        return Err(describe(&"injected failure"));
    }
    let id = e.alloc_region();
    let img = e
        .host
        .gpu_image_new(head, id, kind.class, w, h)
        .map_err(|why| describe(&why))?;
    // The host made the image: a refusal below still tells it to free it.
    let refuse = |e: &Engine, why: &dyn std::fmt::Display| {
        e.board.freed.lock().unwrap().push((head, id));
        describe(why)
    };
    let held = match (kind.class, img.handle) {
        #[cfg(unix)]
        (wire::STORAGE_DMABUF, GpuHandle::DmaBuf(fd)) => Held::Fd(Arc::new(fd)),
        #[cfg(windows)]
        (
            wire::STORAGE_WIN32,
            GpuHandle::Win32 {
                buffer,
                fence,
                luid,
            },
        ) => {
            let fence = fence.map(|f| (e.alloc_region(), Arc::new(f)));
            if let Some((region, _)) = &fence {
                e.board.note_fence(id, *region);
            }
            Held::Win32 {
                buffer: Arc::new(buffer),
                fence,
                luid,
            }
        }
        #[cfg(target_os = "macos")]
        (wire::STORAGE_IOSURFACE, GpuHandle::Mach(port)) => Held::Mach(port),
        #[allow(unreachable_patterns)]
        _ => return Err(refuse(e, &"the host gave a handle of another kind")),
    };
    let fits = img.width == w && img.height == h && img.stride >= w * 4;
    if !fits || img.fourcc != wire::FOURCC_XR24 {
        return Err(refuse(
            e,
            &format!(
                "the host's image is {}x{} stride {} format {:08x}",
                img.width, img.height, img.stride, img.fourcc
            ),
        ));
    }
    let image = Image {
        kind,
        id,
        head,
        held,
        width: img.width,
        height: img.height,
        stride: img.stride,
        fourcc: img.fourcc,
        modifier: img.modifier,
        freed: e.board.freed.clone(),
    };
    if image.size() > e.cfg.max_head_bytes {
        return Err(describe(&"over max-head-bytes"));
    }
    Ok(Slot {
        region: id,
        pixels: PixelStorage::Board(image),
        stale: Lines::new(h),
        lent: 0,
        retired: false,
    })
}

impl Engine {
    /// Whether a compose of `head`'s picture is in flight.
    pub(crate) fn board_composing(&self, head: u32) -> bool {
        self.board_inflight(head).is_some()
    }

    /// The sample whose compose into a live set of `head` is out.
    pub(crate) fn board_inflight(&self, head: u32) -> Option<u64> {
        let sets = &self.heads[head as usize].sets;
        self.board
            .pending
            .values()
            .filter(|p| p.head == head)
            .filter(|p| {
                sets.iter()
                    .any(|s| s.id == p.set && !s.dead && !s.viewers.is_empty())
            })
            .map(|p| p.sample)
            .max()
    }

    /// The slot of set `si` holding its current picture.
    pub(crate) fn board_current_ix(&self, h: u32, si: usize) -> Option<usize> {
        let set = &self.heads[h as usize].sets[si];
        let cur = *self.board.cur.get(&set.id)?;
        set.slots.iter().position(|s| s.region == cur && !s.retired)
    }

    /// A sample of `h` finished: when a board set is live and the picture changed, or the set has
    /// none yet, compose it into a free image and finish the sample when that lands.
    pub(crate) fn board_defer(&mut self, h: u32, id: u64, start: u64, changed: &Lines) -> bool {
        let hu = h as usize;
        let Some(si) = self.heads[hu]
            .sets
            .iter()
            .position(|s| !s.dead && s.kind.source == Source::BoardGpu && !s.viewers.is_empty())
        else {
            return false;
        };
        let set_id = self.heads[hu].sets[si].id;
        let cur = self.board_current_ix(h, si);
        let marked = self.board.marked.contains(&h);
        if changed.is_empty() && !marked && self.heads[hu].mode_ready && cur.is_some() {
            return false;
        }
        if self.board_composing(h) {
            // The marks stay in `marked` for the compose that follows.
            let at = self.board.parked.entry(h).or_insert_with(|| Parked {
                sample: id,
                start,
                changed: Lines::new(changed.len()),
            });
            at.sample = at.sample.max(id);
            at.changed.union(changed);
            return true;
        }
        self.board.marked.remove(&h);
        let set = &self.heads[hu].sets[si];
        let cur_region = cur.map(|c| set.slots[c].region);
        let free = set
            .slots
            .iter()
            .position(|s| !s.retired && s.lent == 0 && Some(s.region) != cur_region);
        let Some(owner) = set.viewers.first().and_then(|&v| self.viewer_index(v)) else {
            return false;
        };
        if self.faults.fill() {
            let f = Failure::new(reason::FILL, "compose: injected failure");
            self.fail_gpu(owner, h, f);
            return false;
        }
        let Some(ix) = free else {
            // Every image is held: look again once a viewer lets one go.
            self.heads[hu].marks.mark_all();
            return false;
        };
        let region = self.heads[hu].sets[si].slots[ix].region;
        self.heads[hu].sets[si].slots[ix].lent += 1;
        self.board.next_token += 1;
        let token = self.board.next_token;
        if !self.host.gpu_compose(h, region, token) {
            self.heads[hu].sets[si].slots[ix].lent -= 1;
            let f = Failure::new(reason::FILL, "compose: the board refused");
            self.fail_gpu(owner, h, f);
            return false;
        }
        self.board.pending.insert(
            token,
            Pending {
                head: h,
                set: set_id,
                mode_gen: self.heads[hu].mode_gen,
                region,
                sample: id,
                start,
                changed: changed.clone(),
                marked,
            },
        );
        true
    }

    /// The host's compose `token` ended: the image is the picture, or the viewer's connection ends,
    /// or the board refused and the previous picture stands.
    fn compose_done(&mut self, token: u64, outcome: Outcome, why: &str) {
        let Some(mut p) = self.board.pending.remove(&token) else {
            return;
        };
        let h = p.head;
        let hu = h as usize;
        let mut owner = None;
        let mut live = false;
        if let Some(si) = self.set_ix(h, p.set) {
            let set = &mut self.heads[hu].sets[si];
            if let Some(s) = set.slots.iter_mut().find(|s| s.region == p.region) {
                s.lent = s.lent.saturating_sub(1);
                live = !s.retired && !set.dead;
            }
            let first = set.viewers.first().copied();
            owner = first.and_then(|v| self.viewer_index(v));
        }
        if live && outcome == Outcome::Done {
            if p.marked && p.changed.is_empty() {
                // The board drew a change the CPU frame does not hold: the picture is new.
                p.changed.set_all();
            }
            self.board.cur.insert(p.set, p.region);
            let si = self.set_ix(h, p.set).unwrap();
            for id in self.heads[hu].sets[si].viewers.clone() {
                if let Some(vi) = self.viewer_index(id) {
                    self.viewers[vi].heads[hu].damage_all = true;
                }
            }
        } else if live && outcome == Outcome::Refused {
            // Nothing says what the board drew, so the next sample composes whether or not
            // anything is marked. It comes after a refresh period, not at once, so a board
            // that keeps refusing is asked once a period.
            self.board.marked.insert(h);
            let at = Instant::now() + self.refresh_period(h);
            self.board.retry.insert(h, at);
        } else if live {
            if let Some(vi) = owner {
                let text = if why.is_empty() {
                    "compose failed"
                } else {
                    why
                };
                self.fail_gpu(
                    vi,
                    h,
                    Failure::new(reason::FILL, format!("compose: {text}")),
                );
            }
        } else {
            // The picture went to an image nobody will show: sample again.
            self.heads[hu].marks.mark_all();
        }
        // A mode change already completed this sample, and its lines fit the old mode.
        if p.mode_gen == self.heads[hu].mode_gen {
            self.finish_sample(h, p.sample, p.start, p.changed);
        }
        if let Some(q) = self.board.parked.remove(&h) {
            self.complete_sample(h, q.sample, q.start, q.changed);
        }
        self.gc_sets(h);
    }

    /// Mark the heads whose refused compose has waited out its period, so a sample follows.
    pub(crate) fn board_retry_due(&mut self) {
        let now = Instant::now();
        let due: Vec<u32> = self
            .board
            .retry
            .iter()
            .filter(|&(_, &at)| at <= now)
            .map(|(&h, _)| h)
            .collect();
        for h in due {
            self.board.retry.remove(&h);
            if let Some(hd) = self.heads.get(h as usize).filter(|hd| hd.present) {
                hd.marks.mark_all();
            }
        }
    }

    /// How long until the next refused compose is due for another sample.
    pub(crate) fn board_retry_in(&self) -> Option<Duration> {
        let now = Instant::now();
        self.board
            .retry
            .values()
            .map(|at| at.saturating_duration_since(now))
            .min()
    }

    /// Per pass: composes that ended, images to free, and Mach registrations.
    pub(crate) fn board_tick(&mut self) {
        let done = std::mem::take(
            &mut *self
                .board
                .done
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for d in done {
            self.compose_done(d.token, d.outcome, &d.why);
        }
        let freed = std::mem::take(&mut *self.board.freed.lock().unwrap());
        for (head, id) in freed {
            self.host.gpu_image_free(head, id);
            if let Some(fence) = self.board.fences.remove(&id) {
                for vi in 0..self.viewers.len() {
                    if self.viewers[vi].announced.remove(&fence) {
                        self.plain(vi, wire::region_gone(fence));
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            for conn in self.board.mach.register() {
                if let Some(vi) = self.viewers.iter().position(|v| v.conn == conn) {
                    let f = Failure::new(reason::CARRIAGE, "Mach: a slot's port was not taken");
                    self.fail_gpu_anywhere(vi, f);
                }
            }
            let viewers = &self.viewers;
            self.board.mach.prune(
                |conn| viewers.iter().any(|v| v.conn == conn && !v.gone),
                |conn, region| {
                    viewers
                        .iter()
                        .any(|v| v.conn == conn && v.announced.contains(&region))
                },
            );
        }
    }

    /// End viewer `vi`'s connection over the head that is on a GPU kind.
    #[cfg(target_os = "macos")]
    fn fail_gpu_anywhere(&mut self, vi: usize, f: Failure) {
        let head = self.viewers[vi]
            .heads
            .iter()
            .position(|vh| vh.path.kind != wire::STORAGE_SHM)
            .unwrap_or(0) as u32;
        self.fail_gpu(vi, head, f);
    }
}
