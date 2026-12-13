//! The kinds of storage a producer lends. Each kind registers how to make a
//! slot, fill it from the head's reference frame and carry it to a viewer, and
//! says where its pixels come from. Policy picks a kind; it never names one.

use crate::engine::*;
use crate::lines::Lines;
use crate::storage;
use origami_display_wire::gpu_buffers::{self as gb, reason, KindOffer};
use origami_display_wire::wire;

/// Where a kind's pixels come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The board's GPU draws them into images the host makes.
    BoardGpu,
    /// The producer copies them from the head's reference frame.
    CpuFrame,
}

/// Why a kind could not be lent, as the contract's reason code and text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub reason: u32,
    pub text: String,
}

impl Failure {
    pub fn new(reason: u32, text: impl Into<String>) -> Failure {
        Failure {
            reason,
            text: text.into(),
        }
    }
}

/// The head's reference frame, which a CPU-filled slot is written from.
pub(crate) struct Reference<'a> {
    pub pixels: &'a [u8],
    pub stride: usize,
    pub fourcc: u32,
}

pub(crate) struct Kind {
    /// The storage class number the wire gives the kind.
    pub class: u32,
    pub source: Source,
    /// Whether this configuration can make the kind at all.
    pub available: fn(&Config) -> Result<(), String>,
    /// Match what the viewer described against what the kind makes.
    pub check: fn(&KindOffer) -> Result<(), Failure>,
    /// Once per connection, at the accept: whether this viewer's adapter fits, and what the kind
    /// needs to travel (the adapter id, or the Mach service).
    pub negotiate: fn(&mut Engine, vi: usize, &KindOffer) -> Result<Vec<u8>, Failure>,
    /// Once per connection, before its first slot: whatever carries handles.
    pub prepare: fn(&mut Engine, vi: usize) -> Result<(), Failure>,
    /// A slot for the head's set.
    pub make:
        fn(&mut Engine, head: u32, set: u32, size: u64, writable: bool) -> Result<Slot, Failure>,
    /// Write the slot's stale lines from `frame`; returns the bytes copied.
    pub fill: fn(&mut PixelStorage, &Lines, &Reference) -> Result<u64, Failure>,
    /// Tell viewer `vi` about slot `ix` of `set`, with whatever carries its handle.
    pub carry: fn(&mut Engine, vi: usize, set: &Set, ix: usize) -> Result<(), Failure>,
}

impl Kind {
    pub fn name(&self) -> &'static str {
        gb::kind_name(self.class)
    }

    /// Whether slots of this kind are a GPU path.
    pub fn is_gpu(&self) -> bool {
        self.class != wire::STORAGE_SHM
    }
}

pub(crate) static SHARED_MEMORY: Kind = Kind {
    class: wire::STORAGE_SHM,
    source: Source::CpuFrame,
    available: |_| Ok(()),
    check: |_| Ok(()),
    negotiate: |_, _, _| Ok(vec![]),
    prepare: |_, _| Ok(()),
    make: shm_make,
    fill: shm_fill,
    carry: shm_carry,
};

pub(crate) static HARDWARE_BUFFER: Kind = Kind {
    class: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
    source: Source::CpuFrame,
    available: crate::ahb::available,
    check: crate::ahb::check,
    negotiate: |_, _, _| Ok(vec![]),
    prepare: crate::ahb::prepare,
    make: crate::ahb::make,
    fill: crate::ahb::fill,
    carry: crate::ahb::carry,
};

/// Every kind this build can make, shared memory first.
pub(crate) static KINDS: &[&Kind] = &[
    &SHARED_MEMORY,
    &HARDWARE_BUFFER,
    &crate::gpu_kinds::DMABUF,
    &crate::gpu_kinds::D3D12,
    &crate::gpu_kinds::IOSURFACE,
];

pub(crate) fn find(class: u32) -> Option<&'static Kind> {
    KINDS.iter().copied().find(|k| k.class == class)
}

fn shm_make(
    e: &mut Engine,
    head: u32,
    _set: u32,
    size: u64,
    writable: bool,
) -> Result<Slot, Failure> {
    let shm = storage::create(size, writable)
        .map_err(|why| Failure::new(reason::ALLOCATE, format!("shared memory: {why}")))?;
    let region = e.alloc_region();
    Ok(Slot {
        region,
        pixels: PixelStorage::Shm(shm),
        stale: Lines::full(e.heads[head as usize].h),
        lent: 0,
        retired: false,
    })
}

fn shm_fill(pixels: &mut PixelStorage, stale: &Lines, frame: &Reference) -> Result<u64, Failure> {
    let PixelStorage::Shm(shm) = pixels else {
        return Err(Failure::new(reason::FILL, "not a shared-memory slot"));
    };
    let mut copied = 0;
    for (y0, count) in stale.runs() {
        let (off, len) = (y0 as usize * frame.stride, count as usize * frame.stride);
        shm.map.copy_in(off, &frame.pixels[off..off + len]);
        copied += len as u64;
    }
    Ok(copied)
}

fn shm_carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) -> Result<(), Failure> {
    let s = &set.slots[ix];
    let PixelStorage::Shm(shm) = &s.pixels else {
        return Err(Failure::new(reason::CARRIAGE, "not a shared-memory slot"));
    };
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
    Ok(())
}

impl PixelStorage {
    pub(crate) fn kind(&self) -> &'static Kind {
        match self {
            Self::Shm(_) => &SHARED_MEMORY,
            Self::Ahb(_) => &HARDWARE_BUFFER,
            Self::Board(image) => image.kind,
        }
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
        assert!(find(wire::STORAGE_ANDROID_HARDWARE_BUFFER).is_some());
        for class in [
            wire::STORAGE_DMABUF,
            wire::STORAGE_WIN32,
            wire::STORAGE_IOSURFACE,
        ] {
            assert_eq!(find(class).map(|k| k.source), Some(Source::BoardGpu));
        }
        assert!(find(3).is_none());
    }

    #[test]
    fn a_slot_made_and_filled_through_its_kind_holds_the_stale_lines() {
        let mut e = engine();
        let (w, h) = (64usize, 8u32);
        let stride = w * 4;
        let size = 65_536;
        let kind = &SHARED_MEMORY;
        let mut slot = (kind.make)(&mut e, 0, 1, size, false).unwrap();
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
        let PixelStorage::Shm(shm) = &slot.pixels else {
            panic!("not shared memory");
        };
        let mut got = vec![0; stride * h as usize];
        shm.map.copy_out(0, &mut got);
        assert_eq!(got[2 * stride..4 * stride], frame[2 * stride..4 * stride]);
        assert!(got[..2 * stride].iter().all(|&b| b == 0));
        assert!(got[4 * stride..].iter().all(|&b| b == 0));
    }
}
