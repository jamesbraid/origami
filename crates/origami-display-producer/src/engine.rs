//! The producer's state: heads, viewers, queues. Methods that decide what to
//! send live in `flow` (frames and sets), `input` and `control`.

use crate::lines::{Lines, Marks, Waker};
use crate::plat::{self, Grant, Peer};
use crate::storage::{self, Shm};
use origami_display_wire::sys::{AsSock, Passed, UnixStream};
use origami_display_wire::testext::{self, Stats, Stimulus};
use origami_display_wire::transport::{self, Fault, Reader};
use origami_display_wire::wire::{self, ErrorMsg, Header, Hello, ToProducer};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::io;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

pub use crate::path::{GpuFault, GpuState};
pub use origami_display_wire::sys::now_ns;

#[derive(Clone, Debug)]
pub struct HeadSpec {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub label: String,
    pub pointer_mode: u32,
    /// The producer pulls lines from the host at sample time. False: the host
    /// pushes whole pictures when asked.
    pub pull: bool,
    pub source_index: u32,
    pub unsupported: bool,
    /// The core pixel format of the head's slots: `XR24` or `XB24`.
    pub fourcc: u32,
}

impl Default for HeadSpec {
    fn default() -> Self {
        HeadSpec {
            width: 256,
            height: 128,
            refresh_mhz: 60_000,
            label: "head".into(),
            pointer_mode: wire::POINTER_ABSOLUTE,
            pull: true,
            source_index: 0,
            unsupported: false,
            fourcc: wire::FOURCC_XR24,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Key { head: u32, code: u32, down: u32 },
    Button { head: u32, button: u32, down: u32 },
    Rel { head: u32, dx: i32, dy: i32 },
    Abs { head: u32, x: i32, y: i32 },
    ReportEnd,
}

/// The emulator behind the producer.
pub trait Host: Send {
    /// A head exists; raise `marks` when its picture changes.
    fn attach(&mut self, _head: u32, _marks: Arc<Marks>) {}
    /// Complete the source's pending work before lines are taken.
    fn acquire(&mut self, _head: u32) {}
    /// Pull style: produce line `y` of the head as `XR24` words.
    fn resolve_line(&mut self, _head: u32, _y: u32, _row: &mut [u32]) {}
    /// Push style: compose and hand the picture to `Engine::push_begin` and
    /// `push_complete`.
    fn request_frame(&mut self, _head: u32) {}
    fn stimulus(&mut self, _s: &Stimulus) {}
    /// Make the next stimulus mark from another thread, pausing `micros`
    /// between the bit and the flag.
    fn delay_next_mark(&mut self, _head: u32, _micros: u32) {}
    fn inject(&mut self, _ev: &InputEvent) {}
    /// The producer's handle for finishing composes from the host's own threads.
    fn gpu_completer(&mut self, _c: crate::board::Completer) {}
    /// Make image `id` of kind `kind` for `head`'s mode. Runs on the host's thread with the
    /// producer's lock held: it must not call back in.
    fn gpu_image_new(
        &mut self,
        _head: u32,
        _id: u32,
        _kind: u32,
        _width: u32,
        _height: u32,
    ) -> Result<crate::board::GpuImage, String> {
        Err("this host has no board GPU".into())
    }
    /// No viewer holds the image and no compose is using it: destroy it.
    fn gpu_image_free(&mut self, _head: u32, _id: u32) {}
    /// Start composing the head's picture into image `id`; the host ends it with
    /// `Completer::done(token, ..)`. False: the board cannot compose now.
    fn gpu_compose(&mut self, _head: u32, _id: u32, _token: u64) -> bool {
        false
    }
    /// One line for the host's log: a path choice or a failure.
    fn log(&mut self, _level: LogLevel, _text: &str) {}
    /// A path was chosen for `head` of `viewer`: its kind and reason code.
    fn path_trace(&mut self, _viewer: u32, _head: u32, _kind: u32, _reason: u32) {}
    /// Guest time in nanoseconds, or `None` for a host with no guest clock.
    /// Input limits, the closed steering loop and `FRAME.guest_ns` run on it.
    fn guest_ns(&mut self) -> Option<u64> {
        None
    }
    /// A sample of `head` that the marks call for may have to wait for the
    /// source's retrace: ask the host, which answers with
    /// [`Engine::retrace_answer`]. Only for a head with [`Engine::set_retrace_hook`].
    fn retrace_query(&mut self, _head: u32) {}
    /// What this host offers beyond 8-bit pictures and open-loop steering, as
    /// `testext::offers` bits; the conformance suite skips rows for the rest.
    fn offers(&mut self) -> u32 {
        testext::offers::ALL
    }
    /// Pull style, wide heads: line `y` as `XB30` words. False: the host has none.
    fn resolve_line10(&mut self, _head: u32, _y: u32, _row: &mut [u32]) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
}

pub struct Config {
    pub name: String,
    pub max_viewers: u32,
    pub max_head_bytes: u64,
    pub max_sets_per_head: usize,
    pub max_retained_bytes: u64,
    pub max_queue_bytes: usize,
    pub head_capacity: u32,
    pub test: bool,
    /// Offer `qemu.pointer-steering`; the host fills it with [`Engine::steer`].
    pub steering: bool,
    pub allow_uids: Vec<u32>,
    pub test_head: HeadSpec,
    /// Make a GPU kind fail, for tests (`x-gpu-buffers-fault`).
    pub fault: GpuFault,
    /// How long a temporary cause stays clear before `PATH_AVAILABLE`.
    pub path_settle: Duration,
    /// The least time between two `PATH_AVAILABLE` of one head.
    pub path_available_every: Duration,
    /// Every stimulus goes to the host, which owns the test heads (QEMU's glue).
    pub host_stimulus: bool,
    /// Steer as QEMU's producer does: a pointer mode chosen per viewer, steering
    /// version 2, the closed loop on `ABS`, and the steering block following
    /// the cursor. Needs a host with a guest clock.
    pub closed_loop: bool,
    /// The name prefix of shared memory on hosts without memfd (macOS).
    pub shm_prefix: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            name: "origami-display-producer".into(),
            max_viewers: 4,
            max_head_bytes: 256 << 20,
            max_sets_per_head: 3,
            max_retained_bytes: 1 << 30,
            max_queue_bytes: 4 << 20,
            head_capacity: 16,
            test: false,
            steering: false,
            allow_uids: vec![],
            test_head: HeadSpec::default(),
            fault: GpuFault::default(),
            path_settle: Duration::from_secs(2),
            path_available_every: Duration::from_secs(10),
            host_stimulus: false,
            closed_loop: false,
            shm_prefix: None,
        }
    }
}

