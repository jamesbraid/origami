//! Android hardware-buffer side-channel transport and slot ownership.

use super::super::sys::{self, AsSock, Passed};
use super::super::wire::{self, Frame, Region};
use super::*;
#[cfg(all(test, target_os = "linux"))]
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub(super) struct AndroidState {
    pub(super) side: Option<Passed>,
    pub(super) published: bool,
    pub(super) deferred: Option<(Frame, std::time::Instant)>,
    pub(super) header: [u8; 32],
    pub(super) header_len: usize,
    pub(super) header_started: Option<std::time::Instant>,
    pub(super) worker: Option<AndroidWorker>,
    pub(super) pending: std::collections::HashMap<(u64, u32), AndroidBuffer>,
    pub(super) waiting: std::collections::HashMap<u32, Region>,
    pub(super) retired: std::collections::HashMap<u32, (u64, u64)>,
    pub(super) regions: std::collections::HashMap<u32, (Region, Arc<AndroidSlot>)>,
}

impl AndroidState {
    pub(super) fn new(side: Option<Passed>, published: bool) -> Self {
        Self {
            side,
            published,
            deferred: None,
            header: [0; 32],
            header_len: 0,
            header_started: None,
            worker: None,
            pending: Default::default(),
            waiting: Default::default(),
            retired: Default::default(),
            regions: Default::default(),
        }
    }

    pub(super) fn header_size(&self) -> usize {
        if self.published {
            8
        } else {
            32
        }
    }
}

#[derive(Default)]
pub(crate) struct AndroidGate {
    held: Mutex<Vec<(u64, std::sync::Weak<AndroidBuffer>)>>,
}

impl AndroidGate {
    pub(super) fn retain_live(
        &self,
    ) -> std::sync::MutexGuard<'_, Vec<(u64, std::sync::Weak<AndroidBuffer>)>> {
        let mut held = self.held.lock().unwrap();
        held.retain(|(_, buffer)| buffer.strong_count() != 0);
        held
    }

    pub(crate) fn record(&self, size: u64, buffer: &Arc<AndroidBuffer>) {
        self.retain_live().push((size, Arc::downgrade(buffer)));
    }

    pub(crate) fn busy(&self) -> bool {
        !self.retain_live().is_empty()
    }
}

pub struct AndroidSlot {
    pub region: Region,
    pub buffer: Arc<AndroidBuffer>,
    pub(super) shared: Arc<Shared>,
    pub(super) session_id: u64,
    pub(super) extension_index: u8,
    pub(super) state: Mutex<AndroidSlotState>,
}

#[derive(Default)]
pub(super) struct AndroidSlotState {
    pub(super) ready: bool,
    pub(super) retired: bool,
}

impl origami_engine::GpuMemory for AndroidSlot {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl AndroidSlot {
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn is_retired(&self) -> bool {
        self.state.lock().unwrap().retired || self.shared.closed.load(Ordering::Acquire)
    }

    pub fn allocation_id(&self) -> u64 {
        android_buffer_id(&self.buffer)
    }

    pub fn dimensions(&self) -> (u32, u32) {
        let plane = plane(&self.region).expect("validated Android slot");
        (plane.width, plane.height)
    }

    pub fn needs_initial_release(&self) -> bool {
        self.extension_index != 0
    }

    /// Call after the initial foreign ownership release has completed.
    pub fn import_ready(&self) -> io::Result<()> {
        if self.import_ready_until(std::time::Instant::now() + Duration::from_millis(500))? {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Android slot retired",
            ))
        }
    }

    /// Return false when a live producer retired the slot during import.
    pub fn import_ready_until(&self, deadline: std::time::Instant) -> io::Result<bool> {
        let _gate = request_gate_until(&self.shared, deadline)?;
        let mut state = self.state.lock().unwrap();
        if self.shared.closed.load(Ordering::Acquire)
            || self.shared.android_draining.load(Ordering::Acquire)
        {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Android slot session ended",
            ));
        }
        if state.retired {
            return Ok(false);
        }
        if !self.needs_initial_release() {
            return Ok(true);
        }
        if state.ready {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Android slot already ready",
            ));
        }
        let mut msg = wire::Out::new(wire::ext_type(self.extension_index, 2), wire::F_MUST);
        msg.u64(self.session_id)
            .u64(android_generation(&self.region))
            .u32(self.region.id)
            .u32(0);
        if let Err(error) = write_drain(&self.shared, &msg.finish(), deadline) {
            state.retired = true;
            drop(state);
            self.shared.fail();
            return Err(error);
        }
        state.ready = true;
        Ok(true)
    }
}

pub(super) fn request_gate_until(
    shared: &Shared,
    deadline: std::time::Instant,
) -> io::Result<MutexGuard<'_, ()>> {
    loop {
        match shared.android_request_gate.try_lock() {
            Ok(gate) => return Ok(gate),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("display request lock poisoned"));
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Android display request lock busy",
                    ));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(5)));
            }
        }
    }
}

