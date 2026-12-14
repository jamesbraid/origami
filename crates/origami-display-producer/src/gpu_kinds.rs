//! The kinds whose pixels the board's GPU draws: a Linux dma-buf, a Windows D3D12 shared buffer
//! with its fence, and a macOS IOSurface. The host makes each image; these only check what a viewer
//! listed, negotiate the adapter and carry each handle the way its platform shares it.

use crate::board::{self, Image};
use crate::engine::*;
use crate::kinds::{Failure, Kind, Reference, Source};
use crate::lines::Lines;
use origami_display_wire::gpu_buffers::{reason, KindOffer};
use origami_display_wire::wire::{self, Region};

fn fill(_: &mut PixelStorage, _: &Lines, _: &Reference) -> Result<u64, Failure> {
    // The board composes into the image; nothing is copied from the reference frame.
    Ok(0)
}

fn xr24(offer: &KindOffer) -> Result<(), Failure> {
    if offer.fourcc.contains(&wire::FOURCC_XR24) {
        return Ok(());
    }
    Err(Failure::new(
        reason::MISMATCH,
        format!(
            "format: the viewer lists {:08x?}, this kind makes {:08x}",
            offer.fourcc,
            wire::FOURCC_XR24
        ),
    ))
}

fn adapter_mismatch(field: &str, theirs: &[u8], ours: &[u8]) -> Failure {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    Failure::new(
        reason::MISMATCH,
        format!(
            "adapter: the viewer's {field} {} is not this producer's {}",
            hex(theirs),
            hex(ours)
        ),
    )
}

/// A viewer names an adapter and the producer has not said its own, so they cannot be matched.
fn adapter_unknown(field: &str, theirs: &[u8]) -> Failure {
    let hex: String = theirs.iter().map(|x| format!("{x:02x}")).collect();
    Failure::new(
        reason::MISMATCH,
        format!("adapter: the viewer's {field} {hex} cannot be matched, this producer has not named its adapter"),
    )
}

/// The image of the slot, or the failure of a slot of another kind.
fn image(set: &Set, ix: usize) -> Result<&Image, Failure> {
    match &set.slots[ix].pixels {
        PixelStorage::Board(i) => Ok(i),
        _ => Err(Failure::new(reason::CARRIAGE, "not a board-GPU slot")),
    }
}

// --- dma-buf ---

pub(crate) static DMABUF: Kind = Kind {
    class: wire::STORAGE_DMABUF,
    source: Source::BoardGpu,
    available: |_| {
        if cfg!(target_os = "linux") {
            Ok(())
        } else {
            Err("dma-buf slots need a Linux host".into())
        }
    },
    check: |offer| {
        xr24(offer)?;
        if !offer.modifier.is_empty() && !offer.modifier.contains(&0) {
            return Err(Failure::new(
                reason::MISMATCH,
                format!(
                    "modifier: the viewer lists {:x?}, this kind makes linear (0)",
                    offer.modifier
                ),
            ));
        }
        Ok(())
    },
    negotiate: |e, _, offer| match e.gpu_adapter().copied() {
        Some(a) if offer.adapter != a.uuids() => Err(adapter_mismatch(
            "device and driver UUIDs",
            &offer.adapter,
            &a.uuids(),
        )),
        Some(a) => Ok(a.uuids().to_vec()),
        // Neither side names an adapter: lend as version 1 did.
        None if offer.adapter == [0; 32] => Ok(vec![]),
        None => Err(adapter_unknown("device and driver UUIDs", &offer.adapter)),
    },
    prepare: |_, _| Ok(()),
    make: |e, head, _, _, _| board::make(&DMABUF, e, head),
    fill,
    carry: dmabuf_carry,
};

#[cfg(unix)]
fn dmabuf_carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) -> Result<(), Failure> {
    use crate::plat::Grant;
    let img = image(set, ix)?;
    if e.faults.carriage() {
        return Err(Failure::new(reason::CARRIAGE, "handle: injected failure"));
    }
    let fd = img
        .fd()
        .ok_or_else(|| Failure::new(reason::CARRIAGE, "the image has no descriptor"))?;
    let region = Region {
        id: img.id(),
        kind: wire::KIND_SLOT,
        storage: wire::STORAGE_DMABUF,
        access: wire::ACCESS_READ,
        size: img.size(),
        payload: img.plane().encode(),
    };
    let grant = Grant {
        handle: fd.clone(),
        writable: false,
        same_access: true,
    };
    e.viewers[vi].announced.insert(img.id());
    e.queue(
        vi,
        region.encode(),
        Some(grant),
        Tag::Region(set.slots[ix].region),
    );
    Ok(())
}

#[cfg(not(unix))]
fn dmabuf_carry(_: &mut Engine, _: usize, _: &Set, _: usize) -> Result<(), Failure> {
    Err(Failure::new(reason::CARRIAGE, "dma-buf: not on this host"))
}

// --- D3D12 ---

pub(crate) static D3D12: Kind = Kind {
    class: wire::STORAGE_WIN32,
    source: Source::BoardGpu,
    available: |_| {
        if cfg!(windows) {
            Ok(())
        } else {
            Err("D3D12 slots need a Windows host".into())
        }
    },
    check: xr24,
    negotiate: |e, _, offer| match e.gpu_adapter().copied() {
        Some(a) if offer.adapter[..8] != a.luid.to_le_bytes() => Err(adapter_mismatch(
            "LUID",
            &offer.adapter[..8],
            &a.luid.to_le_bytes(),
        )),
        Some(a) => Ok(a.luid_id().to_vec()),
        None if offer.adapter[..8] == [0; 8] => Ok(vec![]),
        None => Err(adapter_unknown("LUID", &offer.adapter[..8])),
    },
    prepare: |_, _| Ok(()),
    make: |e, head, _, _, _| board::make(&D3D12, e, head),
    fill,
    carry: d3d12_carry,
};

