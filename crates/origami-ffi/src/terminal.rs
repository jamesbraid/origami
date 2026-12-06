//! A machine's console as a terminal, over `origami-terminal`'s VT model, so
//! the apps need no emulator of their own. A pump thread feeds it the guest's
//! output; the app asks what changed and redraws those rows.

use crate::control::{CoreError, OrigamiMachine};
use origami_core::facade as f;
use origami_terminal::{key_bytes as term_key_bytes, Colour, Key, KeyModes, Terminal};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

type Res<T> = Result<T, CoreError>;

/// Largest grid, so a resize cannot ask for unbounded memory. With the
/// terminal's 5000 history lines this also bounds the scrollback.
const MAX_ROWS: u16 = 256;
const MAX_COLS: u16 = 512;
const POLL: Duration = Duration::from_millis(15);
const CHUNK: usize = 1 << 16;
/// Sends waiting for the console's writer before a caller is told it is busy.
const QUEUE: usize = 256;
const MAX_INPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum OrigamiTerminalColour {
    Default,
    Indexed { index: u8 },
    Rgb { r: u8, g: u8, b: u8 },
}

impl From<Colour> for OrigamiTerminalColour {
    fn from(c: Colour) -> Self {
        match c {
            Colour::Default => Self::Default,
            Colour::Idx(index) => Self::Indexed { index },
            Colour::Rgb(r, g, b) => Self::Rgb { r, g, b },
        }
    }
}