#[cfg(unix)]
pub(super) fn write_drain(
    shared: &Shared,
    data: &[u8],
    deadline: std::time::Instant,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let sock = loop {
        if shared.closed.load(Ordering::Acquire) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        match shared.sock.try_lock() {
            Ok(sock) => break sock,
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(io::Error::other("display socket lock poisoned"))
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                if std::time::Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let flags = libc::MSG_DONTWAIT;
    let mut sent = 0;
    while sent < data.len() {
        if std::time::Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // SAFETY: sock is live and data is valid for the requested length.
        let n = unsafe {
            libc::send(
                sock.as_raw_fd(),
                data[sent..].as_ptr().cast(),
                data.len() - sent,
                flags,
            )
        };
        if n > 0 {
            sent += n as usize;
            continue;
        }
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if error.kind() != io::ErrorKind::WouldBlock {
            return Err(error);
        }
        let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return Err(io::ErrorKind::TimedOut.into());
        };
        let mut p = libc::pollfd {
            fd: sock.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: p points to one initialized poll descriptor.
        let r = unsafe { libc::poll(&mut p, 1, sys::ms(Some(left))) };
        if r == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if r < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn write_drain(_: &Shared, _: &[u8], _: std::time::Instant) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Android buffers unavailable",
    ))
}

pub struct AndroidFrameLease {
    pub(super) shared: Arc<Shared>,
    pub frame: Frame,
    pub buffer: Arc<AndroidBuffer>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub fourcc: u32,
    pub stale_mode: bool,
    pub(super) live: bool,
}

impl AndroidFrameLease {
    /// Close the session before dropping a frame whose GPU work did not complete.
    pub fn fail(&self) {
        self.shared.fail();
    }
}

impl Drop for AndroidFrameLease {
    fn drop(&mut self) {
        if std::mem::replace(&mut self.live, false) {
            release_android_frame(&self.shared, &self.frame, true);
        }
    }
}

impl Session {
    pub(super) fn abort_android(&mut self) {
        self.shared.fail();
        #[cfg(unix)]
        if let Some(side) = &self.android.side {
            use std::os::fd::AsRawFd;
            // SAFETY: side is a live socket; shutdown wakes a blocked receiver.
            unsafe {
                libc::shutdown(side.as_raw_fd(), libc::SHUT_RDWR);
            }
        }
        if let Some(worker) = self.android.worker.take() {
            let _ = worker.join.join();
        }
        self.android.deferred = None;
        self.android.pending.clear();
        self.android.waiting.clear();
        self.android.retired.clear();
        let gate = self.android_gate();
        for (region, slot) in self.android.regions.values() {
            slot.state.lock().unwrap().retired = true;
            gate.record(region.size, &slot.buffer);
        }
        self.android.regions.clear();
        self.pending.clear();
    }

    #[cfg(unix)]
    pub(super) fn wait_inputs(&self, timeout: Option<Duration>) -> io::Result<(bool, bool)> {
        use std::os::fd::AsRawFd;
        let mut fds = [
            libc::pollfd {
                fd: if self.android.deferred.is_some() {
                    -1
                } else {
                    self.sock.sock()
                },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if self.android.worker.is_some() {
                    -1
                } else {
                    self.android.side.as_ref().map_or(-1, |s| s.as_raw_fd())
                },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: fds is a valid array of two poll descriptors.
        let result = unsafe { libc::poll(fds.as_mut_ptr(), 2, sys::ms(timeout)) };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                return Ok((false, false));
            }
            return Err(error);
        }
        Ok((fds[0].revents != 0, fds[1].revents != 0))
    }

    #[cfg(windows)]
    pub(super) fn wait_inputs(&self, timeout: Option<Duration>) -> io::Result<(bool, bool)> {
        Ok((wait_readable(&self.sock, timeout)?, false))
    }

    #[cfg(unix)]
    pub(super) fn read_android_header(&mut self) -> Result<(), SessionError> {
        use std::os::fd::AsRawFd;
        let fd = self.android.side.as_ref().unwrap().as_raw_fd();
        let size = self.android.header_size();
        let rest = &mut self.android.header[self.android.header_len..size];
        // SAFETY: rest is writable and recv cannot read beyond its length.
        let n = unsafe { libc::recv(fd, rest.as_mut_ptr().cast(), rest.len(), libc::MSG_DONTWAIT) };
        if n == 0 {
            return Err(
                io::Error::new(io::ErrorKind::UnexpectedEof, "Android side channel EOF").into(),
            );
        }
        if n < 0 {
            let error = io::Error::last_os_error();
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                return Ok(());
            }
            return Err(error.into());
        }
        self.android
            .header_started
            .get_or_insert_with(std::time::Instant::now);
        self.android.header_len += n as usize;
        if self.android.header_len == size {
            let h = &self.android.header;
            if self.android.published {
                if h[..4] != wire::AHB_MAGIC.to_le_bytes() || h[4..8] == [0; 4] {
                    return Err(SessionError::Protocol("invalid DAHB header".into()));
                }
                return Ok(());
            }
            if h[..4] != *b"OAHB"
                || h[4..6] != 1u16.to_le_bytes()
                || h[6..8] != 32u16.to_le_bytes()
                || h[8..16] != self.welcome.session_id.to_le_bytes()
                || h[28..32] != [0; 4]
            {
                return Err(SessionError::Protocol(
                    "invalid Android side channel header".into(),
                ));
            }
            if h[16..24] == [0; 8] || h[24..28] == [0; 4] {
                return Err(SessionError::Protocol(
                    "invalid Android side channel identity".into(),
                ));
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(super) fn start_android_worker(&mut self) -> Result<(), SessionError> {
        let h = &self.android.header;
        let key = if self.android.published {
            (1, u32::from_le_bytes(h[4..8].try_into().unwrap()))
        } else {
            (
                u64::from_le_bytes(h[16..24].try_into().unwrap()),
                u32::from_le_bytes(h[24..28].try_into().unwrap()),
            )
        };
        if self.android.pending.len() >= wire::MAX_SLOTS
            || self
                .android
                .pending
                .keys()
                .any(|&(_, region)| region == key.1)
            || self.android.regions.contains_key(&key.1)
            || self
                .android
                .retired
                .get(&key.1)
                .is_some_and(|&(generation, _)| generation != key.0)
            || self
                .android
                .waiting
                .get(&key.1)
                .is_some_and(|r| android_generation(r) != key.0)
        {
            return Err(SessionError::Protocol(
                "duplicate or excessive Android side handles".into(),
            ));
        }
        let fd = self.android.side.as_ref().unwrap().try_clone()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let join = std::thread::spawn(move || {
            let _ = tx.send(receive_android_buffer(fd, key.1));
        });
        self.android.worker = Some(AndroidWorker { key, rx, join });
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn start_android_worker(&mut self) -> Result<(), SessionError> {
        Err(SessionError::Protocol(
            "Android side channel on Windows".into(),
        ))
    }

    pub(super) fn finish_android_worker(&mut self) -> Result<(), SessionError> {
        let Some(worker) = self.android.worker.as_ref() else {
            return Ok(());
        };
        match worker.rx.try_recv() {
            Ok(result) => {
                let worker = self.android.worker.take().unwrap();
                let _ = worker.join.join();
                let buffer = match result {
                    Ok(buffer) => buffer,
                    Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                        return Err(SessionError::Unavailable(error.to_string()));
                    }
                    Err(error) => {
                        return Err(SessionError::Protocol(format!(
                            "Android buffer receive: {error}"
                        )))
                    }
                };
                check_android_description(&buffer)?;
                let id = android_buffer_id(&buffer);
                let alias = self
                    .android
                    .pending
                    .values()
                    .any(|other| android_buffer_id(other) == id)
                    || self
                        .android
                        .regions
                        .values()
                        .any(|(_, other)| android_buffer_id(&other.buffer) == id)
                    || self.android_gate().retain_live().iter().any(|(_, other)| {
                        other
                            .upgrade()
                            .is_some_and(|other| android_buffer_id(&other) == id)
                    });
                if alias {
                    return Err(SessionError::Protocol("aliased Android buffer".into()));
                }
                if self
                    .android
                    .retired
                    .get(&worker.key.1)
                    .is_some_and(|&(generation, _)| generation == worker.key.0)
                {
                    self.android.retired.remove(&worker.key.1);
                } else if let Some(region) = self.android.waiting.remove(&worker.key.1) {
                    check_android_buffer(&region, &buffer)?;
                    self.install_android_slot(region, buffer)?;
                } else {
                    if self.android_slots() >= wire::MAX_SLOTS {
                        return Err(SessionError::Protocol("Android slot limit exceeded".into()));
                    }
                    if self
                        .android_bytes()
                        .saturating_add(android_buffer_bytes(&buffer))
                        > (1u64 << 30)
                    {
                        return Err(SessionError::Protocol(
                            "Android slot byte limit exceeded".into(),
                        ));
                    }
                    self.android.pending.insert(worker.key, buffer);
                }
                self.android.header_len = 0;
                self.android.header_started = None;
                Ok(())
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(()),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(SessionError::Protocol(
                "Android handle receiver stopped".into(),
            )),
        }
    }

    #[cfg(windows)]
    pub(super) fn read_android_header(&mut self) -> Result<(), SessionError> {
        Err(SessionError::Protocol(
            "Android side channel on Windows".into(),
        ))
    }

    pub(crate) fn set_android_gate(&self, gate: Arc<AndroidGate>) {
        *self.shared.android_gate.lock().unwrap() = gate;
    }

    pub(super) fn android_gate(&self) -> Arc<AndroidGate> {
        self.shared.android_gate.lock().unwrap().clone()
    }

    pub(super) fn android_slots(&self) -> usize {
        self.android.regions.len()
            + self.android.waiting.len()
            + self.android.pending.len()
            + self.android.retired.len()
            + self.android_gate().retain_live().len()
    }

    pub(super) fn android_bytes(&self) -> u64 {
        self.android.waiting.values().map(|r| r.size).sum::<u64>()
            + self
                .android
                .retired
                .values()
                .map(|(_, size)| size)
                .sum::<u64>()
            + self
                .android
                .regions
                .values()
                .map(|(r, _)| r.size)
                .sum::<u64>()
            + self
                .android
                .pending
                .values()
                .map(android_buffer_bytes)
                .sum::<u64>()
            + self
                .android_gate()
                .retain_live()
                .iter()
                .map(|(size, _)| size)
                .sum::<u64>()
    }

    pub(super) fn accept_android_region(&mut self, region: Region) -> Result<(), SessionError> {
        let published = region.payload.starts_with(&wire::FOURCC_AB24.to_le_bytes());
        if self.android.side.is_none()
            || self.android.published != published
            || self.android.retired.contains_key(&region.id)
            || self.android.regions.contains_key(&region.id)
            || self.android.waiting.contains_key(&region.id)
            || self.regions.contains_key(&region.id)
            || region.id == self.welcome.state_region
            || region.id == self.welcome.feedback_region
        {
            return Err(SessionError::Protocol(
                "unexpected or excessive Android region".into(),
            ));
        }
        let key = (android_generation(&region), region.id);
        if !self.android.pending.contains_key(&key) && self.android_slots() >= wire::MAX_SLOTS {
            return Err(SessionError::Protocol("Android slot limit exceeded".into()));
        }
        if !self.android.pending.contains_key(&key)
            && self.android_bytes().saturating_add(region.size) > (1u64 << 30)
        {
            return Err(SessionError::Protocol(
                "Android slot byte limit exceeded".into(),
            ));
        }
        if self.android.pending.keys().any(|&(_, id)| id == region.id)
            && !self.android.pending.contains_key(&key)
        {
            return Err(SessionError::Protocol(
                "Android region generation mismatch".into(),
            ));
        }
        if let Some(buffer) = self.android.pending.remove(&key) {
            check_android_buffer(&region, &buffer)?;
            self.install_android_slot(region, buffer)?;
        } else {
            self.android.waiting.insert(region.id, region);
        }
        Ok(())
    }

    pub(super) fn install_android_slot(
        &mut self,
        region: Region,
        buffer: AndroidBuffer,
    ) -> Result<(), SessionError> {
        let index = self
            .welcome
            .accepts
            .iter()
            .find(|a| a.name == wire::ANDROID_AHB_EXT)
            .map_or(0, |accept| accept.index);
        let slot = Arc::new(AndroidSlot {
            region: region.clone(),
            buffer: Arc::new(buffer),
            shared: self.shared.clone(),
            session_id: self.welcome.session_id,
            extension_index: index,
            state: Mutex::new(AndroidSlotState {
                ready: self.android.published,
                retired: false,
            }),
        });
        self.android
            .regions
            .insert(region.id, (region, slot.clone()));
        self.pending.push_back(Event::AndroidRegion(slot));
        Ok(())
    }
}

pub(super) struct AndroidWorker {
    key: (u64, u32),
    rx: std::sync::mpsc::Receiver<io::Result<AndroidBuffer>>,
    join: std::thread::JoinHandle<()>,
}

#[cfg(target_os = "android")]
pub struct AndroidBuffer(std::ptr::NonNull<std::ffi::c_void>, u64);

#[cfg(target_os = "android")]
impl AndroidBuffer {
    /// The native handle remains valid while this reference is held.
    pub fn as_ptr(&self) -> *mut std::ffi::c_void {
        self.0.as_ptr()
    }
}

// SAFETY: this owns a reference to the Android handle and exposes no mutable Rust access.
#[cfg(target_os = "android")]
unsafe impl Send for AndroidBuffer {}

// SAFETY: callers must synchronize GPU and CPU access through the frame lease.
#[cfg(target_os = "android")]
unsafe impl Sync for AndroidBuffer {}

#[cfg(target_os = "android")]
impl Drop for AndroidBuffer {
    fn drop(&mut self) {
        // SAFETY: the receive call returned this owned reference exactly once.
        unsafe {
            AHardwareBuffer_release(self.0.as_ptr());
        }
    }
}

#[cfg(target_os = "android")]
#[link(name = "android")]
unsafe extern "C" {
    fn AHardwareBuffer_recvHandleFromUnixSocket(
        fd: libc::c_int,
        buffer: *mut *mut std::ffi::c_void,
    ) -> libc::c_int;
    fn AHardwareBuffer_release(buffer: *mut std::ffi::c_void);
    fn AHardwareBuffer_describe(buffer: *const std::ffi::c_void, desc: *mut AndroidDescription);
}

#[cfg(target_os = "android")]
fn receive_android_buffer(fd: Passed, _region: u32) -> io::Result<AndroidBuffer> {
    use std::os::fd::AsRawFd;
    let mut buffer = std::ptr::null_mut();
    // SAFETY: fd is a connected Unix stream and buffer points to valid storage.
    let result = unsafe { AHardwareBuffer_recvHandleFromUnixSocket(fd.as_raw_fd(), &mut buffer) };
    if result != 0 {
        return Err(io::Error::other(format!(
            "AHardwareBuffer receive failed: {result}"
        )));
    }
    let pointer = std::ptr::NonNull::new(buffer)
        .ok_or_else(|| io::Error::other("AHardwareBuffer receive returned null"))?;
    let mut owned = AndroidBuffer(pointer, 0);
    // SAFETY: the symbol is optional on API 30 and its signature is fixed by the NDK.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"AHardwareBuffer_getId".as_ptr()) };
    if symbol.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Android hardware buffer identity requires API 31",
        ));
    }
    // SAFETY: the resolved symbol has the documented AHardwareBuffer_getId signature.
    let get_id: unsafe extern "C" fn(*const std::ffi::c_void, *mut u64) -> libc::c_int =
        unsafe { std::mem::transmute(symbol) };
    // SAFETY: owned holds a live native reference and its id field is writable.
    let result = unsafe { get_id(owned.0.as_ptr(), &mut owned.1) };
    if result != 0 {
        return Err(io::Error::other(format!(
            "AHardwareBuffer_getId failed: {result}"
        )));
    }
    Ok(owned)
}

#[cfg(all(test, target_os = "linux"))]
pub struct AndroidBuffer(#[allow(dead_code)] Passed, u8, u64);

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn test_android_buffer() -> Arc<AndroidBuffer> {
    let file = std::fs::File::open("/dev/null").unwrap();
    Arc::new(AndroidBuffer(file.into(), 1, 3))
}

#[cfg(all(test, target_os = "linux"))]
fn receive_android_buffer(fd: Passed, region: u32) -> io::Result<AndroidBuffer> {
    use std::os::fd::AsRawFd;
    let mut passed = VecDeque::new();
    let mut byte = [0; 1];
    let (n, truncated) = sys::recv(fd.as_raw_fd(), &mut byte, &mut passed)?;
    if n != 1 || truncated || passed.len() != 1 {
        return Err(io::Error::other("invalid synthetic buffer handle"));
    }
    if byte[0] == 5 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Android hardware buffer identity requires API 31",
        ));
    }
    Ok(AndroidBuffer(
        passed.pop_front().unwrap(),
        byte[0],
        if byte[0] == 4 { 42 } else { u64::from(region) },
    ))
}

#[cfg(not(any(target_os = "android", all(test, target_os = "linux"))))]
pub struct AndroidBuffer;

#[cfg(all(unix, not(any(target_os = "android", all(test, target_os = "linux")))))]
fn receive_android_buffer(_: Passed, _: u32) -> io::Result<AndroidBuffer> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Android buffers unavailable",
    ))
}

#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
fn android_buffer_id(buffer: &AndroidBuffer) -> u64 {
    #[cfg(target_os = "android")]
    {
        buffer.1
    }
    #[cfg(all(test, target_os = "linux"))]
    {
        buffer.2
    }
}

#[cfg(not(any(target_os = "android", all(test, target_os = "linux"))))]
fn android_buffer_id(_: &AndroidBuffer) -> u64 {
    0
}

#[repr(C)]
#[derive(Default)]
struct AndroidDescription {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    reserved0: u32,
    reserved1: u64,
}

