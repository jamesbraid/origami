//! Classic libpcap (`.pcap`) writer and non-blocking live packet stream.

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Little-endian classic pcap magic number.
pub const MAGIC: u32 = 0xa1b2_c3d4;
pub const VERSION_MAJOR: u16 = 2;
pub const VERSION_MINOR: u16 = 4;
pub const SNAPLEN: u32 = 65535;
pub const LINKTYPE_ETHERNET: u32 = 1;
pub const GLOBAL_HEADER_LEN: usize = 24;
pub const PACKET_HEADER_LEN: usize = 16;

const DEFAULT_SUBSCRIBER_CAPACITY: usize = 256;

/// Encodes the 24-byte little-endian libpcap global header.
pub fn global_header() -> [u8; GLOBAL_HEADER_LEN] {
    let mut hdr = [0u8; GLOBAL_HEADER_LEN];
    hdr[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    hdr[4..6].copy_from_slice(&VERSION_MAJOR.to_le_bytes());
    hdr[6..8].copy_from_slice(&VERSION_MINOR.to_le_bytes());
    // thiszone (8..12) and sigfigs (12..16) are always 0.
    hdr[16..20].copy_from_slice(&SNAPLEN.to_le_bytes());
    hdr[20..24].copy_from_slice(&LINKTYPE_ETHERNET.to_le_bytes());
    hdr
}

/// Encodes a single Ethernet frame with a 16-byte pcap packet header.
pub fn encode_packet(frame: &[u8], ts: SystemTime, snaplen: u32) -> Vec<u8> {
    let dur = ts.duration_since(UNIX_EPOCH).unwrap_or_default();
    let ts_sec = dur.as_secs() as u32;
    let ts_usec = dur.subsec_micros();
    let orig_len = frame.len() as u32;
    let incl_len = frame.len().min(snaplen as usize);

    let mut out = Vec::with_capacity(PACKET_HEADER_LEN + incl_len);
    out.extend_from_slice(&ts_sec.to_le_bytes());
    out.extend_from_slice(&ts_usec.to_le_bytes());
    out.extend_from_slice(&(incl_len as u32).to_le_bytes());
    out.extend_from_slice(&orig_len.to_le_bytes());
    out.extend_from_slice(&frame[..incl_len]);
    out
}

/// Buffered classic libpcap writer. Flushes on drop via [`BufWriter`].
pub struct Writer<W: Write> {
    inner: BufWriter<W>,
}

impl Writer<File> {
    pub fn create(path: &Path) -> io::Result<Writer<File>> {
        let file = File::create(path)?;
        let mut writer = Writer::new(file)?;
        writer.flush()?;
        Ok(writer)
    }
}

impl<W: Write> Writer<W> {
    pub fn new(inner: W) -> io::Result<Writer<W>> {
        let mut inner = BufWriter::new(inner);
        inner.write_all(&global_header())?;
        Ok(Writer { inner })
    }

    pub fn write_frame(&mut self, frame: &[u8]) -> io::Result<()> {
        self.write_frame_at(frame, SystemTime::now())
    }

    pub fn write_frame_at(&mut self, frame: &[u8], ts: SystemTime) -> io::Result<()> {
        let record = encode_packet(frame, ts, SNAPLEN);
        self.write_record(&record)
    }

    pub fn write_record(&mut self, record: &[u8]) -> io::Result<()> {
        self.inner.write_all(record)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Live byte-stream view of captured pcap data for a single subscriber.
/// Starts with the 24-byte global header followed by packet records.
pub struct Subscription {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl Subscription {
    fn new(rx: Receiver<Vec<u8>>) -> Subscription {
        Subscription {
            rx,
            pending: global_header().to_vec(),
            pos: 0,
        }
    }

    /// Receives the next encoded packet record, or `None` when closed.
    pub fn recv(&self) -> Option<Vec<u8>> {
        self.rx.recv().ok()
    }
}

impl Read for Subscription {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.pending.len() {
            match self.rx.recv() {
                Ok(next) => {
                    self.pending = next;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let available = &self.pending[self.pos..];
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.pos += n;
        Ok(n)
    }
}

#[derive(Default)]
struct CaptureState {
    file: Option<Writer<File>>,
    subscribers: Vec<SyncSender<Vec<u8>>>,
}

/// Shared capture sink attached to a [`crate::Switch`].
pub struct Capture {
    active: AtomicBool,
    state: Mutex<CaptureState>,
}

impl Default for Capture {
    fn default() -> Capture {
        Capture::new()
    }
}

impl Capture {
    pub fn new() -> Capture {
        Capture {
            active: AtomicBool::new(false),
            state: Mutex::new(CaptureState::default()),
        }
    }

    /// Enables file capture at `path`, or flushes and closes the current file.
    pub fn set_file(&self, path: Option<&Path>) -> io::Result<()> {
        let next = match path {
            Some(p) => Some(Writer::create(p)?),
            None => None,
        };
        let mut state = self.state.lock().unwrap();
        if let Some(mut old) = std::mem::replace(&mut state.file, next) {
            let _ = old.flush();
        }
        self.update_active(&state);
        Ok(())
    }

    /// Attaches a bounded live subscriber without blocking the switch thread.
    pub fn subscribe(&self) -> Subscription {
        self.subscribe_with_capacity(DEFAULT_SUBSCRIBER_CAPACITY)
    }

    pub fn subscribe_with_capacity(&self, capacity: usize) -> Subscription {
        let (tx, rx) = mpsc::sync_channel(capacity);
        let mut state = self.state.lock().unwrap();
        state.subscribers.push(tx);
        self.active.store(true, Ordering::Release);
        Subscription::new(rx)
    }

    /// Records a forwarded Ethernet frame to the file and all live subscribers.
    /// Slow subscribers drop packets rather than stalling packet forwarding.
    pub fn capture_frame(&self, frame: &[u8]) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let record = encode_packet(frame, SystemTime::now(), SNAPLEN);
        let mut state = self.state.lock().unwrap();
        if let Some(writer) = state.file.as_mut() {
            // Flushed per frame, so the file can be read while the guest runs.
            if writer
                .write_record(&record)
                .and_then(|()| writer.flush())
                .is_err()
            {
                state.file = None;
            }
        }
        if !state.subscribers.is_empty() {
            state
                .subscribers
                .retain(|tx| match tx.try_send(record.clone()) {
                    Ok(()) | Err(TrySendError::Full(_)) => true,
                    Err(TrySendError::Disconnected(_)) => false,
                });
        }
        self.update_active(&state);
    }

    /// Flushes and closes the output file and drops all live subscribers.
    pub fn close(&self) {
        let mut state = self.state.lock().unwrap();
        if let Some(mut file) = state.file.take() {
            let _ = file.flush();
        }
        state.subscribers.clear();
        self.active.store(false, Ordering::Release);
    }

    fn update_active(&self, state: &CaptureState) {
        let active = state.file.is_some() || !state.subscribers.is_empty();
        self.active.store(active, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_global_header(bytes: &[u8]) -> (u32, u16, u16, i32, u32, u32, u32) {
        assert!(bytes.len() >= GLOBAL_HEADER_LEN);
        (
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            u16::from_le_bytes(bytes[4..6].try_into().unwrap()),
            u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            i32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
        )
    }

    fn decode_packet(bytes: &[u8]) -> (u32, u32, u32, u32, &[u8]) {
        assert!(bytes.len() >= PACKET_HEADER_LEN);
        let ts_sec = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        let ts_usec = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let incl_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let orig_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        let end = PACKET_HEADER_LEN + incl_len as usize;
        (
            ts_sec,
            ts_usec,
            incl_len,
            orig_len,
            &bytes[PACKET_HEADER_LEN..end],
        )
    }

    #[test]
    fn global_header_is_valid_ethernet_pcap() {
        let hdr = global_header();
        let (magic, maj, min, tz, sigfigs, snaplen, linktype) = decode_global_header(&hdr);
        assert_eq!(magic, 0xa1b2_c3d4);
        assert_eq!(maj, 2);
        assert_eq!(min, 4);
        assert_eq!(tz, 0);
        assert_eq!(sigfigs, 0);
        assert_eq!(snaplen, 65535);
        assert_eq!(linktype, 1);
    }

    #[test]
    fn encode_packet_preserves_payload_and_truncates_to_snaplen() {
        let frame = vec![0xab; 128];
        let ts = UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_000);
        let full = encode_packet(&frame, ts, SNAPLEN);
        let (sec, usec, incl, orig, payload) = decode_packet(&full);
        assert_eq!(sec, 1_700_000_000);
        assert_eq!(usec, 123_456);
        assert_eq!(incl, 128);
        assert_eq!(orig, 128);
        assert_eq!(payload, frame.as_slice());

        let truncated = encode_packet(&frame, ts, 64);
        let (_, _, incl, orig, payload) = decode_packet(&truncated);
        assert_eq!(incl, 64);
        assert_eq!(orig, 128);
        assert_eq!(payload, &frame[..64]);
    }

    #[test]
    fn slow_and_disconnected_subscribers_do_not_block_or_panic() {
        let capture = Capture::new();
        let slow = capture.subscribe_with_capacity(2);
        let dropped = capture.subscribe_with_capacity(2);
        drop(dropped);

        for i in 0..10u8 {
            capture.capture_frame(&[i; 60]);
        }
        assert_eq!(capture.state.lock().unwrap().subscribers.len(), 1);
        capture.close();

        let mut bytes = Vec::new();
        let mut sub = slow;
        sub.read_to_end(&mut bytes).unwrap();
        assert_eq!(decode_global_header(&bytes).0, MAGIC);
        let mut offset = GLOBAL_HEADER_LEN;
        let mut count = 0;
        while offset < bytes.len() {
            let (_, _, incl, orig, payload) = decode_packet(&bytes[offset..]);
            assert_eq!(incl, 60);
            assert_eq!(orig, 60);
            assert_eq!(payload, &[count as u8; 60]);
            offset += PACKET_HEADER_LEN + incl as usize;
            count += 1;
        }
        assert_eq!(count, 2);
    }

    #[test]
    fn a_captured_frame_is_in_the_file_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.pcap");
        let capture = Capture::new();
        capture.set_file(Some(&path)).unwrap();
        capture.capture_frame(&[0; 60]);
        assert_eq!(
            std::fs::read(&path).unwrap().len(),
            GLOBAL_HEADER_LEN + PACKET_HEADER_LEN + 60
        );
    }

    #[test]
    fn writer_flushes_valid_pcap_file_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.pcap");
        let frame = b"\xff\xff\xff\xff\xff\xff\x08\x00\x69\x00\x00\x04\x08\x06payload";
        {
            let mut writer = Writer::create(&path).unwrap();
            writer.write_frame(frame).unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        let (magic, maj, min, _, _, snaplen, linktype) = decode_global_header(&bytes);
        assert_eq!(
            (magic, maj, min, snaplen, linktype),
            (MAGIC, 2, 4, SNAPLEN, LINKTYPE_ETHERNET)
        );
        let (_, _, incl, orig, payload) = decode_packet(&bytes[GLOBAL_HEADER_LEN..]);
        assert_eq!(incl as usize, frame.len());
        assert_eq!(orig as usize, frame.len());
        assert_eq!(payload, frame.as_slice());
    }
}
