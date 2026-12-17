//! Sampling, sets, leases and the delivery rule.

use crate::engine::*;
use crate::kinds::{self, Failure, Kind, Reference, Source};
use crate::lines::Lines;
use origami_display_wire::gpu_buffers::reason;
use origami_display_wire::wire::{self, Damage, Frame};
use std::sync::atomic::{fence, Ordering};

impl Engine {
    fn quarter_ns(&self, h: u32) -> u64 {
        let mhz = self.heads[h as usize].spec.refresh_mhz;
        if mhz == 0 {
            4_000_000
        } else {
            1_000_000_000_000 / mhz as u64 / 4
        }
    }

    /// One refresh of `h`.
    pub(crate) fn refresh_period(&self, h: u32) -> std::time::Duration {
        std::time::Duration::from_nanos(self.quarter_ns(h) * 4)
    }

    // --- state region ---

    fn head_base(h: u32) -> usize {
        wire::state::HEADER + h as usize * wire::state::HEAD_STRIDE
    }

    pub(crate) fn seqlock_write(&self, seq_off: usize, write: impl FnOnce(&crate::storage::Shm)) {
        let m = &self.state.map;
        let s = m.load32(seq_off, Ordering::Relaxed);
        m.store32(seq_off, s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        write(&self.state);
        m.store32(seq_off, s.wrapping_add(2), Ordering::Release);
    }

    pub(crate) fn publish_state(&self, h: u32) {
        use wire::state as s;
        let b = Self::head_base(h);
        let hd = &self.heads[h as usize];
        self.seqlock_write(b + s::FRAME_SEQ, |st| {
            let m = &st.map;
            m.store64(b + s::FRAME_SERIAL, hd.n, Ordering::Relaxed);
            m.store64(b + s::SAMPLE_NS, hd.sample_ns, Ordering::Relaxed);
            m.store64(b + s::PUBLISH_NS, hd.publish_ns, Ordering::Relaxed);
            m.store64(b + s::GUEST_NS, hd.guest_ns, Ordering::Relaxed);
            m.store32(b + s::SKIPPED, hd.skipped, Ordering::Relaxed);
        });
    }

    pub(crate) fn publish_cursor(&mut self, h: u32) {
        use wire::state as s;
        let b = Self::head_base(h);
        let c = &self.heads[h as usize].cursor;
        let (flags, x, y, img) = (c.flags, c.x, c.y, c.image_serial);
        self.seqlock_write(b + s::CURSOR_SEQ, |st| {
            let m = &st.map;
            m.store32(b + s::CURSOR_FLAGS, flags, Ordering::Relaxed);
            m.store32(b + s::CURSOR_X, x as u32, Ordering::Relaxed);
            m.store32(b + s::CURSOR_Y, y as u32, Ordering::Relaxed);
            m.store32(b + s::CURSOR_IMAGE_SERIAL, img, Ordering::Relaxed);
        });
        let seq = self.state.map.load32(b + s::CURSOR_SEQ, Ordering::Relaxed);
        self.heads[h as usize].cursor.seq = seq;
    }

    /// Publish where the guest drew its cursor on `head` in the steering
    /// block: `kind` 1 is a hot spot, 2 the glyph's corner, 0 no cursor.
    /// Unchanged values publish nothing, so `seq` counts moves.
    pub fn steer(&self, head: u32, kind: u32, x: i32, y: i32) {
        if !self.cfg.steering || head as usize >= self.heads.len() {
            return;
        }
        let b = self.steer_offset + head as usize * wire::STEER_BLOCK_BYTES;
        let m = &self.state.map;
        let now = [kind, x as u32, y as u32];
        if (0..3).all(|i| m.load32(b + 4 + 4 * i, Ordering::Relaxed) == now[i]) {
            return;
        }
        self.seqlock_write(b, |st| {
            for (i, v) in now.into_iter().enumerate() {
                st.map.store32(b + 4 + 4 * i, v, Ordering::Relaxed);
            }
        });
    }

    pub fn cursor_move(&mut self, h: u32, x: i32, y: i32, visible: bool) {
        let closed = self.cfg.closed_loop;
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if closed && hd.cursor.flags == visible as u32 && (hd.cursor.x, hd.cursor.y) == (x, y) {
            return;
        }
        hd.cursor.x = x;
        hd.cursor.y = y;
        hd.cursor.flags = visible as u32;
        // The glyph's own position is the guest's cursor until the source says otherwise.
        hd.fb = (hd.steerable as u32, x, y);
        self.publish_cursor(h);
        self.notify_cursor(h);
        if closed && self.heads[h as usize].present {
            self.steer_cursor_moved(h);
        }
    }

    pub fn cursor_image(&mut self, h: u32, img: Option<wire::CursorImage>) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        hd.cursor.image_serial = hd.cursor.image_serial.wrapping_add(1);
        let serial = hd.cursor.image_serial;
        let mut img = img.unwrap_or(wire::CursorImage {
            head: h,
            image_serial: serial,
            width: 0,
            height: 0,
            hot_x: 0,
            hot_y: 0,
            fourcc: wire::FOURCC_AR24,
            stride: 0,
            pixels: vec![],
        });
        img.head = h;
        img.image_serial = serial;
        hd.cursor.image = Some(img.clone());
        // The image goes out before the state region names its serial.
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi].live {
                continue;
            }
            let v = &mut self.viewers[vi];
            let id_old = v
                .out
                .iter()
                .position(|m| m.tag == Tag::CursorImage(h) && m.sent == 0);
            if let Some(p) = id_old {
                let m = v.out.remove(p).unwrap();
                v.out_bytes -= m.bytes.len();
            }
            self.queue(vi, img.encode(), None, Tag::CursorImage(h));
        }
        self.publish_cursor(h);
        self.notify_cursor(h);
    }

    fn notify_cursor(&mut self, h: u32) {
        let seq = self.heads[h as usize].cursor.seq;
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi].live {
                continue;
            }
            let Some(vh) = self.viewers[vi].heads.get_mut(h as usize) else {
                continue;
            };
            if vh.cursor_req.is_some_and(|c| c != seq) {
                vh.cursor_req = None;
                self.plain(vi, wire::cursor_notify(h, seq));
            }
        }
    }

    // --- leases ---

    /// Read the viewer's release table and end every lease it covers.
    pub(crate) fn refresh_leases(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        let credit = self.viewers[vi].credit as usize;
        let mut freed = vec![];
        {
            let v = &mut self.viewers[vi];
            let Some(fb) = v.feedback.as_ref() else {
                return;
            };
            let base = wire::feedback::HEADER + hu * wire::feedback::HEAD_STRIDE;
            for (i, lease) in v.heads[hu]
                .leases
                .iter_mut()
                .enumerate()
                .take(credit.max(1))
            {
                if let Some(l) = lease {
                    let rel = fb.map.load64(base + i * 8, Ordering::Acquire);
                    if rel >= l.seq {
                        self.stats.frames_acked += 1;
                        freed.push((l.set, l.region));
                        *lease = None;
                    }
                }
            }
        }
        if !freed.is_empty() {
            for (set, region) in freed {
                self.unlend(h, set, region);
            }
            self.shrink_and_gc(h);
        }
    }

    pub(crate) fn unlend(&mut self, h: u32, set: u32, region: u32) {
        if let Some(s) = self.heads[h as usize].sets.iter_mut().find(|s| s.id == set) {
            if let Some(sl) = s.slots.iter_mut().find(|sl| sl.region == region) {
                sl.lent = sl.lent.saturating_sub(1);
            }
        }
    }

    pub(crate) fn free_credit(&mut self, vi: usize, h: u32) -> bool {
        self.refresh_leases(vi, h);
        let vh = &self.viewers[vi].heads[h as usize];
        vh.leases
            .iter()
            .take(vh.credit as usize)
            .any(|l| l.is_none())
            || vh
                .queued
                .as_ref()
                .is_some_and(|q| self.wholly_queued(vi, q.msg_id))
    }

    // --- sets ---

    fn slot_size(&self, h: u32) -> u64 {
        let hd = &self.heads[h as usize];
        align_up(hd.stride as u64 * hd.h as u64, wire::REGION_ALIGN).max(wire::REGION_ALIGN)
    }

    fn new_slot(&mut self, h: u32, set_id: u32, writable: bool) -> Result<Slot, Failure> {
        let size = self.slot_size(h);
        let kind = self.heads[h as usize].sets[self.set_ix(h, set_id).unwrap()].kind;
        if size > self.cfg.max_head_bytes {
            return Err(Failure::new(
                reason::ALLOCATE,
                format!(
                    "a slot of {size} bytes is over max-head-bytes ({})",
                    self.cfg.max_head_bytes
                ),
            ));
        }
        (kind.make)(self, h, set_id, size, writable)
    }

    pub(crate) fn set_ix(&self, h: u32, id: u32) -> Option<usize> {
        self.heads[h as usize].sets.iter().position(|s| s.id == id)
    }

    /// Bring `set` up to its target size, announcing new slots to the viewers
    /// already on it. `Ok` says whether it grew; an error is the failed make.
    fn grow_set(&mut self, h: u32, set_id: u32) -> Result<bool, Failure> {
        let mut grew = false;
        loop {
            let Some(si) = self.set_ix(h, set_id) else {
                return Ok(grew);
            };
            let (have, target, writable, viewers) = {
                let s = &self.heads[h as usize].sets[si];
                (
                    s.slots.iter().filter(|x| !x.retired).count(),
                    s.target,
                    s.writable,
                    s.viewers.len(),
                )
            };
            // A set nobody is on needs no new slots.
            if have >= target || viewers == 0 {
                return Ok(grew);
            }
            let slot = match self.new_slot(h, set_id, writable) {
                Ok(slot) => slot,
                Err(f) if grew || have > 0 => {
                    // The set already serves its viewers; only a GPU kind ends over it.
                    let si = self.set_ix(h, set_id).unwrap();
                    return if self.heads[h as usize].sets[si].kind.is_gpu() {
                        Err(f)
                    } else {
                        Ok(grew)
                    };
                }
                Err(f) => return Err(f),
            };
            self.heads[h as usize].sets[si].slots.push(slot);
            grew = true;
            let ix = self.heads[h as usize].sets[si].slots.len() - 1;
            self.announce_to_set(h, si, ix);
        }
    }

    fn announce_to_set(&mut self, h: u32, si: usize, ix: usize) {
        let set_id = self.heads[h as usize].sets[si].id;
        let ids = self.heads[h as usize].sets[si].viewers.clone();
        for id in ids {
            let Some(vi) = self.viewer_index(id) else {
                continue;
            };
            // A joiner learns its slots when it commits to the set, after `PATH`.
            if self.viewers[vi].heads[h as usize].set != Some(set_id) {
                continue;
            }
            let set = std::mem::replace(&mut self.heads[h as usize].sets[si], dummy_set());
            let sent = self.announce_slot(vi, &set, ix);
            self.heads[h as usize].sets[si] = set;
            if let Err(f) = sent {
                self.fail_gpu(vi, h, f);
            }
        }
    }

    fn recompute_target(&mut self, h: u32, set_id: u32) {
        let Some(si) = self.set_ix(h, set_id) else {
            return;
        };
        let ids = self.heads[h as usize].sets[si].viewers.clone();
        let sum: u32 = ids
            .iter()
            .filter_map(|&id| self.viewer_index(id))
            .map(|vi| self.viewers[vi].heads[h as usize].credit)
            .sum();
        self.heads[h as usize].sets[si].target = ((1 + sum) as usize).clamp(2, wire::MAX_SLOTS);
    }

    /// Whether viewer `vi` gets head `h` as `XB30`: it can draw it, the head
    /// carries 10 bits, and it was not refused for the connection.
    pub(crate) fn viewer_wide(&self, vi: usize, h: u32) -> bool {
        let v = &self.viewers[vi];
        v.features & wire::feat::WIDE != 0
            && self.heads[h as usize].wide
            && v.heads.get(h as usize).is_some_and(|vh| !vh.wide_off)
    }

    /// The 10-bit picture exists while a viewer is on a wide set; the next
    /// sample fills it.
    pub(crate) fn wide_sync(&mut self, h: u32) {
        let hu = h as usize;
        let want = self.viewers.iter().any(|v| {
            v.live
                && v.heads
                    .get(hu)
                    .and_then(|vh| vh.set)
                    .is_some_and(|sid| self.heads[hu].sets.iter().any(|s| s.id == sid && s.wide))
        });
        let hd = &mut self.heads[hu];
        if want && hd.reference10.is_none() && hd.w > 0 && hd.h > 0 {
            hd.reference10 = Some(vec![0; hd.stride as usize * hd.h as usize]);
            hd.ref10_valid = false;
            hd.marks.mark_all();
        } else if !want {
            hd.reference10 = None;
            hd.ref10_valid = false;
        }
    }

    fn viewer_set_is_wide(&self, vi: usize, h: u32) -> bool {
        self.viewers[vi].heads[h as usize]
            .set
            .and_then(|id| self.set_ix(h, id))
            .is_some_and(|si| self.heads[h as usize].sets[si].wide)
    }

    /// The head's source carries 10 bits per channel, or 8 again. A viewer
    /// whose depth changes gets a new set, and the depth change is a new mode.
    pub fn set_wide(&mut self, h: u32, wide: bool) {
        let hu = h as usize;
        let Some(hd) = self.heads.get_mut(hu).filter(|x| x.present) else {
            return;
        };
        if hd.wide == wide {
            return;
        }
        hd.wide = wide;
        for vi in 0..self.viewers.len() {
            let Some(vh) = self.viewers[vi]
                .heads
                .get(hu)
                .filter(|_| self.viewers[vi].live)
            else {
                continue;
            };
            let Some(si) = vh.set.and_then(|id| self.set_ix(h, id)) else {
                continue;
            };
            let set = &self.heads[hu].sets[si];
            if !set.kind.is_gpu() && self.viewer_wide(vi, h) != set.wide {
                self.rehome(vi, h, false);
            }
        }
    }

    /// Join `vi` to the right set for head `h` and tell it about the head.
    pub(crate) fn join_head(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        if self.viewers[vi].heads.len() <= hu {
            self.viewers[vi].heads.push(VHead::new());
        }
        let (width, height, present, unsupported) = {
            let hd = &self.heads[hu];
            (hd.w, hd.h, hd.present, hd.spec.unsupported)
        };
        let hello = self.viewers[vi].hello.clone().unwrap();
        // A limit of 0 means unlimited, as in QEMU's C producer.
        let too_large = (hello.max_width != 0 && width > hello.max_width)
            || (hello.max_height != 0 && height > hello.max_height)
            || (hello.max_slot_bytes != 0
                && self.slot_size(h) > hello.max_slot_bytes as u64 * wire::REGION_ALIGN);
        {
            let credit = self.viewers[vi].credit;
            let vh = &mut self.viewers[vi].heads[hu];
            vh.too_large = too_large;
            vh.credit = credit;
            if vh.damage.len() != height {
                vh.damage = Lines::new(height);
            }
        }
        let want = present && width > 0 && !too_large && !unsupported;
        if want {
            self.start_head(vi, h);
        }
        self.send_head(vi, h);
    }

    /// Whether head `h` can take one more set besides the plain one (read-only, 8-bit, shared
    /// memory), which every viewer can fall back to and so keeps a place of its own under the cap.
    pub(crate) fn room_for_set(&self, h: u32) -> bool {
        let sets = &self.heads[h as usize].sets;
        let live = sets.iter().filter(|s| !s.dead).count();
        let plain = sets.iter().any(|s| {
            !s.dead && !s.kind.is_gpu() && !s.writable && !s.wide && s.exclusive.is_none()
        });
        live + usize::from(!plain) < self.cfg.max_sets_per_head
    }

    /// Make `kind`'s set for `vi` on head `h`, or find one it can share, with
    /// its slots made but not yet announced to `vi`. A failure leaves nothing behind.
    pub(crate) fn prepare_set(
        &mut self,
        vi: usize,
        h: u32,
        kind: &'static Kind,
        exclusive: bool,
    ) -> Result<(u32, bool), Failure> {
        let hu = h as usize;
        let id = self.viewers[vi].id;
        let gpu = kind.is_gpu();
        let mut writable = !gpu && self.viewers[vi].features & wire::feat::RW_PIXELS != 0;
        let mut wide = !gpu && self.viewer_wide(vi, h);
        let exclusive = exclusive || gpu;
        let find = |e: &Engine, writable: bool, wide: bool| {
            e.heads[hu]
                .sets
                .iter()
                .find(|s| {
                    !s.dead
                        && s.kind.class == kind.class
                        && s.writable == writable
                        && s.wide == wide
                        && s.exclusive.is_none()
                        && !exclusive
                })
                .map(|s| s.id)
        };
        let mut found = find(self, writable, wide);
        if found.is_none() && !gpu && (writable || wide) && !self.room_for_set(h) {
            // No room for a set of its own: the core read-only 8-bit one, not an error.
            (writable, wide) = (false, false);
            found = find(self, writable, wide);
        }
        let set_id = match found {
            Some(s) => s,
            None => {
                let sid = self.next_set;
                self.next_set += 1;
                self.heads[hu].sets.push(Set {
                    id: sid,
                    kind,
                    writable,
                    exclusive: exclusive.then_some(id),
                    slots: vec![],
                    viewers: vec![],
                    target: 2,
                    dead: false,
                    wide,
                });
                sid
            }
        };
        let si = self.set_ix(h, set_id).unwrap();
        if !self.heads[hu].sets[si].viewers.contains(&id) {
            self.heads[hu].sets[si].viewers.push(id);
        }
        // A set holds at most 16 slots: grant less credit rather than starve the producer.
        let others: u32 = self.heads[hu].sets[si]
            .viewers
            .iter()
            .filter(|&&o| o != id)
            .filter_map(|&o| self.viewer_index(o))
            .map(|o| self.viewers[o].heads[hu].credit)
            .sum();
        let room = (wire::MAX_SLOTS as u32 - 1).saturating_sub(others).max(1);
        let vh = &mut self.viewers[vi].heads[hu];
        vh.credit = vh.credit.min(room);
        self.recompute_target(h, set_id);
        match self.grow_set(h, set_id) {
            Ok(grew) => Ok((set_id, grew)),
            Err(f) => {
                self.abandon_set(vi, h, set_id);
                Err(f)
            }
        }
    }

    /// Take `vi` back out of a set it never announced.
    fn abandon_set(&mut self, vi: usize, h: u32, set_id: u32) {
        let id = self.viewers[vi].id;
        let Some(si) = self.set_ix(h, set_id) else {
            return;
        };
        let set = &mut self.heads[h as usize].sets[si];
        set.viewers.retain(|&v| v != id);
        if set.viewers.is_empty() {
            set.dead = true;
        }
        self.recompute_target(h, set_id);
        self.gc_sets(h);
    }

    /// `vi` joins the set `prepare_set` made: it learns every slot, then the
    /// others on the head learn of any it grew.
    pub(crate) fn commit_set(&mut self, vi: usize, h: u32, set_id: u32, grew: bool) {
        let hu = h as usize;
        let si = self.set_ix(h, set_id).unwrap();
        let vh = &mut self.viewers[vi].heads[hu];
        vh.set = Some(set_id);
        vh.path.kind = self.heads[hu].sets[si].kind.class;
        vh.damage_all = true;
        vh.reset_pending = true;
        for ix in 0..self.heads[hu].sets[si].slots.len() {
            let set = std::mem::replace(&mut self.heads[hu].sets[si], dummy_set());
            let sent = if set.slots[ix].retired {
                Ok(())
            } else {
                self.announce_slot(vi, &set, ix)
            };
            self.heads[hu].sets[si] = set;
            if let Err(f) = sent {
                return self.fail_gpu(vi, h, f);
            }
        }
        if grew {
            self.broadcast_head_except(h, set_id, vi);
        }
        self.wide_sync(h);
    }

    fn broadcast_head_except(&mut self, h: u32, set_id: u32, skip: usize) {
        let si = self.set_ix(h, set_id).unwrap();
        for id in self.heads[h as usize].sets[si].viewers.clone() {
            if let Some(vj) = self.viewer_index(id) {
                if vj != skip {
                    self.send_head(vj, h);
                }
            }
        }
    }

    pub(crate) fn send_head(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        let hd = &self.heads[hu];
        let (w, hh, stride, present, unsupported) =
            (hd.w, hd.h, hd.stride, hd.present, hd.spec.unsupported);
        let (refresh, label, src) = (
            hd.spec.refresh_mhz,
            hd.spec.label.clone(),
            hd.spec.source_index,
        );
        let pm = self.pointer_mode_for(vi, h);
        let steerable = self.cfg.closed_loop
            && hd.steerable
            && self.viewers[vi].steers
            && self.viewers[vi].steer_ver > 1;
        let hd = &self.heads[hu];
        let set = self.viewers[vi].heads[hu]
            .set
            .and_then(|id| self.set_ix(h, id))
            .map(|si| &hd.sets[si]);
        let slots = set.map_or_else(Vec::new, hd_slots);
        let wide = set.is_some_and(|s| s.wide);
        let fourcc = if wide {
            wire::FOURCC_XB30
        } else {
            hd.spec.fourcc
        };
        // A buffer the allocator laid out has its own row stride.
        let (stride, fourcc) = match set.and_then(|s| s.slots.first()) {
            Some(Slot {
                pixels: PixelStorage::Ahb(buffer),
                ..
            }) => (buffer.stride_bytes(), wire::FOURCC_XR24),
            _ => (stride, fourcc),
        };
        let vh = &mut self.viewers[vi].heads[hu];
        // A depth change is a new mode.
        if vh.announced_mode != (w, hh) || vh.announced_wide != wide {
            vh.announced_mode = (w, hh);
            vh.announced_wide = wide;
            vh.mode_serial = vh.mode_serial.wrapping_add(1);
        }
        let mut flags = 0;
        if steerable {
            flags |= wire::HEAD_STEERABLE;
        }
        if present {
            flags |= wire::HEAD_PRESENT;
        }
        if vh.too_large {
            flags |= wire::HEAD_TOO_LARGE;
        }
        if unsupported {
            flags |= wire::HEAD_UNSUPPORTED;
        }
        let msg = wire::Head {
            head: h,
            flags,
            mode_serial: vh.mode_serial,
            source_index: src,
            width: w,
            height: hh,
            refresh_mhz: refresh,
            fourcc,
            stride,
            slot_region: slots,
            pointer_mode: pm,
            credit: vh.credit,
            label,
        };
        self.queue(vi, msg.encode(), None, Tag::Head(h));
    }

    pub(crate) fn leave_set(&mut self, vi: usize, h: u32) {
        let id = self.viewers[vi].id;
        let Some(set_id) = self.viewers[vi]
            .heads
            .get_mut(h as usize)
            .and_then(|vh| vh.set.take())
        else {
            return;
        };
        if let Some(si) = self.set_ix(h, set_id) {
            self.heads[h as usize].sets[si].viewers.retain(|&v| v != id);
        }
        self.recompute_target(h, set_id);
        self.wide_sync(h);
    }

    /// Remove unlent slots a smaller target no longer needs; free dead sets.
    pub(crate) fn shrink_and_gc(&mut self, h: u32) {
        let hu = h as usize;
        let mut gone = vec![];
        let mut shrunk = vec![];
        for set in &mut self.heads[hu].sets {
            if set.dead {
                continue;
            }
            set.slots.retain(|s| !(s.retired && s.lent == 0));
            let before = set.slots.len();
            while set.slots.iter().filter(|s| !s.retired).count() > set.target {
                let Some(p) = set.slots.iter().rposition(|s| !s.retired && s.lent == 0) else {
                    break;
                };
                gone.push(set.slots.remove(p).region);
            }
            if set.slots.len() != before {
                shrunk.push(set.id);
            }
        }
        for r in gone {
            self.region_gone(r);
        }
        for sid in shrunk {
            if let Some(si) = self.set_ix(h, sid) {
                for id in self.heads[hu].sets[si].viewers.clone() {
                    if let Some(vj) = self.viewer_index(id) {
                        self.send_head(vj, h);
                    }
                }
            }
        }
        self.gc_sets(h);
    }

    /// Free sets with no viewers and no leases.
    pub(crate) fn gc_sets(&mut self, h: u32) {
        let hu = h as usize;
        let mut freed = vec![];
        self.heads[hu].sets.retain_mut(|s| {
            let dead_or_empty = s.dead || s.viewers.is_empty();
            if dead_or_empty && s.slots.iter().all(|sl| sl.lent == 0) {
                freed.extend(s.slots.iter().map(|sl| sl.region));
                false
            } else {
                true
            }
        });
        for r in freed {
            self.region_gone(r);
        }
    }

    /// Tell everyone who has `region` that nothing will name it again.
    pub(crate) fn region_gone(&mut self, region: u32) {
        for vi in 0..self.viewers.len() {
            if self.viewers[vi].announced.remove(&region) {
                self.plain(vi, wire::region_gone(region));
            }
        }
    }

    /// Stop writing a slot for good and give its set a fresh one. Unsent
    /// messages that name it are cancelled and undone.
    pub(crate) fn retire_slot(&mut self, h: u32, set_id: u32, region: u32) {
        let hu = h as usize;
        // Cancel unsent REGION, HEAD and FRAME messages that depend on it.
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi].live {
                continue;
            }
            let v = &mut self.viewers[vi];
            let unsent_region = v
                .out
                .iter()
                .any(|m| m.tag == Tag::Region(region) && m.sent == 0);
            if unsent_region {
                let mut kept = std::collections::VecDeque::new();
                let mut dropped = 0;
                for m in v.out.drain(..) {
                    let drop_it =
                        m.sent == 0 && (m.tag == Tag::Region(region) || (m.tag == Tag::Head(h)));
                    if drop_it {
                        dropped += m.bytes.len();
                        if let (Some(value), Some(peer)) = (m.staged, &v.peer) {
                            crate::plat::unstage(peer, value);
                        }
                    } else {
                        kept.push_back(m);
                    }
                }
                v.out = kept;
                v.out_bytes -= dropped;
                v.announced.remove(&region);
            }
            let names = v
                .heads
                .get(hu)
                .and_then(|vh| vh.queued.as_ref())
                .is_some_and(|q| {
                    v.out.iter().any(|m| {
                        m.id == q.msg_id
                            && m.sent == 0
                            && matches!(&m.tag, Tag::Frame { region: r, .. } if *r == region)
                    })
                });
            if names {
                self.undo_queued(vi, h);
            }
        }
        let Some(si) = self.set_ix(h, set_id) else {
            return;
        };
        let set = &mut self.heads[hu].sets[si];
        if let Some(p) = set.slots.iter().position(|s| s.region == region) {
            let mut s = set.slots.remove(p);
            s.retired = true;
            // Held by a lease somewhere: keep the record so the lease still unlends it.
            if s.lent > 0 {
                set.slots.push(s);
            }
        }
        let grown = self.grow_set(h, set_id);
        self.region_gone(region);
        if let Err(f) = grown {
            // A GPU set that cannot replace a slot ends its viewer's connection.
            if let Some(owner) = self.set_ix(h, set_id).and_then(|si| {
                self.heads[hu].sets[si]
                    .viewers
                    .first()
                    .and_then(|&id| self.viewer_index(id))
            }) {
                self.fail_gpu(owner, h, f);
            }
        }
        let Some(si) = self.set_ix(h, set_id) else {
            return;
        };
        for id in self.heads[hu].sets[si].viewers.clone() {
            if let Some(vj) = self.viewer_index(id) {
                self.send_head(vj, h);
            }
        }
        for vi in 0..self.viewers.len() {
            if self.viewers[vi].live
                && self.viewers[vi]
                    .heads
                    .get(hu)
                    .is_some_and(|vh| vh.queued.is_none() && vh.request.is_some())
            {
                self.deliver(vi, h);
            }
        }
    }

    /// Cancel the wholly queued `FRAME` of `vi` for `h`, as 7.3 undoes it.
    pub(crate) fn undo_queued(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        let Some(q) = self.viewers[vi].heads[hu].queued.take() else {
            return;
        };
        let v = &mut self.viewers[vi];
        let mut region = None;
        if let Some(p) = v.out.iter().position(|m| m.id == q.msg_id) {
            let m = v.out.remove(p).unwrap();
            v.out_bytes -= m.bytes.len();
            if let Tag::Frame { region: r, set, .. } = m.tag {
                region = Some((set, r));
            }
        }
        let vh = &mut v.heads[hu];
        vh.leases[q.lease] = None;
        vh.damage.union(&q.damage);
        vh.damage_all |= q.damage_all;
        vh.last_lent = q.prev_last_lent;
        if vh.request.is_none() {
            vh.request = Some(Rq {
                bound: None,
                ..q.req
            });
        }
        if let Some((set, r)) = region {
            self.unlend(h, set, r);
        }
    }

    /// The viewer is leaving head `h`: retire the slots it held that were sent.
    pub(crate) fn depart_head(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        if self.viewers[vi].heads.len() <= hu {
            return;
        }
        let queued_msg = self.viewers[vi].heads[hu].queued.as_ref().map(|q| q.msg_id);
        let whole = queued_msg.is_some_and(|m| self.wholly_queued(vi, m));
        let leases: Vec<(usize, u32, u32)> = self.viewers[vi].heads[hu]
            .leases
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.as_ref().map(|l| (i, l.set, l.region)))
            .collect();
        self.leave_set(vi, h);
        for (i, set, region) in leases {
            self.viewers[vi].heads[hu].leases[i] = None;
            self.unlend(h, set, region);
            let is_queued = whole
                && self.viewers[vi].heads[hu]
                    .queued
                    .as_ref()
                    .is_some_and(|q| q.lease == i);
            if !is_queued {
                self.retire_slot(h, set, region);
            }
        }
        self.shrink_and_gc(h);
    }

    // --- requests ---

    pub(crate) fn on_request(&mut self, vi: usize, r: wire::Request) {
        let h = r.head;
        let hu = h as usize;
        if hu >= self.heads.len() || !self.heads[hu].present || self.viewers[vi].heads.len() <= hu {
            return;
        }
        if r.kinds & wire::REQ_FRAME != 0 {
            let old = self.viewers[vi].heads[hu].request;
            // The first frame of a connection or a mode comes from a sample that began after
            // its start point: a request that finds one bound keeps it, a SAMPLE_NOW does not.
            let explicit = r.flags & wire::REQ_SAMPLE_NOW != 0;
            let first = self.viewers[vi].heads[hu].reset_pending;
            let (bound, pending) = match old {
                Some(o) if !explicit => (o.bound, o.sample_now_pending),
                _ => (None, false),
            };
            self.viewers[vi].heads[hu].request = Some(Rq {
                frame_seen: r.frame_seen,
                bound,
                sample_now_pending: pending || explicit || (first && bound.is_none()),
            });
            self.refresh_leases(vi, h);
            self.bind_if_credit(vi, h);
            let unbound_flag = self.heads[hu].marks.pending()
                && self.viewers[vi].heads[hu]
                    .request
                    .is_some_and(|q| q.bound.is_none())
                && self.free_credit(vi, h);
            if unbound_flag && !self.sampling_in_progress(h) {
                self.marks_sample(h);
            }
        }
        if r.kinds & wire::REQ_CURSOR != 0 {
            let seq = self.heads[hu].cursor.seq;
            if seq != r.cursor_seen {
                self.plain(vi, wire::cursor_notify(h, seq));
            } else {
                self.viewers[vi].heads[hu].cursor_req = Some(r.cursor_seen);
            }
        }
        self.evaluate(h);
    }

    fn sampling_in_progress(&self, h: u32) -> bool {
        let hd = &self.heads[h as usize];
        hd.held.is_some()
            || hd.push_open.is_some()
            || hd.reserved.is_some()
            || self.board_composing(h)
    }

    /// Bind a `SAMPLE_NOW` once its viewer has credit to receive the result.
    fn bind_if_credit(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        let Some(rq) = self.viewers[vi].heads[hu].request else {
            return;
        };
        if !rq.sample_now_pending || !self.free_credit(vi, h) {
            return;
        }
        // A first frame must come from a sample begun after the viewer's start point.
        let fresh_only = self.viewers[vi].heads[hu].reset_pending;
        // A pull host samples inside bind_sample and delivers from there, so the
        // request must not look unbound and pending to the nested delivery.
        if let Some(q) = self.viewers[vi].heads[hu].request.as_mut() {
            q.sample_now_pending = false;
        }
        let id = self.bind_sample(h, fresh_only);
        if let Some(q) = self.viewers[vi].heads[hu].request.as_mut() {
            q.bound = Some(id);
        }
    }

    // --- sampling ---

    fn bind_sample(&mut self, h: u32, fresh_only: bool) -> u64 {
        let q = self.quarter_ns(h);
        let now = now_ns();
        let hd = &self.heads[h as usize];
        // A held sample (the test hook) or a composition asked for but not begun
        // starts after this request, so it can be shared whatever its age.
        if let Some((id, ..)) = hd.held {
            return id;
        }
        if let Some(id) = hd.reserved {
            return id;
        }
        // A compose still out lands the picture of the sample it began from: share it rather
        // than start a second one. A first frame needs a sample that begins after the request.
        if !fresh_only {
            if let Some(id) = self.board_inflight(h) {
                return id;
            }
        }
        match hd.latest {
            // A change recorded after the sample began is not in it.
            Some((id, start))
                if !fresh_only && now.saturating_sub(start) <= q && !hd.marks.pending() =>
            {
                id
            }
            _ => self.schedule_sample(h),
        }
    }

    /// Start a sample no request is bound to. Returns its id.
    pub(crate) fn schedule_sample(&mut self, h: u32) -> u64 {
        let hu = h as usize;
        if self.heads[hu].spec.pull {
            let hd = &mut self.heads[hu];
            hd.sample_ctr += 1;
            let id = hd.sample_ctr;
            hd.latest = Some((id, now_ns()));
            self.execute_sample(h, id);
            id
        } else {
            let hd = &mut self.heads[hu];
            if let Some(id) = hd.reserved {
                return id;
            }
            hd.sample_ctr += 1;
            let id = hd.sample_ctr;
            hd.reserved = Some(id);
            hd.latest = Some((id, now_ns()));
            if !self.paused {
                self.host.request_frame(h);
            } else {
                self.complete_bound_as_unchanged(h);
            }
            id
        }
    }

    fn execute_sample(&mut self, h: u32, id: u64) {
        let hd = &mut self.heads[h as usize];
        let start = now_ns();
        if hd.hold_next {
            hd.hold_next = false;
            hd.held = Some((id, start, hd.mode_gen));
            return;
        }
        self.run_sample(h, id, start);
    }

    pub(crate) fn run_sample(&mut self, h: u32, id: u64, start: u64) {
        let hu = h as usize;
        self.host.acquire(h);
        self.stats.samples += 1;
        self.heads[hu].sample_input_seq = self.echo_seq;
        let Engine {
            host,
            heads,
            stats,
            board,
            ..
        } = self;
        let hd = &mut heads[hu];
        let taken = hd.marks.take(hd.h);
        board.note_marks(h, !taken.is_empty());
        let mut changed = Lines::new(hd.h);
        let (w, stride) = (hd.w as usize, hd.stride as usize);
        let mut row = vec![0u32; w];
        let mut row10 = vec![0u32; w];
        let wide = hd.reference10.is_some();
        let mut wide_used = false;
        for y in taken.iter() {
            let at = y as usize * stride;
            if wide && host.resolve_line10(h, y, &mut row10) {
                wide_used = true;
                for (d, s) in row.iter_mut().zip(&row10) {
                    *d = row8_from_10(*s);
                }
                stats.lines_produced += 1;
                let dst10 = &mut hd.reference10.as_mut().unwrap()[at..at + w * 4];
                let (b8, b10) = (words_as_bytes(&row), words_as_bytes(&row10));
                let dst = &mut hd.reference[at..at + w * 4];
                if dst10 != b10 || dst != b8 {
                    dst10.copy_from_slice(b10);
                    dst.copy_from_slice(b8);
                    changed.set(y);
                    stats.lines_stored += 1;
                }
                continue;
            }
            host.resolve_line(h, y, &mut row);
            stats.lines_produced += 1;
            let bytes = words_as_bytes(&row);
            let dst = &mut hd.reference[at..at + w * 4];
            if dst != bytes {
                dst.copy_from_slice(bytes);
                changed.set(y);
                stats.lines_stored += 1;
            }
        }
        hd.ref10_valid |= wide_used;
        self.complete_sample(h, id, start, changed);
    }

    /// Steps 4 and 5 of a sample, after the board has composed the picture a board kind lends.
    pub(crate) fn complete_sample(&mut self, h: u32, id: u64, sample_ns: u64, changed: Lines) {
        if !self.board_defer(h, id, sample_ns, &changed) {
            self.finish_sample(h, id, sample_ns, changed);
        }
    }

    /// Steps 4 and 5 of a sample: raise `N`, spread the damage, deliver.
    pub(crate) fn finish_sample(&mut self, h: u32, id: u64, sample_ns: u64, mut changed: Lines) {
        let hu = h as usize;
        let guest = self.host.guest_ns().unwrap_or(0);
        let first = !self.heads[hu].mode_ready;
        if first {
            self.heads[hu].mode_ready = true;
            changed.set_all();
        }
        if !changed.is_empty() {
            let hd = &mut self.heads[hu];
            hd.n += 1;
            hd.sample_ns = sample_ns;
            hd.input_seq = hd.sample_input_seq;
            hd.publish_ns = now_ns();
            hd.guest_ns = guest;
            for set in hd.sets.iter_mut().filter(|s| !s.dead) {
                for sl in set.slots.iter_mut() {
                    sl.stale.union(&changed);
                }
            }
            self.stats.publishes += 1;
            for v in self.viewers.iter_mut().filter(|v| v.live) {
                if let Some(vh) = v.heads.get_mut(hu) {
                    if vh.damage.len() != changed.len() {
                        vh.damage = Lines::new(changed.len());
                    }
                    vh.damage.union(&changed);
                }
            }
            self.publish_state(h);
        }
        let hd = &mut self.heads[hu];
        hd.done_ctr = hd.done_ctr.max(id);
        self.evaluate(h);
    }

    /// Every bound sample completes as "no change" when its source stops.
    pub(crate) fn complete_bound_as_unchanged(&mut self, h: u32) {
        let hd = &mut self.heads[h as usize];
        hd.done_ctr = hd.sample_ctr;
        hd.reserved = None;
        // Nothing composed for these ids, so a later request must not share them.
        hd.latest = None;
        self.evaluate(h);
    }

    /// A sample the marks call for. A head whose source paces by retrace
    /// waits for it while the machine runs; a viewer's `SAMPLE_NOW` does not.
    fn marks_sample(&mut self, h: u32) {
        let hd = &mut self.heads[h as usize];
        if hd.waiting_retrace || hd.retrace_asked {
            return;
        }
        if self.retrace_hooked.contains(&h) {
            hd.retrace_asked = true;
            self.host.retrace_query(h);
            return;
        }
        self.schedule_sample(h);
    }

    /// Opt `head` in to waiting for its source's retrace: the host is asked
    /// ([`Host::retrace_query`]) before a sample the marks call for.
    pub fn set_retrace_hook(&mut self, head: u32, on: bool) {
        if on {
            self.retrace_hooked.insert(head);
        } else {
            self.retrace_hooked.remove(&head);
        }
    }

    /// The host's answer to [`Host::retrace_query`]: a retrace will come
    /// (the sample waits for [`retrace`](Self::retrace)), or sample now.
    pub fn retrace_answer(&mut self, h: u32, armed: bool) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if !std::mem::take(&mut hd.retrace_asked) {
            return;
        }
        if armed {
            hd.waiting_retrace = true;
        } else if hd.present && hd.marks.pending() && !self.sampling_in_progress(h) {
            self.schedule_sample(h);
        }
    }

    /// The source's retrace fired, or its timer stopped: the waiting sample goes.
    pub fn retrace(&mut self, h: u32) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if !std::mem::take(&mut hd.waiting_retrace) {
            return;
        }
        if hd.present && hd.marks.pending() && !self.sampling_in_progress(h) {
            self.schedule_sample(h);
        }
    }

    /// Run samples the marks call for, if a viewer is waiting with credit.
    pub fn bottom_half(&mut self) {
        self.board_retry_due();
        for h in 0..self.heads.len() as u32 {
            let hu = h as usize;
            if !self.heads[hu].present
                || !self.heads[hu].marks.pending()
                || self.sampling_in_progress(h)
            {
                continue;
            }
            if self.heads[hu].w == 0 {
                continue;
            }
            let mut wanted = false;
            for vi in 0..self.viewers.len() {
                if self.viewers[vi].live
                    && self.viewers[vi]
                        .heads
                        .get(hu)
                        .is_some_and(|vh| vh.request.is_some())
                    && self.free_credit(vi, h)
                {
                    wanted = true;
                    break;
                }
            }
            if wanted {
                self.stats.wakeups += 1;
                self.marks_sample(h);
            }
        }
        for h in 0..self.heads.len() as u32 {
            self.evaluate(h);
        }
    }

    pub fn evaluate(&mut self, h: u32) {
        for vi in 0..self.viewers.len() {
            if self.viewers[vi].live
                && self.viewers[vi]
                    .heads
                    .get(h as usize)
                    .is_some_and(|vh| vh.request.is_some())
            {
                self.deliver(vi, h);
            }
        }
    }

    // --- push hosts ---

    /// A push host starts composing `h`: returns the sample id and its start time.
    pub fn push_begin(&mut self, h: u32) -> Option<(u64, u64)> {
        let hu = h as usize;
        let hd = self.heads.get_mut(hu)?;
        let now = now_ns();
        let id = hd.reserved.take().unwrap_or_else(|| {
            hd.sample_ctr += 1;
            hd.sample_ctr
        });
        hd.push_open = Some((id, now));
        hd.latest = Some((id, now));
        hd.sample_input_seq = self.echo_seq;
        // Changes marked before this point are in the picture the host composes next.
        let taken = hd.marks.take(hd.h);
        self.board.note_marks(h, !taken.is_empty());
        Some((id, now))
    }

    /// The host finished composing: `pixels` is the whole picture at the head's
    /// stride (or `None`: nothing changed). Compares it into the reference frame.
    pub fn push_complete(&mut self, h: u32, id: u64, pixels: Option<&[u8]>) {
        let stride = self
            .heads
            .get(h as usize)
            .map_or(0, |hd| hd.stride as usize);
        self.push_complete_strided(h, id, pixels, stride);
    }

    /// As [`push_complete`](Self::push_complete) for rows `src_stride` bytes
    /// apart, so a compositor's buffer is compared where it is.
    pub fn push_complete_strided(
        &mut self,
        h: u32,
        id: u64,
        pixels: Option<&[u8]>,
        src_stride: usize,
    ) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        let start = hd.push_open.take().map_or_else(now_ns, |(_, s)| s);
        // A picture from before a mode change no longer fits the head: ignore it.
        let pixels = pixels.filter(|p| fits(p, src_stride, hd.w as usize * 4, hd.h as usize));
        if hd.hold_next {
            // The test hook: this composition completes at CONTROL op 2.
            hd.hold_next = false;
            hd.held = Some((id, start, hd.mode_gen));
            hd.held_pic = pixels.map(|p| {
                rows_at(
                    p,
                    src_stride,
                    hd.stride as usize,
                    hd.w as usize * 4,
                    hd.h as usize,
                )
            });
            return;
        }
        self.push_apply(h, id, start, pixels, src_stride, None);
    }

    /// [`push_complete_strided`](Self::push_complete_strided) for a head that
    /// carries 10 bits: `pixels` are `XB30` words and the 8-bit picture is
    /// their top bits.
    pub fn push_complete_wide(
        &mut self,
        h: u32,
        id: u64,
        pixels: Option<&[u8]>,
        src_stride: usize,
    ) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        let (w, rows, stride) = (hd.w as usize * 4, hd.h as usize, hd.stride as usize);
        let start = hd.push_open.take().map_or_else(now_ns, |(_, s)| s);
        let (Some(p), Some(r10)) = (
            pixels.filter(|p| fits(p, src_stride, w, rows)),
            hd.reference10.as_mut(),
        ) else {
            return self.push_apply(h, id, start, None, src_stride, None);
        };
        let mut extra = Lines::new(hd.h);
        let mut pic8 = vec![0u8; stride * rows];
        for y in 0..rows {
            let src = &p[y * src_stride..y * src_stride + w];
            let dst = &mut r10[y * stride..y * stride + w];
            if dst != src {
                dst.copy_from_slice(src);
                extra.set(y as u32);
            }
            for (x, px) in src.chunks(4).enumerate() {
                let v = row8_from_10(u32::from_le_bytes(px.try_into().unwrap()));
                pic8[y * stride + x * 4..][..4].copy_from_slice(&v.to_le_bytes());
            }
        }
        hd.ref10_valid = true;
        self.push_apply(h, id, start, Some(&pic8), stride, Some(extra));
    }

    pub(crate) fn push_apply(
        &mut self,
        h: u32,
        id: u64,
        start: u64,
        pixels: Option<&[u8]>,
        src_stride: usize,
        extra: Option<Lines>,
    ) {
        let hu = h as usize;
        let hd = &mut self.heads[hu];
        let mut changed = extra.unwrap_or_else(|| Lines::new(hd.h));
        let (stride, w) = (hd.stride as usize, hd.w as usize * 4);
        if let Some(p) = pixels.filter(|p| fits(p, src_stride, w, hd.h as usize)) {
            self.stats.samples += 1;
            for y in 0..hd.h as usize {
                let (a, b) = (
                    &p[y * src_stride..y * src_stride + w],
                    &mut hd.reference[y * stride..y * stride + w],
                );
                self.stats.lines_produced += 1;
                if a != b {
                    b.copy_from_slice(a);
                    changed.set(y as u32);
                    self.stats.lines_stored += 1;
                }
            }
        }
        self.complete_sample(h, id, start, changed);
        if self.heads[hu].reserved.is_some() && !self.paused {
            self.host.request_frame(h);
        }
    }

    /// A host that resolves lines on request begins a sample of `h`: takes the
    /// marked lines and the sample's id. Finish it with [`rows_complete`](Self::rows_complete).
    pub fn rows_begin(&mut self, h: u32) -> Option<RowSample> {
        self.begin_rows(h, true)
    }

    /// As [`rows_begin`](Self::rows_begin), for a source that reads back first: the marks are
    /// taken at [`rows_take`](Self::rows_take), so those made meanwhile owe no second sample.
    pub fn rows_begin_deferred(&mut self, h: u32) -> Option<RowSample> {
        self.begin_rows(h, false)
    }

    fn begin_rows(&mut self, h: u32, take: bool) -> Option<RowSample> {
        let hu = h as usize;
        let hd = self.heads.get_mut(hu).filter(|x| x.present)?;
        let start = now_ns();
        let id = hd.reserved.take().unwrap_or_else(|| {
            hd.sample_ctr += 1;
            hd.sample_ctr
        });
        hd.push_open = Some((id, start));
        hd.latest = Some((id, start));
        hd.sample_input_seq = self.echo_seq;
        let lines = if take {
            hd.marks.take(hd.h)
        } else {
            Lines::new(hd.h)
        };
        self.board.note_marks(h, !lines.is_empty());
        Some(RowSample {
            id,
            start,
            mode_gen: hd.mode_gen,
            width: hd.w,
            lines,
            wide: hd.reference10.is_some(),
        })
    }

    /// Take the lines marked so far into a deferred sample, unless its mode is gone.
    pub fn rows_take(&mut self, h: u32, s: &mut RowSample) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if hd.mode_gen != s.mode_gen {
            return;
        }
        let taken = hd.marks.take(hd.h);
        self.board.note_marks(h, !taken.is_empty());
        s.lines.union(&taken);
    }

    /// Whether the head's mode changed since `s` began, so its rows no longer fit.
    pub fn rows_stale(&self, h: u32, s: &RowSample) -> bool {
        self.heads
            .get(h as usize)
            .is_none_or(|hd| hd.mode_gen != s.mode_gen)
    }

    /// Finish a sample begun by [`rows_begin`](Self::rows_begin): `rows` holds each
    /// marked line's pixels. A sample from before a mode change is dropped.
    pub fn rows_complete(&mut self, h: u32, sample: RowSample, rows: &[(u32, Vec<u32>)]) {
        self.rows_apply(h, sample, rows, None);
    }

    /// [`rows_complete`](Self::rows_complete) for a head whose sample asked
    /// for 10 bits ([`RowSample::wide`]): `rows` are `XB30` words, and the
    /// 8-bit picture is their top bits.
    pub fn rows_complete_wide(&mut self, h: u32, sample: RowSample, rows: &[(u32, Vec<u32>)]) {
        let Some(hd) = self.heads.get_mut(h as usize) else {
            return;
        };
        if hd.mode_gen != sample.mode_gen {
            return;
        }
        let (w, stride, hh) = (hd.w as usize, hd.stride as usize, hd.h);
        let mut extra = Lines::new(hd.h);
        if let Some(r10) = hd.reference10.as_mut() {
            for (y, px) in rows.iter().filter(|r| r.0 < hh) {
                let new: Vec<u8> = px.iter().take(w).flat_map(|v| v.to_le_bytes()).collect();
                let dst = &mut r10[*y as usize * stride..][..w * 4];
                if dst != new.as_slice() {
                    dst.copy_from_slice(&new);
                    extra.set(*y);
                }
            }
            hd.ref10_valid = true;
        }
        let rows8: Vec<(u32, Vec<u32>)> = rows
            .iter()
            .map(|(y, px)| (*y, px.iter().map(|&p| row8_from_10(p)).collect()))
            .collect();
        self.rows_apply(h, sample, &rows8, Some(extra));
    }

    fn rows_apply(
        &mut self,
        h: u32,
        sample: RowSample,
        rows: &[(u32, Vec<u32>)],
        extra: Option<Lines>,
    ) {
        let hu = h as usize;
        let Some(hd) = self.heads.get_mut(hu) else {
            return;
        };
        if hd.mode_gen != sample.mode_gen {
            return;
        }
        hd.push_open = None;
        let (w, stride) = (hd.w as usize, hd.stride as usize);
        let hh = hd.h;
        let line = move |y: u32| y < hh;
        if hd.hold_next {
            // The test hook: this composition completes at CONTROL op 2.
            hd.hold_next = false;
            hd.held = Some((sample.id, sample.start, hd.mode_gen));
            let mut pic = hd.reference.clone();
            for (y, px) in rows.iter().filter(|r| line(r.0)) {
                for (x, v) in px.iter().take(w).enumerate() {
                    pic[*y as usize * stride + x * 4..][..4].copy_from_slice(&v.to_le_bytes());
                }
            }
            hd.held_pic = Some(pic);
            return;
        }
        let mut changed = extra.unwrap_or_else(|| Lines::new(hd.h));
        self.stats.samples += 1;
        for (y, px) in rows.iter().filter(|r| line(r.0)) {
            let dst = &mut hd.reference[*y as usize * stride..][..w * 4];
            self.stats.lines_produced += 1;
            let new: Vec<u8> = px.iter().take(w).flat_map(|v| v.to_le_bytes()).collect();
            if dst != new.as_slice() {
                dst.copy_from_slice(&new);
                changed.set(*y);
                self.stats.lines_stored += 1;
            }
        }
        self.complete_sample(h, sample.id, sample.start, changed);
        if self.heads[hu].reserved.is_some() && !self.paused {
            self.host.request_frame(h);
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            for h in 0..self.heads.len() as u32 {
                self.complete_bound_as_unchanged(h);
            }
        }
    }

    // --- modes ---

    pub fn set_mode(&mut self, h: u32, w: u32, ht: u32) {
        let hu = h as usize;
        let Some(hd) = self.heads.get_mut(hu).filter(|x| x.present) else {
            return;
        };
        hd.w = w;
        hd.h = ht;
        hd.stride = align_up(w as u64 * 4, wire::STRIDE_ALIGN as u64) as u32;
        hd.reference = vec![0; hd.stride as usize * ht as usize];
        hd.reference10 = None;
        hd.ref10_valid = false;
        hd.waiting_retrace = false;
        hd.retrace_asked = false;
        hd.mode_gen += 1;
        hd.mode_ready = false;
        hd.held = None;
        hd.push_open = None;
        hd.marks.mark_all();
        for s in &mut hd.sets {
            s.dead = true;
        }
        self.board.drop_parked(h);
        // Bound samples complete; the new mode must be sampled before anyone is due.
        self.complete_bound_as_unchanged(h);
        // A SAMPLE_NOW outlives the mode: it is bound again below, to a sample of the new one.
        let mut rebind = vec![];
        for (vi, v) in self.viewers.iter_mut().enumerate() {
            let rq = v.heads.get_mut(hu).and_then(|vh| vh.request.as_mut());
            if let Some(rq) = rq.filter(|q| q.bound.is_some() || q.sample_now_pending) {
                (rq.bound, rq.sample_now_pending) = (None, true);
                rebind.push(vi);
            }
        }
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi].live || self.viewers[vi].heads.len() <= hu {
                continue;
            }
            let vh = &mut self.viewers[vi].heads[hu];
            vh.set = None;
            vh.damage = Lines::new(ht);
            vh.queued = None;
            // A frame still wholly queued belongs to the old mode and is withdrawn.
            let v = &mut self.viewers[vi];
            let mut kept = std::collections::VecDeque::new();
            let mut undo = vec![];
            for m in v.out.drain(..) {
                if m.sent == 0 && matches!(&m.tag, Tag::Frame { head, .. } if *head == h) {
                    v.out_bytes -= m.bytes.len();
                    if let Tag::Frame { set, region, .. } = m.tag {
                        undo.push((set, region));
                    }
                } else {
                    kept.push_back(m);
                }
            }
            v.out = kept;
            for l in v.heads[hu].leases.iter_mut() {
                if let Some(x) = l {
                    if undo.contains(&(x.set, x.region)) {
                        *l = None;
                    }
                }
            }
            for (set, region) in undo {
                self.unlend(h, set, region);
            }
            self.join_head(vi, h);
            self.steer_head_changed(h);
        }
        self.gc_sets(h);
        for vi in rebind.into_iter().filter(|_| ht > 0) {
            if self.viewers[vi].heads[hu].set.is_some() {
                self.bind_if_credit(vi, h);
            }
        }
        self.evaluate(h);
    }

    // --- delivery ---

    pub(crate) fn deliver(&mut self, vi: usize, h: u32) {
        let hu = h as usize;
        // A connection that is ending is not written to again.
        if self.viewers[vi].closing.is_some() || self.viewers[vi].gone {
            return;
        }
        {
            let hd = &self.heads[hu];
            if !hd.present || hd.w == 0 || !hd.mode_ready || hd.n == 0 {
                return;
            }
        }
        self.bind_if_credit(vi, h);
        self.refresh_leases(vi, h);
        let (n, done) = (self.heads[hu].n, self.heads[hu].done_ctr);
        let vh = &self.viewers[vi].heads[hu];
        let Some(rq) = vh.request else { return };
        if rq.bound.is_some_and(|b| done < b) || rq.sample_now_pending {
            return;
        }
        let (seen, last) = if vh.reset_pending {
            (0, 0)
        } else {
            (rq.frame_seen, vh.last_lent)
        };
        if n <= seen.max(last) {
            return;
        }
        let Some(set_id) = vh.set else { return };
        // A wide set waits for the sample that fills the 10-bit picture.
        if self
            .set_ix(h, set_id)
            .is_some_and(|si| self.heads[hu].sets[si].wide)
            && !self.heads[hu].ref10_valid
        {
            return;
        }
        // The lease index: a wholly queued frame's, else the lowest free one.
        let replacing = vh
            .queued
            .as_ref()
            .filter(|q| self.wholly_queued(vi, q.msg_id))
            .map(|q| q.lease);
        let credit = vh.credit as usize;
        let Some(lease_ix) =
            replacing.or_else(|| vh.leases.iter().take(credit).position(|l| l.is_none()))
        else {
            return;
        };
        let (mut damage, mut damage_all, prev_last, old) = (
            vh.damage.clone(),
            vh.damage_all,
            vh.last_lent,
            replacing.is_some(),
        );
        let mut saved_prev = prev_last;
        if old {
            self.stats.frames_replaced += 1;
            let q = self.viewers[vi].heads[hu].queued.take().unwrap();
            if let Some(p) = self.viewers[vi].out.iter().position(|m| m.id == q.msg_id) {
                let m = self.viewers[vi].out.remove(p).unwrap();
                self.viewers[vi].out_bytes -= m.bytes.len();
                if let Tag::Frame { set, region, .. } = m.tag {
                    self.unlend(h, set, region);
                }
            }
            self.viewers[vi].heads[hu].leases[lease_ix] = None;
            damage.union(&q.damage);
            damage_all |= q.damage_all;
            saved_prev = q.prev_last_lent;
        }
        let Some(si) = self.set_ix(h, set_id) else {
            return;
        };
        let Some(ix) = self.pick_slot(h, si) else {
            self.heads[hu].skipped += 1;
            self.publish_state(h);
            // Put back what a replaced queued frame held, so the request is not lost.
            let vh = &mut self.viewers[vi].heads[hu];
            vh.damage.union(&damage);
            vh.damage_all |= damage_all;
            vh.last_lent = saved_prev;
            return;
        };
        let from_reference = self.heads[hu].sets[si].kind.source == Source::CpuFrame;
        if from_reference && !self.heads[hu].sets[si].slots[ix].stale.is_empty() {
            if let Err(f) = self.fill_slot(h, si, ix) {
                return if self.heads[hu].sets[si].kind.is_gpu() {
                    self.fail_gpu(vi, h, f)
                } else {
                    self.fail(vi, wire::err::INTERNAL, &f.text)
                };
            }
        }
        if self.heads[hu].sets[si].kind.is_gpu() && self.faults.unusable() {
            let f = Failure::new(
                reason::GPU_NOT_USABLE,
                "the board cannot compose now: injected failure",
            );
            return self.fail_gpu(vi, h, f);
        }
        if self.heads[hu].sets[si].kind.is_gpu() {
            self.faults.frame_sent();
        }
        let hd = &mut self.heads[hu];
        let region = hd.sets[si].slots[ix].region;
        hd.sets[si].slots[ix].lent += 1;
        let (serial, sample_ns, guest_ns, input_seq) =
            (hd.n, hd.sample_ns, hd.guest_ns, hd.input_seq);
        let v = &mut self.viewers[vi];
        let vh = &mut v.heads[hu];
        let lease_seq = vh.next_lease_seq;
        vh.next_lease_seq += 1;
        let dmg = if damage_all {
            Damage::Whole
        } else {
            let runs = damage.runs();
            if runs.len() <= wire::MAX_RECTS {
                let wpx = self.heads[hu].w;
                Damage::Rects(runs.iter().map(|&(y, c)| [0, y, wpx, c]).collect())
            } else {
                Damage::Lines(damage.words().to_vec())
            }
        };
        let frame = Frame {
            head: h,
            region,
            serial,
            mode_serial: vh.mode_serial,
            sample_ns,
            publish_ns: now_ns(),
            guest_ns,
            lease: lease_ix as u16,
            frame_flags: if self.heads[hu].cursor_embedded {
                wire::FRAME_CURSOR_EMBEDDED
            } else {
                0
            },
            input_seq,
            lease_seq,
            damage: dmg,
        };
        vh.leases[lease_ix] = Some(Lease {
            seq: lease_seq,
            region,
            set: set_id,
        });
        let req = vh.request.take().unwrap();
        vh.last_lent = serial;
        vh.damage = Lines::new(damage.len());
        vh.damage_all = false;
        let msg_id = self.queue(
            vi,
            frame.encode(),
            None,
            Tag::Frame {
                head: h,
                set: set_id,
                region,
            },
        );
        let q = Queued {
            msg_id,
            lease: lease_ix,
            prev_last_lent: saved_prev,
            damage,
            damage_all,
            req,
        };
        self.viewers[vi].heads[hu].queued = Some(q);
        let unsent = self.viewers[vi]
            .out
            .iter()
            .filter(|m| m.sent == 0 && matches!(&m.tag, Tag::Frame { head, .. } if *head == h))
            .count() as u32;
        self.viewers[vi].max_queued = self.viewers[vi].max_queued.max(unsent);
    }

    fn pick_slot(&mut self, h: u32, si: usize) -> Option<usize> {
        if self.heads[h as usize].sets[si].kind.source == Source::BoardGpu {
            return self.board_current_ix(h, si);
        }
        let set = &self.heads[h as usize].sets[si];
        if let Some(p) = set
            .slots
            .iter()
            .position(|s| !s.retired && s.stale.is_empty() && s.pixels.available(s.lent))
        {
            return Some(p);
        }
        set.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.retired && s.lent == 0 && s.pixels.available(s.lent))
            .min_by_key(|(_, s)| s.stale.count())
            .map(|(i, _)| i)
    }

    fn fill_slot(&mut self, h: u32, si: usize, ix: usize) -> Result<(), Failure> {
        let Engine {
            heads,
            stats,
            faults,
            ..
        } = self;
        let hd = &mut heads[h as usize];
        let wide = hd.sets[si].wide;
        let reference = match (&hd.reference10, wide) {
            (Some(p), true) => Reference {
                pixels: p,
                stride: hd.stride as usize,
                fourcc: wire::FOURCC_XB30,
            },
            _ => Reference {
                pixels: &hd.reference,
                stride: hd.stride as usize,
                fourcc: hd.spec.fourcc,
            },
        };
        let slot = &mut hd.sets[si].slots[ix];
        if slot.pixels.kind().is_gpu() && faults.fill() {
            return Err(Failure::new(reason::FILL, "write: injected failure"));
        }
        stats.bytes_copied += (slot.pixels.kind().fill)(&mut slot.pixels, &slot.stale, &reference)?;
        stats.lines_copied += slot.stale.count() as u64;
        stats.fills += 1;
        slot.stale.clear();
        Ok(())
    }

    // --- re-homing ---

    /// Make `vi` a new set on the kind it already has: the kind never changes
    /// between start points.
    pub(crate) fn rehome(&mut self, vi: usize, h: u32, exclusive: bool) {
        self.leave_set(vi, h);
        let hu = h as usize;
        let hd = &self.heads[hu];
        if hd.present && hd.w > 0 && !self.viewers[vi].heads[hu].too_large && !hd.spec.unsupported {
            let kind =
                kinds::find(self.viewers[vi].heads[hu].path.kind).unwrap_or(&kinds::SHARED_MEMORY);
            match self.prepare_set(vi, h, kind, exclusive) {
                Ok((set, grew)) => self.commit_set(vi, h, set, grew),
                Err(f) if kind.is_gpu() => return self.fail_gpu(vi, h, f),
                Err(f) => return self.fail(vi, wire::err::LIMIT, &f.text),
            }
        }
        self.send_head(vi, h);
        self.shrink_and_gc(h);
        self.evaluate(h);
    }

    /// The viewer says it cannot take the head's slots as `reason` says.
    pub(crate) fn mark_too_large(&mut self, vi: usize, h: u32) {
        self.viewers[vi].heads[h as usize].too_large = true;
        self.leave_set(vi, h);
        self.send_head(vi, h);
        self.shrink_and_gc(h);
    }

    /// A refused shared-memory slot: a new private set, a writable one, or the end.
    pub(crate) fn on_shm_import_failed(&mut self, vi: usize, h: u32, why: u32) {
        match why {
            3 => {
                if self.viewers[vi].dev_lost_used {
                    self.fail(vi, wire::err::UNSUPPORTED, "no storage class left");
                } else {
                    self.viewers[vi].dev_lost_used = true;
                    self.rehome(vi, h, true);
                }
            }
            5 => self.mark_too_large(vi, h),
            6 if self.viewers[vi].features & wire::feat::RW_PIXELS != 0 => {
                self.rehome(vi, h, false)
            }
            7 => {
                // A wide set this viewer cannot draw: 8 bits for the connection.
                let wide = self.viewer_set_is_wide(vi, h);
                self.viewers[vi].heads[h as usize].wide_off |= wide;
                self.rehome(vi, h, false)
            }
            _ => self.fail(vi, wire::err::UNSUPPORTED, "no storage class left"),
        }
    }

    pub(crate) fn on_set_storage(&mut self, vi: usize, head: u32, storage: [u32; 8]) {
        let list: Vec<u32> = storage.iter().copied().take_while(|&s| s != 0).collect();
        if !list.contains(&wire::STORAGE_SHM) {
            return self.fail(vi, wire::err::PROTOCOL, "storage list lacks shm");
        }
        self.viewers[vi].storage = list;
        for vh in &mut self.viewers[vi].heads {
            vh.wide_off = false;
        }
        let heads: Vec<u32> = if head == u32::MAX {
            (0..self.heads.len() as u32).collect()
        } else {
            vec![head]
        };
        for h in heads {
            if (h as usize) < self.heads.len() && self.viewers[vi].heads.len() > h as usize {
                self.viewers[vi].heads[h as usize].failed.clear();
                self.rehome(vi, h, false);
            }
        }
    }
}

