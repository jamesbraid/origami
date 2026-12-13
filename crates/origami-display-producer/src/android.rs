use crate::android_protocol::{self, Message};
use crate::engine::{Engine, PixelStorage, Set, Slot, Tag};
use crate::handle::AhbBuffer;
use crate::lines::Lines;
use crate::plat::Grant;
use origami_display_wire::sys::UnixStream;
use origami_display_wire::wire::{self, Accept, Hello, Out, Region};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::ptr;
use std::sync::Arc;
use std::time::Duration;

const CPU_WRITE_OFTEN: u64 = 3 << 4;
const GPU_SAMPLED_IMAGE: u64 = 1 << 8;
const RGBA8: u32 = 1;
const MAX_BYTES: u64 = 1 << 30;

#[repr(C)]
#[derive(Default)]
struct Desc {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    rfu0: u32,
    rfu1: u64,
}

#[link(name = "android")]
extern "C" {
    fn AHardwareBuffer_allocate(desc: *const Desc, out: *mut *mut c_void) -> libc::c_int;
    fn AHardwareBuffer_describe(buffer: *const c_void, desc: *mut Desc);
    fn AHardwareBuffer_release(buffer: *mut c_void);
    fn AHardwareBuffer_sendHandleToUnixSocket(
        buffer: *const c_void,
        fd: libc::c_int,
    ) -> libc::c_int;
    fn AHardwareBuffer_lock(
        buffer: *mut c_void,
        usage: u64,
        fence: libc::c_int,
        rect: *const c_void,
        address: *mut *mut c_void,
    ) -> libc::c_int;
    fn AHardwareBuffer_unlock(buffer: *mut c_void, fence: *mut libc::c_int) -> libc::c_int;
}

pub(crate) struct Buffer {
    ahb: AhbBuffer,
    desc: Desc,
    pub(crate) ready: bool,
}

unsafe fn release_buffer(buffer: *mut c_void) {
    // SAFETY: the caller owns one reference to `buffer`.
    unsafe { AHardwareBuffer_release(buffer) }
}

fn ndk(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result.saturating_abs()))
    }
}

impl Buffer {
    pub(crate) fn new(width: u32, height: u32) -> io::Result<Self> {
        if !(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || u64::from(width) * u64::from(height) * 4 > MAX_BYTES
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Android pixel dimensions",
            ));
        }
        let mut desc = Desc {
            width,
            height,
            layers: 1,
            format: RGBA8,
            usage: CPU_WRITE_OFTEN | GPU_SAMPLED_IMAGE,
            ..Desc::default()
        };
        let mut ptr = ptr::null_mut();
        // SAFETY: the C descriptor and out pointer have the NDK layout.
        ndk(unsafe { AHardwareBuffer_allocate(&desc, &mut ptr) })?;
        // SAFETY: the allocation call gave us one reference to a live buffer.
        let ahb = unsafe { AhbBuffer::from_raw_with(ptr, release_buffer) }?;
        // SAFETY: the buffer is live and desc is writable for the descriptor.
        unsafe { AHardwareBuffer_describe(ahb.as_ptr(), &mut desc) };
        let buffer = Self {
            ahb,
            desc,
            ready: false,
        };
        if buffer.desc.width != width
            || buffer.desc.height != height
            || buffer.desc.layers != 1
            || buffer.desc.format != RGBA8
            || buffer.desc.stride < width
            || buffer.size() > MAX_BYTES
        {
            return Err(io::Error::other("invalid Android buffer stride"));
        }
        Ok(buffer)
    }

    pub(crate) fn stride_bytes(&self) -> u32 {
        self.desc.stride * 4
    }

    pub(crate) fn size(&self) -> u64 {
        u64::from(self.desc.stride) * u64::from(self.desc.height) * 4
    }

    fn region(&self, generation: u64, id: u32) -> Region {
        let mut payload = Vec::with_capacity(32);
        for v in [
            1,
            self.desc.width,
            self.desc.height,
            RGBA8,
            self.desc.stride,
            0,
        ] {
            payload.extend(v.to_le_bytes());
        }
        payload.extend(generation.to_le_bytes());
        Region {
            id,
            kind: wire::KIND_SLOT,
            storage: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
            access: wire::ACCESS_READ,
            size: self.size(),
            payload,
        }
    }

    pub(crate) fn write(
        &mut self,
        source: &[u8],
        stride: usize,
        lines: &Lines,
        fourcc: u32,
    ) -> io::Result<u64> {
        let mut address = ptr::null_mut();
        // SAFETY: the acknowledged slot has no outstanding GPU read or CPU lock.
        ndk(unsafe {
            AHardwareBuffer_lock(
                self.ahb.as_ptr(),
                CPU_WRITE_OFTEN,
                -1,
                ptr::null(),
                &mut address,
            )
        })?;
        let width = self.desc.width as usize * 4;
        let pitch = self.desc.stride as usize * 4;
        if !address.is_null() {
            for (start, count) in lines.runs() {
                for y in start as usize..(start + count) as usize {
                    let input = &source[y * stride..y * stride + width];
                    for (x, src) in input.as_chunks::<4>().0.iter().enumerate() {
                        let (r, b) = if fourcc == wire::FOURCC_XR24 {
                            (src[2], src[0])
                        } else {
                            (src[0], src[2])
                        };
                        let pixel = [r, src[1], b, 255];
                        // SAFETY: the CPU lock covers the entire one-layer RGBA8 allocation.
                        unsafe {
                            ptr::copy_nonoverlapping(
                                pixel.as_ptr(),
                                address.cast::<u8>().add(y * pitch + 4 * x),
                                4,
                            );
                        }
                    }
                }
            }
        }
        // SAFETY: this lock is held; a null fence out-pointer waits for completion.
        ndk(unsafe { AHardwareBuffer_unlock(self.ahb.as_ptr(), ptr::null_mut()) })?;
        if address.is_null() {
            return Err(io::Error::other(
                "Android buffer lock returned no CPU address",
            ));
        }
        Ok(u64::from(lines.count()) * width as u64)
    }
}