#[cfg(target_os = "android")]
fn android_description(buffer: &AndroidBuffer) -> AndroidDescription {
    let mut desc = AndroidDescription::default();
    // SAFETY: buffer owns a live AHardwareBuffer reference and desc is writable.
    unsafe {
        AHardwareBuffer_describe(buffer.0.as_ptr(), &mut desc);
    }
    desc
}

#[cfg(all(test, target_os = "linux"))]
fn android_description(buffer: &AndroidBuffer) -> AndroidDescription {
    AndroidDescription {
        width: match buffer.1 {
            2 => 15,
            3 => 16385,
            _ => 16,
        },
        height: 8,
        layers: 1,
        format: 1,
        usage: 0x130,
        stride: 16,
        ..Default::default()
    }
}

#[cfg(not(any(target_os = "android", all(test, target_os = "linux"))))]
fn android_description(_: &AndroidBuffer) -> AndroidDescription {
    AndroidDescription::default()
}

fn android_buffer_bytes(buffer: &AndroidBuffer) -> u64 {
    let desc = android_description(buffer);
    u64::from(desc.stride) * u64::from(desc.height) * 4
}

fn describe(desc: &AndroidDescription) -> String {
    format!(
        "{}x{} stride {} layers {} format {} usage {:#x}",
        desc.width, desc.height, desc.stride, desc.layers, desc.format, desc.usage
    )
}

fn check_android_description(buffer: &AndroidBuffer) -> Result<(), SessionError> {
    let desc = android_description(buffer);
    let bytes = u64::from(desc.stride)
        .checked_mul(u64::from(desc.height))
        .and_then(|n| n.checked_mul(4));
    if desc.width == 0
        || desc.height == 0
        || desc.width > 16384
        || desc.height > 16384
        || desc.stride < desc.width
        || bytes.is_none_or(|n| n > (1u64 << 30))
        || desc.layers != 1
        || desc.format != 1
        || !matches!(desc.usage & 0xf0, 0x20 | 0x30)
        || desc.usage & 0x100 == 0
    {
        return Err(SessionError::Protocol(format!(
            "Android buffer description out of range: {}",
            describe(&desc)
        )));
    }
    Ok(())
}

fn check_android_buffer(region: &Region, buffer: &AndroidBuffer) -> Result<(), SessionError> {
    let plane = plane(region)?;
    let desc = android_description(buffer);
    if desc.width != plane.width
        || desc.height != plane.height
        || desc.format != 1
        || desc.stride.checked_mul(4) != Some(plane.stride)
        || desc.layers != 1
        || !matches!(desc.usage & 0xf0, 0x20 | 0x30)
        || desc.usage & 0x100 == 0
    {
        return Err(SessionError::Protocol(format!(
            "Android buffer description mismatch: {}, region {}x{} pitch {}",
            describe(&desc),
            plane.width,
            plane.height,
            plane.stride
        )));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn android_stream(fd: &Passed) -> bool {
    use std::os::fd::AsRawFd;
    let mut kind: libc::c_int = 0;
    let mut kind_len = std::mem::size_of_val(&kind) as libc::socklen_t;
    let mut peer: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut peer_len = std::mem::size_of_val(&peer) as libc::socklen_t;
    // SAFETY: both calls write only into their correctly sized output buffers.
    unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut kind as *mut libc::c_int).cast(),
            &mut kind_len,
        ) == 0
            && kind == libc::SOCK_STREAM
            && libc::getpeername(
                fd.as_raw_fd(),
                (&mut peer as *mut libc::sockaddr_storage).cast(),
                &mut peer_len,
            ) == 0
            && peer.ss_family as i32 == libc::AF_UNIX
    }
}

#[cfg(windows)]
pub(super) fn android_stream(_: &Passed) -> bool {
    false
}

pub(super) fn is_ahb_extension(name: &str) -> bool {
    matches!(name, wire::EXT_AHB | wire::ANDROID_AHB_EXT)
}

pub(super) fn plane(region: &Region) -> Result<wire::GpuRegion, SessionError> {
    if region.payload.starts_with(&wire::FOURCC_AB24.to_le_bytes()) {
        return Ok(wire::GpuRegion::decode_ahb(
            &region.payload,
            region.id,
            region.size,
        )?);
    }
    let field = |offset| u32::from_le_bytes(region.payload[offset..offset + 4].try_into().unwrap());
    Ok(wire::GpuRegion {
        fourcc: wire::FOURCC_AB24,
        flags: wire::GPU_WRITTEN,
        modifier: 0,
        offset: 0,
        stride: field(16) * 4,
        width: field(4),
        height: field(8),
    })
}

