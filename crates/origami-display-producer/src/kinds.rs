//! The kinds of storage a producer lends. Each kind registers how to make a
//! slot, fill it from the head's reference frame and carry it to a viewer, and
//! says where its pixels come from. Policy picks a kind; it never names one.

use crate::engine::*;
use crate::lines::Lines;
use crate::storage;
use origami_display_wire::wire;
use std::io;

/// Where a kind's pixels come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The board's GPU draws them. No such kind is registered yet.
    #[allow(dead_code)]
    BoardGpu,
    /// The producer copies them from the head's reference frame.
    CpuFrame,
}

/// The head's reference frame, which a CPU-filled slot is written from.
pub(crate) struct Reference<'a> {
    pub pixels: &'a [u8],
    pub stride: usize,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fourcc: u32,
}

pub(crate) struct Kind {
    /// The storage class number the wire gives the kind.
    pub class: u32,
    /// Read by the start-point choice, which is not built yet.
    #[allow(dead_code)]
    pub source: Source,
    /// A slot for the head's set, or `None` when none can be made.
    pub make: fn(&mut Engine, head: u32, set: u32, size: u64, writable: bool) -> Option<Slot>,
    /// Write the slot's stale lines from `frame`; returns the bytes copied.
    pub fill: fn(&mut PixelStorage, &Lines, &Reference) -> io::Result<u64>,
    /// Tell viewer `vi` about slot `ix` of `set`, with whatever carries its handle.
    pub carry: fn(&mut Engine, vi: usize, set: &Set, ix: usize),
}

pub(crate) static SHARED_MEMORY: Kind = Kind {
    class: wire::STORAGE_SHM,
    source: Source::CpuFrame,
    make: shm_make,
    fill: shm_fill,
    carry: shm_carry,
};

#[cfg(target_os = "android")]
pub(crate) static HARDWARE_BUFFER: Kind = Kind {
    class: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
    source: Source::CpuFrame,
    make: crate::android::make,
    fill: crate::android::fill,
    carry: crate::android::carry,
};

/// Every kind this build can make, shared memory first.
#[allow(dead_code)]
pub(crate) static KINDS: &[&Kind] = &[
    &SHARED_MEMORY,
    #[cfg(target_os = "android")]
    &HARDWARE_BUFFER,
];

fn shm_make(e: &mut Engine, head: u32, _set: u32, size: u64, writable: bool) -> Option<Slot> {
    let pixels = PixelStorage::Shm(storage::create(size, writable).ok()?);
    let region = e.alloc_region();
    Some(Slot {
        region,
        pixels,
        stale: Lines::full(e.heads[head as usize].h),
        lent: 0,
        retired: false,
    })
}

fn shm_fill(pixels: &mut PixelStorage, stale: &Lines, frame: &Reference) -> io::Result<u64> {
    let shm = pixels
        .shm()
        .ok_or_else(|| io::Error::other("not a shared-memory slot"))?;
    let mut copied = 0;
    for (y0, count) in stale.runs() {
        let (off, len) = (y0 as usize * frame.stride, count as usize * frame.stride);
        shm.map.copy_in(off, &frame.pixels[off..off + len]);
        copied += len as u64;
    }
    Ok(copied)
}

fn shm_carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) {
    let s = &set.slots[ix];
    let Some(shm) = s.pixels.shm() else { return };
    let access = wire::ACCESS_READ | if set.writable { wire::ACCESS_WRITE } else { 0 };
    let r = wire::Region {
        id: s.region,
        kind: wire::KIND_SLOT,
        storage: SHARED_MEMORY.class,
        access,
        size: shm.size,
        payload: vec![],
    };
    e.viewers[vi].announced.insert(s.region);
    e.queue(vi, r.encode(), Some(shm.grant()), Tag::Region(s.region));
}

impl PixelStorage {
    fn shm(&self) -> Option<&storage::Shm> {
        match self {
            Self::Shm(shm) => Some(shm),
            #[cfg(target_os = "android")]
            _ => None,
        }
    }

    pub(crate) fn kind(&self) -> &'static Kind {
        match self {
            Self::Shm(_) => &SHARED_MEMORY,
            #[cfg(target_os = "android")]
            Self::Android(_) => &HARDWARE_BUFFER,
        }
    }
}

impl Engine {
    /// The kind a new slot of `set` takes. Android viewers get hardware
    /// buffers and everyone else shared memory; this is the one place that says so.
    pub(crate) fn kind_for_set(&self, _head: u32, _set: u32) -> &'static Kind {
        #[cfg(target_os = "android")]
        if crate::android::owner(self, _head, _set).is_some() {
            return &HARDWARE_BUFFER;
        }
        &SHARED_MEMORY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, HeadSpec, Host, Producer};

    struct NoHost;
    impl Host for NoHost {}

    fn engine() -> Engine {
        let mut e = Engine::new(
            Config::default(),
            Box::new(NoHost),
            Producer::waker().unwrap(),
        )
        .unwrap();
        e.add_head(HeadSpec {
            width: 64,
            height: 8,
            ..Default::default()
        })
        .unwrap();
        e
    }

    #[test]
    fn the_table_has_one_entry_per_class_and_shared_memory_first() {
        assert_eq!(KINDS[0].class, wire::STORAGE_SHM);
        assert_eq!(KINDS[0].source, Source::CpuFrame);
        let mut classes: Vec<u32> = KINDS.iter().map(|k| k.class).collect();
        classes.sort_unstable();
        classes.dedup();
        assert_eq!(classes.len(), KINDS.len());
    }

    #[test]
    fn a_slot_made_and_filled_through_its_kind_holds_the_stale_lines() {
        let mut e = engine();
        let (stride, h) = (e.heads[0].stride as usize, e.heads[0].h);
        let size = 65_536;
        let kind = e.kind_for_set(0, 1);
        assert_eq!(kind.class, wire::STORAGE_SHM);
        let mut slot = (kind.make)(&mut e, 0, 1, size, false).unwrap();
        assert!(slot.stale.count() == h);
        assert_eq!(slot.pixels.kind().class, kind.class);
        let frame: Vec<u8> = (0..stride * h as usize).map(|i| i as u8 | 1).collect();
        let mut stale = Lines::new(h);
        stale.set(2);
        stale.set(3);
        let copied = (slot.pixels.kind().fill)(
            &mut slot.pixels,
            &stale,
            &Reference {
                pixels: &frame,
                stride,
                fourcc: wire::FOURCC_XR24,
            },
        )
        .unwrap();
        assert_eq!(copied, 2 * stride as u64);
        let shm = slot.pixels.shm().unwrap();
        let mut got = vec![0; stride * h as usize];
        shm.map.copy_out(0, &mut got);
        assert_eq!(got[2 * stride..4 * stride], frame[2 * stride..4 * stride]);
        assert!(got[..2 * stride].iter().all(|&b| b == 0));
        assert!(got[4 * stride..].iter().all(|&b| b == 0));
    }
}
