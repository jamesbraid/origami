//! The guest side of a network several machines share: each frame goes to
//! the guest that has its destination address, or to all of them.

use std::io::Write;
use std::net::Shutdown;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crate::frame::push_frame;
use crate::transport::Conn;

/// Connections held at once.
const MAX_GUESTS: usize = 8;
/// Bytes waiting for one guest before frames for it are dropped, so one
/// that stops reading holds up nobody else.
const QUEUE_BYTES: usize = 4 << 20;

#[derive(Default)]
pub(crate) struct Hub(Mutex<State>);

#[derive(Default)]
struct State {
    ports: Vec<Port>,
    last_id: u64,
    closed: bool,
}

struct Port {
    id: u64,
    /// The source address of its first frame.
    mac: Option<[u8; 6]>,
    queue: mpsc::Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    shutdown: Conn,
    /// Zeroed when the port goes, which stops its reader on Windows.
    live: Arc<AtomicU64>,
}

impl Drop for Port {
    fn drop(&mut self) {
        self.live.store(0, Ordering::SeqCst);
        let _ = self.shutdown.shutdown(Shutdown::Both);
    }
}

pub(crate) struct Joined {
    pub id: u64,
    pub live: Arc<AtomicU64>,
    pub writer: JoinHandle<()>,
}

impl Hub {
    /// Adds a connection, or shuts it when there is no room.
    pub fn join(&self, conn: Conn) -> Option<Joined> {
        let mut state = self.0.lock().unwrap();
        let clones = (conn.try_clone(), conn.try_clone());
        let (Ok(mut writer), Ok(shutdown)) = clones else {
            let _ = conn.shutdown(Shutdown::Both);
            return None;
        };
        if state.closed || state.ports.len() >= MAX_GUESTS {
            let _ = conn.shutdown(Shutdown::Both);
            return None;
        }
        state.last_id += 1;
        let id = state.last_id;
        let (queue, rx) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let live = Arc::new(AtomicU64::new(id));
        let sent = queued.clone();
        let writer = thread::spawn(move || {
            while let Ok(framed) = rx.recv() {
                if writer.write_all(&framed).is_err() {
                    // Wakes the reader, which removes the port.
                    let _ = writer.shutdown(Shutdown::Both);
                    break;
                }
                sent.fetch_sub(framed.len(), Ordering::SeqCst);
            }
        });
        state.ports.push(Port {
            id,
            mac: None,
            queue,
            queued,
            shutdown,
            live: live.clone(),
        });
        Some(Joined { id, live, writer })
    }

    /// Notes which address a connection sends from. An older connection
    /// with the same address is that guest before it reconnected.
    pub fn learn(&self, id: u64, mac: [u8; 6]) {
        let mut state = self.0.lock().unwrap();
        let fresh = state.ports.iter().any(|p| p.id == id && p.mac.is_none());
        if !fresh || mac[0] & 1 == 1 {
            return;
        }
        state.ports.retain(|p| p.mac != Some(mac));
        if let Some(port) = state.ports.iter_mut().find(|p| p.id == id) {
            port.mac = Some(mac);
        }
    }

    /// Queues a frame for every guest it is meant for but its sender.
    pub fn forward(&self, from: Option<u64>, frame: &[u8]) {
        if frame.len() < 14 {
            return;
        }
        let state = self.0.lock().unwrap();
        let known = state.ports.iter().find(|p| p.mac == Some(mac_at(frame, 0)));
        for port in &state.ports {
            if Some(port.id) == from || known.is_some_and(|k| k.id != port.id) {
                continue;
            }
            if port.queued.load(Ordering::SeqCst) + frame.len() > QUEUE_BYTES {
                continue;
            }
            let mut framed = Vec::with_capacity(4 + frame.len());
            push_frame(&mut framed, frame);
            port.queued.fetch_add(framed.len(), Ordering::SeqCst);
            let _ = port.queue.send(framed);
        }
    }

    pub fn leave(&self, id: u64) {
        self.0.lock().unwrap().ports.retain(|p| p.id != id);
    }

    /// Drops every connection and refuses any later one.
    pub fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        state.ports.clear();
    }
}

/// The hardware address at `at` in a frame of at least 14 bytes.
pub(crate) fn mac_at(frame: &[u8], at: usize) -> [u8; 6] {
    frame[at..at + 6].try_into().unwrap()
}