pub(crate) struct Transport {
    pub(crate) index: u8,
    side: UnixStream,
    drain: Option<(u64, std::time::Instant)>,
    drained: bool,
    retired: VecDeque<(u64, u32)>,
}

impl Transport {
    pub(crate) fn offered(hello: &Hello) -> bool {
        hello.storage.first() == Some(&wire::STORAGE_ANDROID_HARDWARE_BUFFER)
            && hello.offers.iter().any(|offer| {
                offer.name == wire::ANDROID_AHB_EXT
                    && offer.version_min <= wire::ANDROID_AHB_VERSION
                    && wire::ANDROID_AHB_VERSION <= offer.version_max
                    && offer.payload.is_empty()
            })
    }

    pub(crate) fn new(index: u8) -> io::Result<(Self, Grant)> {
        let (side, peer) = UnixStream::pair()?;
        side.set_write_timeout(Some(Duration::from_millis(250)))?;
        Ok((
            Self {
                index,
                side,
                drain: None,
                drained: false,
                retired: VecDeque::new(),
            },
            Grant {
                handle: Arc::new(peer.into()),
                writable: false,
            },
        ))
    }

    pub(crate) fn accept(&self) -> Accept {
        Accept {
            name: wire::ANDROID_AHB_EXT.into(),
            version: wire::ANDROID_AHB_VERSION,
            index: self.index,
            payload: vec![],
        }
    }

    pub(crate) fn side_message(&self) -> Vec<u8> {
        let mut out = Out::new(wire::ext_type(self.index, 1), wire::F_MUST | wire::F_HANDLE);
        out.u64(0);
        out.finish()
    }

    fn send(&self, buffer: &Buffer, session: u64, generation: u64, region: u32) -> io::Result<()> {
        let mut header = [0; 32];
        header[..4].copy_from_slice(b"OAHB");
        header[4..6].copy_from_slice(&wire::ANDROID_AHB_VERSION.to_le_bytes());
        header[6..8].copy_from_slice(&32u16.to_le_bytes());
        header[8..16].copy_from_slice(&session.to_le_bytes());
        header[16..24].copy_from_slice(&generation.to_le_bytes());
        header[24..28].copy_from_slice(&region.to_le_bytes());
        (&self.side).write_all(&header)?;
        // SAFETY: the native buffer and the connected stream are live.
        ndk(unsafe {
            AHardwareBuffer_sendHandleToUnixSocket(buffer.ahb.as_ptr(), self.side.as_raw_fd())
        })
    }