pub(super) fn android_generation(region: &Region) -> u64 {
    if region.payload.starts_with(&wire::FOURCC_AB24.to_le_bytes()) {
        1
    } else {
        u64::from_le_bytes(region.payload[24..32].try_into().unwrap())
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::{FromRawFd, OwnedFd};

    fn memfd(size: u64) -> Arc<Mapping> {
        // SAFETY: a fresh memfd, sized and owned here.
        let fd = unsafe {
            let raw = libc::memfd_create(c"t".as_ptr(), libc::MFD_CLOEXEC);
            assert!(raw >= 0);
            assert_eq!(libc::ftruncate(raw, size as libc::off_t), 0);
            OwnedFd::from_raw_fd(raw)
        };
        Arc::new(Mapping::map(fd, size, true, Expect::Nothing).unwrap())
    }

    fn lease(want: bool) -> (FrameLease, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        b.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let fb = Arc::try_unwrap(memfd(65536)).ok().unwrap();
        let shared = Arc::new(Shared {
            interrupt: a.try_clone().unwrap(),
            sock: Mutex::new(a),
            feedback: fb,
            heads: Mutex::new(vec![HeadState {
                want_frame: want,
                frame_seen: 5,
                ..Default::default()
            }]),
            closed: Arc::new(AtomicBool::new(false)),
            closed_by_viewer: AtomicBool::new(false),
            android_draining: AtomicBool::new(false),
            android_request_gate: Mutex::new(()),
            android_drain: Mutex::new(AndroidDrain::default()),
            android_drain_changed: std::sync::Condvar::new(),
            android_extension: Mutex::new(None),
            android_gate: Mutex::new(Arc::new(AndroidGate::default())),
            android_leases: Mutex::new(HashMap::new()),
        });
        let frame = Frame {
            head: 0,
            region: 9,
            serial: 5,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 2,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 77,
            damage: wire::Damage::Whole,
        };
        let l = FrameLease {
            shared,
            frame,
            backing: Backing::Shm(memfd(65536)),
            offset: 0,
            width: 16,
            height: 4,
            stride: 256,
            fourcc: wire::FOURCC_XR24,
            stale_mode: false,
            live: true,
        };
        (l, b)
    }

    fn released(l: &FrameLease) -> u64 {
        l.shared
            .feedback
            .load64(wire::feedback::HEADER + 2 * 8, Ordering::Acquire)
    }

    fn sent(mut peer: UnixStream) -> Vec<u8> {
        let mut v = vec![];
        let mut b = [0u8; 64];
        while let Ok(n) = peer.read(&mut b) {
            if n == 0 {
                break;
            }
            v.extend_from_slice(&b[..n]);
        }
        v
    }

    fn read_hello(peer: &mut UnixStream) -> wire::Hello {
        let mut header = [0; 8];
        peer.read_exact(&mut header).unwrap();
        let parsed = wire::Header::parse(&header).unwrap();
        assert_eq!(parsed.ty, wire::ty::HELLO);
        let mut message = header.to_vec();
        message.resize(parsed.len as usize, 0);
        peer.read_exact(&mut message[header.len()..]).unwrap();
        wire::Hello::decode(&message).unwrap()
    }

    #[test]
    fn android_storage_does_not_silently_downgrade() {
        use std::io::Write;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 1,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![],
            };
            peer.write_all(&welcome.encode()).unwrap();
        });
        let p = HelloParams {
            storage: vec![wire::STORAGE_ANDROID_HARDWARE_BUFFER],
            offers: vec![wire::Offer {
                name: wire::ANDROID_AHB_EXT.into(),
                version_min: 1,
                version_max: 1,
                payload: vec![],
            }],
            ..Default::default()
        };
        let error = match Session::connect(viewer, &p) {
            Ok(_) => panic!("silently downgraded to shared memory"),
            Err(e) => e,
        };
        thread.join().unwrap();
        assert!(error
            .to_string()
            .contains("Android hardware buffer extension not accepted"));
    }

    #[test]
    fn acceptance_of_a_truncated_android_storage_offer_is_rejected() {
        use std::io::Write;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 1,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![wire::Accept {
                    name: wire::ANDROID_AHB_EXT.into(),
                    version: 1,
                    index: 1,
                    payload: vec![],
                }],
            };
            peer.write_all(&welcome.encode()).unwrap();
        });
        let p = HelloParams {
            storage: vec![
                7,
                8,
                9,
                10,
                11,
                12,
                13,
                wire::STORAGE_ANDROID_HARDWARE_BUFFER,
            ],
            offers: vec![wire::Offer {
                name: wire::ANDROID_AHB_EXT.into(),
                version_min: 1,
                version_max: 1,
                payload: vec![],
            }],
            ..Default::default()
        };
        let error = match Session::connect(viewer, &p) {
            Ok(_) => panic!("accepted truncated Android storage"),
            Err(e) => e,
        };
        thread.join().unwrap();
        assert!(error
            .to_string()
            .contains("unsolicited Android hardware buffer extension"));
    }

    #[test]
    fn hello_keeps_shm_when_the_storage_list_is_full() {
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || read_hello(&mut peer).storage);
        let p = HelloParams {
            storage: vec![7, 8, 9, 10, 11, 12, 13],
            ..Default::default()
        };
        let _ = Session::connect(viewer, &p);
        let storage = thread.join().unwrap();
        assert!(storage.contains(&wire::STORAGE_SHM));
        assert_eq!(storage[7], 0);
    }

    fn android_header(generation: u64, region: u32) -> [u8; 32] {
        let mut header = [0u8; 32];
        header[..4].copy_from_slice(b"OAHB");
        header[4..6].copy_from_slice(&1u16.to_le_bytes());
        header[6..8].copy_from_slice(&32u16.to_le_bytes());
        header[8..16].copy_from_slice(&7u64.to_le_bytes());
        header[16..24].copy_from_slice(&generation.to_le_bytes());
        header[24..28].copy_from_slice(&region.to_le_bytes());
        header
    }

    #[test]
    fn published_qemu_android_region_has_a_gpu_plane_without_a_main_handle() {
        let region = published_region(3);
        let msg = region.encode();
        assert!(!wire::Header::parse(&msg).unwrap().handle());
        assert_eq!(Region::decode(&msg).unwrap(), region);
    }

    fn published_region(id: u32) -> Region {
        let mut region = android_region(id);
        region.payload.clear();
        for field in [u32::from_le_bytes(*b"AB24"), 1, 0, 0, 0, 64, 16, 8] {
            region.payload.extend_from_slice(&field.to_le_bytes());
        }
        region
    }

    fn android_region(id: u32) -> Region {
        let mut payload = Vec::new();
        for value in [1u32, 16, 8, 1, 16, 0] {
            payload.extend_from_slice(&value.to_le_bytes());
        }
        payload.extend_from_slice(&1u64.to_le_bytes());
        Region {
            id,
            kind: wire::KIND_SLOT,
            storage: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
            access: wire::ACCESS_READ,
            size: 512,
            payload,
        }
    }

    /// `recv` returns as soon as an event arrives, so only a hang waits this
    /// long. The side-channel worker is a thread and a loaded host runs it late.
    const EVENT_WAIT: Duration = Duration::from_secs(10);

    fn set_nonblocking(pipe: &std::io::PipeReader) {
        use std::os::fd::AsRawFd;
        // SAFETY: fcntl on a descriptor the pipe owns.
        unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    }

    /// False once every write end of the pipe is closed.
    fn is_still_open(pipe: &mut std::io::PipeReader) -> bool {
        use std::io::Read;
        match pipe.read(&mut [0u8; 1]) {
            Ok(0) => false,
            Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
            Ok(_) => true,
        }
    }

    pub(crate) fn android_session() -> (Session, UnixStream, UnixStream) {
        android_session_with_options(false, false)
    }

    fn android_session_with_options(
        nonblocking: bool,
        published: bool,
    ) -> (Session, UnixStream, UnixStream) {
        let (main, peer) = UnixStream::pair().unwrap();
        let (side, side_peer) = UnixStream::pair().unwrap();
        side.set_nonblocking(nonblocking).unwrap();
        let state = Arc::try_unwrap(memfd(65536)).ok().unwrap();
        state.store32(0, wire::STATE_MAGIC, Ordering::Relaxed);
        state.store32(4, wire::MAJOR as u32, Ordering::Relaxed);
        state.store64(8, 7, Ordering::Relaxed);
        state.store32(16, wire::state::HEADER as u32, Ordering::Relaxed);
        state.store32(20, wire::state::HEAD_STRIDE as u32, Ordering::Relaxed);
        let feedback = Arc::try_unwrap(memfd(65536)).ok().unwrap();
        let region = |id| Region {
            id,
            kind: if id == 1 {
                wire::KIND_STATE
            } else {
                wire::KIND_FEEDBACK
            },
            storage: 1,
            access: if id == 1 {
                wire::ACCESS_READ
            } else {
                wire::ACCESS_READ | wire::ACCESS_WRITE
            },
            size: 65536,
            payload: vec![],
        };
        let mut regions = HashMap::new();
        regions.insert(1, (region(1), Backing::Shm(Arc::new(state))));
        regions.insert(2, (region(2), Backing::Shm(Arc::new(feedback))));
        let welcome = Welcome {
            major: 4,
            minor: 0,
            features: 0,
            session_id: 7,
            viewer_id: 1,
            state_region: 1,
            feedback_region: 2,
            credit: 1,
            max_viewers: 1,
            name: "peer".into(),
            accepts: vec![wire::Accept {
                name: if published {
                    wire::EXT_AHB
                } else {
                    wire::ANDROID_AHB_EXT
                }
                .into(),
                version: 1,
                index: 1,
                payload: if published {
                    wire::AHB_ACCEPT.to_vec()
                } else {
                    vec![]
                },
            }],
        };
        let session = Session::finish(
            main,
            Reader::new(),
            welcome,
            regions,
            vec![],
            vec![],
            vec![1, 6],
            PortTable::new(release_port),
            Some(side.into()),
        )
        .unwrap();
        (session, peer, side_peer)
    }

    #[test]
    fn published_android_frame_waits_for_its_side_handle_and_releases_on_drop() {
        use std::io::Write;
        use std::os::fd::AsRawFd;

        let (mut session, mut peer, mut side) = android_session_with_options(false, true);
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XR24,
            stride: 256,
            slot_region: vec![3],
            pointer_mode: 0,
            credit: 2,
            label: "test".into(),
        };
        peer.write_all(&head.encode()).unwrap();
        peer.write_all(&published_region(3).encode()).unwrap();
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 1,
            damage: wire::Damage::Whole,
        };
        peer.write_all(&frame.encode()).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::Head(_))
        ));
        assert!(session
            .recv(Some(Duration::from_millis(25)))
            .unwrap()
            .is_none());

        side.write_all(b"DAHB").unwrap();
        side.write_all(&3u32.to_le_bytes()).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        let Some(Event::AndroidRegion(slot)) = session.recv(Some(EVENT_WAIT)).unwrap() else {
            panic!("expected the Android region before its frame");
        };
        assert!(!slot.needs_initial_release());
        slot.import_ready().unwrap();
        let Some(Event::AndroidFrame(lease)) = session.recv(Some(EVENT_WAIT)).unwrap() else {
            panic!("expected the deferred Android frame");
        };
        assert_eq!((lease.fourcc, lease.stride), (wire::FOURCC_AB24, 64));
        let handle = session.handle();
        handle.begin_android_drain().unwrap();
        let error = handle
            .finish_android_drain(Duration::from_millis(100))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        drop(lease);
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            1
        );
        handle
            .finish_android_drain(Duration::from_millis(100))
            .unwrap();
        drop(side);
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Closed)
        ));
        let mut bytes = Vec::new();
        peer.read_to_end(&mut bytes).unwrap();
        assert!(
            bytes.is_empty(),
            "the released producer has no private drain or readiness messages"
        );
    }

    #[test]
    fn a_published_handle_receive_failing_during_local_close_is_closed() {
        use std::io::Write;

        for local_close in [false, true] {
            let (mut session, _peer, mut side) = android_session_with_options(false, true);
            side.write_all(b"DAHB").unwrap();
            side.write_all(&3u32.to_le_bytes()).unwrap();
            session.read_android_header().unwrap();
            session.start_android_worker().unwrap();
            if local_close {
                session.handle().close();
            }
            side.shutdown(std::net::Shutdown::Write).unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while !session.android.worker.as_ref().unwrap().join.is_finished() {
                assert!(
                    std::time::Instant::now() < until,
                    "buffer receive did not finish"
                );
                std::thread::yield_now();
            }

            let result = session
                .recv(Some(Duration::ZERO))
                .err()
                .expect("receive should end");
            if local_close {
                assert!(matches!(result, SessionError::Closed), "{result:?}");
            } else {
                assert!(matches!(result, SessionError::Protocol(reason)
                    if reason.contains("Android buffer receive")));
            }
        }
    }

    #[test]
    fn malformed_android_side_record_ends_the_session() {
        use std::io::Write;
        let (mut session, mut peer, mut side_peer) = android_session();
        side_peer.write_all(&[0; 32]).unwrap();
        let error = match session.recv(Some(EVENT_WAIT)) {
            Err(e) => e,
            _ => panic!("accepted a malformed side record"),
        };
        assert!(error.to_string().contains("Android side channel header"));
        peer.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut byte = [0];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn android_side_socket_is_blocking_for_native_handle_receive() {
        use std::os::fd::AsRawFd;
        let (session, _peer, _side) = android_session_with_options(true, false);
        let fd = session.android.side.as_ref().unwrap().as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0);
    }

    #[test]
    fn retiring_a_waiting_android_region_discards_its_late_handle() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, mut peer, mut side) = android_session();
        session.accept_android_region(android_region(3)).unwrap();
        peer.write_all(&wire::region_gone(3)).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::RegionGone(3))
        ));
        side.write_all(&android_header(1, 3)).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        assert!(session
            .recv(Some(Duration::from_millis(100)))
            .unwrap()
            .is_none());
        assert!(session.android.pending.is_empty());
    }

    #[test]
    fn late_android_handle_must_match_retired_generation() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, mut peer, mut side) = android_session();
        session.accept_android_region(android_region(3)).unwrap();
        peer.write_all(&wire::region_gone(3)).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::RegionGone(3))
        ));
        side.write_all(&android_header(2, 3)).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("duplicate or excessive")));
    }

    #[test]
    fn released_android_lease_token_cannot_be_replayed() {
        let (mut session, _peer, _side) = android_session();
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(Head {
                head: 0,
                flags: wire::HEAD_PRESENT,
                mode_serial: 1,
                source_index: 0,
                width: 16,
                height: 8,
                refresh_mhz: 60000,
                fourcc: wire::FOURCC_XR24,
                stride: 64,
                slot_region: vec![3],
                pointer_mode: 0,
                credit: 1,
                label: "test".into(),
            }),
            ..Default::default()
        });
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 1,
            damage: wire::Damage::Whole,
        };
        assert!(session.on_frame(frame.clone()).is_err());
        slot.import_ready().unwrap();
        session.on_frame(frame.clone()).unwrap();
        drop(session.pending.pop_front().unwrap());
        assert!(session.on_frame(frame).is_err());
    }

    #[test]
    fn abort_discards_undelivered_android_slots() {
        let (mut session, _peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        session.abort_android();
        assert!(session.pending.is_empty());
        assert!(!session.android_gate().busy());
    }

    #[test]
    fn retired_android_slot_cannot_send_import_ready() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        peer.write_all(&wire::region_gone(3)).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::RegionGone(3))
        ));
        assert_eq!(
            slot.import_ready().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(!slot.import_ready_until(std::time::Instant::now()).unwrap());
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert_eq!(
            peer.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn stopped_peer_does_not_deadlock_region_retirement_during_ready() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        let mut filler = session.sock.try_clone().unwrap();
        filler.set_nonblocking(true).unwrap();
        while filler.write(&[0; 4096]).is_ok() {}
        filler.set_nonblocking(false).unwrap();
        let observed = slot.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let ready = std::thread::spawn(move || {
            tx.send(slot.import_ready()).unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            if matches!(
                observed.state.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "writer did not hold the slot lock"
            );
            std::thread::yield_now();
        }
        peer.write_all(&wire::region_gone(3)).unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let receiver = std::thread::spawn(move || {
            let result = session.recv(Some(Duration::from_secs(3)));
            done_tx
                .send(result.is_err() || matches!(result, Ok(Some(Event::RegionGone(3)))))
                .unwrap();
        });
        let result = done_rx.recv_timeout(Duration::from_secs(2));
        peer.shutdown(std::net::Shutdown::Both).unwrap();
        let ready_result = rx.recv_timeout(Duration::from_secs(2));
        ready.join().unwrap();
        receiver.join().unwrap();
        assert!(result.unwrap());
        assert!(ready_result.unwrap().is_err());
    }

    #[test]
    fn disconnect_interrupts_blocked_import_ready_write() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        let mut filler = session.sock.try_clone().unwrap();
        filler.set_nonblocking(true).unwrap();
        while filler.write(&[0; 4096]).is_ok() {}
        filler.set_nonblocking(false).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            tx.send(slot.import_ready()).unwrap();
        });
        std::thread::sleep(Duration::from_millis(20));
        session.shared.fail();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        writer.join().unwrap();
        let mut data = Vec::new();
        peer.read_to_end(&mut data).unwrap();
    }

    #[test]
    fn lost_gpu_closes_the_session_without_releasing_its_frame() {
        let (session, mut peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        let buffer = Arc::new(AndroidBuffer(file.into(), 1, 3));
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 7,
            damage: wire::Damage::Whole,
        };
        let lease = AndroidFrameLease {
            shared: session.shared.clone(),
            frame,
            buffer,
            width: 16,
            height: 8,
            stride: 64,
            fourcc: wire::FOURCC_XR24,
            stale_mode: false,
            live: true,
        };
        let shared = session.shared.clone();
        lease.fail();
        drop(lease);
        assert_eq!(
            shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            0
        );
        let mut byte = [0];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
    }

    #[test]
    fn drain_closes_if_import_ready_is_blocked() {
        use std::io::Write;
        let (mut session, _peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        let observed = slot.clone();
        let mut filler = session.sock.try_clone().unwrap();
        filler.set_nonblocking(true).unwrap();
        while filler.write(&[0; 4096]).is_ok() {}
        filler.set_nonblocking(false).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            tx.send(slot.import_ready()).unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !matches!(
            observed.state.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(session.handle().begin_android_drain().is_err());
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        writer.join().unwrap();
    }

    #[test]
    fn renderer_work_stops_before_drain_waits_for_blocked_request() {
        use std::io::Write;
        let (mut session, _peer, _side) = android_session();
        session
            .shared
            .heads
            .lock()
            .unwrap()
            .push(HeadState::default());
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        let viewer = Arc::new(super::super::super::viewer::Viewer::new());
        viewer.set_test_session(session.handle());
        viewer.queue_android_slot(slot).unwrap();
        let mut filler = session.sock.try_clone().unwrap();
        filler.set_nonblocking(true).unwrap();
        while filler.write(&[0; 4096]).is_ok() {}
        filler.set_nonblocking(false).unwrap();
        let handle = session.handle();
        let writer = std::thread::spawn(move || {
            let _ = handle.request(0, false);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !matches!(
            session.shared.android_request_gate.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let draining = viewer.clone();
        let thread = std::thread::spawn(move || draining.begin_android_drain());
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !viewer.is_test_draining() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(viewer.take_pending_import().is_none());
        assert!(thread.join().unwrap().is_err());
        writer.join().unwrap();
    }

    #[test]
    fn android_drain_releases_inflight_frame_before_accepting_ack() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XR24,
            stride: 64,
            slot_region: vec![3],
            pointer_mode: 0,
            credit: 1,
            label: "test".into(),
        };
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(head.clone()),
            ..Default::default()
        });
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        slot.import_ready().unwrap();
        let mut ready = [0u8; 32];
        peer.read_exact(&mut ready).unwrap();
        let viewer = Arc::new(super::super::super::viewer::Viewer::new());
        let handle = session.handle();
        viewer.set_test_session(handle.clone());
        viewer.event(Event::Head(head), &handle, &|| {});
        viewer.begin_android_drain().unwrap();
        let shared = session.shared.clone();
        let v = viewer.clone();
        let h = handle.clone();
        let reader = std::thread::spawn(move || loop {
            match session.recv(Some(Duration::from_secs(2))) {
                Ok(Some(event)) => v.event(event, &h, &|| {}),
                Ok(None) => continue,
                Err(_) => break,
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            tx.send(handle.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        // The viewer's own frame request comes first. The frame is in flight
        // once the drain request is out, and an ack is invalid before it.
        peer.set_read_timeout(Some(EVENT_WAIT)).unwrap();
        loop {
            let mut header = [0u8; 8];
            peer.read_exact(&mut header).unwrap();
            let len = u32::from_le_bytes(header[4..8].try_into().unwrap()).max(8) as usize;
            peer.read_exact(&mut vec![0; len - 8]).unwrap();
            if u16::from_le_bytes(header[0..2].try_into().unwrap()) == wire::ext_type(1, 3) {
                break;
            }
        }
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 7,
            damage: wire::Damage::Whole,
        };
        peer.write_all(&frame.encode()).unwrap();
        let deadline = std::time::Instant::now() + EVENT_WAIT;
        while shared
            .feedback
            .load64(wire::feedback::HEADER, Ordering::Acquire)
            != 7
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let mut ack = wire::Out::new(wire::ext_type(1, 4), wire::F_MUST);
        ack.u64(7).u64(1);
        peer.write_all(&ack.finish()).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
        assert!(matches!(
            viewer.take(0, &mut Vec::new()),
            crate::Taken::Nothing
        ));
        waiter.join().unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn viewer_drain_closes_only_after_producer_ack() {
        use std::io::Write;
        let (mut session, mut peer, side) = android_session();
        let viewer = Arc::new(super::super::super::viewer::Viewer::new());
        viewer.set_test_session(session.handle());
        viewer.begin_android_drain().unwrap();
        let reader = std::thread::spawn(move || session.recv(None));
        let (tx, rx) = std::sync::mpsc::channel();
        let draining = viewer.clone();
        let waiter = std::thread::spawn(move || {
            tx.send(draining.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        let mut request = [0u8; 24];
        peer.read_exact(&mut request).unwrap();
        assert!(rx.try_recv().is_err());
        let mut ack = wire::Out::new(wire::ext_type(1, 4), wire::F_MUST);
        ack.u64(7).u64(1);
        peer.write_all(&ack.finish()).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
        let mut byte = [0];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
        drop(side);
        waiter.join().unwrap();
        assert!(matches!(reader.join().unwrap(), Err(SessionError::Closed)));
        assert!(viewer.android_terminal_error().is_none());
    }

    #[test]
    fn repeated_android_drain_waiters_share_one_request() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let handle = session.handle();
        let reader = std::thread::spawn(move || {
            let _ = session.recv(None);
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let first = handle.clone();
        let second = handle.clone();
        let tx2 = tx.clone();
        let one = std::thread::spawn(move || {
            tx.send(first.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        let two = std::thread::spawn(move || {
            tx2.send(second.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        let mut request = [0u8; 24];
        peer.read_exact(&mut request).unwrap();
        let mut ack = wire::Out::new(wire::ext_type(1, 4), wire::F_MUST);
        ack.u64(7).u64(1);
        peer.write_all(&ack.finish()).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
        one.join().unwrap();
        two.join().unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn a_drain_waiter_arriving_after_the_acknowledgement_closed_the_session_succeeds() {
        let (session, _peer, _side) = android_session();
        let handle = session.handle();
        // Holding the gate keeps the waiter past its acknowledged check and
        // short of the closed check.
        let gate = session.shared.android_request_gate.lock().unwrap();
        let waiter =
            std::thread::spawn(move || handle.finish_android_drain(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(50));
        session.shared.android_drain.lock().unwrap().acknowledged = true;
        session.shared.fail();
        drop(gate);
        waiter.join().unwrap().unwrap();
    }

    #[test]
    fn android_drain_eof_is_not_completion() {
        let (mut session, mut peer, _side) = android_session();
        let handle = session.handle();
        let reader = std::thread::spawn(move || session.recv(None));
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            tx.send(handle.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        let mut request = [0u8; 24];
        peer.read_exact(&mut request).unwrap();
        peer.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        waiter.join().unwrap();
        assert!(reader.join().unwrap().is_err());
    }

    #[test]
    fn android_drain_timeout_closes_without_claiming_completion() {
        let (mut session, mut peer, _side) = android_session();
        let handle = session.handle();
        let reader = std::thread::spawn(move || {
            let _ = session.recv(None);
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let draining = handle.clone();
        let waiter = std::thread::spawn(move || {
            tx.send(draining.finish_android_drain(Duration::from_millis(100)))
                .unwrap();
        });
        let mut request = [0u8; 24];
        peer.read_exact(&mut request).unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        let mut byte = [0];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
        waiter.join().unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn android_drain_refuses_to_start_with_gpu_leases_active() {
        let (session, mut peer, _side) = android_session();
        session
            .shared
            .android_leases
            .lock()
            .unwrap()
            .insert((0, 0), (7, true));
        let error = session
            .handle()
            .finish_android_drain(Duration::from_millis(100))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert_eq!(
            peer.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn android_drain_rejects_ack_while_a_lease_is_active() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let shared = session.shared.clone();
        let handle = session.handle();
        let reader = std::thread::spawn(move || session.recv(None));
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            tx.send(handle.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        let mut request = [0u8; 24];
        peer.read_exact(&mut request).unwrap();
        shared
            .android_leases
            .lock()
            .unwrap()
            .insert((0, 0), (7, true));
        let mut ack = wire::Out::new(wire::ext_type(1, 4), wire::F_MUST);
        ack.u64(7).u64(1);
        peer.write_all(&ack.finish()).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        assert!(
            matches!(reader.join().unwrap(), Err(SessionError::Protocol(reason)) if reason.contains("drain acknowledgement"))
        );
        waiter.join().unwrap();
    }

    #[test]
    fn android_drain_rejects_wrong_ack_serial() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let handle = session.handle();
        let reader = std::thread::spawn(move || session.recv(None));
        let (tx, rx) = std::sync::mpsc::channel();
        let draining = handle.clone();
        let waiter = std::thread::spawn(move || {
            tx.send(draining.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        let mut request = [0u8; 24];
        peer.read_exact(&mut request).unwrap();
        let mut ack = wire::Out::new(wire::ext_type(1, 4), wire::F_MUST);
        ack.u64(7).u64(2);
        peer.write_all(&ack.finish()).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        assert!(
            matches!(reader.join().unwrap(), Err(SessionError::Protocol(reason)) if reason.contains("drain acknowledgement"))
        );
        waiter.join().unwrap();
    }

    #[test]
    fn android_drain_waits_for_matching_producer_ack() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let handle = session.handle();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let timeout = Some(Duration::from_secs(2));
            while session.recv(timeout).is_ok() {}
        });
        let draining = handle.clone();
        let waiter = std::thread::spawn(move || {
            tx.send(draining.finish_android_drain(Duration::from_secs(1)))
                .unwrap();
        });
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut request = [0u8; 24];
        if peer.read_exact(&mut request).is_err() {
            handle.close();
            waiter.join().unwrap();
            reader.join().unwrap();
            panic!("no Android drain request");
        }
        assert_eq!(
            u16::from_le_bytes(request[0..2].try_into().unwrap()),
            wire::ext_type(1, 3)
        );
        let serial = u64::from_le_bytes(request[16..24].try_into().unwrap());
        let mut ack = wire::Out::new(wire::ext_type(1, 4), wire::F_MUST);
        ack.u64(7).u64(serial);
        peer.write_all(&ack.finish()).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_ok());
        waiter.join().unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn android_drain_closes_if_a_frame_request_is_blocked() {
        use std::io::Write;
        let (session, _peer, _side) = android_session();
        session
            .shared
            .heads
            .lock()
            .unwrap()
            .push(HeadState::default());
        let mut filler = session.sock.try_clone().unwrap();
        filler.set_nonblocking(true).unwrap();
        while filler.write(&[0; 4096]).is_ok() {}
        filler.set_nonblocking(false).unwrap();
        let handle = session.handle();
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            tx.send(handle.request(0, false)).unwrap();
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !matches!(
            session.shared.android_request_gate.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let result = session.handle().begin_android_drain();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_err());
        writer.join().unwrap();
    }

    #[test]
    fn android_slot_cannot_ack_after_drain_begins() {
        let (mut session, mut peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        session.handle().begin_android_drain().unwrap();
        assert_eq!(
            slot.import_ready().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        peer.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert_eq!(
            peer.read(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn repeated_drain_start_keeps_pending_frames_released() {
        let (session, _peer, _side) = android_session();
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.set_test_session(session.handle());
        viewer.begin_android_drain().unwrap();
        viewer.begin_android_drain().unwrap();
        assert!(session.handle().request(0, false).is_err());
    }

    #[test]
    fn late_android_slot_keeps_the_drain_connection_open() {
        let (mut session, _peer, _side) = android_session();
        let viewer = crate::v4::viewer::Viewer::new();
        let handle = session.handle();
        viewer.set_test_session(handle.clone());
        viewer.begin_android_drain().unwrap();

        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        viewer.event(session.pending.pop_front().unwrap(), &handle, &|| {});

        assert!(!session.shared.closed.load(Ordering::Acquire));
        assert!(viewer.take_pending_import().is_none());
    }

    #[test]
    fn renderer_cannot_take_android_work_after_drain_begins() {
        let (mut session, _peer, _side) = android_session();
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XR24,
            stride: 64,
            slot_region: vec![3],
            pointer_mode: 0,
            credit: 1,
            label: "test".into(),
        };
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(head.clone()),
            ..Default::default()
        });
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        slot.import_ready().unwrap();
        session
            .on_frame(Frame {
                head: 0,
                region: 3,
                serial: 1,
                mode_serial: 1,
                sample_ns: 0,
                publish_ns: 0,
                guest_ns: 0,
                lease: 0,
                frame_flags: 0,
                input_seq: 0,
                lease_seq: 7,
                damage: wire::Damage::Whole,
            })
            .unwrap();
        let frame = session.pending.pop_front().unwrap();
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.set_test_session(session.handle());
        viewer.event(Event::Head(head), &session.handle(), &|| {});
        viewer.event(Event::AndroidRegion(slot), &session.handle(), &|| {});
        viewer.begin_android_drain().unwrap();
        viewer.event(frame, &session.handle(), &|| {});
        assert!(viewer.take_pending_import().is_none());
        assert!(matches!(
            viewer.take(0, &mut Vec::new()),
            crate::Taken::Nothing
        ));
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            7
        );
    }

    #[test]
    fn beginning_android_drain_releases_pending_frame_without_requesting_more() {
        let (mut session, mut peer, _side) = android_session();
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XR24,
            stride: 64,
            slot_region: vec![3],
            pointer_mode: 0,
            credit: 1,
            label: "test".into(),
        };
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(head.clone()),
            ..Default::default()
        });
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        slot.import_ready().unwrap();
        let mut ack = [0u8; 32];
        peer.read_exact(&mut ack).unwrap();
        session
            .on_frame(Frame {
                head: 0,
                region: 3,
                serial: 1,
                mode_serial: 1,
                sample_ns: 0,
                publish_ns: 0,
                guest_ns: 0,
                lease: 0,
                frame_flags: 0,
                input_seq: 0,
                lease_seq: 7,
                damage: wire::Damage::Whole,
            })
            .unwrap();
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.set_test_session(session.handle());
        viewer.event(Event::Head(head), &session.handle(), &|| {});
        viewer.event(
            session.pending.pop_front().unwrap(),
            &session.handle(),
            &|| {},
        );
        viewer.begin_android_drain().unwrap();
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            7
        );
        assert!(session.handle().request(0, false).is_err());
    }

    #[test]
    fn viewer_wakes_on_head_credit_change_while_hidden() {
        let (session, _peer, _side) = android_session();
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.set_android_renderer_ready(true);
        viewer.set_visible(false);
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XR24,
            stride: 64,
            slot_region: vec![3],
            pointer_mode: 0,
            credit: 1,
            label: "test".into(),
        };
        let wakes = std::sync::atomic::AtomicUsize::new(0);
        viewer.event(Event::Head(head), &session.handle(), &|| {
            wakes.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn viewer_wakes_when_an_android_slot_retires() {
        let (session, _peer, _side) = android_session();
        let viewer = super::super::super::viewer::Viewer::new();
        let wakes = std::sync::atomic::AtomicUsize::new(0);
        viewer.event(Event::RegionGone(3), &session.handle(), &|| {
            wakes.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn viewer_wakes_when_a_hidden_android_slot_retires() {
        let (session, _peer, _side) = android_session();
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.set_android_renderer_ready(true);
        viewer.set_visible(false);
        let wakes = std::sync::atomic::AtomicUsize::new(0);
        viewer.event(Event::RegionGone(3), &session.handle(), &|| {
            wakes.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn android_slot_work_exposes_validated_identity_and_dimensions() {
        let (mut session, mut peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 42))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        assert_eq!(slot.allocation_id(), 42);
        assert_eq!(slot.dimensions(), (16, 8));
        assert!(!slot.is_retired());
        use std::io::Write;
        peer.write_all(&wire::region_gone(3)).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::RegionGone(3))
        ));
        assert!(slot.is_retired());
    }

    #[test]
    fn android_import_work_queue_has_a_fixed_bound() {
        let (mut session, _peer, _side) = android_session();
        let viewer = super::super::super::viewer::Viewer::new();
        for id in 3..20 {
            let file = std::fs::File::open("/dev/null").unwrap();
            session
                .install_android_slot(
                    android_region(id),
                    AndroidBuffer(file.into(), 1, u64::from(id)),
                )
                .unwrap();
            let slot = match session.pending.pop_front().unwrap() {
                Event::AndroidRegion(slot) => slot,
                _ => unreachable!(),
            };
            if id < 19 {
                viewer.queue_android_slot(slot).unwrap();
            } else {
                assert!(viewer.queue_android_slot(slot).is_err());
            }
        }
    }

    #[test]
    fn viewer_returns_android_frame_without_copying_pixels() {
        let (mut session, _peer, _side) = android_session();
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XB24,
            stride: 64,
            slot_region: vec![3],
            pointer_mode: 0,
            credit: 1,
            label: "test".into(),
        };
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(head.clone()),
            ..Default::default()
        });
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => unreachable!(),
        };
        let viewer = super::super::super::viewer::Viewer::new();
        let handle = session.handle();
        viewer.event(Event::Head(head), &handle, &|| {});
        viewer.event(Event::AndroidRegion(slot.clone()), &handle, &|| {});
        slot.import_ready().unwrap();
        session
            .on_frame(Frame {
                head: 0,
                region: 3,
                serial: 1,
                mode_serial: 1,
                sample_ns: 0,
                publish_ns: 0,
                guest_ns: 0,
                lease: 0,
                frame_flags: 0,
                input_seq: 0,
                lease_seq: 1,
                damage: wire::Damage::Whole,
            })
            .unwrap();
        viewer.event(session.pending.pop_front().unwrap(), &handle, &|| {});
        let mut pixels = vec![1, 2, 3];
        let taken = viewer.take(0, &mut pixels);
        assert!(
            matches!(taken, crate::Taken::Imported(frame) if !frame.swap_rb),
            "Android slots carry RGBA independently of the source head format"
        );
        assert!(pixels.is_empty());
        assert_eq!(viewer.stats().copied_bytes, 0);
    }

    #[test]
    fn viewer_holds_two_android_frames_without_copying_and_wakes_on_invalidation() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        session.welcome.credit = 2;
        let head = Head {
            head: 0,
            flags: wire::HEAD_PRESENT,
            mode_serial: 1,
            source_index: 0,
            width: 16,
            height: 8,
            refresh_mhz: 60000,
            fourcc: wire::FOURCC_XR24,
            stride: 64,
            slot_region: vec![3, 4],
            pointer_mode: 0,
            credit: 2,
            label: "test".into(),
        };
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(head.clone()),
            ..Default::default()
        });
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.set_android_renderer_ready(true);
        let handle = session.handle();
        let wakes = std::sync::atomic::AtomicUsize::new(0);
        let wake = || {
            wakes.fetch_add(1, Ordering::SeqCst);
        };
        viewer.event(Event::Head(head.clone()), &handle, &wake);
        let mut slots = Vec::new();
        for id in [3, 4] {
            let file = std::fs::File::open("/dev/null").unwrap();
            session
                .install_android_slot(
                    android_region(id),
                    AndroidBuffer(file.into(), 1, u64::from(id)),
                )
                .unwrap();
            let Event::AndroidRegion(slot) = session.pending.pop_front().unwrap() else {
                panic!("expected slot")
            };
            slot.import_ready().unwrap();
            viewer.event(Event::AndroidRegion(slot.clone()), &handle, &wake);
            slots.push(slot);
        }
        let frame = |region, serial, lease| Frame {
            head: 0,
            region,
            serial,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 1,
            damage: wire::Damage::Whole,
        };
        let mut pixels = vec![0xaa];
        session.on_frame(frame(3, 1, 0)).unwrap();
        viewer.event(session.pending.pop_front().unwrap(), &handle, &wake);
        let crate::Taken::Imported(first) = viewer.take(0, &mut pixels) else {
            panic!("expected first frame")
        };
        assert!(pixels.is_empty());
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            0
        );
        session.on_frame(frame(4, 2, 1)).unwrap();
        viewer.event(session.pending.pop_front().unwrap(), &handle, &wake);
        let crate::Taken::Imported(second) = viewer.take(0, &mut pixels) else {
            panic!("expected second frame")
        };
        assert!(pixels.is_empty());
        assert_eq!(viewer.stats().copied_bytes, 0);
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            0
        );
        drop(second);
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER + 8, Ordering::Acquire),
            1
        );

        let before = wakes.load(Ordering::SeqCst);
        let mut changed = head;
        changed.mode_serial = 2;
        changed.credit = 1;
        changed.slot_region = vec![4];
        viewer.event(Event::Head(changed), &handle, &wake);
        let current = viewer.android_display_head(0).unwrap();
        assert_eq!(
            (current.mode_serial, current.credit, current.slots),
            (2, 1, vec![4])
        );
        assert!(wakes.load(Ordering::SeqCst) > before);
        peer.write_all(&wire::region_gone(3)).unwrap();
        let event = session.recv(Some(EVENT_WAIT)).unwrap().unwrap();
        let before = wakes.load(Ordering::SeqCst);
        viewer.event(event, &handle, &wake);
        assert!(slots[0].is_retired());
        assert!(wakes.load(Ordering::SeqCst) > before);
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            0
        );
        drop(first);
        assert_eq!(
            session
                .shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            1
        );
    }

    #[test]
    fn viewer_exposes_android_slot_for_render_thread_import() {
        let (mut session, _peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        let viewer = super::super::super::viewer::Viewer::new();
        viewer.queue_android_slot(slot).unwrap();
        let work = viewer.take_pending_import().expect("pending import");
        assert_eq!(
            work.as_any()
                .downcast_ref::<AndroidSlot>()
                .unwrap()
                .region
                .id,
            3
        );
        assert!(viewer.take_pending_import().is_none());
    }

    #[test]
    fn failed_android_import_ready_closes_the_session() {
        let (mut session, peer, _side) = android_session();
        let file = std::fs::File::open("/dev/null").unwrap();
        session
            .install_android_slot(android_region(3), AndroidBuffer(file.into(), 1, 3))
            .unwrap();
        let slot = match session.pending.pop_front().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        drop(peer);
        assert!(slot.import_ready().is_err());
        assert!(session.shared.closed.load(Ordering::Acquire));
    }

    #[test]
    fn android_handshake_rejects_wrong_state_and_feedback_access() {
        let (main, _peer) = UnixStream::pair().unwrap();
        let mut regions = HashMap::new();
        let region = |id, kind, access| Region {
            id,
            kind,
            storage: wire::STORAGE_SHM,
            access,
            size: 65536,
            payload: vec![],
        };
        regions.insert(
            1,
            (
                region(1, wire::KIND_STATE, wire::ACCESS_WRITE),
                Backing::Shm(memfd(65536)),
            ),
        );
        regions.insert(
            2,
            (
                region(2, wire::KIND_FEEDBACK, wire::ACCESS_READ),
                Backing::Shm(memfd(65536)),
            ),
        );
        let welcome = Welcome {
            major: 4,
            minor: 0,
            features: 0,
            session_id: 7,
            viewer_id: 1,
            state_region: 1,
            feedback_region: 2,
            credit: 1,
            max_viewers: 1,
            name: "peer".into(),
            accepts: vec![wire::Accept {
                name: wire::ANDROID_AHB_EXT.into(),
                version: 1,
                index: 1,
                payload: vec![],
            }],
        };
        assert!(
            matches!(Session::finish(main, Reader::new(), welcome, regions, vec![], vec![], vec![1, 6], PortTable::new(release_port), None),
            Err(SessionError::Protocol(reason)) if reason.contains("state and feedback"))
        );
    }

    #[test]
    fn android_handshake_rejects_reused_state_and_feedback_ids() {
        use std::io::Write;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 1,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 1,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![wire::Accept {
                    name: wire::ANDROID_AHB_EXT.into(),
                    version: 1,
                    index: 1,
                    payload: vec![],
                }],
            };
            peer.write_all(&welcome.encode()).unwrap();
        });
        let p = HelloParams {
            storage: vec![wire::STORAGE_ANDROID_HARDWARE_BUFFER],
            offers: vec![wire::Offer {
                name: wire::ANDROID_AHB_EXT.into(),
                version_min: 1,
                version_max: 1,
                payload: vec![],
            }],
            ..Default::default()
        };
        let result = Session::connect(viewer, &p);
        thread.join().unwrap();
        assert!(
            matches!(result, Err(SessionError::Protocol(reason)) if reason.contains("state and feedback"))
        );
    }

    #[test]
    fn android_frame_cannot_name_a_shared_memory_state_region() {
        let (mut session, _peer, _side) = android_session();
        session.regions.insert(3, Backing::Shm(memfd(65536)));
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(Head {
                head: 0,
                flags: wire::HEAD_PRESENT,
                mode_serial: 1,
                source_index: 0,
                width: 16,
                height: 8,
                refresh_mhz: 60000,
                fourcc: wire::FOURCC_XR24,
                stride: 64,
                slot_region: vec![3],
                pointer_mode: 0,
                credit: 1,
                label: "test".into(),
            }),
            ..Default::default()
        });
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 1,
            damage: wire::Damage::Whole,
        };
        assert!(
            matches!(session.on_frame(frame), Err(SessionError::Protocol(reason))
            if reason.contains("not an Android slot"))
        );
    }

    #[test]
    fn android_frame_before_handle_is_rejected() {
        let (mut session, _peer, _side) = android_session();
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(Head {
                head: 0,
                flags: wire::HEAD_PRESENT,
                mode_serial: 1,
                source_index: 0,
                width: 16,
                height: 8,
                refresh_mhz: 60000,
                fourcc: wire::FOURCC_XR24,
                stride: 64,
                slot_region: vec![3],
                pointer_mode: 0,
                credit: 1,
                label: "test".into(),
            }),
            ..Default::default()
        });
        session.accept_android_region(android_region(3)).unwrap();
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 1,
            damage: wire::Damage::Whole,
        };
        assert!(session.on_frame(frame).is_err());
    }

    #[test]
    fn android_frame_lease_survives_disconnect_until_gpu_hold_drops() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, mut peer, mut side) = android_session();
        session.shared.heads.lock().unwrap().push(HeadState {
            info: Some(Head {
                head: 0,
                flags: wire::HEAD_PRESENT,
                mode_serial: 1,
                source_index: 0,
                width: 16,
                height: 8,
                refresh_mhz: 60000,
                fourcc: wire::FOURCC_XR24,
                stride: 64,
                slot_region: vec![3],
                pointer_mode: 0,
                credit: 1,
                label: "test".into(),
            }),
            ..Default::default()
        });
        let mut payload = Vec::new();
        for value in [1u32, 16, 8, 1, 16, 0] {
            payload.extend_from_slice(&value.to_le_bytes());
        }
        payload.extend_from_slice(&1u64.to_le_bytes());
        session
            .accept_android_region(Region {
                id: 3,
                kind: wire::KIND_SLOT,
                storage: wire::STORAGE_ANDROID_HARDWARE_BUFFER,
                access: wire::ACCESS_READ,
                size: 512,
                payload,
            })
            .unwrap();
        let frame = Frame {
            head: 0,
            region: 3,
            serial: 1,
            mode_serial: 1,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            lease: 0,
            frame_flags: 0,
            input_seq: 0,
            lease_seq: 1,
            damage: wire::Damage::Whole,
        };
        let header = android_header(1u64, 3u32);
        side.write_all(&header).unwrap();
        // Another thread can reuse a closed descriptor number, so the buffer's
        // release shows as end of file on the pipe's read end.
        let (mut released, fd) = std::io::pipe().unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        drop(fd);
        set_nonblocking(&released);
        let slot = match session.recv(Some(EVENT_WAIT)).unwrap().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        slot.import_ready().unwrap();
        drop(slot);
        session.on_frame(frame).unwrap();
        let lease = match session.pending.pop_front().unwrap() {
            Event::AndroidFrame(lease) => Arc::new(lease),
            _ => panic!("expected an Android frame lease"),
        };
        let shared = lease.shared.clone();
        assert!(session.on_frame(lease.frame.clone()).is_err());
        let gpu_hold = lease.clone();
        peer.write_all(&wire::region_gone(3)).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::RegionGone(3))
        ));
        assert_eq!(session.android_bytes(), 512);
        let (next, _next_peer, _next_side) = android_session();
        next.set_android_gate(session.android_gate());
        assert!(next.android_gate().busy());
        assert_eq!(next.android_bytes(), 512);
        drop(session);
        drop(lease);
        assert!(is_still_open(&mut released));
        assert_eq!(
            shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            0
        );
        drop(gpu_hold);
        assert_eq!(next.android_bytes(), 0);
        assert!(!next.android_gate().busy());
        assert_eq!(
            shared
                .feedback
                .load64(wire::feedback::HEADER, Ordering::Acquire),
            0
        );
        assert!(!is_still_open(&mut released));
    }

    #[test]
    fn android_region_before_ready_is_deferred() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 7,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![wire::Accept {
                    name: wire::ANDROID_AHB_EXT.into(),
                    version: 1,
                    index: 1,
                    payload: vec![],
                }],
            };
            peer.write_all(&welcome.encode()).unwrap();
            let (side, _other) = UnixStream::pair().unwrap();
            let mut side_message =
                wire::Out::new(wire::ext_type(1, 1), wire::F_MUST | wire::F_HANDLE);
            side_message.u64(0);
            send_all(&peer, &side_message.finish(), Some(side.as_raw_fd())).unwrap();
            let region = android_region(3);
            peer.write_all(&region.encode()).unwrap();
            peer.write_all(&wire::ready()).unwrap();
        });
        let p = HelloParams {
            storage: vec![wire::STORAGE_ANDROID_HARDWARE_BUFFER],
            offers: vec![wire::Offer {
                name: wire::ANDROID_AHB_EXT.into(),
                version_min: 1,
                version_max: 1,
                payload: vec![],
            }],
            ..Default::default()
        };
        let error = match Session::connect(viewer, &p) {
            Ok(_) => panic!("accepted a handshake without a state region"),
            Err(e) => e,
        };
        thread.join().unwrap();
        assert!(error.to_string().contains("state and feedback"), "{error}");
    }

    #[test]
    fn android_region_can_arrive_before_its_side_handle() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, mut peer, mut side) = android_session();
        let region = android_region(3);
        peer.write_all(&region.encode()).unwrap();
        let header = android_header(1u64, 3u32);
        side.write_all(&header).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        let slot = match session.recv(Some(EVENT_WAIT)).unwrap().unwrap() {
            Event::AndroidRegion(slot) => slot,
            _ => panic!("expected Android region"),
        };
        slot.import_ready().unwrap();
        let mut ack = [0u8; 32];
        peer.read_exact(&mut ack).unwrap();
        assert_eq!(
            u16::from_le_bytes(ack[0..2].try_into().unwrap()),
            wire::ext_type(1, 2)
        );
        assert_eq!(
            u16::from_le_bytes(ack[2..4].try_into().unwrap()),
            wire::F_MUST
        );
        assert_eq!(u32::from_le_bytes(ack[4..8].try_into().unwrap()), 32);
        assert_eq!(u64::from_le_bytes(ack[8..16].try_into().unwrap()), 7);
        assert_eq!(u64::from_le_bytes(ack[16..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(ack[24..28].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(ack[28..32].try_into().unwrap()), 0);
        assert!(slot.import_ready().is_err());
        assert!(session.android.regions.contains_key(&3));
        assert!(session.android.waiting.is_empty());
    }

    #[test]
    fn android_region_rejects_a_mismatched_buffer_description() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, mut peer, mut side) = android_session();
        let region = android_region(3);
        peer.write_all(&region.encode()).unwrap();
        let header = android_header(1u64, 3u32);
        side.write_all(&header).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[2], Some(fd.as_raw_fd())).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android buffer description")));
    }

    #[test]
    fn failed_android_handle_receive_retires_pending_handles() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        let fd = std::fs::File::open("/dev/null").unwrap();
        for region in [3u32, 4] {
            let header = android_header(1u64, region);
            side.write_all(&header).unwrap();
            if region == 3 {
                send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
            } else {
                side.write_all(&[1]).unwrap();
            }
        }
        assert!(session.recv(Some(EVENT_WAIT)).is_err());
        assert!(session.android.pending.is_empty());
        assert!(session.android.worker.is_none());
    }

    #[test]
    fn repeated_android_region_id_is_rejected_across_generations() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        let fd = std::fs::File::open("/dev/null").unwrap();
        for generation in [1u64, 2] {
            let header = android_header(generation, 3u32);
            side.write_all(&header).unwrap();
            send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        }
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("duplicate or excessive")));
    }

    #[test]
    fn stalled_android_handle_receiver_is_stopped() {
        use std::io::Write;
        let (mut session, _peer, mut side) = android_session();
        let header = android_header(1u64, 3u32);
        side.write_all(&header).unwrap();
        assert!(matches!(session.recv(Some(Duration::from_secs(3))),
            Err(SessionError::Protocol(reason)) if reason.contains("Android side channel stalled")));
        assert!(session.android.worker.is_none());
    }

    #[test]
    fn retired_inflight_handles_count_against_the_slot_limit() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        for id in 3..19 {
            session.accept_android_region(android_region(id)).unwrap();
            peer.write_all(&wire::region_gone(id)).unwrap();
            assert!(matches!(session.recv(Some(EVENT_WAIT)).unwrap(),
                Some(Event::RegionGone(gone)) if gone == id));
        }
        assert!(session.accept_android_region(android_region(100)).is_err());
    }

    #[test]
    fn malformed_android_native_handle_is_a_terminal_protocol_error() {
        use std::io::Write;
        let (mut session, _peer, mut side) = android_session();
        side.write_all(&android_header(1, 3)).unwrap();
        side.write_all(&[1]).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android buffer receive")));
    }

    #[test]
    fn unavailable_android_buffer_identity_is_a_terminal_display_error() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        side.write_all(&android_header(1, 3)).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[5], Some(fd.as_raw_fd())).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Unavailable(reason)) if reason.contains("API 31")));
    }

    #[test]
    fn different_android_regions_cannot_alias_one_allocation() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        let fd = std::fs::File::open("/dev/null").unwrap();
        for id in [3, 4] {
            side.write_all(&android_header(1, id)).unwrap();
            send_all(&side, &[4], Some(fd.as_raw_fd())).unwrap();
        }
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("aliased Android buffer")));
    }

    #[test]
    fn unmatched_handles_share_the_live_slot_limit() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        for id in 3..19 {
            session.accept_android_region(android_region(id)).unwrap();
        }
        side.write_all(&android_header(1, 100)).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android slot limit")));
    }

    #[test]
    fn pending_android_regions_have_a_total_byte_limit() {
        let (mut session, _peer, _side) = android_session();
        for id in 3..6 {
            let mut region = android_region(id);
            region.payload[4..8].copy_from_slice(&16384u32.to_le_bytes());
            region.payload[8..12].copy_from_slice(&8192u32.to_le_bytes());
            region.payload[16..20].copy_from_slice(&16384u32.to_le_bytes());
            region.size = 512 * 1024 * 1024;
            if id < 5 {
                session.accept_android_region(region).unwrap();
            } else {
                assert!(session.accept_android_region(region).is_err());
            }
        }
    }

    #[test]
    fn oversized_unmatched_android_handle_is_rejected() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        side.write_all(&android_header(1, 3)).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[3], Some(fd.as_raw_fd())).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android buffer description out of range")));
    }

    #[test]
    fn side_handle_can_arrive_before_its_region() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, mut peer, mut side) = android_session();
        let header = android_header(1u64, 3u32);
        side.write_all(&header).unwrap();
        let fd = std::fs::File::open("/dev/null").unwrap();
        send_all(&side, &[1], Some(fd.as_raw_fd())).unwrap();
        let deadline = std::time::Instant::now() + EVENT_WAIT;
        while !session.android.pending.contains_key(&(1, 3)) {
            assert!(session
                .recv(Some(Duration::from_millis(100)))
                .unwrap()
                .is_none());
            assert!(std::time::Instant::now() < deadline);
        }
        let region = android_region(3);
        peer.write_all(&region.encode()).unwrap();
        assert!(matches!(
            session.recv(Some(EVENT_WAIT)).unwrap(),
            Some(Event::AndroidRegion(_))
        ));
        assert!(session.android.pending.is_empty());
        assert!(session.android.regions.contains_key(&3));
    }

    #[test]
    fn android_header_read_does_not_consume_following_bytes() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut session, _peer, mut side) = android_session();
        let mut header = [0u8; 32];
        header[..4].copy_from_slice(b"OAHB");
        header[4..6].copy_from_slice(&1u16.to_le_bytes());
        header[6..8].copy_from_slice(&32u16.to_le_bytes());
        header[8..16].copy_from_slice(&7u64.to_le_bytes());
        side.write_all(&header).unwrap();
        side.write_all(b"native").unwrap();
        let _ = session.read_android_header();
        let mut bytes = [0; 6];
        let fd = session.android.side.as_ref().unwrap().as_raw_fd();
        // SAFETY: bytes is writable and remains valid for recv.
        let n = unsafe { libc::recv(fd, bytes.as_mut_ptr().cast(), bytes.len(), libc::MSG_PEEK) };
        assert_eq!(n, 6);
        assert_eq!(&bytes, b"native");
    }

    #[test]
    fn split_android_header_waits_for_the_complete_record() {
        use std::io::Write;
        let (mut session, _peer, mut side) = android_session();
        side.write_all(&[0; 12]).unwrap();
        assert!(session
            .recv(Some(Duration::from_millis(20)))
            .unwrap()
            .is_none());
        side.write_all(&[0; 20]).unwrap();
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android side channel header")));
    }

    #[test]
    fn side_timeout_is_not_starved_by_continuing_main_traffic() {
        use std::io::Write;
        let (mut session, mut peer, _side) = android_session();
        let writer = std::thread::spawn(move || {
            let mut out = wire::Out::new(wire::ty::INPUT_ACK, 0);
            out.u32(1).u32(0);
            let msg = out.finish();
            while peer.write_all(&msg).is_ok() {}
        });
        session.android.header_started = Some(std::time::Instant::now() - Duration::from_secs(3));
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android side channel stalled")));
        drop(session);
        writer.join().unwrap();
    }

    #[test]
    fn side_timeout_is_not_starved_by_queued_main_events() {
        let (mut session, _peer, _side) = android_session();
        session.android.header_started = Some(std::time::Instant::now() - Duration::from_secs(3));
        session.pending.push_back(Event::Unknown { ty: 0x50 });
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android side channel stalled")));
    }

    #[test]
    fn stalled_android_header_ends_the_session() {
        use std::io::Write;
        let (mut session, _peer, mut side) = android_session();
        side.write_all(&[0; 1]).unwrap();
        assert!(matches!(session.recv(Some(Duration::from_secs(3))),
            Err(SessionError::Protocol(reason)) if reason.contains("Android side channel stalled")));
    }

    #[test]
    fn acknowledged_drain_side_eof_is_a_normal_close() {
        let (mut session, _peer, side) = android_session();
        session.shared.android_drain.lock().unwrap().acknowledged = true;
        session.shared.fail();
        drop(side);
        assert!(matches!(
            session.recv(Some(Duration::from_secs(1))),
            Err(SessionError::Closed)
        ));
    }

    #[test]
    fn producer_error_takes_precedence_over_simultaneous_side_eof() {
        use std::io::Write;
        let (mut session, mut peer, side) = android_session();
        peer.write_all(&wire::ErrorMsg::new(wire::err::INTERNAL, "producer failed").encode())
            .unwrap();
        drop(side);
        assert!(matches!(session.recv(Some(Duration::from_secs(1))),
            Err(SessionError::Producer(error)) if error.text == "producer failed"));
    }

    #[test]
    fn android_side_channel_eof_ends_the_session() {
        let (mut session, _peer, side) = android_session();
        drop(side);
        assert!(matches!(session.recv(Some(EVENT_WAIT)),
            Err(SessionError::Protocol(reason)) if reason.contains("Android side channel EOF")));
    }

    #[test]
    fn android_side_channel_rejects_a_non_socket_descriptor() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = wire::Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 1,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![wire::Accept {
                    name: wire::ANDROID_AHB_EXT.into(),
                    version: 1,
                    index: 1,
                    payload: vec![],
                }],
            };
            peer.write_all(&welcome.encode()).unwrap();
            let mut side = wire::Out::new(wire::ext_type(1, 1), wire::F_MUST | wire::F_HANDLE);
            side.u64(0);
            let fd = std::fs::File::open("/dev/null").unwrap();
            send_all(&peer, &side.finish(), Some(fd.as_raw_fd())).unwrap();
        });
        let p = HelloParams {
            storage: vec![wire::STORAGE_ANDROID_HARDWARE_BUFFER],
            offers: vec![wire::Offer {
                name: wire::ANDROID_AHB_EXT.into(),
                version_min: 1,
                version_max: 1,
                payload: vec![],
            }],
            ..Default::default()
        };
        let error = match Session::connect(viewer, &p) {
            Ok(_) => panic!("accepted a non-socket side channel"),
            Err(e) => e,
        };
        thread.join().unwrap();
        assert!(error
            .to_string()
            .contains("Android side channel is not a connected stream"));
    }

    #[test]
    fn android_side_channel_requires_a_descriptor() {
        use std::io::Write;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = wire::Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 1,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![wire::Accept {
                    name: wire::ANDROID_AHB_EXT.into(),
                    version: 1,
                    index: 1,
                    payload: vec![],
                }],
            };
            peer.write_all(&welcome.encode()).unwrap();
            let mut side = wire::Out::new(wire::ext_type(1, 1), wire::F_MUST);
            side.u64(0);
            peer.write_all(&side.finish()).unwrap();
        });
        let p = HelloParams {
            storage: vec![wire::STORAGE_ANDROID_HARDWARE_BUFFER],
            offers: vec![wire::Offer {
                name: wire::ANDROID_AHB_EXT.into(),
                version_min: 1,
                version_max: 1,
                payload: vec![],
            }],
            ..Default::default()
        };
        let error = match Session::connect(viewer, &p) {
            Ok(_) => panic!("accepted a side channel without its descriptor"),
            Err(e) => e,
        };
        thread.join().unwrap();
        assert!(error
            .to_string()
            .contains("Android side channel requires a handle"));
    }

    #[test]
    fn an_unsolicited_android_extension_is_rejected() {
        use std::io::Write;
        let (viewer, mut peer) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            read_hello(&mut peer);
            let welcome = wire::Welcome {
                major: 4,
                minor: 0,
                features: 0,
                session_id: 1,
                viewer_id: 1,
                state_region: 1,
                feedback_region: 2,
                credit: 1,
                max_viewers: 1,
                name: "peer".into(),
                accepts: vec![wire::Accept {
                    name: wire::ANDROID_AHB_EXT.into(),
                    version: 1,
                    index: 1,
                    payload: vec![],
                }],
            };
            peer.write_all(&welcome.encode()).unwrap();
        });
        let error = match Session::connect(viewer, &HelloParams::default()) {
            Ok(_) => panic!("accepted an unsolicited extension"),
            Err(e) => e,
        };
        thread.join().unwrap();
        assert!(error
            .to_string()
            .contains("unsolicited Android hardware buffer extension"));
    }

    #[test]
    fn android_storage_requires_the_side_channel_offer() {
        let (viewer, peer) = UnixStream::pair().unwrap();
        drop(peer);
        let p = HelloParams {
            storage: vec![wire::STORAGE_ANDROID_HARDWARE_BUFFER],
            ..Default::default()
        };
        let error = match Session::connect(viewer, &p) {
            Ok(_) => panic!("accepted Android storage without its extension"),
            Err(e) => e,
        };
        assert!(error
            .to_string()
            .contains("Android hardware buffer extension"));
    }

    #[test]
    fn a_release_stores_the_lease_token_and_resends_an_outstanding_request() {
        let (l, peer) = lease(true);
        let shared = l.shared.clone();
        assert_eq!(released(&l), 0);
        l.release();
        assert_eq!(shared.feedback.load64(64 + 2 * 8, Ordering::Acquire), 77);
        drop(shared);
        let m = sent(peer);
        assert_eq!(m.len(), 32);
        assert_eq!(u16::from_le_bytes([m[0], m[1]]), wire::ty::REQUEST);
        assert_eq!(u64::from_le_bytes(m[16..24].try_into().unwrap()), 5);
        assert_eq!(
            u32::from_le_bytes(m[28..32].try_into().unwrap()),
            0,
            "a retry never carries SAMPLE_NOW"
        );
    }

    #[test]
    fn a_quiet_release_stores_but_sends_nothing() {
        let (l, peer) = lease(true);
        let shared = l.shared.clone();
        l.release_quiet();
        assert_eq!(shared.feedback.load64(64 + 2 * 8, Ordering::Acquire), 77);
        drop(shared);
        assert!(sent(peer).is_empty());
    }

    #[test]
    fn dropping_a_lease_releases_it_once() {
        let (l, peer) = lease(false);
        let shared = l.shared.clone();
        drop(l);
        assert_eq!(shared.feedback.load64(64 + 2 * 8, Ordering::Acquire), 77);
        drop(shared);
        assert!(
            sent(peer).is_empty(),
            "no request outstanding, none re-sent"
        );
    }

    #[test]
    fn a_failed_resend_ends_the_session() {
        let (l, peer) = lease(true);
        let shared = l.shared.clone();
        drop(peer);
        l.release();
        assert!(
            shared.closed.load(Ordering::Acquire),
            "a lost request must not leave the viewer waiting"
        );
    }
}
