//! A machine's primary console: a byte ring with sequence offsets, so any
//! number of readers can follow it, and the write half.

use super::error::{CoreError, ErrorKind};
use super::machine::ConsoleChunk;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

struct Ring {
    data: VecDeque<u8>,
    /// The offset of `data[0]`.
    start: u64,
    connected: bool,
    down: Option<String>,
    generation: u64,
    /// Offset where output printed after the connection begins.
    live_from: u64,
    replies_through: u64,
}

pub(crate) struct Console {
    cap: usize,
    ring: Mutex<Ring>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
}

impl Console {
    pub(crate) fn new(cap: usize) -> Arc<Console> {
        Arc::new(Console {
            cap,
            ring: Mutex::new(Ring {
                data: VecDeque::new(),
                start: 0,
                connected: false,
                down: Some("the machine has not started".into()),
                generation: 0,
                live_from: 0,
                replies_through: 0,
            }),
            writer: Mutex::new(None),
        })
    }

    /// A fresh start: the offsets begin again at zero.
    pub(crate) fn reset(&self) {
        let generation = {
            let mut ring = self.ring.lock().unwrap();
            ring.data.clear();
            ring.start = 0;
            ring.generation += 1;
            ring.live_from = 0;
            ring.replies_through = 0;
            ring.connected = false;
            ring.down = Some("the console is not open".into());
            ring.generation
        };
        let mut writer = self.writer.lock().unwrap();
        let ring = self.ring.lock().unwrap();
        if ring.generation == generation && !ring.connected {
            *writer = None;
        }
    }

    /// `history` is how many bytes the reader will first replay.
    pub(crate) fn connect(&self, writer: Box<dyn Write + Send>, history: u64) {
        let mut current = self.writer.lock().unwrap();
        let mut ring = self.ring.lock().unwrap();
        *current = Some(writer);
        ring.live_from = history;
        ring.connected = true;
        ring.down = None;
    }

    pub(crate) fn down(&self, reason: String) {
        let generation = {
            let mut ring = self.ring.lock().unwrap();
            ring.connected = false;
            ring.down = Some(reason);
            ring.generation
        };
        let mut writer = self.writer.lock().unwrap();
        let ring = self.ring.lock().unwrap();
        if ring.generation == generation && !ring.connected {
            *writer = None;
        }
    }

    /// Read until the line ends, calling `news` after each chunk.
    pub(crate) fn pump(&self, mut reader: Box<dyn Read + Send>, news: impl Fn()) {
        let mut buf = [0u8; 4096];
        let reason = loop {
            match reader.read(&mut buf) {
                Ok(0) => break "the console closed".to_string(),
                Ok(n) => {
                    self.append(&buf[..n]);
                    news();
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => break error.to_string(),
            }
        };
        self.down(reason);
    }

    fn append(&self, bytes: &[u8]) {
        let mut ring = self.ring.lock().unwrap();
        ring.data.extend(bytes);
        let over = ring.data.len().saturating_sub(self.cap);
        if over > 0 {
            ring.data.drain(..over);
            ring.start += over as u64;
        }
    }

    pub(crate) fn read(&self, from: u64, max: usize) -> ConsoleChunk {
        let ring = self.ring.lock().unwrap();
        let end = ring.start + ring.data.len() as u64;
        let first = from.clamp(ring.start, end);
        let dropped = first - from.min(first);
        let count = ((end - first) as usize).min(max);
        let skip = (first - ring.start) as usize;
        let bytes = ring.data.iter().skip(skip).take(count).copied().collect();
        ConsoleChunk {
            bytes,
            next: first + count as u64,
            dropped,
            generation: ring.generation,
            live_from: ring.live_from,
        }
    }

    pub(crate) fn send(&self, bytes: &[u8]) -> Result<(), CoreError> {
        self.send_checked(None, bytes)
    }

    pub(crate) fn send_generation(&self, generation: u64, bytes: &[u8]) -> Result<(), CoreError> {
        self.send_checked(Some(generation), bytes)
    }

    fn send_checked(&self, generation: Option<u64>, bytes: &[u8]) -> Result<(), CoreError> {
        let mut guard = self.writer.lock().unwrap();
        let ring = self.ring.lock().unwrap();
        if generation.is_some_and(|g| g != ring.generation) {
            return Err(CoreError::new(
                ErrorKind::NotRunning,
                "the console has restarted",
            ));
        }
        if !ring.connected {
            return Err(CoreError::new(
                ErrorKind::NotRunning,
                ring.down
                    .clone()
                    .unwrap_or_else(|| "the console is not connected".into()),
            ));
        }
        let Some(writer) = guard.as_mut() else {
            return Err(CoreError::new(
                ErrorKind::NotRunning,
                ring.down
                    .clone()
                    .unwrap_or_else(|| "the console is not connected".into()),
            ));
        };
        drop(ring);
        writer
            .write_all(bytes)
            .and_then(|()| writer.flush())
            .map_err(CoreError::from)
    }

    pub(crate) fn reply_position(&self, generation: u64) -> Option<u64> {
        let ring = self.ring.lock().unwrap();
        (ring.generation == generation).then_some(ring.replies_through)
    }

    pub(crate) fn mark_replies(&self, generation: u64, offset: u64) {
        let mut ring = self.ring.lock().unwrap();
        if ring.generation == generation {
            ring.replies_through = ring.replies_through.max(offset);
        }
    }

    pub(crate) fn status(&self) -> (bool, Option<String>, u64) {
        let ring = self.ring.lock().unwrap();
        (
            ring.connected,
            ring.down.clone(),
            ring.start + ring.data.len() as u64,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_input_cannot_reach_a_restarted_console() {
        struct Blocked(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
        impl Write for Blocked {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.send(()).unwrap();
                self.1.recv().unwrap();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let console = Console::new(1024);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        console.connect(Box::new(Blocked(entered_tx, release_rx)), 0);
        let generation = console.read(0, 0).generation;
        let first = console.clone();
        let sender = std::thread::spawn(move || first.send_generation(generation, b"a"));
        entered_rx.recv().unwrap();
        let resetting = console.clone();
        let reset = std::thread::spawn(move || resetting.reset());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while console.read(0, 0).generation == generation {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!console.status().0);
        release_tx.send(()).unwrap();
        sender.join().unwrap().unwrap();
        reset.join().unwrap();
        console.connect(Box::new(std::io::sink()), 0);
        assert!(console.send_generation(generation, b"stale").is_err());
        let next = console.read(0, 0).generation;
        assert!(console.send_generation(next, b"new").is_ok());
        assert_eq!(console.reply_position(generation), None);
        console.mark_replies(next, 12);
        assert_eq!(console.reply_position(next), Some(12));

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        console.connect(Box::new(Blocked(entered_tx, release_rx)), 0);
        let writing = console.clone();
        let sender = std::thread::spawn(move || writing.send(b"b"));
        entered_rx.recv().unwrap();
        let closing = console.clone();
        let close = std::thread::spawn(move || closing.down("closed".into()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while console.status().0 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        release_tx.send(()).unwrap();
        sender.join().unwrap().unwrap();
        close.join().unwrap();
    }

    #[test]
    fn live_output_begins_after_the_replayed_history() {
        let console = Console::new(1024);
        // A terminal that opens first sees no live output yet.
        assert_eq!(console.read(0, 16).live_from, 0);
        console.connect(Box::new(std::io::sink()), 5);
        console.append(b"\x1b[c old\x1b[c");
        let chunk = console.read(0, 64);
        assert_eq!(chunk.live_from, 5);
        console.reset();
        assert_eq!(console.read(0, 16).live_from, 0);
    }
}