pub(crate) struct Slot {
    pub region: u32,
    pub pixels: PixelStorage,
    pub stale: Lines,
    pub lent: u32,
    pub retired: bool,
}

pub(crate) enum PixelStorage {
    Shm(Shm),
    Ahb(crate::ahb::Buffer),
    Board(crate::board::Image),
}

impl PixelStorage {
    pub(crate) fn size(&self) -> u64 {
        match self {
            Self::Shm(shm) => shm.size,
            Self::Ahb(buffer) => buffer.size(),
            Self::Board(image) => image.size(),
        }
    }

    /// Whether a slot with `lent` leases may be written for a new frame: a
    /// viewer's GPU may still read a GPU buffer until its lease ends.
    pub(crate) fn available(&self, lent: u32) -> bool {
        match self {
            Self::Shm(_) => true,
            Self::Ahb(_) => lent == 0,
            // An image is lent again while its viewer holds it: it is only replaced by a compose.
            Self::Board(_) => true,
        }
    }
}

pub(crate) struct Set {
    pub id: u32,
    pub kind: &'static crate::kinds::Kind,
    pub writable: bool,
    /// Only this viewer joins it (a re-created set after device loss).
    pub exclusive: Option<u32>,
    pub slots: Vec<Slot>,
    pub viewers: Vec<u32>,
    pub target: usize,
    pub dead: bool,
    /// Slots carry `XB30`: the head's 10-bit picture.
    pub wide: bool,
}

#[derive(Default)]
pub(crate) struct Cursor {
    pub seq: u32,
    pub flags: u32,
    pub x: i32,
    pub y: i32,
    pub image_serial: u32,
    pub image: Option<wire::CursorImage>,
}

pub(crate) struct HeadData {
    pub present: bool,
    pub spec: HeadSpec,
    pub w: u32,
    pub h: u32,
    pub stride: u32,
    pub reference: Vec<u8>,
    pub n: u64,
    pub sample_ns: u64,
    pub publish_ns: u64,
    pub guest_ns: u64,
    /// The input echo number when the sample behind `n` began, and when the
    /// sample in flight did.
    pub input_seq: u32,
    pub sample_input_seq: u32,
    pub marks: Arc<Marks>,
    /// Bumped on every mode change.
    pub mode_gen: u32,
    /// The current mode's first sample has completed.
    pub mode_ready: bool,
    pub sample_ctr: u64,
    pub done_ctr: u64,
    /// The newest sample started: its id and start time.
    pub latest: Option<(u64, u64)>,
    pub hold_next: bool,
    pub held: Option<(u64, u64, u32)>,
    pub held_pic: Option<Vec<u8>>,
    /// Viewer whose `HOLD_SAMPLE` is in force; its leaving ends the hold.
    pub hold_owner: Option<u32>,
    /// Push style: an id reserved for the host's next composition, and the one open.
    pub reserved: Option<u64>,
    pub push_open: Option<(u64, u64)>,
    pub sets: Vec<Set>,
    pub cursor: Cursor,
    pub skipped: u32,
    /// The head's GPU source, for kinds the board's GPU fills.
    pub gpu: GpuState,
    /// The source carries 10 bits per channel.
    pub wide: bool,
    /// The 10-bit picture, at `stride`; it exists while a viewer is on a wide set.
    pub reference10: Option<Vec<u8>>,
    /// A sample has filled `reference10` since it was made.
    pub ref10_valid: bool,
    /// The source says where the guest's cursor is, so `ABS` can steer.
    pub steerable: bool,
    /// The source draws its cursor into the pixels it resolves.
    pub cursor_embedded: bool,
    /// A sample waits for the source's retrace, or the host is being asked.
    pub waiting_retrace: bool,
    pub retrace_asked: bool,
    /// What the steering block holds: kind, x, y.
    pub fb: (u32, i32, i32),
}

/// A sample a host is resolving line by line: see `Engine::rows_begin`.
pub struct RowSample {
    pub(crate) id: u64,
    pub(crate) start: u64,
    pub(crate) mode_gen: u32,
    pub(crate) width: u32,
    pub(crate) lines: Lines,
    pub(crate) wide: bool,
}

