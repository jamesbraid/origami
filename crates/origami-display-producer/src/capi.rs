//! The C interface (`include/origami_display_producer.h`). Host callbacks run in
//! `odp_dispatch` on the host's thread; `image_new` and `compose` hold the engine lock.

use crate::board::{Completer, GpuHandle, GpuImage};
use crate::engine::{Config, Engine, GpuAdapter, HeadSpec, Host, InputEvent, LogLevel, RowSample};
use crate::lines::{Marks, Waker, MAX_LINES, MAX_SIDE};
use crate::path::{GpuFault, GpuFaultKind, GpuState};
use crate::plat;
use crate::server::{bind_private, poll_set, step, Ready};
use origami_display_wire::sys::{Passed, UnixListener};
use origami_display_wire::testext::Stimulus;
use origami_display_wire::wire;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;

pub const ODP_HANDLE_NONE: u32 = 0;
pub const ODP_HANDLE_FD: u32 = 1;
pub const ODP_HANDLE_WIN32: u32 = 2;
pub const ODP_HANDLE_MACH: u32 = 3;
pub const ODP_HANDLE_AHB: u32 = 4;

/// `odp_head_set_gpu` states.
pub const ODP_GPU_NONE: u32 = 0;
pub const ODP_GPU_OPENING: u32 = 1;
pub const ODP_GPU_READY: u32 = 2;
pub const ODP_GPU_UNUSABLE: u32 = 3;

/// `odp_compose_done` results; 0 and 1 are `false` and `true`, as callers passed before.
pub const ODP_COMPOSE_FAILED: u32 = 0;
pub const ODP_COMPOSE_OK: u32 = 1;
pub const ODP_COMPOSE_REFUSED: u32 = 2;

pub const ODP_LOG_INFO: u32 = 0;
pub const ODP_LOG_WARN: u32 = 1;

pub const ODP_INPUT_KEY: u32 = 1;
pub const ODP_INPUT_BUTTON: u32 = 2;
pub const ODP_INPUT_REL: u32 = 3;
pub const ODP_INPUT_ABS: u32 = 4;
pub const ODP_INPUT_SYNC: u32 = 5;

pub const ODP_HEAD_UNSUPPORTED: u32 = 1;
/// The head carries 10 bits per channel: see `odp_head_set_wide`.
pub const ODP_MODE_WIDE: u32 = 2;
/// `odp_head_add`: a number no earlier head had, not a removed head's.
pub const ODP_HEAD_FRESH: u32 = 4;

/// Largest cursor side published; a bigger image is dropped.
const CURSOR_SIDE_MAX: u32 = 256;

#[repr(C)]
#[derive(Clone, Copy)]
pub union OdpHandleValue {
    pub fd: i32,
    pub win32: *mut c_void,
    pub mach_port: u32,
    pub ahb: *mut c_void,
}

