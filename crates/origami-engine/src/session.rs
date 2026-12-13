//! What a running machine shows and accepts.

use crate::Frame;
use crate::HeadInfo;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where a session's pictures come from.
#[derive(Clone)]
pub enum DisplayEndpoint {
    /// No display: a headless run.
    None,
    /// A display v3 socket the viewer connects to.
    Socket(PathBuf),
    /// Frames in this process.
    Frames(Arc<dyn FrameSource>),
}

impl std::fmt::Debug for DisplayEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DisplayEndpoint::None => f.write_str("None"),
            DisplayEndpoint::Socket(path) => f.debug_tuple("Socket").field(path).finish(),
            DisplayEndpoint::Frames(_) => f.write_str("Frames(..)"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AndroidDisplayHead {
    pub session_id: u64,
    pub active: bool,
    pub mode_serial: u32,
    pub credit: u32,
    pub slots: Vec<u32>,
}

/// An engine's in-process pictures. The caller owns the pixel buffer, so
/// nothing is copied twice.
pub trait FrameSource: Send + Sync {
    /// The machine's heads in order.
    fn heads(&self) -> Vec<HeadInfo>;

    /// The rows of `head` that changed since the last call, or None when
    /// nothing did. Copied rows go into `pixels` (cleared first). One
    /// consumer per head.
    fn take_frame(&self, head: usize, pixels: &mut Vec<u8>) -> Option<Frame>;

    /// Take one pending GPU import for the render thread.
    fn take_pending_import(&self) -> Option<Arc<dyn crate::GpuMemory>> {
        None
    }

    fn android_display_head(&self, _head: usize) -> Option<AndroidDisplayHead> {
        None
    }

    fn android_terminal_error(&self) -> Option<String> {
        None
    }

    /// Set whether the Android hardware-buffer renderer owns a live surface.
    fn set_android_renderer_ready(&self, _ready: bool) {}

    /// Stop Android display delivery before finishing GPU work.
    fn begin_android_display_drain(&self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Android display drain unavailable",
        ))
    }

    /// Wait for the producer to observe all released Android frames.
    fn finish_android_display_drain(&self, _timeout: Duration) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Android display drain unavailable",
        ))
    }

    /// The guest's cursor on `head`; the image only when `known_gen` differs.
    /// None for an engine that draws the cursor into the picture.
    fn cursor(&self, _head: usize, _known_gen: u32) -> Option<crate::CursorInfo> {
        None
    }

    /// Whether anyone is looking. A source that is told asks its engine for
    /// no wake-ups while hidden and one when shown again if it changed.
    fn set_visible(&self, _visible: bool) {}

    /// Why the source has no picture, for a status line; None when it has one
    /// or cannot say.
    fn why_blank(&self) -> Option<String> {
        None
    }

    /// What the source has moved so far, if it counts.
    fn stats(&self) -> Option<crate::FrameStats> {
        None
    }

    fn lit(&self, _head: usize) -> Option<bool> {
        None
    }

    /// The host GPU failed to draw a picture; a source lending GPU slots
    /// stops the machine, since it has no copying path. Others ignore it.
    fn gpu_fault(&self, _why: &str) {}

    /// The view's GPU was lost or could not draw a lent picture and has been
    /// rebuilt: the display client measures what it can import again and
    /// reconnects. The machine keeps running.
    fn display_device_lost(&self, _why: &str) {}

    /// A few words naming how pictures reach the GPU, such as "imported, gpu
    /// (iosurface)" or why they are copied; None before the first picture.
    fn backend_name(&self) -> Option<String> {
        None
    }
}

/// A serial line of the machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleInfo {
    pub name: String,
    /// The line the guest's console is.
    pub primary: bool,
}

/// A console's bytes, both ways.
pub trait ConsoleIo: Read + Write + Send {
    /// How many of the first bytes read are history, replayed from before
    /// the connection rather than printed by the guest just now.
    fn history_len(&self) -> u64 {
        0
    }

    /// Separate the two directions, so one thread can block reading while
    /// another writes.
    fn split(self: Box<Self>) -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)>;
}

impl ConsoleIo for std::net::TcpStream {
    fn split(self: Box<Self>) -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
        let reader = self.try_clone()?;
        Ok((Box::new(reader), self))
    }
}

