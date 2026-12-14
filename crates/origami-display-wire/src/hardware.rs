//! Hardware buffers as the viewer receives them: the producer sends each one on a
//! side socket, behind an eight-byte header naming its `REGION`, and the `REGION`
//! itself travels on the main stream. They arrive in either order, so a table
//! matches them up, as the Mach ports of IOSurface slots are.

use super::sys::Passed;
use super::wire::{GpuRegion, AHB_MAGIC};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "android")]
#[path = "hardware_ndk.rs"]
mod native;
#[cfg(not(target_os = "android"))]
#[path = "hardware_stub.rs"]
mod native;

/// `AHardwareBuffer_Desc`'s fields that matter here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Description {
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub format: u32,
    pub usage: u64,
    /// In pixels.
    pub stride: u32,
}

/// `AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM`.
pub const FORMAT_RGBA8: u32 = 1;
/// `AHARDWAREBUFFER_USAGE_CPU_WRITE_*`, `GPU_SAMPLED_IMAGE`.
pub const USAGE_CPU_WRITE_MASK: u64 = 0xf0;
pub const USAGE_GPU_SAMPLED: u64 = 1 << 8;

/// A reference to a buffer the producer sent, released on drop.
pub struct HardwareBuffer(native::Buffer);

impl HardwareBuffer {
    /// The `AHardwareBuffer`, valid while this value lives. Null on a host
    /// without the NDK, where a stand-in carries the descriptor.
    pub fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// What the buffer is, asked of the system. A host without the NDK answers
    /// as the plane says, unless the stand-in was made to say otherwise.
    pub fn describe(&self, plane: &GpuRegion) -> Description {
        self.0.describe(plane)
    }

    /// Whether the buffer is what the region announced: size, one layer,
    /// RGBA8, written by the CPU and sampled by the GPU.
    pub fn check(&self, plane: &GpuRegion) -> Result<(), String> {
        let d = self.describe(plane);
        let ok = d.width == plane.width
            && d.height == plane.height
            && d.layers == 1
            && d.format == FORMAT_RGBA8
            && d.stride.checked_mul(4) == Some(plane.stride)
            && matches!(d.usage & USAGE_CPU_WRITE_MASK, 0x20 | 0x30)
            && d.usage & USAGE_GPU_SAMPLED != 0;
        if ok {
            Ok(())
        } else {
            Err(format!(
                "the buffer is {}x{} stride {} layers {} format {} usage {:#x}, the region says {}x{} pitch {}",
                d.width, d.height, d.stride, d.layers, d.format, d.usage,
                plane.width, plane.height, plane.stride
            ))
        }
    }
}

#[derive(Default)]
struct Held {
    by_region: HashMap<u32, HardwareBuffer>,
    /// Why the side socket failed, once it has.
    failed: Option<String>,
    /// Regions gone before their buffer arrived: it is dropped when it does.
    gone: HashSet<u32>,
    /// Regions whose buffer has arrived, so a later discard leaves no `gone` entry.
    arrived: HashSet<u32>,
    closed: bool,
}

/// The buffers of a session's slots by `REGION` id.
pub struct BufferTable {
    held: Mutex<Held>,
    arrived: Condvar,
    /// A copy of the side socket, shut down to end the receiving thread.
    side: Mutex<Option<super::sys::UnixStream>>,
}

impl BufferTable {
    pub fn new() -> Arc<BufferTable> {
        Arc::new(BufferTable {
            held: Mutex::new(Held::default()),
            arrived: Condvar::new(),
            side: Mutex::new(None),
        })
    }