    pub(crate) fn draining(&self) -> bool {
        self.drain.is_some()
    }

    pub(crate) fn drain_pending(&self) -> bool {
        self.draining() && !self.drained
    }

    fn retire(&mut self, generation: u64, region: u32) {
        if self.retired.len() == wire::MAX_SLOTS {
            self.retired.pop_front();
        }
        self.retired.push_back((generation, region));
    }
}

/// The viewer that owns `set` and speaks the Android protocol, if any.
pub(crate) fn owner(e: &Engine, head: u32, set: u32) -> Option<usize> {
    e.heads[head as usize]
        .sets
        .iter()
        .find(|s| s.id == set)
        .and_then(|s| s.exclusive)
        .and_then(|id| e.viewer_index(id))
        .filter(|&vi| e.viewers[vi].android.is_some())
}

pub(crate) fn make(
    e: &mut Engine,
    head: u32,
    set: u32,
    _size: u64,
    _writable: bool,
) -> Option<Slot> {
    let vi = owner(e, head, set)?;
    e.new_android_slot(vi, head, set)
}

pub(crate) fn fill(
    pixels: &mut PixelStorage,
    stale: &Lines,
    reference: &crate::kinds::Reference,
) -> io::Result<u64> {
    let PixelStorage::Android(buffer) = pixels else {
        return Err(io::Error::other("not a hardware-buffer slot"));
    };
    buffer.write(reference.pixels, reference.stride, stale, reference.fourcc)
}

pub(crate) fn carry(e: &mut Engine, vi: usize, set: &Set, ix: usize) {
    let slot = &set.slots[ix];
    if let PixelStorage::Android(buffer) = &slot.pixels {
        e.announce_android_slot(vi, u64::from(set.id), slot, buffer);
    }
}

impl Engine {
    pub(crate) fn new_android_slot(&mut self, vi: usize, head: u32, set_id: u32) -> Option<Slot> {
        let viewer = &self.viewers[vi];
        if viewer.closing.is_some() || viewer.gone || self.is_draining(vi) {
            return None;
        }
        let data = &self.heads[head as usize];
        let (width, height) = (data.w, data.h);
        let limit = viewer.hello.as_ref().unwrap().max_slot_bytes;
        let limit = if limit == 0 {
            MAX_BYTES
        } else {
            u64::from(limit) * wire::REGION_ALIGN
        };
        let (count, bytes) = self
            .heads
            .iter()
            .flat_map(|head| &head.sets)
            .filter(|set| set.exclusive == Some(viewer.id))
            .flat_map(|set| &set.slots)
            .fold((0, 0), |(count, bytes), slot| {
                (count + 1, bytes + slot.pixels.size())
            });
        if count >= wire::MAX_SLOTS {
            self.fail(vi, wire::err::LIMIT, "Android hardware-buffer slot limit");
            return None;
        }
        let expected_stride = data
            .sets
            .iter()
            .find(|set| set.id == set_id)
            .and_then(|set| set.slots.first())
            .and_then(|slot| match &slot.pixels {
                PixelStorage::Android(previous) => Some(previous.stride_bytes()),
                PixelStorage::Shm(_) => None,
            });
        match Buffer::new(width, height) {
            Ok(buffer) if expected_stride.is_some_and(|stride| stride != buffer.stride_bytes()) => {
                self.fail(
                    vi,
                    wire::err::INTERNAL,
                    "inconsistent Android hardware-buffer strides",
                );
                None
            }
            Ok(buffer)
                if buffer.size() <= limit.min(self.cfg.max_head_bytes)
                    && bytes + buffer.size() <= MAX_BYTES =>
            {
                Some(Slot {
                    region: self.alloc_region(),
                    pixels: PixelStorage::Android(buffer),
                    stale: Lines::full(height),
                    lent: 0,
                    retired: false,
                })
            }
            Ok(_) => {
                self.fail(vi, wire::err::LIMIT, "Android hardware-buffer byte limit");
                None
            }
            Err(_) => {
                self.fail(
                    vi,
                    wire::err::INTERNAL,
                    "cannot allocate Android hardware buffer",
                );
                None
            }
        }
    }

