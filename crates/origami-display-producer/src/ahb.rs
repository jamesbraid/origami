//! The hardware-buffer kind: RGBA8 buffers the producer fills from the head's
//! reference frame, each sent on a side socket and named by a `REGION`.

use crate::ahb_native::{self as native, Native};
use crate::engine::*;
use crate::kinds::{Failure, Reference};
use crate::lines::Lines;
use origami_display_wire::gpu_buffers::{reason, KindOffer};
use origami_display_wire::wire::{self, GpuRegion, Region};
use std::io;

pub(crate) use native::available;

const MAX_SIDE: u32 = 16_384;
const MAX_BYTES: u64 = 1 << 30;

pub(crate) struct Buffer {
    native: Native,
    width: u32,
    height: u32,
    stride_px: u32,
}

impl Buffer {
    fn new(width: u32, height: u32) -> io::Result<Buffer> {
        if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "dimensions out of range",
            ));
        }
        let (native, stride_px) = Native::allocate(width, height)?;
        let b = Buffer {
            native,
            width,
            height,
            stride_px,
        };
        if stride_px < width || b.size() > MAX_BYTES {
            return Err(io::Error::other("the allocator gave an unusable stride"));
        }
        Ok(b)
    }

    pub(crate) fn stride_bytes(&self) -> u32 {
        self.stride_px * 4
    }

    pub(crate) fn size(&self) -> u64 {
        u64::from(self.stride_px) * u64::from(self.height) * 4
    }

    fn plane(&self) -> GpuRegion {
        GpuRegion {
            fourcc: wire::FOURCC_AB24,
            flags: wire::GPU_WRITTEN,
            modifier: 0,
            offset: 0,
            stride: self.stride_bytes(),
            width: self.width,
            height: self.height,
        }
    }

    /// Copy `lines` of `source` in, converting XRGB or XBGR to RGBA.
    fn write(
        &mut self,
        source: &[u8],
        stride: usize,
        lines: &Lines,
        fourcc: u32,
    ) -> io::Result<u64> {
        let width = self.width as usize * 4;
        let pitch = self.stride_bytes() as usize;
        let base = self.native.lock()?;
        for (start, count) in lines.runs() {
            for y in start as usize..(start + count) as usize {
                let input = &source[y * stride..y * stride + width];
                // SAFETY: the lock covers every row of the one-layer RGBA8 allocation.
                let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * pitch), width) };
                for (out, src) in row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(input.as_chunks::<4>().0)
                {
                    let (r, b) = if fourcc == wire::FOURCC_XR24 {
                        (src[2], src[0])
                    } else {
                        (src[0], src[2])
                    };
                    *out = [r, src[1], b, 255];
                }
            }
        }
        self.native.unlock()?;
        Ok(u64::from(lines.count()) * width as u64)
    }
}

/// What the viewer must be able to sample, and may not ask more of.
pub(crate) fn check(offer: &KindOffer) -> Result<(), Failure> {
    if !offer.fourcc.contains(&wire::FOURCC_AB24) {
        return Err(Failure::new(
            reason::MISMATCH,
            format!(
                "format: the viewer lists {:08x?}, this kind makes {:08x}",
                offer.fourcc,
                wire::FOURCC_AB24
            ),
        ));
    }
    if offer.usage & !native::USAGE != 0 {
        return Err(Failure::new(
            reason::MISMATCH,
            format!(
                "usage: the viewer needs {:#x}, this kind gives {:#x}",
                offer.usage,
                native::USAGE
            ),
        ));
    }
    Ok(())
}