    /// Start taking buffers from the side socket `fd`, which the producer sent.
    #[cfg(unix)]
    pub fn start(self: &Arc<Self>, fd: Passed) -> io::Result<()> {
        let sock = super::sys::UnixStream::from(fd);
        sock.set_nonblocking(false)?;
        let mut side = self.side.lock().unwrap();
        if side.is_some() {
            return Err(io::Error::other("a second side socket"));
        }
        *side = Some(sock.try_clone()?);
        drop(side);
        let table = self.clone();
        std::thread::Builder::new()
            .name("origami-ahb-side".into())
            .spawn(move || table.receive(sock))?;
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn start(self: &Arc<Self>, _fd: Passed) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "hardware buffers need a Unix host",
        ))
    }

    #[cfg(unix)]
    fn receive(&self, sock: super::sys::UnixStream) {
        use std::io::Read;
        let mut side = &sock;
        loop {
            let mut header = [0u8; 8];
            let mut got = 0;
            while got < header.len() {
                match side.read(&mut header[got..]) {
                    Ok(0) if got == 0 => {
                        return self.fail("side socket: ended before the buffer arrived".into())
                    }
                    Ok(0) => return self.fail("side socket: a header cut short".into()),
                    Ok(n) => got += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return self.fail(format!("side socket: {e}")),
                }
            }
            let magic = u32::from_le_bytes(header[..4].try_into().unwrap());
            let region = u32::from_le_bytes(header[4..].try_into().unwrap());
            if magic != AHB_MAGIC || region == 0 {
                return self.fail("side socket: a malformed header".into());
            }
            match native::Buffer::receive(&sock) {
                Ok(b) => self.deliver(region, HardwareBuffer(b)),
                Err(e) => return self.fail(format!("handle for region {region}: {e}")),
            }
        }
    }

    fn deliver(&self, region: u32, buffer: HardwareBuffer) {
        let mut g = self.held.lock().unwrap();
        if g.closed || g.gone.remove(&region) {
            return;
        }
        g.arrived.insert(region);
        g.by_region.insert(region, buffer);
        self.arrived.notify_all();
    }

    /// The side socket failed: no more buffers will arrive.
    pub fn fail(&self, why: String) {
        self.held.lock().unwrap().failed = Some(why);
        self.arrived.notify_all();
    }

    /// The region is gone: drop its buffer, and any that arrives later.
    pub fn discard(&self, region: u32) {
        let mut g = self.held.lock().unwrap();
        if g.closed {
            return;
        }
        if !g.arrived.remove(&region) {
            g.gone.insert(region);
        }
        let buffer = g.by_region.remove(&region);
        drop(g);
        drop(buffer);
    }

    /// A region of this id is announced: its buffer is wanted again.
    pub fn expect(&self, region: u32) {
        let mut g = self.held.lock().unwrap();
        g.gone.remove(&region);
        // A buffer still held is the new one; a taken one's mark must not hide a late discard.
        if !g.by_region.contains_key(&region) {
            g.arrived.remove(&region);
        }
    }

    /// End the session's side socket and wake whoever waits for a buffer.
    pub fn close(&self) {
        if let Some(sock) = self.side.lock().unwrap().take() {
            let _ = sock.shutdown(std::net::Shutdown::Both);
        }
        let mut g = self.held.lock().unwrap();
        g.closed = true;
        g.gone.clear();
        g.arrived.clear();
        let buffers: Vec<_> = g.by_region.drain().collect();
        drop(g);
        self.arrived.notify_all();
        drop(buffers);
    }

    /// The buffer of `region`, waiting up to `wait` for it to arrive.
    pub fn take(&self, region: u32, wait: Duration) -> Result<HardwareBuffer, String> {
        let deadline = Instant::now() + wait;
        let mut g = self.held.lock().unwrap();
        loop {
            if let Some(b) = g.by_region.remove(&region) {
                return Ok(b);
            }
            if g.closed {
                return Err("the session ended before the buffer arrived".into());
            }
            if let Some(why) = &g.failed {
                return Err(why.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("no hardware buffer arrived for region {region}"));
            }
            g = self.arrived.wait_timeout(g, left).unwrap().0;
        }
    }
}

impl Drop for BufferTable {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::sys::UnixStream;
    use crate::transport::send_all;
    use std::io::Write;
    use std::os::fd::{AsRawFd, OwnedFd};

    fn table() -> (Arc<BufferTable>, UnixStream) {
        let (mine, theirs) = UnixStream::pair().unwrap();
        let t = BufferTable::new();
        t.start(OwnedFd::from(theirs)).unwrap();
        (t, mine)
    }

    fn header(region: u32) -> [u8; 8] {
        let mut h = [0u8; 8];
        h[..4].copy_from_slice(&AHB_MAGIC.to_le_bytes());
        h[4..].copy_from_slice(&region.to_le_bytes());
        h
    }

    fn send_buffer(side: &UnixStream, region: u32) {
        send_all(side, &header(region), None).unwrap();
        let null = std::fs::File::open("/dev/null").unwrap();
        send_all(side, &[0], Some(null.as_raw_fd())).unwrap();
    }

    #[test]
    fn a_side_socket_that_ends_fails_the_wait_at_once() {
        let (t, side) = table();
        drop(side);
        let began = Instant::now();
        let err = t.take(1, Duration::from_secs(5)).err().unwrap();
        assert!(began.elapsed() < Duration::from_secs(2), "{err}");
        assert!(err.contains("ended"), "{err}");
    }

    #[test]
    fn a_header_cut_short_is_a_failure_not_a_clean_end() {
        let (t, mut side) = table();
        side.write_all(&header(1)[..3]).unwrap();
        drop(side);
        let err = t.take(1, Duration::from_secs(5)).err().unwrap();
        assert!(err.contains("cut short"), "{err}");
    }

    #[test]
    fn a_buffer_taken_before_its_region_is_gone_leaves_nothing_behind() {
        let (t, side) = table();
        send_buffer(&side, 7);
        t.take(7, Duration::from_secs(5)).unwrap();
        t.discard(7);
        assert!(t.held.lock().unwrap().gone.is_empty());
        // Gone before the buffer: the late buffer is dropped and the mark with it.
        t.discard(8);
        send_buffer(&side, 8);
        send_buffer(&side, 9);
        t.take(9, Duration::from_secs(5)).unwrap();
        let g = t.held.lock().unwrap();
        assert!(g.gone.is_empty() && !g.by_region.contains_key(&8));
    }

    #[test]
    fn an_id_announced_again_after_its_buffer_was_taken_drops_a_late_buffer() {
        let (t, side) = table();
        send_buffer(&side, 7);
        t.take(7, Duration::from_secs(5)).unwrap();
        // The id comes back without a discard, then goes before its new buffer arrives.
        t.expect(7);
        t.discard(7);
        send_buffer(&side, 7);
        send_buffer(&side, 9);
        t.take(9, Duration::from_secs(5)).unwrap();
        let g = t.held.lock().unwrap();
        assert!(g.gone.is_empty() && !g.by_region.contains_key(&7));
    }
}