/// A handle passed in a call. The callee owns it from the call on.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpHandle {
    pub r#type: u32,
    pub reserved: u32,
    pub u: OdpHandleValue,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HandleError {
    None,
    Invalid(&'static str),
    WrongKind,
}

/// Take ownership of `h` as the descriptor or handle this host passes to a viewer.
/// A handle that is refused is left open for the caller to deal with.
pub(crate) fn take_handle(h: OdpHandle) -> Result<Passed, HandleError> {
    // SAFETY: each arm reads the union member the type tag names.
    unsafe {
        match h.r#type {
            ODP_HANDLE_NONE => Err(HandleError::None),
            #[cfg(unix)]
            ODP_HANDLE_FD => {
                use std::os::fd::FromRawFd;
                if h.u.fd < 0 {
                    return Err(HandleError::Invalid("negative descriptor"));
                }
                Ok(Passed::from_raw_fd(h.u.fd))
            }
            #[cfg(windows)]
            ODP_HANDLE_WIN32 => {
                use std::os::windows::io::FromRawHandle;
                let p = h.u.win32;
                if p.is_null() || p as isize == -1 {
                    return Err(HandleError::Invalid("null or invalid handle"));
                }
                Ok(Passed::from_raw_handle(p))
            }
            _ => Err(HandleError::WrongKind),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpConfig {
    pub size: u32,
    pub path: *const c_char,
    pub listen_fd: i32,
    pub max_viewers: u32,
    pub heads: u32,
    pub max_sets_per_head: u32,
    pub max_head_bytes: u64,
    pub max_retained_bytes: u64,
    pub allow_uids: *const u32,
    pub n_allow_uids: u32,
    pub steering: u32,
    pub test: u32,
    /// `ODP_FAULT_*`: make a GPU kind fail, for tests (`x-gpu-buffers-fault`).
    pub fault: u32,
    /// GPU frames sent before the fault starts: zero fails at a start point.
    pub fault_after: u32,
    /// Name prefix of shared memory where the OS names it (macOS); NULL: `/dshm-`.
    pub shm_prefix: *const c_char,
}

pub const ODP_FAULT_NONE: u32 = 0;
pub const ODP_FAULT_ALLOCATE: u32 = 1;
pub const ODP_FAULT_FILL: u32 = 2;
pub const ODP_FAULT_CARRIAGE: u32 = 3;
pub const ODP_FAULT_UNUSABLE: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpInputEvent {
    pub size: u32,
    pub kind: u32,
    pub head: u32,
    pub code: u32,
    pub down: u32,
    pub x: i32,
    pub y: i32,
}

type LogFn = Option<unsafe extern "C" fn(*mut c_void, u32, *const c_char)>;
type InputFn = Option<unsafe extern "C" fn(*mut c_void, u32, *const OdpInputEvent)>;
type TraceFn = Option<unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32)>;
type GuestNsFn = Option<unsafe extern "C" fn(*mut c_void) -> u64>;
type StimulusFn = Option<unsafe extern "C" fn(*mut c_void, u32, u32, u64, u32, u32)>;
type DelayMarkFn = Option<unsafe extern "C" fn(*mut c_void, u32, u32)>;
type SampleFn = Option<unsafe extern "C" fn(*mut c_void)>;
type RetraceFn = Option<unsafe extern "C" fn(*mut c_void) -> bool>;
type ResolveRow = Option<unsafe extern "C" fn(*mut c_void, u32, *mut u32)>;
type ImageNewFn = Option<
    unsafe extern "C" fn(
        *mut c_void,
        u32,
        u32,
        u32,
        u32,
        *mut OdpImage,
        *mut *const c_char,
    ) -> bool,
>;
type ImageFreeFn = Option<unsafe extern "C" fn(*mut c_void, u32)>;
type ComposeFn = Option<unsafe extern "C" fn(*mut c_void, u32, u64) -> bool>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpHostOps {
    pub size: u32,
    pub log: LogFn,
    pub input: InputFn,
    /// A path was chosen: viewer, head, kind, reason.
    pub trace: TraceFn,
    /// Guest time in nanoseconds. Input limits, steering and `FRAME.guest_ns`
    /// run on it; without it they run on the host's clock or not at all.
    pub guest_ns: GuestNsFn,
    /// A `qemu.test` stimulus (head, kind, seed, step, arg). With it the host
    /// owns the test heads and every picture a stimulus asks for.
    pub stimulus: StimulusFn,
    /// The next mark of the head comes from another thread, this many
    /// microseconds after its bits (`qemu.test` control 4).
    pub delay_next_mark: DelayMarkFn,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpHeadOps {
    pub size: u32,
    pub sample: SampleFn,
    /// Whether a retrace will come to pace the next sample the marks call for.
    pub retrace_armed: RetraceFn,
    /// Board-GPU heads only: make, free and compose into the head's images.
    pub image_new: ImageNewFn,
    pub image_free: ImageFreeFn,
    pub compose: ComposeFn,
}

/// What `image_new` fills in. The handles move to the library when it returns true.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpImage {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    pub fourcc: u32,
    pub reserved: u32,
    pub modifier: u64,
    /// Windows: the adapter's LUID, high part first.
    pub adapter_luid: u64,
    /// The dma-buf, Windows buffer or Mach send right.
    pub handle: OdpHandle,
    /// Windows: the shared fence, or `ODP_HANDLE_NONE`.
    pub fence: OdpHandle,
}

/// The adapter the board's GPU images live on.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpAdapter {
    pub size: u32,
    pub device_uuid: [u8; 16],
    pub driver_uuid: [u8; 16],
    pub render_major: u32,
    pub render_minor: u32,
    /// Windows: the adapter's LUID.
    pub luid: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpHeadSpec {
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub pointer_mode: u32,
    pub source_index: u32,
    pub flags: u32,
    pub label: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OdpCounters {
    pub size: u32,
    pub samples: u64,
    pub publishes: u64,
    pub frames_sent: u64,
    pub frames_acked: u64,
    pub frames_replaced: u64,
    pub gpu_buffer_failures: u64,
    pub path_fallbacks: u64,
}

/// A struct from the caller: the bytes it declares, zero past them, at least `min`.
///
/// # Safety
/// `p` is null or points at `size` readable bytes, and `T` is valid all zero.
unsafe fn read_prefixed<T: Copy>(p: *const T, min: usize) -> Result<T, String> {
    if p.is_null() {
        return Err("a struct pointer is null".into());
    }
    let size = p.cast::<u32>().read_unaligned() as usize;
    if size < min {
        return Err(format!(
            "struct size {size} is below the {min} bytes needed"
        ));
    }
    let mut out: T = std::mem::zeroed();
    std::ptr::copy_nonoverlapping(
        p.cast::<u8>(),
        (&mut out as *mut T).cast::<u8>(),
        size.min(std::mem::size_of::<T>()),
    );
    Ok(out)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

enum HostCall {
    Sample(u32),
    Input(InputEvent),
    Log(u32, String),
    Trace(u32, u32, u32, u32),
    ImageFree(u32, u32),
    Stimulus(Stimulus),
    DelayMark(u32, u32),
    Retrace(u32),
}

/// Guest time, read from the host's callback outside the engine's lock.
struct Clock {
    has: bool,
    ns: AtomicU64,
}

/// The engine's host: it only queues; `odp_dispatch` makes the calls.
/// Making an image and starting a compose answer at once, so they call the head's callbacks where
/// they are, on the host's thread.
struct QueueHost(
    Arc<Mutex<Vec<HostCall>>>,
    Arc<Clock>,
    Arc<Mutex<HashMap<u32, HeadCb>>>,
    Arc<OnceLock<Completer>>,
);

impl Host for QueueHost {
    fn request_frame(&mut self, head: u32) {
        lock(&self.0).push(HostCall::Sample(head));
    }
    fn inject(&mut self, ev: &InputEvent) {
        lock(&self.0).push(HostCall::Input(ev.clone()));
    }
    fn log(&mut self, level: LogLevel, text: &str) {
        let level = match level {
            LogLevel::Info => ODP_LOG_INFO,
            LogLevel::Warn => ODP_LOG_WARN,
        };
        lock(&self.0).push(HostCall::Log(level, text.to_string()));
    }
    fn path_trace(&mut self, viewer: u32, head: u32, kind: u32, reason: u32) {
        lock(&self.0).push(HostCall::Trace(viewer, head, kind, reason));
    }
    fn stimulus(&mut self, s: &Stimulus) {
        lock(&self.0).push(HostCall::Stimulus(*s));
    }
    fn delay_next_mark(&mut self, head: u32, micros: u32) {
        lock(&self.0).push(HostCall::DelayMark(head, micros));
    }
    fn retrace_query(&mut self, head: u32) {
        lock(&self.0).push(HostCall::Retrace(head));
    }
    fn guest_ns(&mut self) -> Option<u64> {
        self.1.has.then(|| self.1.ns.load(Ordering::Relaxed))
    }
    fn gpu_completer(&mut self, c: Completer) {
        let _ = self.3.set(c);
    }
    fn gpu_image_new(
        &mut self,
        head: u32,
        id: u32,
        kind: u32,
        width: u32,
        height: u32,
    ) -> Result<GpuImage, String> {
        let cb = lock(&self.2).get(&head).copied();
        let Some(HeadCb {
            image_new: Some(f),
            opaque,
            ..
        }) = cb
        else {
            return Err("the head has no board GPU".into());
        };
        let mut out = OdpImage::zeroed();
        let mut why: *const c_char = std::ptr::null();
        // SAFETY: the host's callback, on the host's thread, given a struct and a string slot.
        let made = unsafe { f(opaque, id, kind, width, height, &mut out, &mut why) };
        if !made {
            return Err(if why.is_null() {
                "the board could not make the image".into()
            } else {
                // SAFETY: the host's NUL-terminated text, valid until this call returns.
                unsafe { CStr::from_ptr(why) }
                    .to_string_lossy()
                    .into_owned()
            });
        }
        // The host made the image, so a refusal still has it freed.
        take_image(kind, &out).inspect_err(|_| self.gpu_image_free(head, id))
    }
    fn gpu_image_free(&mut self, head: u32, id: u32) {
        lock(&self.0).push(HostCall::ImageFree(head, id));
    }
    fn gpu_compose(&mut self, head: u32, id: u32, token: u64) -> bool {
        let cb = lock(&self.2).get(&head).copied();
        match cb {
            Some(HeadCb {
                compose: Some(f),
                opaque,
                ..
            }) => {
                // SAFETY: the host's callback, on the host's thread.
                unsafe { f(opaque, id, token) }
            }
            _ => false,
        }
    }
}

impl OdpImage {
    fn zeroed() -> OdpImage {
        let none = OdpHandle {
            r#type: ODP_HANDLE_NONE,
            reserved: 0,
            u: OdpHandleValue {
                ahb: std::ptr::null_mut(),
            },
        };
        OdpImage {
            size: std::mem::size_of::<OdpImage>() as u32,
            width: 0,
            height: 0,
            stride: 0,
            fourcc: 0,
            reserved: 0,
            modifier: 0,
            adapter_luid: 0,
            handle: none,
            fence: none,
        }
    }
}

/// Close a handle the host gave up that the library will not keep.
fn release(h: OdpHandle) {
    drop(take_handle(h));
}

/// The image `f` filled in, with its handles taken. A refused image keeps nothing open: the host
/// that returned true has given the handles up.
fn take_image(kind: u32, o: &OdpImage) -> Result<GpuImage, String> {
    let text = |what: &str, e: HandleError| match e {
        HandleError::None => format!("{what}: no handle"),
        HandleError::Invalid(why) => format!("{what}: {why}"),
        HandleError::WrongKind => format!("{what}: a handle of another kind"),
    };
    let handle = match kind {
        #[cfg(unix)]
        wire::STORAGE_DMABUF => {
            release(o.fence);
            GpuHandle::DmaBuf(take_handle(o.handle).map_err(|e| text("dma-buf", e))?)
        }
        #[cfg(windows)]
        wire::STORAGE_WIN32 => GpuHandle::Win32 {
            buffer: take_handle(o.handle).map_err(|e| {
                release(o.fence);
                text("buffer", e)
            })?,
            fence: match o.fence.r#type {
                ODP_HANDLE_NONE => None,
                _ => Some(take_handle(o.fence).map_err(|e| text("fence", e))?),
            },
            luid: o.adapter_luid,
        },
        #[cfg(target_os = "macos")]
        wire::STORAGE_IOSURFACE => {
            release(o.fence);
            if o.handle.r#type != ODP_HANDLE_MACH {
                release(o.handle);
                return Err("IOSurface: a handle of another kind".into());
            }
            // SAFETY: the type tag names the `mach_port` member.
            let port = unsafe { o.handle.u.mach_port };
            GpuHandle::Mach(crate::mach::MachPort::from_raw(port).map_err(|e| e.to_string())?)
        }
        _ => {
            release(o.handle);
            release(o.fence);
            return Err("this kind is not lent on this host".into());
        }
    };
    Ok(GpuImage {
        handle,
        width: o.width,
        height: o.height,
        stride: o.stride,
        fourcc: o.fourcc,
        modifier: o.modifier,
    })
}

struct HostCtx {
    ops: OdpHostOps,
    opaque: *mut c_void,
}

// SAFETY: the host's callbacks and opaque pointer are only used on the thread
// that calls `odp_dispatch`, which is the host's.
unsafe impl Send for HostCtx {}
unsafe impl Sync for HostCtx {}

#[derive(Clone, Copy)]
struct HeadCb {
    sample: SampleFn,
    retrace_armed: RetraceFn,
    image_new: ImageNewFn,
    image_free: ImageFreeFn,
    compose: ComposeFn,
    opaque: *mut c_void,
}

// SAFETY: as for `HostCtx`.
unsafe impl Send for HeadCb {}

struct Core {
    engine: Mutex<Engine>,
    listener: Mutex<UnixListener>,
    /// Readable when the host should call `odp_dispatch`.
    wake: Arc<Waker>,
    /// Wakes the socket thread to rebuild what it waits on.
    io_wake: Arc<Waker>,
    calls: Arc<Mutex<Vec<HostCall>>>,
    clock: Arc<Clock>,
    heads: Arc<Mutex<HashMap<u32, HeadCb>>>,
    completer: Arc<OnceLock<Completer>>,
    host: HostCtx,
    /// What the socket thread found, until `odp_dispatch` takes it.
    ready: Mutex<Option<Ready>>,
    taken: Condvar,
    stop: AtomicBool,
    dead: AtomicBool,
    path: Option<PathBuf>,
}

impl Core {
    /// Read the host's guest clock, for the engine to use under its lock.
    fn refresh_clock(&self) {
        if let Some(f) = self.host.ops.guest_ns {
            // SAFETY: the host supplied the callback for this purpose.
            self.clock
                .ns
                .store(unsafe { f(self.host.opaque) }, Ordering::Relaxed);
        }
    }

    fn log(&self, level: u32, text: &str) {
        if let (Some(f), Ok(c)) = (self.host.ops.log, CString::new(text)) {
            // SAFETY: the host supplied the callback for this purpose.
            unsafe { f(self.host.opaque, level, c.as_ptr()) };
        }
    }

    /// A panic got out of the crate's code: close every viewer with
    /// `ERROR INTERNAL`, stop, and ignore further calls.
    fn poison(&self, what: &str, on_host_thread: bool) {
        if self.dead.swap(true, Ordering::SeqCst) {
            return;
        }
        let text = format!("display producer failed: {what}");
        if on_host_thread {
            self.log(ODP_LOG_WARN, &text);
        } else {
            // The host is called only from `odp_dispatch`, which still delivers this.
            lock(&self.calls).push(HostCall::Log(ODP_LOG_WARN, text));
            self.wake.wake();
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let mut e = lock(&self.engine);
            for vi in 0..e.viewers.len() {
                e.fail(vi, wire::err::INTERNAL, "internal error");
                e.flush(vi);
            }
            e.viewers.clear();
        }));
        self.stop_io();
    }

    fn stop_io(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _guard = lock(&self.ready);
        self.taken.notify_all();
        self.io_wake.wake();
    }
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into())
}