/// One cell. `text` is empty for a blank cell and for the second half of a
/// wide character (`continuation`).
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiTerminalCell {
    pub text: String,
    pub fg: OrigamiTerminalColour,
    pub bg: OrigamiTerminalColour,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide: bool,
    pub continuation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiTerminalSize {
    pub rows: u16,
    pub cols: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiTerminalCursor {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}

/// What to redraw since a sequence number. `full` means everything (the
/// first call, a resize or a scroll); otherwise only `rows`. Pass
/// `sequence` back next time.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct OrigamiTerminalDamage {
    pub sequence: u64,
    pub full: bool,
    pub rows: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum OrigamiTerminalKey {
    /// Typed text. With `ctrl` or `alt` only a single character counts.
    Text {
        text: String,
    },
    Enter,
    Backspace,
    Tab,
    BackTab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1 to F12.
    Function {
        number: u8,
    },
}

struct State {
    term: Terminal,
    /// The console offset the next pump read starts at.
    next: u64,
    generation: Option<u64>,
    seq: u64,
    /// The sequence at which everything last had to be redrawn.
    full_seq: u64,
    hashes: Vec<u64>,
    row_seq: Vec<u64>,
}

impl State {
    fn new(rows: u16, cols: u16) -> State {
        let mut s = State {
            term: Terminal::new(rows.clamp(1, MAX_ROWS), cols.clamp(1, MAX_COLS)),
            next: 0,
            generation: None,
            seq: 0,
            full_seq: 0,
            hashes: Vec::new(),
            row_seq: Vec::new(),
        };
        s.refresh(true);
        s
    }

    /// Blank screen and history; the sequence keeps counting.
    fn reset(&mut self) {
        let (rows, cols) = self.term.size();
        self.term = Terminal::new(rows, cols);
        self.refresh(true);
    }

    #[cfg(test)]
    fn feed(&mut self, bytes: &[u8]) {
        self.term.feed(bytes);
        self.refresh(false);
    }

    /// Feed output at console offset `offset`; the bytes to answer it with.
    fn feed_at(&mut self, offset: u64, bytes: &[u8]) -> Vec<u8> {
        let replies = self.term.feed_at(offset, bytes);
        self.refresh(false);
        replies
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.term
            .resize(rows.clamp(1, MAX_ROWS), cols.clamp(1, MAX_COLS));
        self.refresh(true);
    }

    fn scroll(&mut self, lines: i32) {
        self.term.scroll(lines as isize);
        self.refresh(true);
    }

    /// Stamp the rows whose content (or cursor) differs from last time.
    fn refresh(&mut self, full: bool) {
        let (rows, cols) = self.term.size();
        let full = full || self.hashes.len() != usize::from(rows);
        let stamp = self.seq + 1;
        let mut dirty = full;
        if full {
            self.hashes = vec![0; usize::from(rows)];
            self.row_seq = vec![0; usize::from(rows)];
            self.full_seq = stamp;
        }
        let cursor = self.term.cursor_visible().then(|| self.term.cursor());
        for r in 0..rows {
            let mut h = DefaultHasher::new();
            for c in 0..cols {
                if let Some(cell) = self.term.cell(r, c) {
                    cell.hash(&mut h);
                }
            }
            cursor.filter(|p| p.0 == r).hash(&mut h);
            let (h, i) = (h.finish(), usize::from(r));
            if self.hashes[i] != h || full {
                self.hashes[i] = h;
                self.row_seq[i] = stamp;
                dirty = true;
            }
        }
        if dirty {
            self.seq = stamp;
        }
    }

    fn row(&self, row: u16) -> Vec<OrigamiTerminalCell> {
        (0..self.term.size().1)
            .map(|c| match self.term.cell(row, c) {
                Some(cell) => OrigamiTerminalCell {
                    text: cell.text,
                    fg: cell.fg.into(),
                    bg: cell.bg.into(),
                    bold: cell.bold,
                    dim: cell.dim,
                    italic: cell.italic,
                    underline: cell.underline,
                    inverse: cell.inverse,
                    wide: cell.wide,
                    continuation: cell.continuation,
                },
                None => OrigamiTerminalCell {
                    text: String::new(),
                    fg: OrigamiTerminalColour::Default,
                    bg: OrigamiTerminalColour::Default,
                    bold: false,
                    dim: false,
                    italic: false,
                    underline: false,
                    inverse: false,
                    wide: false,
                    continuation: false,
                },
            })
            .collect()
    }

    /// History row `index`, 0 being the oldest: scroll it to the top of the
    /// view, read it, put the view back.
    fn history_row(&mut self, index: u32) -> Option<Vec<OrigamiTerminalCell>> {
        let history = self.term.history();
        let index = usize::try_from(index).ok().filter(|i| *i < history)?;
        let was = self.term.scrolled();
        self.term.scroll((history - index) as isize - was as isize);
        let row = self.row(0);
        self.term
            .scroll(was as isize - self.term.scrolled() as isize);
        Some(row)
    }
}

fn key_bytes(
    key: &OrigamiTerminalKey,
    shift: bool,
    ctrl: bool,
    alt: bool,
    modes: KeyModes,
) -> Option<Vec<u8>> {
    use OrigamiTerminalKey as K;
    let key = match key {
        K::Text { text } => {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Char(c),
                // Composed or multi-character input goes through as typed.
                (Some(_), Some(_)) if !ctrl && !alt => return Some(text.clone().into_bytes()),
                _ => return None,
            }
        }
        K::Enter => Key::Enter,
        K::Backspace => Key::Backspace,
        K::Tab => Key::Tab,
        K::BackTab => Key::BackTab,
        K::Escape => Key::Escape,
        K::Up => Key::Up,
        K::Down => Key::Down,
        K::Left => Key::Left,
        K::Right => Key::Right,
        K::Home => Key::Home,
        K::End => Key::End,
        K::PageUp => Key::PageUp,
        K::PageDown => Key::PageDown,
        K::Insert => Key::Insert,
        K::Delete => Key::Delete,
        K::Function { number } => Key::F(*number),
    };
    term_key_bytes(key, shift, ctrl, alt, modes)
}

#[derive(Debug)]
struct Input {
    generation: u64,
    bytes: Vec<u8>,
    reply_end: Option<u64>,
}

fn offer_reply(tx: &SyncSender<Input>, input: Input) -> Option<Input> {
    match tx.try_send(input) {
        Err(TrySendError::Full(input)) => Some(input),
        _ => None,
    }
}

struct Broker {
    machine: Arc<OrigamiMachine>,
    tx: SyncSender<Input>,
    state: Mutex<State>,
    pending: Mutex<Option<Input>>,
}

impl Broker {
    fn shared(machine: Arc<OrigamiMachine>, rows: u16, cols: u16) -> Res<Arc<Self>> {
        static BROKERS: OnceLock<Mutex<Vec<Weak<Broker>>>> = OnceLock::new();
        let mut brokers = BROKERS
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .unwrap();
        brokers.retain(|b| b.strong_count() > 0);
        if let Some(found) = brokers
            .iter()
            .filter_map(Weak::upgrade)
            .find(|b| b.machine.0.same_instance(&machine.0))
        {
            return Ok(found);
        }
        let (tx, rx) = sync_channel(QUEUE);
        let snapshot = machine.console_read(u64::MAX, 0);
        let mut state = State::new(rows, cols);
        state.generation = Some(snapshot.generation);
        let broker = Arc::new(Self {
            machine: machine.clone(),
            tx,
            state: Mutex::new(state),
            pending: Mutex::new(None),
        });
        let weak = Arc::downgrade(&broker);
        let writer = weak.clone();
        std::thread::Builder::new()
            .name("origami-terminal-tx".into())
            .spawn(move || send_loop(writer, rx))
            .map_err(|e| f::CoreError::new(f::ErrorKind::Internal, e.to_string()))?;
        std::thread::Builder::new()
            .name("origami-terminal-replies".into())
            .spawn(move || Self::pump(weak))
            .map_err(|e| f::CoreError::new(f::ErrorKind::Internal, e.to_string()))?;
        brokers.push(Arc::downgrade(&broker));
        Ok(broker)
    }

    fn pump(weak: Weak<Self>) {
        loop {
            let Some(broker) = weak.upgrade() else {
                break;
            };
            let pending = broker.pending.lock().unwrap().take();
            if let Some(input) = pending {
                if broker.machine.console_read(u64::MAX, 0).generation == input.generation {
                    if let Some(input) = offer_reply(&broker.tx, input) {
                        *broker.pending.lock().unwrap() = Some(input);
                        drop(broker);
                        std::thread::sleep(POLL);
                        continue;
                    }
                }
            }
            let from = broker.state.lock().unwrap().next;
            let chunk = broker.machine.console_read(from, CHUNK as u32);
            let mut s = broker.state.lock().unwrap();
            if s.generation.is_some_and(|g| g != chunk.generation) {
                s.reset();
                s.next = 0;
                s.generation = Some(chunk.generation);
                continue;
            }
            s.generation = Some(chunk.generation);
            if chunk.dropped > 0 {
                s.reset();
            }
            s.next = chunk.next;
            let seen = broker
                .machine
                .0
                .console_reply_position(chunk.generation)
                .unwrap_or(0);
            s.term.set_history_end(chunk.live_from.max(seen));
            let replies = s.feed_at(chunk.next - chunk.bytes.len() as u64, &chunk.bytes);
            if !replies.is_empty() {
                let input = Input {
                    generation: chunk.generation,
                    bytes: replies,
                    reply_end: Some(chunk.next),
                };
                if let Some(input) = offer_reply(&broker.tx, input) {
                    *broker.pending.lock().unwrap() = Some(input);
                }
            }
            let full = chunk.bytes.len() == CHUNK;
            drop(s);
            drop(broker);
            if full {
                std::thread::yield_now();
            } else {
                std::thread::sleep(POLL);
            }
        }
    }

    fn resize(&self, rows: u16, cols: u16) {
        self.state.lock().unwrap().resize(rows, cols);
    }
}

struct Shared {
    machine: Arc<OrigamiMachine>,
    broker: Arc<Broker>,
    state: Mutex<State>,
    closed: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn pump(&self) {
        while !self.closed.load(Ordering::Relaxed) {
            while !self.closed.load(Ordering::Relaxed) {
                let from = self.lock().next;
                let chunk = self.machine.console_read(from, CHUNK as u32);
                let mut s = self.lock();
                if s.generation.is_some_and(|g| g != chunk.generation) {
                    s.reset();
                    s.next = 0;
                    s.generation = Some(chunk.generation);
                    continue;
                }
                s.generation = Some(chunk.generation);
                if chunk.dropped > 0 {
                    s.reset();
                }
                s.next = chunk.next;
                s.term.set_history_end(chunk.live_from);
                let start = chunk.next - chunk.bytes.len() as u64;
                s.feed_at(start, &chunk.bytes);
                if chunk.bytes.len() < CHUNK {
                    break;
                }
                drop(s);
                std::thread::yield_now();
            }
            std::thread::sleep(POLL);
        }
    }
}

fn send_input(machine: &OrigamiMachine, input: Input) {
    if machine
        .0
        .console_send_generation(input.generation, &input.bytes)
        .is_ok()
    {
        if let Some(end) = input.reply_end {
            machine.0.console_mark_replies(input.generation, end);
        }
    }
}

/// Keep a stalled console write off the UI thread.
fn send_loop(broker: Weak<Broker>, queue: Receiver<Input>) {
    for input in queue {
        let Some(broker) = broker.upgrade() else {
            break;
        };
        send_input(&broker.machine, input);
    }
}

/// A terminal on a machine's console. The pump runs on its own thread, so
/// every call is quick and safe from a UI thread.
#[derive(uniffi::Object)]
pub struct OrigamiTerminal(Arc<Shared>);

#[uniffi::export]
impl OrigamiTerminal {
    /// `rows` and `cols` are clamped to 1..=256 and 1..=512. Output the
    /// console already holds is replayed into it.
    #[uniffi::constructor]
    pub fn new(machine: Arc<OrigamiMachine>, rows: u16, cols: u16) -> Res<Arc<OrigamiTerminal>> {
        let broker = Broker::shared(machine.clone(), rows, cols)?;
        broker.resize(rows, cols);
        let state = State::new(rows, cols);
        let shared = Arc::new(Shared {
            machine,
            broker,
            state: Mutex::new(state),
            closed: AtomicBool::new(false),
        });
        let pump = shared.clone();
        let term = Arc::new(OrigamiTerminal(shared));
        std::thread::Builder::new()
            .name("origami-terminal".into())
            .spawn(move || pump.pump())
            .map_err(|e| f::CoreError::new(f::ErrorKind::Internal, e.to_string()))?;
        Ok(term)
    }

    pub fn size(&self) -> OrigamiTerminalSize {
        let (rows, cols) = self.0.lock().term.size();
        OrigamiTerminalSize { rows, cols }
    }

    /// Clamped like the constructor's.
    pub fn resize(&self, rows: u16, cols: u16) {
        self.0.lock().resize(rows, cols);
        self.0.broker.resize(rows, cols);
    }

    /// Rows of the view, `0..size().rows`; scrolled back, they show history.
    pub fn row(&self, index: u16) -> Res<Vec<OrigamiTerminalCell>> {
        let s = self.0.lock();
        if index >= s.term.size().0 {
            return Err(f::CoreError::new(f::ErrorKind::Invalid, "no such row").into());
        }
        Ok(s.row(index))
    }

    pub fn cursor(&self) -> OrigamiTerminalCursor {
        let s = self.0.lock();
        let (row, col) = s.term.cursor();
        OrigamiTerminalCursor {
            row,
            col,
            visible: s.term.cursor_visible(),
        }
    }

    /// Lines of history above the screen.
    pub fn scrollback_count(&self) -> u32 {
        self.0.lock().term.history() as u32
    }

    /// A history row, 0 being the oldest; None past the end.
    pub fn scrollback_row(&self, index: u32) -> Option<Vec<OrigamiTerminalCell>> {
        self.0.lock().history_row(index)
    }

    /// Show `lines` further back in history (negative: forward), clamped.
    pub fn scroll(&self, lines: i32) {
        self.0.lock().scroll(lines);
    }

    /// How far back the view is; 0 follows the output.
    pub fn scroll_offset(&self) -> u32 {
        self.0.lock().term.scrolled() as u32
    }

    /// What changed since `since` (0 for everything).
    pub fn changed_since(&self, since: u64) -> OrigamiTerminalDamage {
        let s = self.0.lock();
        let full = since < s.full_seq;
        let rows = if full {
            Vec::new()
        } else {
            (0..s.row_seq.len())
                .filter(|r| s.row_seq[*r] > since)
                .map(|r| r as u16)
                .collect()
        };
        OrigamiTerminalDamage {
            sequence: s.seq,
            full,
            rows,
        }
    }

    /// Send a key to the guest. `ctrl` and `alt` apply to `Text`. Never
    /// blocks: a full queue is `Busy`. Same as `send_key_with` without Shift.
    pub fn send_key(&self, key: OrigamiTerminalKey, ctrl: bool, alt: bool) -> Res<()> {
        self.send_key_with(key, false, ctrl, alt)
    }

    /// `send_key` with Shift, which matters for cursor, editing and function
    /// keys (xterm's modified forms).
    pub fn send_key_with(
        &self,
        key: OrigamiTerminalKey,
        shift: bool,
        ctrl: bool,
        alt: bool,
    ) -> Res<()> {
        if matches!(&key, OrigamiTerminalKey::Text { text } if text.len() > MAX_INPUT_BYTES) {
            return Err(
                f::CoreError::new(f::ErrorKind::Invalid, "The console input is too long.").into(),
            );
        }
        let (modes, size) = {
            let state = self.0.lock();
            (state.term.key_modes(), state.term.size())
        };
        self.0.broker.resize(size.0, size.1);
        match key_bytes(&key, shift, ctrl, alt, modes) {
            Some(bytes) => self.queue(bytes),
            None => Ok(()),
        }
    }

    /// Paste text: line ends become `\r`, and the guest's bracketed-paste
    /// mode is honoured. Never blocks, like `send_key`.
    pub fn paste(&self, text: String) -> Res<()> {
        if text.len() > MAX_INPUT_BYTES {
            return Err(
                f::CoreError::new(f::ErrorKind::Invalid, "The console input is too long.").into(),
            );
        }
        let (bytes, size) = {
            let state = self.0.lock();
            (state.term.paste_bytes(&text), state.term.size())
        };
        self.0.broker.resize(size.0, size.1);
        self.queue(bytes)
    }
}

impl OrigamiTerminal {
    fn queue(&self, bytes: Vec<u8>) -> Res<()> {
        let generation = self.0.machine.console_read(u64::MAX, 0).generation;
        let console = self.0.machine.view().console;
        if !console.connected {
            let why = console.down_reason.unwrap_or_default();
            return Err(f::CoreError::new(f::ErrorKind::NotRunning, why).into());
        }
        self.0
            .broker
            .tx
            .try_send(Input {
                generation,
                bytes,
                reply_end: None,
            })
            .map_err(|e| {
                let (kind, why) = match e {
                    TrySendError::Full(_) => {
                        (f::ErrorKind::Busy, "the console is not taking input")
                    }
                    TrySendError::Disconnected(_) => (f::ErrorKind::Internal, "the sender stopped"),
                };
                f::CoreError::new(kind, why).into()
            })
    }
}

impl Drop for OrigamiTerminal {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes(app_cursor: bool) -> KeyModes {
        KeyModes {
            app_cursor,
            ..KeyModes::default()
        }
    }

    fn text(row: &[OrigamiTerminalCell]) -> String {
        row.iter().map(|c| c.text.as_str()).collect::<String>()
    }

    #[cfg(all(unix, feature = "fake"))]
    #[test]
    fn two_views_share_console_input_and_answer_queries_once() {
        use crate::control::{OrigamiCore, OrigamiCreateRequest, OrigamiOperationState};
        let root = tempfile::tempdir().unwrap();
        let core = OrigamiCore::new(root.path().to_string_lossy().into_owned(), None).unwrap();
        let prom = root.path().join("prom");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let op = core
            .create_machine(OrigamiCreateRequest {
                name: "m".into(),
                offering: "fake.1".into(),
                memory_per_node_mib: None,
                graphics: None,
                boot_prom: Some(prom.to_string_lossy().into_owned()),
                io_prom: None,
                engine: None,
                system_disk: None,
                identity: None,
            })
            .unwrap();
        assert_eq!(op.wait(Some(60_000)), OrigamiOperationState::Succeeded);
        let key = op.result_machine().unwrap();
        let machine = core.start_machine(key.clone()).unwrap();
        #[cfg(feature = "ghostty")]
        {
            core.fake_say(key.clone(), "\x1b[c".into()).unwrap();
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while !machine
                .console_read(0, 4096)
                .bytes
                .windows(3)
                .any(|w| w == b"\x1b[c")
            {
                assert!(std::time::Instant::now() < end);
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let other = core.open_machine(key.clone()).unwrap();
        let first = OrigamiTerminal::new(machine.clone(), 10, 40).unwrap();
        let second = OrigamiTerminal::new(other, 10, 40).unwrap();
        let wait = |predicate: &mut dyn FnMut() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !predicate() {
                assert!(std::time::Instant::now() < deadline, "timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut || first.0.lock().next > 0 && second.0.lock().next > 0);
        assert!(Arc::ptr_eq(&first.0.broker, &second.0.broker));
        second.resize(7, 30);
        assert_eq!(first.size().rows, 10);
        assert_eq!(first.size().cols, 40);
        assert_eq!(second.0.broker.state.lock().unwrap().term.size(), (7, 30));
        core.fake_say(key.clone(), "line\r\n".repeat(24)).unwrap();
        wait(&mut || second.scrollback_count() > 2 && first.scrollback_count() > 2);
        second.scroll(2);
        assert!(second.scroll_offset() > 0);
        assert_eq!(first.scroll_offset(), 0);
        assert!(first.paste("x".repeat(MAX_INPUT_BYTES + 1)).is_err());
        #[cfg(feature = "ghostty")]
        wait(&mut || {
            machine
                .console_read(0, 4096)
                .bytes
                .windows(3)
                .any(|w| w == b"\x1b[?")
        });
        first.paste("a".into()).unwrap();
        second.paste("b".into()).unwrap();
        wait(&mut || {
            machine
                .console_read(0, 4096)
                .bytes
                .windows(2)
                .any(|w| w == b"ab")
        });
        #[cfg(feature = "ghostty")]
        {
            core.fake_say(key.clone(), "\x1b[c".into()).unwrap();
            wait(&mut || {
                machine
                    .console_read(0, 4096)
                    .bytes
                    .windows(3)
                    .filter(|w| *w == b"\x1b[?")
                    .count()
                    == 2
            });
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(
                machine
                    .console_read(0, 4096)
                    .bytes
                    .windows(3)
                    .filter(|w| *w == b"\x1b[?")
                    .count(),
                2
            );
        }
        drop(first);
        let before_c = machine.view().console.total;
        second.paste("c".into()).unwrap();
        wait(&mut || machine.console_read(before_c, 4096).bytes.contains(&b'c'));
        #[cfg(feature = "ghostty")]
        {
            let old = Arc::downgrade(&second.0.broker);
            drop(second);
            wait(&mut || old.upgrade().is_none());
            let reopened = OrigamiTerminal::new(machine.clone(), 10, 40).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(
                machine
                    .console_read(0, 4096)
                    .bytes
                    .windows(3)
                    .filter(|w| *w == b"\x1b[?")
                    .count(),
                2
            );
            drop(reopened);
        }
        #[cfg(feature = "ghostty")]
        let second = OrigamiTerminal::new(machine.clone(), 10, 40).unwrap();
        let generation = machine.console_read(0, 4096).generation;
        machine
            .stop(crate::control::OrigamiStopKind::Force)
            .unwrap()
            .wait(Some(60_000));
        machine.start().unwrap().wait(Some(60_000));
        wait(&mut || {
            machine.console_read(0, 4096).generation != generation
                && second.0.lock().generation != Some(generation)
        });
        second.paste("d".into()).unwrap();
        wait(&mut || machine.console_read(0, 4096).bytes.contains(&b'd'));
        #[cfg(feature = "ghostty")]
        {
            core.fake_say(key, "\x1b[c".into()).unwrap();
            wait(&mut || {
                machine
                    .console_read(0, 4096)
                    .bytes
                    .windows(3)
                    .any(|w| w == b"\x1b[?")
            });
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(
                machine
                    .console_read(0, 4096)
                    .bytes
                    .windows(3)
                    .filter(|w| *w == b"\x1b[?")
                    .count(),
                1
            );
        }
        core.shutdown();
    }

    #[cfg(all(unix, feature = "fake", feature = "ghostty"))]
    #[test]
    fn reply_watermark_waits_for_the_writer() {
        use crate::control::{OrigamiCore, OrigamiCreateRequest, OrigamiOperationState};
        let root = tempfile::tempdir().unwrap();
        let core = OrigamiCore::new(root.path().to_string_lossy().into_owned(), None).unwrap();
        let prom = root.path().join("prom");
        std::fs::write(&prom, [0u8; 16]).unwrap();
        let op = core
            .create_machine(OrigamiCreateRequest {
                name: "m".into(),
                offering: "fake.1".into(),
                memory_per_node_mib: None,
                graphics: None,
                boot_prom: Some(prom.to_string_lossy().into_owned()),
                io_prom: None,
                engine: None,
                system_disk: None,
                identity: None,
            })
            .unwrap();
        assert_eq!(op.wait(Some(60_000)), OrigamiOperationState::Succeeded);
        let key = op.result_machine().unwrap();
        let machine = core.start_machine(key.clone()).unwrap();
        let generation = machine.console_read(u64::MAX, 0).generation;
        let (tx, rx) = sync_channel(1);
        tx.try_send(Input {
            generation,
            bytes: b"a".to_vec(),
            reply_end: None,
        })
        .unwrap();
        let broker = Arc::new(Broker {
            machine: machine.clone(),
            tx,
            state: Mutex::new(State::new(10, 40)),
            pending: Mutex::new(None),
        });
        let weak = Arc::downgrade(&broker);
        let pump = std::thread::spawn(move || Broker::pump(weak));
        core.fake_say(key, "\x1b[c".into()).unwrap();
        let wait = |predicate: &mut dyn FnMut() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !predicate() {
                assert!(std::time::Instant::now() < deadline, "timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(&mut || broker.pending.lock().unwrap().is_some());
        assert_eq!(machine.0.console_reply_position(generation), Some(0));
        assert_eq!(rx.recv().unwrap().bytes, b"a");
        wait(&mut || broker.pending.lock().unwrap().is_none());
        let weak = Arc::downgrade(&broker);
        let writer = std::thread::spawn(move || send_loop(weak, rx));
        wait(&mut || machine.0.console_reply_position(generation).unwrap() > 0);
        drop(broker);
        pump.join().unwrap();
        writer.join().unwrap();
        let acknowledged = machine.0.console_reply_position(generation).unwrap();
        assert_eq!(
            machine
                .stop(crate::control::OrigamiStopKind::Force)
                .unwrap()
                .wait(Some(60_000)),
            OrigamiOperationState::Succeeded
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while machine.view().console.connected {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        send_input(
            &machine,
            Input {
                generation,
                bytes: b"b".to_vec(),
                reply_end: Some(acknowledged + 1),
            },
        );
        assert_eq!(
            machine.0.console_reply_position(generation),
            Some(acknowledged)
        );
        core.shutdown();
    }

    #[test]
    fn a_full_input_queue_retains_the_reply_until_space_is_available() {
        let (tx, rx) = sync_channel(1);
        tx.try_send(Input {
            generation: 1,
            bytes: b"input".to_vec(),
            reply_end: None,
        })
        .unwrap();
        let reply = offer_reply(
            &tx,
            Input {
                generation: 1,
                bytes: b"reply".to_vec(),
                reply_end: Some(1),
            },
        )
        .unwrap();
        assert_eq!(rx.recv().unwrap().bytes, b"input");
        assert!(offer_reply(&tx, reply).is_none());
        assert_eq!(rx.recv().unwrap().bytes, b"reply");
    }

    #[test]
    fn output_lands_with_its_colours_and_moves_the_cursor() {
        let mut s = State::new(5, 20);
        s.feed(b"\x1b[31mhi\x1b[0m");
        let row = s.row(0);
        assert_eq!(text(&row), "hi");
        assert_eq!(row[0].fg, OrigamiTerminalColour::Indexed { index: 1 });
        assert_eq!(s.term.cursor(), (0, 2));
    }

    #[test]
    fn only_the_rows_that_changed_are_reported() {
        let mut s = State::new(5, 20);
        s.feed(b"a\r\nb");
        let seen = s.seq;
        s.feed(b"c");
        // Row 1 got a character and the cursor moved within it.
        let rows: Vec<u16> = (0..5).filter(|r| s.row_seq[*r as usize] > seen).collect();
        assert_eq!(rows, [1]);
        s.feed(b"");
        assert_eq!(s.seq, seen + 1);
        s.resize(6, 20);
        assert!(s.full_seq > seen);
    }

    #[test]
    fn resize_clamps_to_the_grid_limits() {
        let mut s = State::new(0, 0);
        assert_eq!(s.term.size(), (1, 1));
        s.resize(u16::MAX, u16::MAX);
        assert_eq!(s.term.size(), (MAX_ROWS, MAX_COLS));
    }

    #[test]
    fn scrollback_is_capped_and_history_rows_read_oldest_first() {
        let mut s = State::new(5, 20);
        for i in 0..30 {
            s.feed(format!("line {i}\r\n").as_bytes());
        }
        assert_eq!(text(&s.history_row(0).unwrap()), "line 0");
        assert_eq!(text(&s.history_row(1).unwrap()), "line 1");
        assert_eq!(s.term.scrolled(), 0);
        assert!(s.history_row(s.term.history() as u32).is_none());
        for i in 0..20_000 {
            s.feed(format!("{i}\r\n").as_bytes());
        }
        // Ghostty trims history a page at a time, so it keeps a little more.
        let kept = s.term.history();
        let cap = origami_terminal::SCROLLBACK;
        assert!((cap..=cap + 2048).contains(&kept), "kept {kept}");
    }

    #[test]
    fn hostile_parameters_neither_trap_nor_hang() {
        let mut s = State::new(MAX_ROWS, MAX_COLS);
        for seq in [
            "A", "B", "C", "D", "@", "L", "M", "P", "S", "T", "X", "b", "H",
        ] {
            s.feed(format!("x\x1b[4294967295{seq}\x1b[99999999999;99999999999{seq}").as_bytes());
        }
        s.feed(b"\x1b[65535;65535H\x1b[999999r\x1b[1;999999;999999;999999$z");
        let (r, c) = s.term.cursor();
        assert!(r < MAX_ROWS && c < MAX_COLS);
    }

    #[test]
    fn paste_ends_lines_with_carriage_returns() {
        let s = State::new(5, 20);
        assert_eq!(s.term.paste_bytes("a\r\nb\nc"), b"a\rb\rc");
    }

    #[test]
    fn text_keys_map_to_the_shared_key_table() {
        let t = |s: &str| OrigamiTerminalKey::Text { text: s.into() };
        assert_eq!(
            key_bytes(&t("a"), false, true, false, modes(false)),
            Some(vec![1])
        );
        assert_eq!(
            key_bytes(&t("ab"), false, false, false, modes(false)),
            Some(b"ab".to_vec())
        );
        assert_eq!(key_bytes(&t("ab"), false, true, false, modes(false)), None);
        let up = OrigamiTerminalKey::Up;
        assert_eq!(
            key_bytes(&up, false, false, false, modes(true)),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_bytes(&up, true, false, false, modes(true)),
            Some(b"\x1b[1;2A".to_vec())
        );
    }
}