fn hd_slots(s: &Set) -> Vec<u32> {
    s.slots
        .iter()
        .filter(|x| !x.retired)
        .map(|x| x.region)
        .take(wire::MAX_SLOTS)
        .collect()
}

/// Whether `h` rows of `w` bytes, `stride` apart, lie within `p`.
fn fits(p: &[u8], stride: usize, w: usize, h: usize) -> bool {
    h == 0 || (stride >= w && p.len() >= stride * (h - 1) + w)
}

/// The first `w` bytes of `h` rows of `p`, `from` apart, laid out `to` apart.
fn rows_at(p: &[u8], from: usize, to: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0; to * h];
    for y in 0..h {
        out[y * to..y * to + w].copy_from_slice(&p[y * from..y * from + w]);
    }
    out
}

/// The 8-bit `XR24` word of an `XB30` word (red low): each channel's top 8 bits.
pub(crate) fn row8_from_10(p: u32) -> u32 {
    (((p >> 2) & 0xFF) << 16) | (((p >> 12) & 0xFF) << 8) | ((p >> 22) & 0xFF)
}

fn words_as_bytes(w: &[u32]) -> &[u8] {
    // SAFETY: a u32 slice viewed as bytes; the host is little endian (checked at start).
    unsafe { std::slice::from_raw_parts(w.as_ptr().cast::<u8>(), std::mem::size_of_val(w)) }
}

pub(crate) fn dummy_set() -> Set {
    Set {
        id: 0,
        kind: &kinds::SHARED_MEMORY,
        writable: false,
        exclusive: None,
        slots: vec![],
        viewers: vec![],
        target: 0,
        dead: true,
        wide: false,
    }
}