/// Run an entry point's body, skipping it on a producer that has failed and
/// turning a panic in it into that failure.
fn guard<R>(core: &Core, or: R, f: impl FnOnce() -> R) -> R {
    if core.dead.load(Ordering::SeqCst) {
        return or;
    }
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            core.poison(&panic_text(&*p), true);
            or
        }
    }
}

pub struct OdpProducer {
    core: Arc<Core>,
    io: Option<JoinHandle<()>>,
}

pub struct OdpHead {
    core: Arc<Core>,
    head: u32,
    marks: Arc<Marks>,
    /// A sample begun by `odp_sample_defer`, finished by `odp_sample_resume`.
    deferred: Mutex<Option<RowSample>>,
}

fn set_err(err: *mut *mut c_char, msg: &str) {
    if !err.is_null() {
        let text = CString::new(msg.replace('\0', " ")).unwrap_or_default();
        // SAFETY: the caller gave a writable `char *` slot.
        unsafe { *err = text.into_raw() };
    }
}

/// The host's inherited listening socket, taken over. A descriptor that is not
/// a listening socket (a zeroed config's 0 is stdin) is refused and left open.
#[cfg(unix)]
fn inherited(fd: i32) -> Result<Option<UnixListener>, String> {
    use std::os::fd::FromRawFd;
    if fd < 0 {
        return Ok(None);
    }
    if !listening(fd) {
        return Err(format!("descriptor {fd} is not a listening socket"));
    }
    // SAFETY: the host gives up the descriptor it passes.
    Ok(Some(unsafe { UnixListener::from_raw_fd(fd) }))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn listening(fd: i32) -> bool {
    let mut on: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `on` and `len` are live and sized for the option.
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_ACCEPTCONN,
            (&mut on as *mut libc::c_int).cast(),
            &mut len,
        )
    };
    r == 0 && on != 0
}

/// macOS refuses `getsockopt(SO_ACCEPTCONN)` with ENOPROTOOPT, so ask libproc for
/// the socket's option flags instead.
#[cfg(target_os = "macos")]
fn listening(fd: i32) -> bool {
    /// The start of `struct socket_fdinfo`, which `proc_pidfdinfo` fills whole: a
    /// `proc_fileinfo`, then a `socket_info` led by a `vinfo_stat`.
    #[allow(dead_code)] // only the options are read; the rest holds the layout
    #[repr(C)]
    struct SocketFdInfo {
        file: [u8; 24],
        stat: [u8; 136],
        so: u64,
        pcb: u64,
        ty: i32,
        protocol: i32,
        family: i32,
        options: i16,
        /// Room for the rest of the struct, which the call also writes.
        rest: [u8; 4096],
    }
    const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    extern "C" {
        fn proc_pidfdinfo(
            pid: libc::c_int,
            fd: libc::c_int,
            flavor: libc::c_int,
            buffer: *mut libc::c_void,
            buffersize: libc::c_int,
        ) -> libc::c_int;
    }
    // SAFETY: all fields are plain integers and bytes, for which zero is valid.
    let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is writable for the size given.
    let got = unsafe {
        proc_pidfdinfo(
            libc::getpid(),
            fd,
            PROC_PIDFDSOCKETINFO,
            (&mut info as *mut SocketFdInfo).cast(),
            std::mem::size_of::<SocketFdInfo>() as libc::c_int,
        )
    };
    // A short or zero count is a failure, such as a descriptor that is not a socket.
    got > std::mem::offset_of!(SocketFdInfo, options) as libc::c_int
        && info.options & libc::SO_ACCEPTCONN as i16 != 0
}

#[cfg(not(unix))]
fn listening(_fd: i32) -> bool {
    false
}

#[cfg(not(unix))]
fn inherited(fd: i32) -> Result<Option<UnixListener>, String> {
    if fd < 0 {
        Ok(None)
    } else {
        Err("an inherited listening descriptor needs a Unix host".into())
    }
}

/// The socket path, removed when `build` fails after binding it.
struct Bound(Option<PathBuf>);

