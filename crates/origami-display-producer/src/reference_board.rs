//! A board for the reference producer and the tests: images that are shared memory sent as dma-bufs,
//! which a viewer can map and read, composed from a source's rows. No GPU is involved.

#[cfg(unix)]
use crate::board::GpuHandle;
use crate::board::{Completer, GpuImage};
#[cfg(unix)]
use origami_display_wire::wire;
use std::collections::HashMap;

#[cfg(unix)]
struct Image {
    shm: crate::storage::Shm,
    width: u32,
    height: u32,
    stride: u32,
}

/// The board a test host stands on.
#[derive(Default)]
pub struct FakeBoard {
    #[cfg(unix)]
    images: HashMap<u32, Image>,
    #[cfg(not(unix))]
    images: HashMap<u32, ()>,
    completer: Option<Completer>,
    /// Composes wait here until `release` while this is set.
    pub hold: bool,
    held: Vec<u64>,
    /// Images made and composes begun, for tests to count.
    pub made: u32,
    pub composed: u32,
}

impl FakeBoard {
    pub fn set_completer(&mut self, c: Completer) {
        self.completer = Some(c);
    }

    pub fn image_new(&mut self, id: u32, kind: u32, w: u32, h: u32) -> Result<GpuImage, String> {
        #[cfg(unix)]
        {
            if kind != wire::STORAGE_DMABUF {
                return Err(format!("the test board makes dma-bufs, not kind {kind}"));
            }
            let stride = (w * 4).div_ceil(256) * 256;
            let size = (u64::from(stride) * u64::from(h)).div_ceil(65_536).max(1) * 65_536;
            let shm = crate::storage::create(size, false).map_err(|e| e.to_string())?;
            let fd = shm.fd.try_clone().map_err(|e| e.to_string())?;
            self.images.insert(
                id,
                Image {
                    shm,
                    width: w,
                    height: h,
                    stride,
                },
            );
            self.made += 1;
            Ok(GpuImage {
                handle: GpuHandle::DmaBuf(fd),
                width: w,
                height: h,
                stride,
                fourcc: wire::FOURCC_XR24,
                modifier: 0,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (id, kind, w, h);
            Err("the test board needs a POSIX host".into())
        }
    }

    pub fn image_free(&mut self, id: u32) {
        self.images.remove(&id);
    }

    /// Write `row(y, ..)` for each line into image `id`, then finish compose `token`.
    pub fn compose(&mut self, id: u32, token: u64, mut row: impl FnMut(u32, &mut [u32])) -> bool {
        #[cfg(unix)]
        {
            let Some(img) = self.images.get(&id) else {
                return false;
            };
            let mut words = vec![0u32; img.width as usize];
            for y in 0..img.height {
                row(y, &mut words);
                let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
                img.shm
                    .map
                    .copy_in(y as usize * img.stride as usize, &bytes);
            }
            self.composed += 1;
            if self.hold {
                self.held.push(token);
            } else if let Some(c) = &self.completer {
                c.done(token, true, "");
            }
            true
        }
        #[cfg(not(unix))]
        {
            let _ = (id, token, &mut row);
            false
        }
    }

    /// End the composes that were held as refused.
    pub fn release_refused(&mut self, why: &str) {
        if let Some(c) = &self.completer {
            for token in self.held.drain(..) {
                c.refused(token, why);
            }
        }
    }

    /// End the composes that were held.
    pub fn release(&mut self, ok: bool, why: &str) {
        if let Some(c) = &self.completer {
            for token in self.held.drain(..) {
                c.done(token, ok, why);
            }
        }
    }
}