    pub(crate) fn announce_android_slot(
        &mut self,
        vi: usize,
        generation: u64,
        slot: &Slot,
        buffer: &Buffer,
    ) {
        let transport = self.viewers[vi].android.as_ref().unwrap();
        let region = slot.region;
        let msg = buffer.region(generation, region);
        if transport
            .send(buffer, self.session_id, generation, region)
            .is_err()
        {
            return self.fail(
                vi,
                wire::err::INTERNAL,
                "cannot send Android hardware buffer",
            );
        }
        self.viewers[vi].announced.insert(region);
        self.queue(vi, msg.encode(), None, Tag::Region(region));
    }

    pub(crate) fn android_message(&mut self, vi: usize, local: u8, flags: u16, msg: &[u8]) {
        match android_protocol::message(msg, self.session_id, local, flags) {
            Some(Message::ImportReady { generation, region }) => {
                if !self.android_import_ready(vi, generation, region) {
                    self.fail(
                        vi,
                        wire::err::PROTOCOL,
                        "unexpected Android import acknowledgement",
                    );
                }
            }
            Some(Message::Drain(serial)) => {
                let transport = self.viewers[vi].android.as_mut().unwrap();
                match transport.drain {
                    Some((prior, _)) if prior == serial => return,
                    Some(_) => {
                        return self.fail(
                            vi,
                            wire::err::PROTOCOL,
                            "conflicting Android drain serial",
                        )
                    }
                    None => transport.drain = Some((serial, std::time::Instant::now())),
                }
                for head in 0..self.viewers[vi].heads.len() as u32 {
                    self.undo_queued(vi, head);
                    self.viewers[vi].heads[head as usize].request = None;
                }
                self.check_android_drains();
            }
            None => self.fail(
                vi,
                wire::err::PROTOCOL,
                "malformed Android extension message",
            ),
        }
    }

    fn android_import_ready(&mut self, vi: usize, generation: u64, region: u32) -> bool {
        let viewer = &mut self.viewers[vi];
        let transport = viewer.android.as_mut().unwrap();
        if let Some(index) = transport
            .retired
            .iter()
            .position(|key| *key == (generation, region))
        {
            transport.retired.remove(index);
            return true;
        }
        if !viewer.announced.contains(&region) {
            return false;
        }
        for (head, data) in self.heads.iter_mut().enumerate() {
            let Some(set) = data
                .sets
                .iter_mut()
                .find(|set| u64::from(set.id) == generation && set.exclusive == Some(viewer.id))
            else {
                continue;
            };
            let Some(slot) = set.slots.iter_mut().find(|slot| slot.region == region) else {
                continue;
            };
            let PixelStorage::Android(buffer) = &mut slot.pixels else {
                return false;
            };
            if buffer.ready {
                return false;
            }
            buffer.ready = true;
            self.deliver(vi, head as u32);
            return true;
        }
        false
    }

    pub(crate) fn retire_android_slot(&mut self, viewer_id: u32, generation: u64, slot: &Slot) {
        if let PixelStorage::Android(buffer) = &slot.pixels {
            if !buffer.ready {
                if let Some(vi) = self.viewer_index(viewer_id) {
                    let viewer = &mut self.viewers[vi];
                    if viewer.announced.contains(&slot.region) {
                        viewer
                            .android
                            .as_mut()
                            .unwrap()
                            .retire(generation, slot.region);
                    }
                }
            }
        }
    }

    pub(crate) fn check_android_drains(&mut self) {
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi]
                .android
                .as_ref()
                .is_some_and(Transport::drain_pending)
            {
                continue;
            }
            for head in 0..self.viewers[vi].heads.len() as u32 {
                self.refresh_leases(vi, head);
            }
            let transport = self.viewers[vi].android.as_mut().unwrap();
            let (serial, started) = transport.drain.unwrap();
            if self.viewers[vi]
                .heads
                .iter()
                .any(|head| head.leases.iter().any(Option::is_some))
            {
                if started.elapsed() >= Duration::from_secs(2) {
                    self.fail(
                        vi,
                        wire::err::PROTOCOL,
                        "Android frame lease held during drain",
                    );
                }
                continue;
            }
            let transport = self.viewers[vi].android.as_mut().unwrap();
            let mut reply = Out::new(wire::ext_type(transport.index, 4), wire::F_MUST);
            reply.u64(self.session_id).u64(serial);
            transport.drained = true;
            self.plain(vi, reply.finish());
        }
    }
}

#[cfg(test)]
mod tests;