impl Bound {
    fn keep(mut self) -> Option<PathBuf> {
        self.0.take()
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn build(
    cfg: *const OdpConfig,
    ops: *const OdpHostOps,
    opaque: *mut c_void,
) -> Result<(Arc<Core>, JoinHandle<()>), String> {
    // SAFETY: the caller's contract for `odp_new`.
    let c = unsafe { read_prefixed(cfg, std::mem::offset_of!(OdpConfig, listen_fd) + 4)? };
    let host_ops = if ops.is_null() {
        // SAFETY: every field is a size or an optional function pointer.
        unsafe { std::mem::zeroed() }
    } else {
        // SAFETY: as above.
        unsafe { read_prefixed(ops, std::mem::size_of::<u32>())? }
    };
    let mut config = Config {
        test: c.test != 0,
        steering: c.steering != 0,
        // Mode 2 is QEMU's producer: the closed loop on the guest's cursor.
        closed_loop: c.steering >= 2,
        host_stimulus: c.test != 0 && host_ops.stimulus.is_some(),
        fault: GpuFault {
            kind: match c.fault {
                ODP_FAULT_ALLOCATE => GpuFaultKind::Allocate,
                ODP_FAULT_FILL => GpuFaultKind::Fill,
                ODP_FAULT_CARRIAGE => GpuFaultKind::Carriage,
                ODP_FAULT_UNUSABLE => GpuFaultKind::Unusable,
                _ => GpuFaultKind::None,
            },
            after: c.fault_after,
        },
        ..Default::default()
    };
    if !c.shm_prefix.is_null() {
        // SAFETY: a NUL-terminated string.
        let prefix = unsafe { CStr::from_ptr(c.shm_prefix) }.to_string_lossy();
        plat::check_shm_prefix(&prefix)?;
        config.shm_prefix = Some(prefix.into_owned());
    }
    if c.max_viewers != 0 {
        config.max_viewers = c.max_viewers;
    }
    if c.heads != 0 {
        config.head_capacity = c.heads;
    }
    if c.max_sets_per_head != 0 {
        config.max_sets_per_head = c.max_sets_per_head as usize;
    }
    if c.max_head_bytes != 0 {
        config.max_head_bytes = c.max_head_bytes;
    }
    if c.max_retained_bytes != 0 {
        config.max_retained_bytes = c.max_retained_bytes;
    }
    if !c.allow_uids.is_null() && c.n_allow_uids != 0 {
        // SAFETY: the caller gave `n_allow_uids` readable ids.
        config.allow_uids =
            unsafe { std::slice::from_raw_parts(c.allow_uids, c.n_allow_uids as usize) }.to_vec();
    }
    let (listener, bound) = if !c.path.is_null() {
        // A refused call leaves the caller's descriptor open and its own.
        if listening(c.listen_fd) {
            return Err("both a path and a listening descriptor were given".into());
        }
        // SAFETY: a NUL-terminated string.
        let path = PathBuf::from(
            unsafe { CStr::from_ptr(c.path) }
                .to_string_lossy()
                .into_owned(),
        );
        let l =
            bind_private(&path).map_err(|e| format!("cannot listen on {}: {e}", path.display()))?;
        (l, Bound(Some(path)))
    } else if let Some(l) = inherited(c.listen_fd)? {
        (l, Bound(None))
    } else {
        return Err("neither a path nor a listening descriptor was given".into());
    };
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot set the listener non-blocking: {e}"))?;
    let wake = Waker::new().map_err(|e| e.to_string())?;
    let io_wake = Waker::new().map_err(|e| e.to_string())?;
    let calls = Arc::new(Mutex::new(vec![]));
    let clock = Arc::new(Clock {
        has: host_ops.guest_ns.is_some(),
        ns: AtomicU64::new(0),
    });
    let heads = Arc::new(Mutex::new(HashMap::new()));
    let completer = Arc::new(OnceLock::new());
    let host = QueueHost(
        calls.clone(),
        clock.clone(),
        heads.clone(),
        completer.clone(),
    );
    let engine = Engine::new(config, Box::new(host), wake.clone())
        .map_err(|e| format!("cannot start the producer: {e}"))?;
    let core = Arc::new(Core {
        engine: Mutex::new(engine),
        listener: Mutex::new(listener),
        wake,
        io_wake,
        calls,
        clock,
        heads,
        completer,
        host: HostCtx {
            ops: host_ops,
            opaque,
        },
        ready: Mutex::new(None),
        taken: Condvar::new(),
        stop: AtomicBool::new(false),
        dead: AtomicBool::new(false),
        path: bound.0.clone(),
    });
    let c2 = core.clone();
    let io = std::thread::Builder::new()
        .name("odp-io".into())
        .spawn(move || run_io(&c2, io_loop))
        .map_err(|e| e.to_string())?;
    bound.keep();
    Ok((core, io))
}

/// Run the socket thread's body; a panic in it fails the producer like one in
/// an entry point, so viewers get `ERROR INTERNAL` rather than silence.
fn run_io(core: &Core, body: impl FnOnce(&Core)) {
    if let Err(p) = catch_unwind(AssertUnwindSafe(|| body(core))) {
        core.poison(&panic_text(&*p), false);
    }
}

/// Poll interval while a steering timer waits on a guest clock that has stopped (VM paused).
const STALLED_POLL_MS: i32 = 100;

/// `timeout_ms`, slowed when a guest timer is armed and the guest clock read the same as at the
/// last timer poll. A retry of another cause that waits just as long is left alone.
fn pace_timer_poll(
    timers_armed: bool,
    timeout_ms: i32,
    last_ns: &mut Option<u64>,
    guest_ns: Option<u64>,
) -> i32 {
    if !timers_armed {
        *last_ns = None;
        return timeout_ms;
    }
    let stalled = guest_ns.is_some() && *last_ns == guest_ns;
    *last_ns = guest_ns;
    if stalled {
        STALLED_POLL_MS
    } else {
        timeout_ms
    }
}

/// Wait for the sockets, then hand what is ready to the host's `odp_dispatch` and wait for it.
fn io_loop(core: &Core) {
    let mut last_ns = None;
    while !core.stop.load(Ordering::SeqCst) {
        let (socks, ids, timeout_ms, timers_armed) = {
            let e = lock(&core.engine);
            poll_set(&e, &lock(&core.listener), &core.io_wake)
        };
        let guest_ns = core
            .clock
            .has
            .then(|| core.clock.ns.load(Ordering::Relaxed));
        let timeout_ms = pace_timer_poll(timers_armed, timeout_ms, &mut last_ns, guest_ns);
        let Ok(ready) = plat::poll(&socks, timeout_ms) else {
            return;
        };
        if core.stop.load(Ordering::SeqCst) {
            return;
        }
        if ready[1].0 {
            core.io_wake.drain();
        }
        let found = Ready::from_poll(&ready, &ids);
        if found.any() || timeout_ms >= 0 {
            let mut slot = lock(&core.ready);
            *slot = Some(found);
            core.wake.wake();
            while slot.is_some() && !core.stop.load(Ordering::SeqCst) {
                slot = core
                    .taken
                    .wait(slot)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

/// Make the host calls the engine queued, with no lock held.
fn run_calls(core: &Core) {
    loop {
        let calls = std::mem::take(&mut *lock(&core.calls));
        if calls.is_empty() {
            return;
        }
        for call in calls {
            match call {
                HostCall::Sample(h) => {
                    let cb = lock(&core.heads).get(&h).copied();
                    if let Some(HeadCb {
                        sample: Some(f),
                        opaque,
                        ..
                    }) = cb
                    {
                        // SAFETY: the host's callback, on the host's thread.
                        unsafe { f(opaque) };
                    }
                }
                HostCall::Log(level, text) => core.log(level, &text),
                HostCall::Stimulus(s) => {
                    if let Some(f) = core.host.ops.stimulus {
                        // SAFETY: the host's callback, on the host's thread.
                        unsafe { f(core.host.opaque, s.head, s.kind, s.seed, s.step, s.arg) };
                    }
                }
                HostCall::DelayMark(head, micros) => {
                    if let Some(f) = core.host.ops.delay_next_mark {
                        // SAFETY: the host's callback, on the host's thread.
                        unsafe { f(core.host.opaque, head, micros) };
                    }
                }
                HostCall::ImageFree(head, id) => {
                    let cb = lock(&core.heads).get(&head).copied();
                    if let Some(HeadCb {
                        image_free: Some(f),
                        opaque,
                        ..
                    }) = cb
                    {
                        // SAFETY: the host's callback, on the host's thread.
                        unsafe { f(opaque, id) };
                    }
                }
                HostCall::Retrace(h) => {
                    let cb = lock(&core.heads).get(&h).copied();
                    let armed = match cb {
                        Some(HeadCb {
                            retrace_armed: Some(f),
                            opaque,
                            ..
                        }) => {
                            // SAFETY: the host's callback, on the host's thread.
                            unsafe { f(opaque) }
                        }
                        _ => false,
                    };
                    lock(&core.engine).retrace_answer(h, armed);
                    core.wake.wake();
                }
                HostCall::Trace(viewer, head, kind, reason) => {
                    if let Some(f) = core.host.ops.trace {
                        // SAFETY: the host's callback, on the host's thread.
                        unsafe { f(core.host.opaque, viewer, head, kind, reason) };
                    }
                }
                HostCall::Input(ev) => {
                    let Some(f) = core.host.ops.input else {
                        continue;
                    };
                    let mut out = OdpInputEvent {
                        size: std::mem::size_of::<OdpInputEvent>() as u32,
                        kind: 0,
                        head: 0,
                        code: 0,
                        down: 0,
                        x: 0,
                        y: 0,
                    };
                    match ev {
                        InputEvent::Key { head, code, down } => {
                            (out.kind, out.head, out.code, out.down) =
                                (ODP_INPUT_KEY, head, code, down)
                        }
                        InputEvent::Button { head, button, down } => {
                            (out.kind, out.head, out.code, out.down) =
                                (ODP_INPUT_BUTTON, head, button, down)
                        }
                        InputEvent::Rel { head, dx, dy } => {
                            (out.kind, out.head, out.x, out.y) = (ODP_INPUT_REL, head, dx, dy)
                        }
                        InputEvent::Abs { head, x, y } => {
                            (out.kind, out.head, out.x, out.y) = (ODP_INPUT_ABS, head, x, y)
                        }
                        InputEvent::ReportEnd => out.kind = ODP_INPUT_SYNC,
                    }
                    // SAFETY: the host's callback, on the host's thread.
                    unsafe { f(core.host.opaque, out.head, &out) };
                }
            }
        }
    }
}

/// # Safety
/// `cfg` and `ops` point at structs of the sizes they declare, `err` is null or
/// writable. `ops` and `opaque` stay valid until `odp_free`.
#[no_mangle]
pub unsafe extern "C" fn odp_new(
    cfg: *const OdpConfig,
    ops: *const OdpHostOps,
    opaque: *mut c_void,
    err: *mut *mut c_char,
) -> *mut OdpProducer {
    if !err.is_null() {
        *err = std::ptr::null_mut();
    }
    match catch_unwind(AssertUnwindSafe(|| build(cfg, ops, opaque))) {
        Ok(Ok((core, io))) => Box::into_raw(Box::new(OdpProducer { core, io: Some(io) })),
        Ok(Err(msg)) => {
            set_err(err, &msg);
            std::ptr::null_mut()
        }
        Err(p) => {
            set_err(err, &format!("panic: {}", panic_text(&*p)));
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `p` came from `odp_new` and is not used again.
#[no_mangle]
pub unsafe extern "C" fn odp_free(p: *mut OdpProducer) {
    if p.is_null() {
        return;
    }
    let mut p = Box::from_raw(p);
    let core = p.core.clone();
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !core.dead.swap(true, Ordering::SeqCst) {
            let mut e = lock(&core.engine);
            for vi in 0..e.viewers.len() {
                e.fail(vi, wire::err::SHUTDOWN, "producer shutdown");
                e.flush(vi);
            }
            e.viewers.clear();
        }
        core.stop_io();
        if let Some(io) = p.io.take() {
            let _ = io.join();
        }
        if let Some(path) = &core.path {
            let _ = std::fs::remove_file(path);
        }
    }));
}

/// # Safety
/// `s` came from this library's `err` out parameter, or is null.
#[no_mangle]
pub unsafe extern "C" fn odp_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

/// # Safety
/// `p` is a live producer.
#[no_mangle]
pub unsafe extern "C" fn odp_wake_fd(p: *mut OdpProducer) -> i32 {
    #[cfg(unix)]
    {
        let core = &(*p).core;
        core.wake.0.sock()
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        -1
    }
}

/// Windows: an event handle that is signalled while `odp_dispatch` has work, for
/// `qemu_add_wait_object`. It belongs to the producer. NULL elsewhere.
///
/// # Safety
/// `p` is a live producer.
#[no_mangle]
pub unsafe extern "C" fn odp_wake_event(p: *mut OdpProducer) -> *mut c_void {
    #[cfg(windows)]
    {
        let core = &(*p).core;
        core.wake.0.event()
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        std::ptr::null_mut()
    }
}

/// # Safety
/// `p` is a live producer.
#[no_mangle]
pub unsafe extern "C" fn odp_dispatch(p: *mut OdpProducer) {
    let core = &(*p).core;
    if core.dead.load(Ordering::SeqCst) {
        core.wake.drain();
        let calls = std::mem::take(&mut *lock(&core.calls));
        for call in calls {
            if let HostCall::Log(level, text) = call {
                core.log(level, &text);
            }
        }
        return;
    }
    guard(core, (), || {
        core.wake.drain();
        core.refresh_clock();
        let ready = lock(&core.ready).take();
        let (changed, pending) = {
            let mut e = lock(&core.engine);
            let n = e.viewers.len();
            step(&mut e, &lock(&core.listener), ready.as_ref());
            (
                n != e.viewers.len(),
                e.viewers.iter().any(|v| !v.out.is_empty()),
            )
        };
        {
            let _slot = lock(&core.ready);
            core.taken.notify_all();
        }
        if changed || pending || ready.is_some() {
            core.io_wake.wake();
        }
        loop {
            run_calls(core);
            // Answers a test viewer waited on, now the host has run its stimuli.
            let more = {
                let mut e = lock(&core.engine);
                let more = e.release_after_host();
                if more {
                    step(&mut e, &lock(&core.listener), None);
                }
                more
            };
            if !more {
                break;
            }
            core.io_wake.wake();
        }
    });
}

/// # Safety
/// As `odp_new`: `p` is live, the structs have the sizes they declare, and
/// `head` stays valid until `odp_head_remove`.
#[no_mangle]
pub unsafe extern "C" fn odp_head_add(
    p: *mut OdpProducer,
    spec: *const OdpHeadSpec,
    ops: *const OdpHeadOps,
    head: *mut c_void,
) -> *mut OdpHead {
    let core = &(*p).core;
    guard(core, std::ptr::null_mut(), || {
        let spec = match read_prefixed(spec, std::mem::offset_of!(OdpHeadSpec, flags) + 4) {
            Ok(s) => s,
            Err(m) => {
                core.log(ODP_LOG_WARN, &format!("odp_head_add: {m}"));
                return std::ptr::null_mut();
            }
        };
        let ops = match read_prefixed(ops, std::mem::size_of::<u32>()) {
            Ok(o) if o.sample.is_some() => o,
            _ => {
                core.log(
                    ODP_LOG_WARN,
                    "odp_head_add: the head has no sample callback",
                );
                return std::ptr::null_mut();
            }
        };
        if spec.width > MAX_SIDE || spec.height > MAX_SIDE {
            core.log(ODP_LOG_WARN, "odp_head_add: the mode is too large");
            return std::ptr::null_mut();
        }
        let label = if spec.label.is_null() {
            "head".to_string()
        } else {
            CStr::from_ptr(spec.label).to_string_lossy().into_owned()
        };
        let fresh_number = spec.flags & ODP_HEAD_FRESH;
        let spec = HeadSpec {
            width: spec.width,
            height: spec.height,
            refresh_mhz: spec.refresh_mhz,
            label,
            pointer_mode: if spec.pointer_mode == 0 {
                wire::POINTER_ABSOLUTE
            } else {
                spec.pointer_mode
            },
            pull: false,
            source_index: spec.source_index,
            unsupported: spec.flags & ODP_HEAD_UNSUPPORTED != 0,
            fourcc: wire::FOURCC_XR24,
        };
        let added = {
            let mut e = lock(&core.engine);
            e.place_head(spec, fresh_number == 0)
                .map(|i| (i, e.heads[i as usize].marks.clone()))
        };
        let (index, marks) = match added {
            Ok(a) => a,
            Err(err) => {
                core.log(ODP_LOG_WARN, &format!("odp_head_add: {err}"));
                return std::ptr::null_mut();
            }
        };
        lock(&core.heads).insert(
            index,
            HeadCb {
                sample: ops.sample,
                retrace_armed: ops.retrace_armed,
                image_new: ops.image_new,
                image_free: ops.image_free,
                compose: ops.compose,
                opaque: head,
            },
        );
        lock(&core.engine).set_retrace_hook(index, ops.retrace_armed.is_some());
        core.wake.wake();
        Box::into_raw(Box::new(OdpHead {
            core: core.clone(),
            head: index,
            marks,
            deferred: Mutex::new(None),
        }))
    })
}

/// # Safety
/// `h` came from `odp_head_add` and is not used again.
#[no_mangle]
pub unsafe extern "C" fn odp_head_remove(h: *mut OdpHead) {
    if h.is_null() {
        return;
    }
    let h = Box::from_raw(h);
    guard(&h.core, (), || {
        lock(&h.core.engine).remove_head(h.head);
        lock(&h.core.heads).remove(&h.head);
        h.core.wake.wake();
    });
}

/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_set_mode(
    h: *mut OdpHead,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    flags: u32,
) {
    let h = &*h;
    guard(&h.core, (), || {
        if width > MAX_SIDE || height > MAX_SIDE {
            h.core
                .log(ODP_LOG_WARN, "odp_head_set_mode: the mode is too large");
            return;
        }
        let unsupported = flags & ODP_HEAD_UNSUPPORTED != 0;
        {
            let mut e = lock(&h.core.engine);
            if let Some(hd) = e.heads.get_mut(h.head as usize) {
                hd.spec.refresh_mhz = refresh_mhz;
                hd.spec.unsupported = unsupported;
                // The depth is part of the mode: viewers get it with the new one.
                hd.wide = flags & ODP_MODE_WIDE != 0;
            }
            if unsupported {
                e.set_mode(h.head, 0, 0);
            } else {
                e.set_mode(h.head, width, height);
            }
        }
        h.core.wake.wake();
    });
}

/// The board's GPU for the head: `ODP_GPU_*`. A viewer on a kind the board fills moves up
/// when it becomes ready, and its connection ends when it becomes unusable.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_set_gpu(h: *mut OdpHead, state: u32) {
    let h = &*h;
    guard(&h.core, (), || {
        let state = match state {
            ODP_GPU_OPENING => GpuState::Opening,
            ODP_GPU_READY => GpuState::Ready,
            ODP_GPU_UNUSABLE => GpuState::Unusable,
            _ => GpuState::None,
        };
        lock(&h.core.engine).set_gpu_state(h.head, state);
        h.core.wake.wake();
    });
}

/// The board's compose `token` ended with an `ODP_COMPOSE_*` result; any other is a failure.
/// Any thread; the host's next `odp_dispatch` acts on it.
///
/// # Safety
/// `p` is live; `why` is NULL or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn odp_compose_done(
    p: *mut OdpProducer,
    token: u64,
    result: u32,
    why: *const c_char,
) {
    let core = &(*p).core;
    guard(core, (), || {
        let why = if why.is_null() {
            String::new()
        } else {
            CStr::from_ptr(why).to_string_lossy().into_owned()
        };
        if let Some(c) = core.completer.get() {
            match result {
                ODP_COMPOSE_REFUSED => c.refused(token, &why),
                r => c.done(token, r == ODP_COMPOSE_OK, &why),
            }
        }
    })
}

/// Whether any viewer of the head reads its CPU frame. Host thread.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_cpu_wanted(h: *const OdpHead) -> bool {
    let h = &*h;
    guard(&h.core, true, || lock(&h.core.engine).cpu_wanted(h.head))
}

/// Mark `count` lines from `first` changed. Any thread.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_mark(h: *mut OdpHead, first: u32, count: u32) {
    let h = &*h;
    if h.core.dead.load(Ordering::SeqCst) {
        return;
    }
    for y in first..first.saturating_add(count).min(MAX_LINES) {
        h.marks.set_bit(y);
    }
    h.marks.raise();
}

fn resolve_rows(
    sample: &RowSample,
    f: unsafe extern "C" fn(*mut c_void, u32, *mut u32),
    opaque: *mut c_void,
) -> Vec<(u32, Vec<u32>)> {
    let mut rows = vec![];
    for y in sample.lines().iter() {
        let mut px = vec![0u32; sample.width() as usize];
        // SAFETY: the host's callback fills `width` words.
        unsafe { f(opaque, y, px.as_mut_ptr()) };
        rows.push((y, px));
    }
    rows
}

fn finish_sample(
    h: &OdpHead,
    sample: RowSample,
    resolve: ResolveRow,
    resolve10: ResolveRow,
    opaque: *mut c_void,
) {
    // A wide head's one resolve is in 10 bits; the 8-bit picture is its top
    // bits. Sampled with 8-bit calls only, its wide viewers get no frames.
    match (sample.wide(), resolve10, resolve) {
        (true, Some(f10), _) => {
            let rows = resolve_rows(&sample, f10, opaque);
            lock(&h.core.engine).rows_complete_wide(h.head, sample, &rows);
        }
        (_, _, Some(f)) => {
            let rows = resolve_rows(&sample, f, opaque);
            lock(&h.core.engine).rows_complete(h.head, sample, &rows);
        }
        _ => lock(&h.core.engine).rows_complete(h.head, sample, &[]),
    }
    h.core.wake.wake();
}

fn begin_sample(h: &OdpHead) -> Option<RowSample> {
    lock(&h.core.engine).rows_begin(h.head)
}

/// Resolve the marked lines through `resolve` and publish them. `resolve10`
/// is for a head that carries 10 bits (`odp_head_set_wide`): it fills `XB30`
/// words, and the 8-bit picture is their top bits, so `resolve` is not called.
///
/// # Safety
/// `h` is a live head; `resolve` is NULL or fills `width` words at `dst`.
#[no_mangle]
pub unsafe extern "C" fn odp_sample(
    h: *mut OdpHead,
    resolve: ResolveRow,
    resolve10: ResolveRow,
    opaque: *mut c_void,
) {
    let h = &*h;
    guard(&h.core, (), || {
        h.core.refresh_clock();
        if let Some(sample) = begin_sample(h) {
            finish_sample(h, sample, resolve, resolve10, opaque);
        }
    });
}

/// Begin a sample now and finish it with `odp_sample_resume`, which takes the lines marked
/// by then.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_sample_defer(h: *mut OdpHead) {
    let h = &*h;
    guard(&h.core, (), || {
        let mut slot = lock(&h.deferred);
        if slot.is_none() {
            *slot = lock(&h.core.engine).rows_begin_deferred(h.head);
        }
    });
}

/// # Safety
/// As `odp_sample`.
#[no_mangle]
pub unsafe extern "C" fn odp_sample_resume(
    h: *mut OdpHead,
    resolve: ResolveRow,
    resolve10: ResolveRow,
    opaque: *mut c_void,
) {
    let h = &*h;
    guard(&h.core, (), || {
        h.core.refresh_clock();
        let begun = lock(&h.deferred).take();
        // A sample a mode change outdated has the wrong lines: sample the new mode instead.
        let begun = begun.and_then(|mut s| {
            let mut e = lock(&h.core.engine);
            (!e.rows_stale(h.head, &s)).then(|| {
                // With nothing to resolve with, the marks are left for the next sample.
                if resolve.is_some() || resolve10.is_some() {
                    e.rows_take(h.head, &mut s);
                }
                s
            })
        });
        if let Some(sample) = begun.or_else(|| begin_sample(h)) {
            finish_sample(h, sample, resolve, resolve10, opaque);
        }
    });
}

/// Define the cursor image (`argb` is `width` by `height` words); a zero size hides it.
///
/// # Safety
/// `h` is a live head; `argb` is NULL or `width * height` words.
#[no_mangle]
pub unsafe extern "C" fn odp_head_cursor_define(
    h: *mut OdpHead,
    width: u32,
    height: u32,
    hot_x: i32,
    hot_y: i32,
    argb: *const u32,
) {
    let h = &*h;
    guard(&h.core, (), || {
        let image = if argb.is_null() || width == 0 || height == 0 {
            None
        } else if width > CURSOR_SIDE_MAX || height > CURSOR_SIDE_MAX {
            h.core.log(
                ODP_LOG_WARN,
                "odp_head_cursor_define: the cursor is too large",
            );
            None
        } else {
            let px = std::slice::from_raw_parts(argb, width as usize * height as usize);
            Some(wire::CursorImage {
                head: h.head,
                image_serial: 0,
                width,
                height,
                hot_x,
                hot_y,
                fourcc: wire::FOURCC_AR24,
                stride: width * 4,
                pixels: px.iter().flat_map(|v| v.to_le_bytes()).collect(),
            })
        };
        lock(&h.core.engine).cursor_image(h.head, image);
        h.core.wake.wake();
    });
}

/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_cursor_move(h: *mut OdpHead, x: i32, y: i32, on: bool) {
    let h = &*h;
    guard(&h.core, (), || {
        h.core.refresh_clock();
        lock(&h.core.engine).cursor_move(h.head, x, y, on);
        h.core.wake.wake();
    });
}

/// Where the guest drew its cursor: `kind` 1 a hot spot, 2 the glyph's corner, 0 none.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_guest_cursor(h: *mut OdpHead, kind: u32, x: i32, y: i32) {
    let h = &*h;
    guard(&h.core, (), || {
        h.core.refresh_clock();
        lock(&h.core.engine).guest_cursor(h.head, kind, x, y);
        h.core.wake.wake();
    });
}