impl RowSample {
    /// The lines the host must resolve, each `width` pixels wide.
    pub fn lines(&self) -> &Lines {
        &self.lines
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    /// The head's 10-bit picture is wanted: resolve with
    /// [`Engine::rows_complete_wide`].
    pub fn wide(&self) -> bool {
        self.wide
    }
}

pub(crate) struct Lease {
    pub seq: u64,
    pub region: u32,
    pub set: u32,
}

pub(crate) struct Queued {
    pub msg_id: u64,
    pub lease: usize,
    pub prev_last_lent: u64,
    pub damage: Lines,
    pub damage_all: bool,
    pub req: Rq,
}

#[derive(Clone, Copy)]
pub(crate) struct Rq {
    pub frame_seen: u64,
    pub bound: Option<u64>,
    pub sample_now_pending: bool,
}

pub(crate) struct VHead {
    pub set: Option<u32>,
    pub mode_serial: u32,
    pub announced_mode: (u32, u32),
    pub announced_wide: bool,
    pub leases: [Option<Lease>; 16],
    pub next_lease_seq: u64,
    pub last_lent: u64,
    pub request: Option<Rq>,
    pub cursor_req: Option<u32>,
    pub damage: Lines,
    pub damage_all: bool,
    pub reset_pending: bool,
    pub queued: Option<Queued>,
    pub too_large: bool,
    pub failed: Vec<u32>,
    pub credit: u32,
    pub path: crate::path::PathState,
    /// The viewer could not draw `XB30` here: 8 bits for the connection.
    pub wide_off: bool,
}

impl VHead {
    pub fn new() -> VHead {
        VHead {
            set: None,
            mode_serial: 0,
            announced_mode: (0, 0),
            announced_wide: false,
            leases: Default::default(),
            next_lease_seq: 1,
            last_lent: 0,
            request: None,
            cursor_req: None,
            damage: Lines::default(),
            damage_all: true,
            reset_pending: false,
            queued: None,
            too_large: false,
            failed: vec![],
            credit: 1,
            path: Default::default(),
            wide_off: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tag {
    Plain,
    Region(u32),
    Head(u32),
    Frame { head: u32, set: u32, region: u32 },
    CursorImage(u32),
}

pub(crate) struct OutMsg {
    pub id: u64,
    pub bytes: Vec<u8>,
    pub fd: Option<Grant>,
    /// Windows: the duplicate made for the first write, kept for retries.
    pub staged: Option<u64>,
    pub sent: usize,
    pub tag: Tag,
}

pub(crate) struct Viewer {
    pub conn: u64,
    pub id: u32,
    pub sock: UnixStream,
    pub peer: Option<Peer>,
    pub reader: Reader,
    pub live: bool,
    pub hello: Option<Hello>,
    pub features: u32,
    pub credit: u32,
    pub storage: Vec<u32>,
    pub out: VecDeque<OutMsg>,
    pub out_bytes: usize,
    pub handles_started: u64,
    pub handles_acked: u64,
    /// Windows: `(ordinal, value)` of each handle whose message started and
    /// the viewer has not acknowledged, for orphan recovery.
    pub started: Vec<(u64, u64)>,
    pub feedback: Option<Shm>,
    pub heads: Vec<VHead>,
    pub announced: HashSet<u32>,
    pub test_index: Option<u8>,
    /// The viewer offered `qemu.gpu-buffers`, and what it listed.
    pub gpu: Option<crate::path::GpuNeg>,
    /// Hardware buffers' handles travel here, once a kind needs it, with our copy of the
    /// viewer's end: XNU's collector flushes an in-flight socket that no process holds.
    pub side: Option<(UnixStream, Arc<Passed>)>,
    /// The viewer accepted `qemu.pointer-steering`, at this version and index.
    pub steers: bool,
    pub steer_ver: u32,
    pub steer_idx: u8,
    /// Wheel buttons whose press the limit dropped, for their releases.
    pub wheel_dropped: u32,
    pub hold_writes: bool,
    pub max_queued: u32,
    pub dev_lost_used: bool,
    pub held_keys: BTreeSet<(u32, u32)>,
    pub held_buttons: BTreeSet<(u32, u32)>,
    pub pending_rel: Option<(u32, i64, i64)>,
    pub report_events: u32,
    pub closing: Option<ErrorMsg>,
    pub gone: bool,
}

impl Viewer {
    pub(crate) fn serial(&self) -> u64 {
        self.conn
    }

    /// Windows: take back, from the viewer's process, each duplicate whose
    /// message never started. The viewer cannot have seen the value.
    pub(crate) fn release_staged(&mut self) {
        let Some(peer) = &self.peer else { return };
        for m in &mut self.out {
            if let (0, Some(value)) = (m.sent, m.staged.take()) {
                plat::unstage(peer, value);
            }
        }
    }
}

/// The engine's time source; a test freezes it and moves it by hand instead of sleeping.
#[derive(Default)]
pub(crate) struct Clock {
    #[cfg(test)]
    pub(crate) frozen: Option<std::time::Instant>,
}

impl Clock {
    pub(crate) fn now(&self) -> std::time::Instant {
        #[cfg(test)]
        if let Some(t) = self.frozen {
            return t;
        }
        std::time::Instant::now()
    }
}

pub struct Engine {
    pub(crate) cfg: Config,
    pub(crate) session_id: u64,
    pub(crate) next_region: u32,
    pub(crate) next_viewer: u32,
    pub(crate) next_set: u32,
    pub(crate) next_msg: u64,
    pub(crate) state: Shm,
    pub(crate) state_region: u32,
    /// Where the steering blocks start in the state region.
    pub(crate) steer_offset: usize,
    pub(crate) heads: Vec<HeadData>,
    pub(crate) viewers: Vec<Viewer>,
    pub(crate) host: Box<dyn Host>,
    pub(crate) waker: Arc<Waker>,
    pub(crate) stats: Stats,
    pub(crate) paused: bool,
    pub(crate) owner: Option<u32>,
    pub(crate) echo_seq: u32,
    pub(crate) next_conn: u64,
    pub(crate) faults: crate::path::Faults,
    pub(crate) board: crate::board::Board,
    pub(crate) clock: Clock,
    /// Windows: ended connections, kept so a returning viewer learns its orphans.
    pub(crate) departed: VecDeque<Departed>,
    /// The keyboard LEDs the guest shows, sent with `INPUT_STATE`.
    pub(crate) leds: u32,
    /// The GPU the board's images live on, once the host says.
    pub(crate) gpu_adapter: Option<GpuAdapter>,
    pub(crate) steer: crate::steer::Steer,
    pub(crate) limits: crate::input::Limits,
    /// Test answers held until the host has run the stimuli before them.
    pub(crate) after_host: Vec<(u32, Vec<u8>)>,
    /// Samples that wait for [`Engine::retrace`] hold their head's number here.
    pub(crate) retrace_hooked: HashSet<u32>,
}

/// The adapter the board's GPU images live on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuAdapter {
    pub device_uuid: [u8; 16],
    pub driver_uuid: [u8; 16],
    pub render_major: u32,
    pub render_minor: u32,
    /// Windows: the adapter's LUID.
    pub luid: u64,
}

/// What a finished connection leaves behind for orphan recovery.
pub(crate) struct Departed {
    pub id: u32,
    pub pid: u32,
    pub at: std::time::Instant,
    pub acked: u64,
    pub started_count: u64,
    pub started: Vec<(u64, u64)>,
}

/// How long and how many departed connections are remembered.
const DEPARTED_KEEP: std::time::Duration = std::time::Duration::from_secs(60);
const DEPARTED_MAX: usize = 8;

pub(crate) fn align_up(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

impl Engine {
    pub fn new(cfg: Config, host: Box<dyn Host>, waker: Arc<Waker>) -> io::Result<Engine> {
        let cfg_fault = cfg.fault;
        if cfg.shm_prefix.is_some() {
            plat::set_shm_prefix(cfg.shm_prefix.clone());
        }
        let cap = cfg.head_capacity.min(wire::FEEDBACK_HEADS as u32);
        let steer_offset = wire::state::HEADER + cap as usize * wire::state::HEAD_STRIDE;
        let steer_bytes = if cfg.steering {
            cap as usize * wire::STEER_BLOCK_BYTES
        } else {
            0
        };
        let size = align_up((steer_offset + steer_bytes) as u64, 65_536);
        let state = storage::create(size, false)?;
        let session_id = plat::random_u64();
        let m = &state.map;
        m.store32(16, wire::state::HEADER as u32, Ordering::Relaxed);
        m.store32(20, wire::state::HEAD_STRIDE as u32, Ordering::Relaxed);
        m.store32(24, cap, Ordering::Relaxed);
        m.store64(8, session_id, Ordering::Relaxed);
        m.store32(
            4,
            wire::MAJOR as u32 | (wire::MINOR as u32) << 16,
            Ordering::Relaxed,
        );
        m.store32(0, wire::STATE_MAGIC, Ordering::Release);
        Ok(Engine {
            cfg,
            session_id,
            next_region: 1,
            next_viewer: 1,
            next_set: 1,
            next_msg: 1,
            state,
            state_region: 0,
            steer_offset,
            heads: vec![],
            viewers: vec![],
            host,
            waker,
            stats: Stats::default(),
            paused: false,
            owner: None,
            echo_seq: 0,
            next_conn: 1,
            faults: crate::path::Faults::new(cfg_fault),
            board: Default::default(),
            clock: Clock::default(),
            departed: VecDeque::new(),
            leds: 0,
            gpu_adapter: None,
            steer: Default::default(),
            limits: Default::default(),
            after_host: vec![],
            retrace_hooked: HashSet::new(),
        })
        .map(|mut e| {
            e.state_region = e.alloc_region();
            let completer = e.board.completer(&e.waker);
            e.host.gpu_completer(completer);
            e
        })
    }

    pub(crate) fn alloc_region(&mut self) -> u32 {
        let r = self.next_region;
        self.next_region += 1;
        r
    }

    /// Whether a live viewer follows the guest's cursor through the steering block.
    pub fn steered(&self) -> bool {
        self.viewers.iter().any(|v| v.live && v.steers)
    }

    /// The adapter the board's GPU images live on. An all-zero identity is ignored: a
    /// failed query must not become an adapter a viewer matches.
    pub fn set_gpu_adapter(&mut self, a: &GpuAdapter) {
        if a.device_uuid != [0; 16] || a.luid != 0 {
            self.gpu_adapter = Some(*a);
        }
    }

    pub fn gpu_adapter(&self) -> Option<&GpuAdapter> {
        self.gpu_adapter.as_ref()
    }

    /// The source draws its cursor into the pixels it resolves: `FRAME`s say so.
    pub fn set_cursor_embedded(&mut self, head: u32, embedded: bool) {
        if let Some(hd) = self.heads.get_mut(head as usize) {
            hd.cursor_embedded = embedded;
        }
    }

    /// Whether a viewer is on a wide set of `head`, so its next composition
    /// should be 10 bits per channel.
    pub fn wants_wide(&self, head: u32) -> bool {
        self.heads
            .get(head as usize)
            .is_some_and(|h| h.reference10.is_some())
    }

    pub fn head_count(&self) -> usize {
        self.heads.len()
    }

    /// The head's current mode, (0, 0) while it has none.
    pub fn head_size(&self, head: u32) -> (u32, u32) {
        self.heads.get(head as usize).map_or((0, 0), |h| (h.w, h.h))
    }

    // --- heads ---

    /// Add a head, in the lowest slot a removed head left, else a new one.
    pub fn add_head(&mut self, spec: HeadSpec) -> io::Result<u32> {
        self.place_head(spec, true)
    }

    /// `add_head`, in a slot of its own when `reuse` is false.
    pub(crate) fn place_head(&mut self, spec: HeadSpec, reuse: bool) -> io::Result<u32> {
        let free = self.heads.iter().position(|h| !h.present).filter(|_| reuse);
        if free.is_none()
            && self.heads.len() as u32 >= self.cfg.head_capacity.min(wire::FEEDBACK_HEADS as u32)
        {
            return Err(io::Error::other("head capacity reached"));
        }
        let marks = Marks::new(self.waker.clone());
        if let Some(n) = free {
            self.revive_head(n as u32, spec, marks);
            return Ok(n as u32);
        }
        self.heads.push(Self::new_head(spec, marks.clone()));
        let n = self.heads.len() as u32 - 1;
        self.host.attach(n, marks.clone());
        marks.mark_all();
        for vi in 0..self.viewers.len() {
            if self.viewers[vi].live {
                self.viewers[vi].heads.push(VHead::new());
                self.join_head(vi, n);
            }
        }
        Ok(n)
    }

    /// A removed head's slot takes a new head: the counters viewers compare
    /// carry on, and the mode is entered as any other change of mode is.
    fn revive_head(&mut self, n: u32, spec: HeadSpec, marks: Arc<Marks>) {
        let (w, h) = if spec.unsupported {
            (0, 0)
        } else {
            (spec.width, spec.height)
        };
        let hd = &mut self.heads[n as usize];
        hd.present = true;
        hd.steerable = spec.pointer_mode == wire::POINTER_STEERED;
        hd.spec = spec;
        hd.marks = marks.clone();
        // The old head's source traits do not carry over; the host sets the new head's.
        hd.wide = false;
        hd.cursor_embedded = false;
        hd.fb = (0, 0, 0);
        hd.gpu = GpuState::None;
        hd.latest = None;
        hd.hold_next = false;
        hd.held_pic = None;
        hd.hold_owner = None;
        hd.reserved = None;
        hd.cursor = Cursor {
            seq: hd.cursor.seq,
            image_serial: hd.cursor.image_serial,
            ..Cursor::default()
        };
        self.host.attach(n, marks);
        self.publish_cursor(n);
        // Joins every live viewer to the head, as a new mode does.
        self.set_mode(n, w, h);
    }

    fn new_head(spec: HeadSpec, marks: Arc<Marks>) -> HeadData {
        let (w, h) = (spec.width, spec.height);
        let stride = align_up(w as u64 * 4, wire::STRIDE_ALIGN as u64) as u32;
        let mut hd = HeadData {
            present: true,
            w,
            h,
            stride,
            reference: vec![0; stride as usize * h as usize],
            n: 0,
            sample_ns: 0,
            publish_ns: 0,
            guest_ns: 0,
            input_seq: 0,
            sample_input_seq: 0,
            marks: marks.clone(),
            mode_gen: 1,
            mode_ready: false,
            sample_ctr: 0,
            done_ctr: 0,
            latest: None,
            hold_next: false,
            held: None,
            held_pic: None,
            hold_owner: None,
            reserved: None,
            push_open: None,
            sets: vec![],
            cursor: Cursor::default(),
            skipped: 0,
            gpu: GpuState::None,
            wide: false,
            reference10: None,
            ref10_valid: false,
            steerable: spec.pointer_mode == wire::POINTER_STEERED,
            cursor_embedded: false,
            waiting_retrace: false,
            retrace_asked: false,
            fb: (0, 0, 0),
            spec,
        };
        if hd.spec.unsupported {
            hd.w = 0;
            hd.h = 0;
        }
        hd
    }

    pub fn remove_head(&mut self, head: u32) {
        let Some(hd) = self.heads.get_mut(head as usize).filter(|h| h.present) else {
            return;
        };
        hd.present = false;
        hd.w = 0;
        hd.h = 0;
        // A removed head's last cursor must not be followed.
        self.steer(head, 0, 0, 0);
        for vi in 0..self.viewers.len() {
            if !self.viewers[vi].live {
                continue;
            }
            self.viewers[vi].heads[head as usize].request = None;
            self.leave_set(vi, head);
            self.send_head(vi, head);
        }
        self.gc_sets(head);
    }

    // --- output ---

    pub(crate) fn queue(&mut self, vi: usize, bytes: Vec<u8>, fd: Option<Grant>, tag: Tag) -> u64 {
        let id = self.next_msg;
        self.next_msg += 1;
        let limit = self.cfg.max_queue_bytes;
        let v = &mut self.viewers[vi];
        v.out_bytes += bytes.len();
        v.out.push_back(OutMsg {
            id,
            bytes,
            fd,
            staged: None,
            sent: 0,
            tag,
        });
        if v.out_bytes > limit && v.closing.is_none() {
            v.closing = Some(ErrorMsg::new(wire::err::LIMIT, "output queue limit"));
        }
        id
    }

    pub(crate) fn plain(&mut self, vi: usize, bytes: Vec<u8>) {
        self.queue(vi, bytes, None, Tag::Plain);
    }

    pub(crate) fn wholly_queued(&self, vi: usize, msg_id: u64) -> bool {
        self.viewers[vi]
            .out
            .iter()
            .any(|m| m.id == msg_id && m.sent == 0)
    }

    pub(crate) fn fail(&mut self, vi: usize, code: u32, text: &str) {
        let v = &mut self.viewers[vi];
        if v.closing.is_none() {
            v.closing = Some(ErrorMsg::new(code, text));
        }
    }

    /// Write queued messages while the socket takes them.
    pub(crate) fn flush(&mut self, vi: usize) {
        loop {
            let v = &mut self.viewers[vi];
            if v.closing.is_some() {
                // The error goes out regardless of any write hold; the rest is dropped.
                let e = v.closing.take().unwrap();
                // Best effort: the connection is closing whether or not the peer reads it.
                let _ = transport::send(v.sock.sock(), &e.encode(), None);
                plat::linger(&v.sock);
                v.gone = true;
                v.release_staged();
                v.out.clear();
                return;
            }
            if v.hold_writes || v.gone {
                return;
            }
            let Some(front) = v.out.front_mut() else {
                return;
            };
            let mut started = None;
            let mut raw = None;
            if front.sent == 0 {
                if front.fd.is_some() && v.handles_started - v.handles_acked >= wire::HANDLE_WINDOW
                {
                    return;
                }
                started = Some((front.id, front.tag.clone()));
                if let (Some(grant), Some(peer)) = (&front.fd, &v.peer) {
                    match plat::stage(peer, grant, &mut front.bytes, &mut front.staged) {
                        Ok(r) => raw = r,
                        Err(_) => {
                            v.gone = true;
                            return;
                        }
                    }
                }
            }
            match transport::send(v.sock.sock(), &front.bytes[front.sent..], raw) {
                Ok(n) => {
                    if front.sent == 0 && front.fd.is_some() {
                        v.handles_started += 1;
                        // From its first byte the handle is the viewer's.
                        if let Some(value) = front.staged.take() {
                            v.started.push((v.handles_started, value));
                        }
                    }
                    front.sent += n;
                    if front.sent == front.bytes.len() {
                        v.out_bytes -= front.bytes.len();
                        v.out.pop_front();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    v.gone = true;
                    return;
                }
            }
            if let Some((id, tag)) = started {
                self.on_msg_started(vi, id, &tag);
            }
        }
    }

    fn on_msg_started(&mut self, vi: usize, id: u64, tag: &Tag) {
        if let Tag::Frame { head, set, .. } = tag {
            let vh = &mut self.viewers[vi].heads[*head as usize];
            if vh.queued.as_ref().is_some_and(|q| q.msg_id == id) {
                vh.queued = None;
            }
            if vh.set == Some(*set) {
                vh.reset_pending = false;
            }
            self.stats.frames_sent += 1;
        }
    }

    // --- connections ---

    /// A new connection, before its `HELLO`. Refuses other users.
    pub fn accept(&mut self, sock: UnixStream) {
        let nonblocking = sock.set_nonblocking(true);
        self.next_conn += 1;
        let mut v = Viewer {
            conn: self.next_conn,
            id: 0,
            peer: Peer::of(&sock, &self.cfg.allow_uids),
            sock,
            reader: Reader::for_producer(),
            live: false,
            hello: None,
            features: 0,
            credit: 1,
            storage: vec![],
            out: VecDeque::new(),
            out_bytes: 0,
            handles_started: 0,
            handles_acked: 0,
            started: vec![],
            feedback: None,
            heads: vec![],
            announced: HashSet::new(),
            test_index: None,
            gpu: None,
            side: None,
            steers: false,
            steer_ver: 0,
            steer_idx: 0,
            wheel_dropped: 0,
            hold_writes: false,
            max_queued: 0,
            dev_lost_used: false,
            held_keys: BTreeSet::new(),
            held_buttons: BTreeSet::new(),
            pending_rel: None,
            report_events: 0,
            closing: None,
            gone: false,
        };
        if v.peer.is_none() {
            v.closing = Some(ErrorMsg::new(
                wire::err::PERMISSION,
                "peer user not allowed",
            ));
        }
        if nonblocking.is_err() {
            // A blocking socket would stall the whole producer thread.
            v.gone = true;
        }
        self.viewers.push(v);
        let vi = self.viewers.len() - 1;
        if self.viewers[vi].closing.is_some() {
            self.flush(vi);
        }
    }

    /// Read everything available from viewer `vi` and act on it.
    pub fn on_readable(&mut self, vi: usize) {
        loop {
            if self.viewers[vi].closing.is_some() || self.viewers[vi].gone {
                return;
            }
            let v = &mut self.viewers[vi];
            let r = v.reader.fill(v.sock.sock());
            match r {
                Ok(0) => {
                    self.viewers[vi].gone = true;
                    return;
                }
                Ok(_) => {}
                Err(Fault::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(Fault::Io(e)) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(Fault::Io(_)) => {
                    self.viewers[vi].gone = true;
                    return;
                }
                Err(Fault::Protocol(s)) => {
                    self.fail(vi, wire::err::PROTOCOL, s);
                    return;
                }
            }
            if !self.drain_messages(vi) {
                return;
            }
        }
        self.drain_messages(vi);
    }

    fn drain_messages(&mut self, vi: usize) -> bool {
        loop {
            if self.viewers[vi].closing.is_some() {
                return false;
            }
            let got = self.viewers[vi]
                .reader
                .next_with(|h, m, _| (h, ToProducer::decode(h, m)));
            match got {
                Ok(None) => {
                    self.release_removed_heads(vi);
                    return true;
                }
                Ok(Some((h, msg))) => match msg {
                    Ok(m) => self.process(vi, h, m, h.handle()),
                    Err(e) => self.fail(vi, wire::err::PROTOCOL, e.0),
                },
                Err(Fault::Protocol(s)) => {
                    self.fail(vi, wire::err::PROTOCOL, s);
                    return false;
                }
                Err(Fault::Io(_)) => {
                    self.viewers[vi].gone = true;
                    return false;
                }
            }
        }
    }

    /// A removed head takes no requests, so the leases a viewer held on its slots are read
    /// whenever the viewer speaks: the slots go once the last one is released.
    fn release_removed_heads(&mut self, vi: usize) {
        for h in 0..self.heads.len() {
            let held = self.viewers[vi]
                .heads
                .get(h)
                .is_some_and(|vh| vh.leases.iter().any(Option::is_some));
            if !self.heads[h].present && held {
                self.refresh_leases(vi, h as u32);
            }
        }
    }

    fn process(&mut self, vi: usize, h: Header, msg: ToProducer, had_fd: bool) {
        use ToProducer as M;
        if !self.viewers[vi].live {
            match msg {
                M::Hello(hello) => {
                    if had_fd {
                        return self.fail(vi, wire::err::PROTOCOL, "HELLO carries a handle");
                    }
                    return self.on_hello(vi, hello);
                }
                M::Error(_) => {
                    self.viewers[vi].gone = true;
                    return;
                }
                M::Other { .. } if !h.must() => return,
                _ => return self.fail(vi, wire::err::PROTOCOL, "HELLO must come first"),
            }
        }
        if had_fd && !matches!(msg, M::Other { .. }) {
            return self.fail(vi, wire::err::PROTOCOL, "viewer message with a handle");
        }
        match msg {
            M::Hello(_) => self.fail(vi, wire::err::PROTOCOL, "second HELLO"),
            M::Request(r) => self.on_request(vi, r),
            M::ImportFailed { region, reason } => self.on_import_failed(vi, region, reason, ""),
            M::HandlesSeen(n) => {
                let v = &mut self.viewers[vi];
                if n < v.handles_acked || n > v.handles_started {
                    self.fail(vi, wire::err::PROTOCOL, "bad HANDLES_SEEN");
                } else {
                    v.handles_acked = n;
                    v.started.retain(|e| e.0 > n);
                }
            }
            M::SetStorage { head, storage } => self.on_set_storage(vi, head, storage),
            M::Error(_) => self.viewers[vi].gone = true,
            M::Other { ty, flags, msg } => {
                let idx = (ty >> 8) as u8;
                if ty >= 0x0100
                    && self.viewers[vi]
                        .gpu
                        .as_ref()
                        .is_some_and(|g| g.index == idx)
                {
                    self.on_gpu_message(vi, (ty & 0xFF) as u8, &msg);
                } else if ty >= 0x0100 && self.viewers[vi].test_index == Some(idx) {
                    self.on_test_message(vi, (ty & 0xFF) as u8, &msg);
                } else if flags & wire::F_MUST != 0 {
                    self.fail(vi, wire::err::UNSUPPORTED, "unsupported message type");
                }
            }
            other => self.on_input(vi, other),
        }
    }

    fn on_hello(&mut self, vi: usize, hello: Hello) {
        use wire::err;
        if hello.major != wire::MAJOR {
            let mut e = ErrorMsg::new(err::VERSION, "unsupported major version");
            e.major_min = wire::MAJOR;
            e.major_max = wire::MAJOR;
            self.viewers[vi].closing = Some(e);
            return;
        }
        if hello.credit == 0 || hello.credit > wire::MAX_CREDIT {
            return self.fail(vi, err::PROTOCOL, "credit outside 1 to 4");
        }
        let list: Vec<u32> = hello
            .storage
            .iter()
            .copied()
            .take_while(|&s| s != 0)
            .collect();
        if !list.contains(&wire::STORAGE_SHM) {
            return self.fail(vi, err::PROTOCOL, "storage list lacks shm");
        }
        if self.viewers.iter().filter(|v| v.live).count() as u32 >= self.cfg.max_viewers {
            return self.fail(vi, err::LIMIT, "too many viewers");
        }
        let mut features = hello.features
            & (wire::feat::INPUT
                | wire::feat::RW_PIXELS
                | wire::feat::LEDS
                | wire::feat::CURSOR_OVERLAY
                | wire::feat::WIDE);
        let mut accepts = vec![];
        let offer = hello.offers.iter().find(|o| o.name == testext::NAME);
        if let Some(o) = offer {
            if self.cfg.test
                && hello.features & wire::feat::TEST != 0
                && o.version_min <= testext::VERSION
                && testext::VERSION <= o.version_max
            {
                features |= wire::feat::TEST;
                let mut offers = self.host.offers();
                if !self.cfg.closed_loop {
                    offers &= !testext::offers::STEERING_LOOP;
                }
                accepts.push(wire::Accept {
                    name: testext::NAME.into(),
                    version: testext::VERSION,
                    index: 1,
                    payload: offers.to_le_bytes().to_vec(),
                });
                self.viewers[vi].test_index = Some(1);
            }
        }
        // Version 2 adds `HEAD_STEERABLE` and `STEER_DONE`; only the closed loop speaks it.
        let steer_max: u16 = if self.cfg.closed_loop { 2 } else { 1 };
        let steer = hello
            .offers
            .iter()
            .find(|o| {
                o.name == wire::STEERING_EXT
                    && o.version_max >= 1
                    && o.version_min <= steer_max.min(o.version_max)
            })
            .map(|o| steer_max.min(o.version_max));
        if let (true, Some(ver)) = (self.cfg.steering, steer) {
            let index = accepts.len() as u8 + 1;
            self.viewers[vi].steers = true;
            self.viewers[vi].steer_ver = ver as u32;
            self.viewers[vi].steer_idx = index;
            let mut payload = (self.steer_offset as u32).to_le_bytes().to_vec();
            payload.extend((wire::STEER_BLOCK_BYTES as u32).to_le_bytes());
            if ver > 1 {
                payload.extend(self.steer_heads().to_le_bytes());
                payload.extend(0u32.to_le_bytes());
            }
            accepts.push(wire::Accept {
                name: wire::STEERING_EXT.into(),
                version: ver,
                index,
                payload,
            });
        }
        if let Err(why) = self.negotiate_gpu(vi, &hello, &mut accepts) {
            return self.fail(vi, err::PROTOCOL, why);
        }
        let orphans = if cfg!(windows) && hello.prev_viewer_id != 0 {
            match self.recover_orphans(vi, &hello) {
                Ok(o) => Some(o),
                Err(why) => return self.fail(vi, err::PROTOCOL, why),
            }
        } else {
            None
        };
        let id = self.next_viewer;
        self.next_viewer += 1;
        let feedback_region = self.alloc_region();
        let fb = match storage::create(wire::FEEDBACK_SIZE as u64, true) {
            Ok(s) => s,
            Err(_) => return self.fail(vi, err::INTERNAL, "cannot allocate the feedback region"),
        };
        {
            let m = &fb.map;
            m.store32(4, wire::MAJOR as u32, Ordering::Relaxed);
            m.store32(8, wire::feedback::HEADER as u32, Ordering::Relaxed);
            m.store32(12, wire::feedback::HEAD_STRIDE as u32, Ordering::Relaxed);
            m.store32(16, wire::FEEDBACK_HEADS as u32, Ordering::Relaxed);
            m.store32(0, wire::FEEDBACK_MAGIC, Ordering::Release);
        }
        let granted = hello.credit;
        {
            let v = &mut self.viewers[vi];
            v.id = id;
            v.live = true;
            v.features = features;
            v.credit = granted;
            v.storage = list;
            v.feedback = Some(fb);
            v.heads = (0..self.heads.len()).map(|_| VHead::new()).collect();
            v.hello = Some(hello);
        }
        let welcome = wire::Welcome {
            major: wire::MAJOR,
            minor: wire::MINOR,
            features,
            session_id: self.session_id,
            viewer_id: id,
            state_region: self.state_region,
            feedback_region,
            credit: granted,
            max_viewers: self.cfg.max_viewers,
            name: self.cfg.name.clone(),
            accepts,
        };
        self.plain(vi, welcome.encode());
        if let Some(o) = orphans {
            self.plain(vi, wire::orphans(&o));
        }
        self.announce_shm(
            vi,
            self.state_region,
            wire::KIND_STATE,
            wire::ACCESS_READ,
            None,
        );
        self.announce_fb(vi, feedback_region);
        for h in 0..self.heads.len() as u32 {
            self.join_head(vi, h);
            if let Some(c) = self.heads[h as usize].cursor.image.clone() {
                self.queue(vi, c.encode(), None, Tag::CursorImage(h));
            }
        }
        if features & wire::feat::INPUT != 0 && self.owner.is_none() {
            self.owner = Some(id);
        }
        self.plain(
            vi,
            wire::input_state((self.owner == Some(id)) as u32, self.leds),
        );
        self.plain(vi, wire::ready());
    }

    fn announce_shm(&mut self, vi: usize, id: u32, kind: u32, access: u32, shm: Option<&Shm>) {
        let (fd, size) = match shm {
            Some(s) => (s.grant(), s.size),
            None => (self.state.grant(), self.state.size),
        };
        let r = wire::Region {
            id,
            kind,
            storage: wire::STORAGE_SHM,
            access,
            size,
            payload: vec![],
        };
        self.viewers[vi].announced.insert(id);
        self.queue(vi, r.encode(), Some(fd), Tag::Region(id));
    }

    fn announce_fb(&mut self, vi: usize, id: u32) {
        let fb = self.viewers[vi].feedback.as_ref().unwrap();
        let (fd, size) = (fb.grant(), fb.size);
        let r = wire::Region {
            id,
            kind: wire::KIND_FEEDBACK,
            storage: wire::STORAGE_SHM,
            access: wire::ACCESS_READ | wire::ACCESS_WRITE,
            size,
            payload: vec![],
        };
        self.viewers[vi].announced.insert(id);
        self.queue(vi, r.encode(), Some(fd), Tag::Region(id));
    }

    /// Tell `vi` about a slot region, once.
    pub(crate) fn announce_slot(
        &mut self,
        vi: usize,
        set: &Set,
        slot_ix: usize,
    ) -> Result<(), crate::kinds::Failure> {
        let s = &set.slots[slot_ix];
        if self.viewers[vi].announced.contains(&s.region) {
            return Ok(());
        }
        (s.pixels.kind().carry)(self, vi, set, slot_ix)
    }

    /// Remove viewer `vi` (already marked gone): release its input, retire
    /// the slots it held, free its sets.
    pub(crate) fn drop_viewer(&mut self, vi: usize) {
        let id = self.viewers[vi].id;
        if self.viewers[vi].live {
            self.release_input(vi);
            if self.owner == Some(id) {
                self.owner = None;
            }
            for h in 0..self.heads.len() as u32 {
                self.depart_head(vi, h);
            }
            for hd in self.heads.iter_mut().filter(|h| h.hold_owner == Some(id)) {
                hd.hold_owner = None;
                hd.hold_next = false;
                hd.held = None;
                hd.held_pic = None;
            }
        }
        self.viewers[vi].release_staged();
        let v = self.viewers.remove(vi);
        if cfg!(windows) && v.live {
            self.departed.push_back(Departed {
                id: v.id,
                pid: v.peer.as_ref().map_or(0, |p| p.pid()),
                at: std::time::Instant::now(),
                acked: v.handles_acked,
                started_count: v.handles_started,
                started: v.started,
            });
            while self.departed.len() > DEPARTED_MAX {
                self.departed.pop_front();
            }
        }
    }

    /// Windows: the handles a returning viewer never took, from the record
    /// its previous connection left. Empty when there is no such record.
    fn recover_orphans(
        &mut self,
        vi: usize,
        hello: &Hello,
    ) -> Result<Vec<(u64, u64)>, &'static str> {
        self.departed.retain(|d| d.at.elapsed() < DEPARTED_KEEP);
        let pid = self.viewers[vi].peer.as_ref().map_or(0, |p| p.pid());
        let found = self
            .departed
            .iter()
            .position(|d| d.id == hello.prev_viewer_id && d.pid == pid);
        let Some(ix) = found.filter(|_| hello.prev_session_id == self.session_id) else {
            return Ok(vec![]);
        };
        let taken = hello.prev_handles_taken;
        let d = &self.departed[ix];
        if taken < d.acked || taken > d.started_count {
            return Err("HELLO taken count outside acknowledged and started");
        }
        let d = self.departed.remove(ix).unwrap();
        Ok(d.started.into_iter().filter(|e| e.0 > taken).collect())
    }

    /// Stats for `STATS`.
    pub(crate) fn stats_snapshot(&self, vi: usize) -> Stats {
        let mut s = self.stats;
        s.sets = self
            .heads
            .iter()
            .map(|h| h.sets.iter().filter(|x| !x.dead).count() as u32)
            .sum();
        s.max_queued = self.viewers[vi].max_queued;
        s.retained_bytes = self
            .heads
            .iter()
            .map(|h| {
                h.reference.len() as u64
                    + h.sets
                        .iter()
                        .map(|x| x.slots.iter().map(|s| s.pixels.size()).sum::<u64>())
                        .sum::<u64>()
            })
            .sum();
        s
    }

    pub(crate) fn viewer_index(&self, id: u32) -> Option<usize> {
        self.viewers.iter().position(|v| v.live && v.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Producer;

    struct NoHost;
    impl Host for NoHost {}

    #[test]
    fn a_taken_count_beyond_the_handles_sent_is_a_protocol_error_not_a_recovery() {
        let mut e = Engine::new(
            Config::default(),
            Box::new(NoHost),
            Producer::waker().unwrap(),
        )
        .unwrap();
        let (_viewer, producer) = origami_display_wire::sys::UnixStream::pair().unwrap();
        e.accept(producer);
        let pid = e.viewers[0].peer.as_ref().map_or(0, |p| p.pid());
        let session = e.session_id;
        let hello = |taken| Hello {
            major: wire::MAJOR,
            minor: wire::MINOR,
            features: 0,
            name: "unit".into(),
            storage: [1, 0, 0, 0, 0, 0, 0, 0],
            credit: 1,
            max_width: 4096,
            max_height: 4096,
            prev_viewer_id: 7,
            max_slot_bytes: 0,
            prev_handles_taken: taken,
            prev_session_id: session,
            offers: vec![],
        };
        let remember = |e: &mut Engine| {
            e.departed.push_back(Departed {
                id: 7,
                pid,
                at: std::time::Instant::now(),
                acked: 2,
                started_count: 5,
                started: vec![(3, 100), (4, 200), (5, 300)],
            });
        };
        remember(&mut e);
        assert!(e.recover_orphans(0, &hello(1005)).is_err(), "above sent");
        assert!(
            e.recover_orphans(0, &hello(1)).is_err(),
            "below acknowledged"
        );
        assert_eq!(
            e.recover_orphans(0, &hello(3)),
            Ok(vec![(4, 200), (5, 300)]),
            "the untaken ones, once"
        );
        assert_eq!(e.recover_orphans(0, &hello(3)), Ok(vec![]));
    }

    #[test]
    fn the_gpu_adapter_is_kept_unless_its_device_uuid_is_zero() {
        let mut e = Engine::new(
            Config::default(),
            Box::new(NoHost),
            Producer::waker().unwrap(),
        )
        .unwrap();
        e.set_gpu_adapter(&GpuAdapter::default());
        assert_eq!(e.gpu_adapter(), None, "a failed UUID query is no adapter");
        let a = GpuAdapter {
            device_uuid: [7; 16],
            render_major: 226,
            render_minor: 128,
            ..Default::default()
        };
        e.set_gpu_adapter(&a);
        e.set_gpu_adapter(&GpuAdapter::default());
        assert_eq!(e.gpu_adapter(), Some(&a));
    }
}

#[cfg(test)]
mod head_slot_tests {
    use super::*;
    use crate::Producer;
    #[cfg(unix)]
    use std::sync::{Arc, Mutex};

    struct NoHost;
    impl Host for NoHost {}

    #[test]
    fn revive_resets_head_state() {
        let mut e = Engine::new(
            Config::default(),
            Box::new(NoHost),
            Producer::waker().unwrap(),
        )
        .unwrap();
        let a = HeadSpec {
            pointer_mode: wire::POINTER_STEERED,
            ..HeadSpec::default()
        };
        e.add_head(a).unwrap();
        e.set_wide(0, true);
        e.set_cursor_embedded(0, true);
        e.remove_head(0);
        let b = HeadSpec {
            pointer_mode: wire::POINTER_RELATIVE,
            ..HeadSpec::default()
        };
        e.add_head(b).unwrap();
        let hd = &e.heads[0];
        assert!(!hd.wide, "wide survives a removed head");
        assert!(!hd.cursor_embedded && !hd.steerable && hd.fb == (0, 0, 0));
        assert!(hd.reference10.is_none() && !hd.ref10_valid);
    }

    // The host's image has the wrong size: the producer refuses it and must still free it.
    #[cfg(unix)]
    struct Bad(Arc<Mutex<(u32, u32)>>);
    #[cfg(unix)]
    impl Host for Bad {
        fn gpu_image_new(
            &mut self,
            _head: u32,
            id: u32,
            kind: u32,
            w: u32,
            h: u32,
        ) -> Result<crate::GpuImage, String> {
            let mut b = crate::reference_board::FakeBoard::default();
            self.0.lock().unwrap().0 += 1;
            b.image_new(id, kind, w + 1, h)
        }
        fn gpu_image_free(&mut self, _head: u32, _id: u32) {
            self.0.lock().unwrap().1 += 1;
        }
    }

    #[test]
    // The test board makes dma-bufs, which only Unix hosts have.
    #[cfg(unix)]
    fn refused_image_is_freed_to_host() {
        let c = Arc::new(Mutex::new((0, 0)));
        let mut e = Engine::new(
            Config::default(),
            Box::new(Bad(c.clone())),
            Producer::waker().unwrap(),
        )
        .unwrap();
        e.add_head(HeadSpec::default()).unwrap();
        let k = crate::kinds::find(wire::STORAGE_DMABUF).unwrap();
        let r = crate::board::make(k, &mut e, 0);
        assert!(r.is_err());
        e.board_tick();
        let (made, freed) = *c.lock().unwrap();
        assert_eq!(made, 1);
        assert_eq!(freed, 1, "host was never told to free the refused image");
    }
}