/// Open the side socket the buffers' handles travel on, once per connection.
#[cfg(unix)]
pub(crate) fn prepare(e: &mut Engine, vi: usize) -> Result<(), Failure> {
    use crate::plat::Grant;
    use origami_display_wire::gpu_buffers::side_socket;
    use origami_display_wire::sys::UnixStream;
    use std::sync::Arc;
    use std::time::Duration;
    if e.faults.carriage() {
        return Err(Failure::new(
            reason::CARRIAGE,
            "side socket: injected failure",
        ));
    }
    let Some(index) = e.viewers[vi].gpu.as_ref().map(|g| g.index) else {
        return Err(Failure::new(
            reason::CARRIAGE,
            "the viewer offered no extension",
        ));
    };
    if e.viewers[vi].side.is_some() {
        return Ok(());
    }
    let (side, peer) = UnixStream::pair()
        .and_then(|(side, peer)| {
            side.set_write_timeout(Some(Duration::from_millis(250)))?;
            Ok((side, peer))
        })
        .map_err(|why| Failure::new(reason::CARRIAGE, format!("side socket: {why}")))?;
    let grant = Grant {
        handle: Arc::new(peer.into()),
        writable: false,
        same_access: false,
    };
    e.viewers[vi].side = Some((side, grant.handle.clone()));
    e.queue(vi, side_socket(index), Some(grant), Tag::Plain);
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn prepare(_: &mut Engine, _: usize) -> Result<(), Failure> {
    Err(Failure::new(
        reason::CARRIAGE,
        "side socket: not supported on this host",
    ))
}

pub(crate) fn make(
    e: &mut Engine,
    head: u32,
    _set: u32,
    _size: u64,
    _writable: bool,
) -> Result<Slot, Failure> {
    let (w, h) = (e.heads[head as usize].w, e.heads[head as usize].h);
    let describe = |why: &dyn std::fmt::Display| {
        Failure::new(
            reason::ALLOCATE,
            format!("{w}x{h} RGBA8, usage {:#x}: {why}", native::USAGE),
        )
    };
    if e.faults.allocate() {
        return Err(describe(&"injected failure"));
    }
    let buffer = Buffer::new(w, h).map_err(|why| describe(&why))?;
    if buffer.size() > e.cfg.max_head_bytes {
        return Err(describe(&"over max-head-bytes"));
    }
    let region = e.alloc_region();
    Ok(Slot {
        region,
        pixels: PixelStorage::Ahb(buffer),
        stale: Lines::full(h),
        lent: 0,
        retired: false,
    })
}

pub(crate) fn fill(
    pixels: &mut PixelStorage,
    stale: &Lines,
    reference: &Reference,
) -> Result<u64, Failure> {
    let PixelStorage::Ahb(buffer) = pixels else {
        return Err(Failure::new(reason::FILL, "not a hardware-buffer slot"));
    };
    buffer
        .write(reference.pixels, reference.stride, stale, reference.fourcc)
        .map_err(|why| Failure::new(reason::FILL, format!("lock for write: {why}")))
}

pub(crate) fn carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) -> Result<(), Failure> {
    let slot = &set.slots[ix];
    let PixelStorage::Ahb(buffer) = &slot.pixels else {
        return Err(Failure::new(reason::CARRIAGE, "not a hardware-buffer slot"));
    };
    if e.faults.carriage() {
        return Err(Failure::new(reason::CARRIAGE, "handle: injected failure"));
    }
    let Some((side, _)) = e.viewers[vi].side.as_ref() else {
        return Err(Failure::new(reason::CARRIAGE, "no side socket"));
    };
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&wire::AHB_MAGIC.to_le_bytes());
    header[4..].copy_from_slice(&slot.region.to_le_bytes());
    origami_display_wire::transport::send_all(side, &header, None)
        .and_then(|()| buffer.native.send_handle(side))
        .map_err(|why| Failure::new(reason::CARRIAGE, format!("side socket: {why}")))?;
    let region = Region {
        id: slot.region,
        kind: wire::KIND_SLOT,
        storage: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
        access: wire::ACCESS_READ,
        size: buffer.size(),
        payload: buffer.plane().encode(),
    };
    e.viewers[vi].announced.insert(slot.region);
    e.queue(vi, region.encode(), None, Tag::Region(slot.region));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_display_wire::gpu_buffers as gb;

    #[test]
    fn a_viewer_that_wants_more_than_the_buffer_gives_is_a_mismatch_naming_the_field() {
        let mut offer = KindOffer::new(gb::KIND_AHB, &[wire::FOURCC_AB24]);
        offer.usage = 1 << 8;
        assert!(check(&offer).is_ok());
        offer.usage |= 1 << 40;
        assert!(check(&offer).unwrap_err().text.starts_with("usage"));
        offer.usage = 0;
        offer.fourcc = vec![wire::FOURCC_XR24];
        let why = check(&offer).unwrap_err();
        assert_eq!(why.reason, reason::MISMATCH);
        assert!(why.text.starts_with("format"));
    }

    #[test]
    fn a_stride_that_differs_from_the_width_is_filled_row_by_row() {
        let (w, h) = (5u32, 3u32);
        let mut b = Buffer::new(w, h).unwrap();
        assert!(b.stride_bytes() >= w * 4);
        let stride = 256usize;
        let src: Vec<u8> = (0..stride * h as usize).map(|i| (i % 251) as u8).collect();
        let n = b
            .write(&src, stride, &Lines::full(h), wire::FOURCC_XR24)
            .unwrap();
        assert_eq!(n, u64::from(h) * u64::from(w) * 4);
        let base = b.native.lock().unwrap();
        let pitch = b.stride_bytes() as usize;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let s = &src[y * stride + x * 4..][..4];
                // SAFETY: inside the locked buffer.
                let got = unsafe { std::slice::from_raw_parts(base.add(y * pitch + x * 4), 4) };
                assert_eq!(got, [s[2], s[1], s[0], 255], "pixel {x},{y}");
            }
        }
        b.native.unlock().unwrap();
    }
}