/// The head's number as viewers know it (`HEAD.head`, a stimulus's `head`):
/// a removed head's number goes to the next head added.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_index(h: *const OdpHead) -> u32 {
    (*h).head
}

/// Set the lines' bits without telling the producer, so a mark can reach it
/// in two steps from another thread (`qemu.test` control 4): this, then
/// `odp_head_mark(h, 0, 0)`. Any thread.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_mark_bits(h: *mut OdpHead, first: u32, count: u32) {
    let h = &*h;
    if h.core.dead.load(Ordering::SeqCst) {
        return;
    }
    for y in first..first.saturating_add(count).min(MAX_LINES) {
        h.marks.set_bit(y);
    }
}

/// The source's retrace fired, or its timer stopped: a sample that waited for
/// it (`OdpHeadOps.retrace_armed`) goes.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_retrace(h: *mut OdpHead) {
    let h = &*h;
    guard(&h.core, (), || {
        lock(&h.core.engine).retrace(h.head);
        h.core.wake.wake();
    });
}

/// The head's source carries 10 bits per channel (or 8 again). A viewer that
/// can draw `XB30` gets a new set, and the change of depth is a new mode.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_set_wide(h: *mut OdpHead, wide: bool) {
    let h = &*h;
    guard(&h.core, (), || {
        lock(&h.core.engine).set_wide(h.head, wide);
        h.core.wake.wake();
    });
}

