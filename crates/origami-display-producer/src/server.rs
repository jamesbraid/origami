//! The socket thread, and the handle the emulator's threads use.

use crate::engine::*;
use crate::lines::Waker;
use crate::plat;
use origami_display_wire::sys::{AsSock, UnixListener, UnixStream};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

struct Inner {
    engine: Mutex<Engine>,
    waker: Arc<Waker>,
    stop: AtomicBool,
}

/// A cloneable handle to a running producer, for the host's threads.
#[derive(Clone)]
pub struct Handle(Arc<Inner>);

impl Handle {
    /// Run `f` on the producer's state under its lock, then wake the socket
    /// thread to send whatever `f` queued. Do not call this from a `Host` method.
    pub fn with<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> R {
        let r = f(&mut self.0.engine.lock().unwrap());
        self.0.waker.wake();
        r
    }

    /// [`Engine::steer`] without waking the socket thread: viewers read the
    /// block from shared memory, so nothing is queued for them.
    pub fn steer(&self, head: u32, kind: u32, x: i32, y: i32) {
        self.0.engine.lock().unwrap().steer(head, kind, x, y);
    }

    /// Whether a viewer is steering by the cursor block; does not wake the socket thread.
    pub fn steered(&self) -> bool {
        self.0.engine.lock().unwrap().steered()
    }

    /// Whether the producer has been told to stop.
    pub fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::SeqCst)
    }
}

pub struct Producer {
    handle: Handle,
    join: Option<JoinHandle<()>>,
    path: Option<PathBuf>,
}

impl Producer {
    pub fn waker() -> io::Result<Arc<Waker>> {
        Waker::new()
    }

    /// Serve on an already-listening socket (the launcher's inherited descriptor).
    pub fn start(
        cfg: Config,
        listener: UnixListener,
        host: Box<dyn Host>,
        waker: Arc<Waker>,
    ) -> io::Result<Producer> {
        if cfg!(target_endian = "big") {
            return Err(io::Error::other("big-endian hosts are not supported"));
        }
        listener.set_nonblocking(true)?;
        let engine = Engine::new(cfg, host, waker.clone())?;
        let inner = Arc::new(Inner {
            engine: Mutex::new(engine),
            waker,
            stop: AtomicBool::new(false),
        });
        let i2 = inner.clone();
        let join = std::thread::Builder::new()
            .name("display-producer".into())
            .spawn(move || serve(i2, listener))?;
        Ok(Producer {
            handle: Handle(inner),
            join: Some(join),
            path: None,
        })
    }

    /// Bind `path` inside a directory this user owns that no one else can
    /// write, creating it 0700 if absent, and refuse a path that answers.
    pub fn start_at(
        cfg: Config,
        path: &Path,
        host: Box<dyn Host>,
        waker: Arc<Waker>,
    ) -> io::Result<Producer> {
        let listener = bind_private(path)?;
        let mut p = Producer::start(cfg, listener, host, waker)?;
        p.path = Some(path.to_path_buf());
        Ok(p)
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> R {
        self.handle.with(f)
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.handle.0.stop.store(true, Ordering::SeqCst);
        self.handle.0.waker.wake();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Bind `path` as [`Producer::start_at`] does.
pub(crate) fn bind_private(path: &Path) -> io::Result<UnixListener> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("socket path has no directory"))?;
    plat::private_dir(dir)?;
    if UnixStream::connect(path).is_ok() {
        return Err(io::Error::other("socket path is in use"));
    }
    let _ = std::fs::remove_file(path);
    UnixListener::bind(path)
}

fn serve(inner: Arc<Inner>, listener: UnixListener) {
    loop {
        let (socks, ids, timeout_ms, _) =
            poll_set(&inner.engine.lock().unwrap(), &listener, &inner.waker);
        let Ok(ready) = plat::poll(&socks, timeout_ms) else {
            return;
        };
        if inner.stop.load(Ordering::SeqCst) {
            return;
        }
        let mut e = inner.engine.lock().unwrap();
        if ready[1].0 {
            e.waker.drain();
        }
        step(&mut e, &listener, Some(&Ready::from_poll(&ready, &ids)));
    }
}

/// The sockets one wait covers: the listener, the wake channel, then each
/// viewer (write-interest where output is queued), with the viewers' serials,
/// how long to wait, and whether that wait is the guest-timer poll.
pub(crate) type PollSet = (
    Vec<(origami_display_wire::sys::RawSock, bool)>,
    Vec<u64>,
    i32,
    bool,
);

/// How often the socket thread wakes the host while a steering timer is armed.
pub(crate) const GUEST_TIMER_POLL_MS: i32 = 10;

pub(crate) fn poll_set(e: &Engine, listener: &UnixListener, wake: &Waker) -> PollSet {
    let mut socks = vec![(listener.sock(), false), (wake.0.sock(), false)];
    let mut ids = vec![];
    for v in &e.viewers {
        socks.push((v.sock.sock(), !v.out.is_empty() && !v.hold_writes));
        ids.push(v.serial());
    }
    // A temporary cause is watched for, so the wait ends in time to notice it clear.
    let timeout_ms = if e.has_guest_timers() {
        GUEST_TIMER_POLL_MS
    } else if let Some(d) = e.board_retry_in() {
        // A refused compose is sampled again when its period is up.
        d.as_millis().min(250) as i32 + 1
    } else if e.has_temporary() {
        250
    } else {
        -1
    };
    (socks, ids, timeout_ms, e.has_guest_timers())
}

/// What a wait found ready: the listener, the serials of the viewers whose
/// socket can be read, and whether any can take queued output.
pub(crate) struct Ready {
    pub listener: bool,
    pub viewers: Vec<(u64, bool)>,
    pub writable: bool,
}

impl Ready {
    /// Read a `plat::poll` result laid out as [`poll_set`] describes.
    pub(crate) fn from_poll(ready: &[(bool, bool)], ids: &[u64]) -> Ready {
        Ready {
            listener: ready[0].0,
            viewers: ids
                .iter()
                .enumerate()
                .map(|(k, &id)| (id, ready[2 + k].0))
                .collect(),
            writable: (0..ids.len()).any(|k| ready[2 + k].1),
        }
    }

    pub(crate) fn any(&self) -> bool {
        self.listener || self.writable || self.viewers.iter().any(|v| v.1)
    }
}

/// One pass of the socket work: take new connections, read what is ready,
/// run the samples the marks call for, write what is queued, drop the gone.
pub(crate) fn step(e: &mut Engine, listener: &UnixListener, ready: Option<&Ready>) {
    if let Some(r) = ready {
        if r.listener {
            while let Ok((s, _)) = listener.accept() {
                e.accept(s);
            }
        }
        for &(serial, readable) in &r.viewers {
            if readable {
                if let Some(vi) = e.viewers.iter().position(|v| v.serial() == serial) {
                    e.on_readable(vi);
                }
            }
        }
    }
    e.bottom_half();
    e.tick();
    e.tick_guest();
    loop {
        for vi in 0..e.viewers.len() {
            e.flush(vi);
        }
        let Some(vi) = e.viewers.iter().position(|v| v.gone) else {
            break;
        };
        e.drop_viewer(vi);
        e.bottom_half();
    }
}