/// The slot's fence goes first, as a region of its own the slot's names, so the viewer has it
/// when the slot arrives.
#[cfg(windows)]
fn d3d12_carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) -> Result<(), Failure> {
    use crate::plat::Grant;
    use origami_display_wire::wire::Win32Region;
    let img = image(set, ix)?;
    if e.faults.carriage() {
        return Err(Failure::new(reason::CARRIAGE, "handle: injected failure"));
    }
    let (buffer, fence, luid) = img
        .win32()
        .ok_or_else(|| Failure::new(reason::CARRIAGE, "the image has no handle"))?;
    let share = |h: &std::sync::Arc<origami_display_wire::sys::Passed>| Grant {
        handle: h.clone(),
        writable: false,
        same_access: true,
    };
    let mut fence_region = 0;
    if let Some((id, handle)) = fence {
        fence_region = *id;
        if !e.viewers[vi].announced.contains(id) {
            let r = Region {
                id: *id,
                kind: wire::KIND_FENCE,
                storage: wire::STORAGE_WIN32,
                access: wire::ACCESS_READ | wire::ACCESS_WRITE,
                size: 0,
                payload: vec![],
            };
            e.viewers[vi].announced.insert(*id);
            e.queue(vi, r.encode(), Some(share(handle)), Tag::Plain);
        }
    }
    let (fourcc, stride, width, height) = {
        let p = img.plane();
        (p.fourcc, p.stride, p.width, p.height)
    };
    let plane = Win32Region {
        fourcc,
        flags: wire::GPU_WRITTEN,
        adapter_luid: luid,
        fence_region,
        stride,
        width,
        height,
    };
    let region = Region {
        id: img.id(),
        kind: wire::KIND_SLOT,
        storage: wire::STORAGE_WIN32,
        access: wire::ACCESS_READ,
        size: img.size(),
        payload: plane.encode(),
    };
    e.viewers[vi].announced.insert(img.id());
    e.queue(
        vi,
        region.encode(),
        Some(share(buffer)),
        Tag::Region(img.id()),
    );
    Ok(())
}

#[cfg(not(windows))]
fn d3d12_carry(_: &mut Engine, _: usize, _: &Set, _: usize) -> Result<(), Failure> {
    Err(Failure::new(reason::CARRIAGE, "D3D12: not on this host"))
}

// --- IOSurface ---

pub(crate) static IOSURFACE: Kind = Kind {
    class: wire::STORAGE_IOSURFACE,
    source: Source::BoardGpu,
    available: |_| {
        if cfg!(target_os = "macos") {
            Ok(())
        } else {
            Err("IOSurface slots need a macOS host".into())
        }
    },
    check: xr24,
    negotiate: iosurface_negotiate,
    prepare: |_, _| Ok(()),
    make: |e, head, _, _, _| board::make(&IOSURFACE, e, head),
    fill,
    carry: iosurface_carry,
};

/// The accept payload of `macos.iosurface`: the allocator (2), a token the viewer proves its
/// registration with, and the service name it registers at.
#[cfg(target_os = "macos")]
pub(crate) fn mach_accept(service: &str, token: u64) -> Vec<u8> {
    let mut p = vec![0u8; 80];
    p[0..4].copy_from_slice(&2u32.to_le_bytes());
    p[8..16].copy_from_slice(&token.to_le_bytes());
    let name = service.as_bytes();
    let n = name.len().min(crate::mach::SERVICE_BYTES - 1);
    p[16..16 + n].copy_from_slice(&name[..n]);
    p
}

#[cfg(target_os = "macos")]
fn iosurface_negotiate(e: &mut Engine, vi: usize, _: &KindOffer) -> Result<Vec<u8>, Failure> {
    let conn = e.viewers[vi].conn;
    let waker = e.waker.clone();
    let (service, token) = e
        .board
        .mach
        .accept(conn, &waker)
        .map_err(|why| Failure::new(reason::CARRIAGE, format!("Mach service: {why}")))?;
    Ok(mach_accept(&service, token))
}

#[cfg(not(target_os = "macos"))]
fn iosurface_negotiate(_: &mut Engine, _: usize, _: &KindOffer) -> Result<Vec<u8>, Failure> {
    Ok(vec![])
}

#[cfg(target_os = "macos")]
fn iosurface_carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) -> Result<(), Failure> {
    let img = image(set, ix)?;
    if e.faults.carriage() {
        return Err(Failure::new(reason::CARRIAGE, "handle: injected failure"));
    }
    let port = img
        .mach()
        .ok_or_else(|| Failure::new(reason::CARRIAGE, "the image has no port"))?
        .try_clone()
        .map_err(|why| Failure::new(reason::CARRIAGE, format!("Mach port: {why}")))?;
    let region = Region {
        id: img.id(),
        kind: wire::KIND_SLOT,
        storage: wire::STORAGE_IOSURFACE,
        access: wire::ACCESS_READ,
        size: img.size(),
        payload: img.plane().encode(),
    };
    e.viewers[vi].announced.insert(img.id());
    e.queue(vi, region.encode(), None, Tag::Region(img.id()));
    let conn = e.viewers[vi].conn;
    e.board
        .mach
        .queue_slot(conn, img.id(), port)
        .map_err(|why| Failure::new(reason::CARRIAGE, format!("Mach: {why}")))
}

#[cfg(not(target_os = "macos"))]
fn iosurface_carry(_: &mut Engine, _: usize, _: &Set, _: usize) -> Result<(), Failure> {
    Err(Failure::new(
        reason::CARRIAGE,
        "IOSurface: not on this host",
    ))
}