/// The source draws its cursor into the pixels it resolves.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_set_cursor_embedded(h: *mut OdpHead, embedded: bool) {
    let h = &*h;
    guard(&h.core, (), || {
        lock(&h.core.engine).set_cursor_embedded(h.head, embedded);
    });
}

/// The source reports where the guest drew its cursor
/// (`odp_head_guest_cursor`), so a viewer's absolute position can be steered to.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_set_steerable(h: *mut OdpHead, steerable: bool) {
    let h = &*h;
    guard(&h.core, (), || {
        lock(&h.core.engine).set_steerable(h.head, steerable);
        h.core.wake.wake();
    });
}

/// The guest's pointer device is now absolute, relative or steered: viewers get a new `HEAD`.
///
/// # Safety
/// `h` is a live head.
#[no_mangle]
pub unsafe extern "C" fn odp_head_set_pointer_mode(h: *mut OdpHead, mode: u32) {
    let h = &*h;
    guard(&h.core, (), || {
        lock(&h.core.engine).set_pointer_mode(h.head, mode);
        h.core.wake.wake();
    });
}

/// The keyboard LEDs the guest shows (bit 0 scroll lock, 1 num lock, 2 caps
/// lock, as the guest's input layer has them), sent to every viewer.
///
/// # Safety
/// `p` is a live producer.
#[no_mangle]
pub unsafe extern "C" fn odp_set_leds(p: *mut OdpProducer, leds: u32) {
    let core = &(*p).core;
    guard(core, (), || {
        lock(&core.engine).set_leds(leds);
        core.wake.wake();
    });
}

/// The adapter the board's GPU images live on; an all-zero device UUID is ignored.
///
/// # Safety
/// `p` is a live producer; `a` is NULL or a struct of the size it declares.
#[no_mangle]
pub unsafe extern "C" fn odp_set_gpu_adapter(p: *mut OdpProducer, a: *const OdpAdapter) {
    let core = &(*p).core;
    guard(core, (), || {
        let Ok(a) = read_prefixed(a, std::mem::offset_of!(OdpAdapter, render_minor) + 4) else {
            return;
        };
        lock(&core.engine).set_gpu_adapter(&GpuAdapter {
            device_uuid: a.device_uuid,
            driver_uuid: a.driver_uuid,
            render_major: a.render_major,
            render_minor: a.render_minor,
            luid: a.luid,
        });
    });
}