/// What the host asks of a running guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Reset,
    PowerButton,
    Nmi,
    Pause,
    Resume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Ask the guest's machine to quit and wait for the exit, which can take
    /// minutes while a CHD disk folds its changes. `None` waits as long as it
    /// takes; on a timeout the stop is reported failed and nothing is killed.
    Clean { timeout: Option<Duration> },
    /// End the machine at once.
    Force,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunState {
    /// Created, not yet running: started paused.
    Prelaunch,
    Running,
    Paused,
    /// The engine's program lives and did not say what state it is in.
    Unknown(String),
    /// The engine's program is gone.
    Exited {
        /// None when a signal ended it.
        code: Option<i32>,
        /// The signal that ended it, where the platform says.
        signal: Option<i32>,
        /// The last line it wrote to its error output, when it failed.
        last_error: Option<String>,
    },
}

/// A problem reported by the engine while its guest still exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunProblem {
    DiskWriteNoSpace,
}

/// What a session says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub state: RunState,
    /// The engine program's process id, while it runs.
    pub pid: Option<u32>,
}

/// What the running engine says about its own start, for a bug report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunInfo {
    /// The engine's version as the running program prints it.
    pub version: Option<String>,
    pub started: Option<std::time::SystemTime>,
    /// The program and its arguments; empty where the engine runs in process.
    pub command_line: Vec<String>,
}

/// A run state kept current by a thread of the session, so `status` never
/// waits on the engine's program. The thread asks only while someone reads.
pub struct Polled<T = RunState> {
    state: Mutex<T>,
    generation: AtomicU64,
    asked: Mutex<Instant>,
}

/// How long after the last read the poller keeps asking.
const KEEP_ASKING: Duration = Duration::from_secs(5);

impl<T: Clone + Eq> Polled<T> {
    pub fn new(state: T) -> Self {
        Self {
            state: Mutex::new(state),
            generation: AtomicU64::new(0),
            asked: Mutex::new(Instant::now()),
        }
    }

    /// The cached state; counts as a read.
    pub fn get(&self) -> T {
        *self.asked.lock().unwrap() = Instant::now();
        self.state.lock().unwrap().clone()
    }

    /// Whether anyone has read lately enough to be worth asking the engine.
    pub fn wanted(&self) -> bool {
        self.asked.lock().unwrap().elapsed() < KEEP_ASKING
    }

    /// Set the state after a change of ours, which an answer already in
    /// flight does not know about.
    pub fn set_now(&self, state: T) {
        self.set_now_if(state, |_| true);
    }

    /// Check and replace the cache under one lock. On success, invalidate polls in flight.
    pub fn set_now_if(&self, state: T, accept: impl FnOnce(&T) -> bool) -> bool {
        let mut slot = self.state.lock().unwrap();
        if !accept(&slot) {
            return false;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        *slot = state;
        true
    }

    /// The number to hand [`Polled::finish`] with an answer asked for now.
    pub fn begin(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Store an answer begun at `generation`, unless a newer change landed
    /// meanwhile. True when the state changed.
    pub fn finish(&self, generation: u64, state: T) -> bool {
        let mut slot = self.state.lock().unwrap();
        if self.generation.load(Ordering::SeqCst) != generation {
            return false;
        }
        std::mem::replace(&mut *slot, state.clone()) != state
    }
}

#[cfg(test)]
mod polling_tests {
    use super::*;

    #[test]
    fn a_control_acknowledgement_keeps_a_published_disk_failure() {
        let running = (RunState::Running, None);
        let failed = (RunState::Paused, Some(RunProblem::DiskWriteNoSpace));
        let polled = Polled::new(running.clone());
        let generation = polled.begin();

        std::thread::scope(|scope| {
            scope
                .spawn(|| assert!(polled.finish(generation, failed.clone())))
                .join()
                .unwrap();
        });

        assert!(!polled.set_now_if(running.clone(), |(_, problem)| problem.is_none()));
        assert_eq!(polled.get(), failed);
        assert!(polled.finish(generation, running.clone()));
        assert_eq!(polled.get(), running);
    }

    #[test]
    fn an_accepted_control_acknowledgement_invalidates_an_older_poll() {
        let running = (RunState::Running, None::<RunProblem>);
        let paused = (RunState::Paused, None);
        let polled = Polled::new(running.clone());
        let older_poll = polled.begin();

        assert!(polled.set_now_if(paused.clone(), |(_, problem)| problem.is_none()));
        assert!(!polled.finish(older_poll, running));
        assert_eq!(polled.get(), paused);
    }
}