/// Fill `out` up to the size its `size` field gives.
///
/// # Safety
/// `p` is live; `out` has `out->size` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn odp_counters(p: *mut OdpProducer, out: *mut OdpCounters) {
    let core = &(*p).core;
    guard(core, (), || {
        let s = lock(&core.engine).stats;
        let full = OdpCounters {
            size: std::mem::size_of::<OdpCounters>() as u32,
            samples: s.samples,
            publishes: s.publishes,
            frames_sent: s.frames_sent,
            frames_acked: s.frames_acked,
            frames_replaced: s.frames_replaced,
            gpu_buffer_failures: s.gpu_buffer_failures,
            path_fallbacks: s.path_fallbacks,
        };
        let size = out.cast::<u32>().read_unaligned() as usize;
        // Whole fields only: a size that ends inside one stops before it.
        let end = [
            std::mem::offset_of!(OdpCounters, samples),
            std::mem::offset_of!(OdpCounters, publishes),
            std::mem::offset_of!(OdpCounters, frames_sent),
            std::mem::offset_of!(OdpCounters, frames_acked),
            std::mem::offset_of!(OdpCounters, frames_replaced),
            std::mem::offset_of!(OdpCounters, gpu_buffer_failures),
            std::mem::offset_of!(OdpCounters, path_fallbacks),
            std::mem::size_of::<OdpCounters>(),
        ]
        .into_iter()
        .rfind(|&e| e <= size)
        .unwrap_or(0)
        .max(std::mem::size_of::<u32>());
        std::ptr::copy_nonoverlapping(
            (&full as *const OdpCounters).cast::<u8>(),
            out.cast::<u8>(),
            end,
        );
        out.cast::<u32>().write_unaligned(size as u32);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_display::v4::sys::UnixStream;
    use origami_display::v4::viewer::Viewer;
    use origami_engine::{InputEvent as Typed, Key};
    use std::io::Read;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("odp-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn sock(&self) -> PathBuf {
            self.0.join("d.sock")
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn config(path: &CString) -> OdpConfig {
        OdpConfig {
            size: std::mem::size_of::<OdpConfig>() as u32,
            path: path.as_ptr(),
            listen_fd: -1,
            max_viewers: 0,
            heads: 0,
            max_sets_per_head: 0,
            max_head_bytes: 0,
            max_retained_bytes: 0,
            allow_uids: std::ptr::null(),
            n_allow_uids: 0,
            steering: 0,
            test: 0,
            fault: 0,
            fault_after: 0,
            shm_prefix: std::ptr::null(),
        }
    }

    unsafe fn producer(dir: &Dir, ops: Option<&OdpHostOps>) -> *mut OdpProducer {
        let path = CString::new(dir.sock().to_str().unwrap()).unwrap();
        let mut err = std::ptr::null_mut();
        let ops = ops.map_or(std::ptr::null(), |o| o as *const _);
        let p = odp_new(&config(&path), ops, std::ptr::null_mut(), &mut err);
        assert!(!p.is_null(), "odp_new failed");
        p
    }

    fn handle(kind: u32, fd: i32) -> OdpHandle {
        OdpHandle {
            r#type: kind,
            reserved: 0,
            u: OdpHandleValue { fd },
        }
    }

    #[cfg(unix)]
    fn open(fd: i32) -> bool {
        // SAFETY: F_GETFD only reads the descriptor's flags.
        unsafe { libc::fcntl(fd, libc::F_GETFD) != -1 }
    }

    #[cfg(unix)]
    #[test]
    fn a_negative_descriptor_or_a_handle_of_the_wrong_type_is_refused_untouched() {
        assert_eq!(
            take_handle(handle(ODP_HANDLE_FD, -1)).unwrap_err(),
            HandleError::Invalid("negative descriptor")
        );
        assert_eq!(
            take_handle(handle(ODP_HANDLE_NONE, 0)).unwrap_err(),
            HandleError::None
        );
        // A good descriptor under a tag this host cannot use stays open.
        let mut fds = [0; 2];
        // SAFETY: pipe fills two descriptors.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        for kind in [ODP_HANDLE_WIN32, ODP_HANDLE_MACH, ODP_HANDLE_AHB, 99] {
            assert_eq!(
                take_handle(handle(kind, fds[0])).unwrap_err(),
                HandleError::WrongKind
            );
            assert!(open(fds[0]));
        }
        // SAFETY: closing the pipe this test made.
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
    }

    #[test]
    fn a_stopped_guest_clock_slows_the_timer_poll() {
        let mut last = None;
        assert_eq!(pace_timer_poll(true, 10, &mut last, Some(5)), 10);
        assert_eq!(
            pace_timer_poll(true, 10, &mut last, Some(5)),
            STALLED_POLL_MS
        );
        assert_eq!(pace_timer_poll(true, 10, &mut last, Some(6)), 10);
        // No guest clock, or another reason to wake: untouched.
        assert_eq!(pace_timer_poll(true, 10, &mut last, None), 10);
        assert_eq!(pace_timer_poll(true, 10, &mut last, None), 10);
        assert_eq!(pace_timer_poll(false, 250, &mut last, Some(6)), 250);
        assert_eq!(pace_timer_poll(true, 10, &mut last, Some(6)), 10);
    }

    #[test]
    fn a_refusal_retry_that_waits_as_long_as_the_timer_poll_is_not_a_stalled_timer() {
        let mut last = None;
        for _ in 0..3 {
            assert_eq!(pace_timer_poll(false, 10, &mut last, Some(5)), 10);
        }
    }

    /// A socket pair: `[0]` is the end handed over, `[1]` reads end of file once `[0]` is closed.
    #[cfg(unix)]
    fn pair() -> [i32; 2] {
        let mut fds = [0; 2];
        // SAFETY: socketpair fills two descriptors.
        let made =
            unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
        assert_eq!(made, 0);
        fds
    }

    /// Whether the other end of `peer` was closed. Immune to descriptor numbers other tests reuse.
    #[cfg(unix)]
    fn peer_closed(peer: i32) -> bool {
        let mut byte = 0u8;
        // SAFETY: a one byte read into a local; MSG_DONTWAIT keeps an open peer from blocking.
        let n = unsafe { libc::recv(peer, (&mut byte as *mut u8).cast(), 1, libc::MSG_DONTWAIT) };
        n == 0
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_image_closes_the_handles_the_host_gave_up() {
        let (a, b) = (pair(), pair());
        let mut img = OdpImage::zeroed();
        img.handle = handle(ODP_HANDLE_FD, a[0]);
        img.fence = handle(ODP_HANDLE_FD, b[0]);
        // A kind this host does not lend, and a dma-buf given with a negative descriptor.
        assert!(take_image(99, &img).is_err());
        assert!(peer_closed(a[1]) && peer_closed(b[1]));
        let c = pair();
        img.handle = handle(ODP_HANDLE_FD, -1);
        img.fence = handle(ODP_HANDLE_FD, c[0]);
        assert!(take_image(wire::STORAGE_DMABUF, &img).is_err());
        assert!(peer_closed(c[1]));
        // SAFETY: closing the ends this test kept.
        unsafe {
            for fd in [a[1], b[1], c[1]] {
                libc::close(fd);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_image_taken_then_refused_is_freed_to_the_host() {
        unsafe extern "C" fn image_new(
            _: *mut c_void,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            out: *mut OdpImage,
            _: *mut *const c_char,
        ) -> bool {
            // SAFETY: the library gives a whole OdpImage.
            unsafe { (*out).handle = handle(ODP_HANDLE_FD, -1) };
            true
        }
        let calls = Arc::new(Mutex::new(vec![]));
        let heads = Arc::new(Mutex::new(HashMap::new()));
        lock(&heads).insert(
            0,
            HeadCb {
                sample: None,
                retrace_armed: None,
                image_new: Some(image_new),
                image_free: None,
                compose: None,
                opaque: std::ptr::null_mut(),
            },
        );
        let clock = Arc::new(Clock {
            has: false,
            ns: AtomicU64::new(0),
        });
        let mut host = QueueHost(calls.clone(), clock, heads, Arc::new(OnceLock::new()));
        assert!(host
            .gpu_image_new(0, 7, wire::STORAGE_DMABUF, 4, 4)
            .is_err());
        assert!(matches!(lock(&calls)[..], [HostCall::ImageFree(0, 7)]));
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_given_up_is_closed_when_the_taker_drops_it() {
        let mut fds = [0; 2];
        // SAFETY: pipe fills two descriptors.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let taken = take_handle(handle(ODP_HANDLE_FD, fds[0])).unwrap();
        assert!(open(fds[0]));
        drop(taken);
        // Another test may reuse the number at once, so ask the pipe whether its read end is gone.
        // SAFETY: writing one byte to the pipe's write end, which this test owns.
        let wrote = unsafe { libc::write(fds[1], [0u8].as_ptr().cast(), 1) };
        assert_eq!(
            (wrote, std::io::Error::last_os_error().raw_os_error()),
            (-1, Some(libc::EPIPE))
        );
        // SAFETY: closing the pipe's other end.
        unsafe { libc::close(fds[1]) };
    }

    #[test]
    fn a_struct_shorter_than_the_header_needs_is_refused() {
        let cfg = OdpConfig {
            size: 8,
            ..config(&CString::new("x").unwrap())
        };
        let min = std::mem::offset_of!(OdpConfig, listen_fd) + 4;
        // SAFETY: `cfg` is a whole OdpConfig.
        assert!(unsafe { read_prefixed(&cfg, min) }.is_err());
        assert!(unsafe { read_prefixed::<OdpConfig>(std::ptr::null(), min) }.is_err());
    }

    #[test]
    fn a_panic_closes_the_viewers_with_internal_error_and_later_calls_do_nothing() {
        let dir = Dir::new("panic");
        unsafe {
            let p = producer(&dir, None);
            let mut viewer = UnixStream::connect(dir.sock()).unwrap();
            viewer
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let core = (*p).core.clone();
            // The listener hands the connection over on the next dispatch.
            let t = Instant::now();
            while lock(&core.engine).viewers.is_empty() {
                odp_dispatch(p);
                assert!(t.elapsed() < Duration::from_secs(5), "never accepted");
                std::thread::sleep(Duration::from_millis(2));
            }
            guard(&core, (), || panic!("boom"));
            let expect = wire::ErrorMsg::new(wire::err::INTERNAL, "internal error").encode();
            let mut got = vec![0; expect.len()];
            viewer.read_exact(&mut got).unwrap();
            assert_eq!(got, expect);
            assert!(core.dead.load(Ordering::SeqCst));

            // Ignored from here on: nothing runs, nothing panics.
            let ran = AtomicUsize::new(0);
            guard(&core, (), || {
                ran.fetch_add(1, Ordering::SeqCst);
            });
            odp_dispatch(p);
            assert_eq!(ran.load(Ordering::SeqCst), 0);
            odp_free(p);
        }
    }

    /// A compose runs with the engine lock held and may answer from inside it.
    #[test]
    fn compose_done_from_inside_compose_cannot_wait_on_the_engine_lock() {
        let dir = Dir::new("compose-lock");
        unsafe {
            let p = producer(&dir, None);
            let core = (*p).core.clone();
            core.completer
                .get()
                .expect("the engine hands out a completer")
                .poison();
            let (tx, rx) = std::sync::mpsc::channel();
            let (held, addr) = (core.clone(), p as usize);
            std::thread::spawn(move || {
                let _engine = lock(&held.engine);
                odp_compose_done(
                    addr as *mut OdpProducer,
                    1,
                    ODP_COMPOSE_OK,
                    std::ptr::null(),
                );
                tx.send(()).unwrap();
            });
            assert!(
                rx.recv_timeout(Duration::from_secs(5)).is_ok(),
                "odp_compose_done is waiting for the engine lock its caller holds"
            );
            assert!(!core.dead.load(Ordering::SeqCst), "the answer was lost");
            odp_free(p);
        }
    }

    static INPUT_THREAD: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);
    static INPUTS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn note_input(_: *mut c_void, _: u32, _: *const OdpInputEvent) {
        *INPUT_THREAD.lock().unwrap() = Some(std::thread::current().id());
        INPUTS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn ignore_sample(_: *mut c_void) {}

    #[test]
    fn the_host_is_called_only_from_odp_dispatch() {
        let dir = Dir::new("thread");
        unsafe {
            let ops = OdpHostOps {
                size: std::mem::size_of::<OdpHostOps>() as u32,
                log: None,
                input: Some(note_input),
                trace: None,
                guest_ns: None,
                stimulus: None,
                delay_next_mark: None,
            };
            let p = producer(&dir, Some(&ops));
            let spec = OdpHeadSpec {
                size: std::mem::size_of::<OdpHeadSpec>() as u32,
                width: 8,
                height: 4,
                refresh_mhz: 60_000,
                pointer_mode: 0,
                source_index: 0,
                flags: 0,
                label: std::ptr::null(),
            };
            let hops = OdpHeadOps {
                size: std::mem::size_of::<OdpHeadOps>() as u32,
                sample: Some(ignore_sample),
                retrace_armed: None,
                image_new: None,
                image_free: None,
                compose: None,
            };
            let head = odp_head_add(p, &spec, &hops, std::ptr::null_mut());
            assert!(!head.is_null());

            let viewer = Arc::new(Viewer::new());
            let stream = UnixStream::connect(dir.sock()).unwrap();
            let v2 = viewer.clone();
            let run = std::thread::spawn(move || {
                let _ = v2.run(stream, &|| {});
            });
            // Dispatch until the viewer knows its head, then press a key.
            let t = Instant::now();
            while viewer.heads().is_empty() {
                odp_dispatch(p);
                assert!(t.elapsed() < Duration::from_secs(5), "no welcome");
                std::thread::sleep(Duration::from_millis(2));
            }
            viewer
                .send_input(&[Typed::Key {
                    key: Key::A,
                    down: true,
                }])
                .unwrap();
            // The socket thread has the key by now, and may not deliver it.
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(
                INPUTS.load(Ordering::SeqCst),
                0,
                "called outside odp_dispatch"
            );

            let t = Instant::now();
            while INPUTS.load(Ordering::SeqCst) == 0 {
                odp_dispatch(p);
                assert!(t.elapsed() < Duration::from_secs(5), "no input");
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(
                *INPUT_THREAD.lock().unwrap(),
                Some(std::thread::current().id())
            );
            viewer.close();
            let _ = run.join();
            odp_head_remove(head);
            odp_free(p);
        }
    }

    #[test]
    fn counters_fill_only_what_the_caller_has_room_for() {
        let dir = Dir::new("counters");
        unsafe {
            let p = producer(&dir, None);
            let mut c = OdpCounters {
                size: std::mem::offset_of!(OdpCounters, publishes) as u32,
                samples: 7,
                publishes: 7,
                frames_sent: 7,
                frames_acked: 7,
                frames_replaced: 7,
                gpu_buffer_failures: 7,
                path_fallbacks: 7,
            };
            let core = (*p).core.clone();
            lock(&core.engine).stats.samples = 3;
            odp_counters(p, &mut c);
            assert_eq!((c.samples, c.publishes, c.frames_sent), (3, 7, 7));
            assert_eq!(
                c.size as usize,
                std::mem::offset_of!(OdpCounters, publishes)
            );
            odp_free(p);
        }
    }

    fn spec(width: u32, height: u32) -> OdpHeadSpec {
        OdpHeadSpec {
            size: std::mem::size_of::<OdpHeadSpec>() as u32,
            width,
            height,
            refresh_mhz: 60_000,
            pointer_mode: 0,
            source_index: 0,
            flags: 0,
            label: std::ptr::null(),
        }
    }

    fn head_ops() -> OdpHeadOps {
        OdpHeadOps {
            size: std::mem::size_of::<OdpHeadOps>() as u32,
            sample: Some(ignore_sample),
            retrace_armed: None,
            image_new: None,
            image_free: None,
            compose: None,
        }
    }

    static LOG_PRODUCER: std::sync::atomic::AtomicPtr<OdpProducer> =
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
    static LOGGED_LOCKED: AtomicBool = AtomicBool::new(false);
    static LOGGED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn log_probe(_: *mut c_void, _: u32, _: *const c_char) {
        let p = LOG_PRODUCER.load(Ordering::SeqCst);
        // A callback that calls back in needs the engine lock free. The IO thread may
        // hold it for a moment; only a lock this thread holds stays taken for a second.
        let core = &(*p).core;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while core.engine.try_lock().is_err() {
            if std::time::Instant::now() > deadline {
                LOGGED_LOCKED.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::yield_now();
        }
        LOGGED.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn a_refused_head_logs_with_no_lock_held() {
        let dir = Dir::new("loglock");
        unsafe {
            let ops = OdpHostOps {
                size: std::mem::size_of::<OdpHostOps>() as u32,
                log: Some(log_probe),
                input: None,
                trace: None,
                guest_ns: None,
                stimulus: None,
                delay_next_mark: None,
            };
            let path = CString::new(dir.sock().to_str().unwrap()).unwrap();
            let cfg = OdpConfig {
                heads: 1,
                ..config(&path)
            };
            let p = odp_new(&cfg, &ops, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(!p.is_null());
            LOG_PRODUCER.store(p, Ordering::SeqCst);
            let first = odp_head_add(p, &spec(8, 4), &head_ops(), std::ptr::null_mut());
            assert!(!first.is_null());
            // No room: the refusal is logged, on this thread, at once.
            let second = odp_head_add(p, &spec(8, 4), &head_ops(), std::ptr::null_mut());
            assert!(second.is_null());
            assert_eq!(LOGGED.load(Ordering::SeqCst), 1);
            assert!(
                !LOGGED_LOCKED.load(Ordering::SeqCst),
                "logged under the lock"
            );
            odp_head_remove(first);
            odp_free(p);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_that_is_not_a_listener_is_refused_and_stays_open() {
        let mut fds = [0; 2];
        // SAFETY: pipe fills two descriptors.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // A zeroed config has listen_fd 0, which must not take descriptor 0.
        let cfg = OdpConfig {
            path: std::ptr::null(),
            listen_fd: fds[0],
            ..config(&CString::new("x").unwrap())
        };
        let mut err = std::ptr::null_mut();
        // SAFETY: a whole config; `err` is writable.
        let p = unsafe { odp_new(&cfg, std::ptr::null(), std::ptr::null_mut(), &mut err) };
        assert!(p.is_null());
        assert!(!err.is_null());
        // SAFETY: from `odp_new`'s `err`.
        unsafe { odp_string_free(err) };
        assert!(open(fds[0]));
        // SAFETY: closing the pipe this test made.
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_a_listening_socket_counts_as_listening() {
        use std::os::fd::AsRawFd;
        let dir = Dir::new("listening");
        let l = std::os::unix::net::UnixListener::bind(dir.sock()).unwrap();
        assert!(listening(l.as_raw_fd()));
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(!listening(a.as_raw_fd()));
        assert!(!listening(-1));
    }

    #[cfg(unix)]
    #[test]
    fn a_path_and_a_listening_descriptor_together_are_refused_with_both_left_alone() {
        use std::os::fd::IntoRawFd;
        let dir = Dir::new("both");
        let l = std::os::unix::net::UnixListener::bind(dir.0.join("given.sock")).unwrap();
        let fd = l.into_raw_fd();
        let path = CString::new(dir.sock().to_str().unwrap()).unwrap();
        let cfg = OdpConfig {
            listen_fd: fd,
            ..config(&path)
        };
        // SAFETY: a whole config.
        let p = unsafe {
            odp_new(
                &cfg,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert!(p.is_null());
        assert!(open(fd));
        assert!(!dir.sock().exists());
        // SAFETY: the descriptor is still this test's.
        unsafe { libc::close(fd) };
    }

    #[test]
    fn a_socket_path_bound_by_a_failed_build_is_removed() {
        let dir = Dir::new("bound");
        std::fs::write(dir.sock(), b"").unwrap();
        drop(Bound(Some(dir.sock())));
        assert!(!dir.sock().exists());
        std::fs::write(dir.sock(), b"").unwrap();
        assert_eq!(Bound(Some(dir.sock())).keep(), Some(dir.sock()));
        assert!(dir.sock().exists());
    }

    #[test]
    fn a_panic_in_the_socket_thread_closes_the_viewers_with_internal_error() {
        let dir = Dir::new("iopanic");
        unsafe {
            let p = producer(&dir, None);
            let mut viewer = UnixStream::connect(dir.sock()).unwrap();
            viewer
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let core = (*p).core.clone();
            let t = Instant::now();
            while lock(&core.engine).viewers.is_empty() {
                odp_dispatch(p);
                assert!(t.elapsed() < Duration::from_secs(5), "never accepted");
                std::thread::sleep(Duration::from_millis(2));
            }
            run_io(&core, |_| panic!("boom"));
            let expect = wire::ErrorMsg::new(wire::err::INTERNAL, "internal error").encode();
            let mut got = vec![0; expect.len()];
            viewer.read_exact(&mut got).unwrap();
            assert_eq!(got, expect);
            assert!(core.dead.load(Ordering::SeqCst));
            odp_free(p);
        }
    }

    #[test]
    fn a_mode_wider_than_the_limit_is_refused_like_a_taller_one() {
        let dir = Dir::new("wide");
        unsafe {
            let p = producer(&dir, None);
            let core = (*p).core.clone();
            for (w, h) in [(MAX_SIDE + 1, 4), (8, MAX_SIDE + 1), (0x4000_0001, 4)] {
                let none = odp_head_add(p, &spec(w, h), &head_ops(), std::ptr::null_mut());
                assert!(none.is_null(), "{w}x{h} was added");
            }
            let head = odp_head_add(p, &spec(8, 4), &head_ops(), std::ptr::null_mut());
            assert!(!head.is_null());
            odp_head_set_mode(head, MAX_SIDE + 1, 4, 60_000, 0);
            assert_eq!(lock(&core.engine).head_size(0), (8, 4));
            odp_head_set_mode(head, MAX_SIDE, 4, 60_000, 0);
            assert_eq!(lock(&core.engine).head_size(0), (MAX_SIDE, 4));
            odp_head_remove(head);
            odp_free(p);
        }
    }

    #[test]
    fn counters_stop_before_a_field_the_size_ends_inside() {
        let dir = Dir::new("halfcounter");
        unsafe {
            let p = producer(&dir, None);
            let mut c = OdpCounters {
                size: (std::mem::offset_of!(OdpCounters, publishes) + 4) as u32,
                samples: 7,
                publishes: 7,
                frames_sent: 7,
                frames_acked: 7,
                frames_replaced: 7,
                gpu_buffer_failures: 7,
                path_fallbacks: 7,
            };
            let core = (*p).core.clone();
            lock(&core.engine).stats.samples = 3;
            odp_counters(p, &mut c);
            assert_eq!((c.samples, c.publishes), (3, 7));
            odp_free(p);
        }
    }
}
