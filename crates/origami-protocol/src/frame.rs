use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tungstenite::protocol::frame::coding::{Control, Data, OpCode};
use tungstenite::protocol::frame::{Frame, FrameSocket};

use crate::Stream;

const MAX_WS_FRAME: usize = 16 << 20;

fn next_mask() -> [u8; 4] {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
    (h.finish() as u32).to_ne_bytes()
}

fn unmask(bytes: &mut [u8], mask: [u8; 4]) {
    for (i, b) in bytes.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
}

fn write_ws_frame(
    writer: &Mutex<Stream>,
    opcode: OpCode,
    payload: Vec<u8>,
    mask: bool,
) -> io::Result<()> {
    let mut frame = match opcode {
        OpCode::Control(Control::Pong) => Frame::pong(payload),
        OpCode::Control(Control::Close) => Frame::close(None),
        _ => Frame::message(payload, opcode, true),
    };
    if mask {
        frame.header_mut().mask = Some(next_mask());
    }
    let mut buf = Vec::new();
    frame
        .format(&mut buf)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut out = writer.lock().unwrap_or_else(|e| e.into_inner());
    out.write_all(&buf)?;
    out.flush()
}

/// Write handle returned by [`RawStream::try_clone_writer`]. Frames written
/// through clones are serialized so concurrent writers never interleave.
pub struct RawWriter {
    writer: Arc<Mutex<Stream>>,
    closer: Stream,
    mask: bool,
}

impl RawWriter {
    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.closer.set_read_timeout(t)
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.closer.set_write_timeout(t)
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.closer.shutdown(how)
    }
}

impl Write for RawWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        write_ws_frame(
            &self.writer,
            OpCode::Data(Data::Binary),
            buf.to_vec(),
            self.mask,
        )?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush()
    }
}

/// A full-duplex console byte stream carried over RFC 6455 WebSocket binary frames.
pub struct RawStream {
    socket: FrameSocket<Stream>,
    writer: Arc<Mutex<Stream>>,
    closer: Stream,
    pending: Vec<u8>,
    pos: usize,
    mask: bool,
    eof: bool,
}

impl RawStream {
    pub(crate) fn new_ws(stream: Stream, pending: Vec<u8>, is_client: bool) -> io::Result<Self> {
        let writer = stream.try_clone()?;
        let closer = stream.try_clone()?;
        Ok(RawStream {
            socket: FrameSocket::from_partially_read(stream, pending),
            writer: Arc::new(Mutex::new(writer)),
            closer,
            pending: Vec::new(),
            pos: 0,
            mask: is_client,
            eof: false,
        })
    }

    /// A handle for writing concurrently with reads. Calling `shutdown` on
    /// either handle wakes blocked reads without taking the writer lock.
    pub fn try_clone_writer(&self) -> io::Result<RawWriter> {
        Ok(RawWriter {
            writer: self.writer.clone(),
            closer: self.closer.try_clone()?,
            mask: self.mask,
        })
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.closer.set_read_timeout(t)
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.closer.set_write_timeout(t)
    }

    pub fn shutdown(&self) -> io::Result<()> {
        self.closer.shutdown(Shutdown::Both)
    }
}

impl Read for RawStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.pending.len() {
            let n = out.len().min(self.pending.len() - self.pos);
            out[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
            self.pos += n;
            if self.pos == self.pending.len() {
                self.pending.clear();
                self.pos = 0;
            }
            return Ok(n);
        }
        if self.eof {
            return Ok(0);
        }
        loop {
            match self.socket.read(Some(MAX_WS_FRAME)) {
                Ok(None) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(Some(frame)) => {
                    let mask = frame.header().mask;
                    let opcode = frame.header().opcode;
                    let mut payload = frame.into_payload().to_vec();
                    if let Some(m) = mask {
                        unmask(&mut payload, m);
                    }
                    match opcode {
                        OpCode::Data(Data::Binary | Data::Text | Data::Continue) => {
                            if payload.is_empty() {
                                continue;
                            }
                            let n = out.len().min(payload.len());
                            out[..n].copy_from_slice(&payload[..n]);
                            if n < payload.len() {
                                self.pending = payload[n..].to_vec();
                                self.pos = 0;
                            }
                            return Ok(n);
                        }
                        OpCode::Control(Control::Ping) => {
                            let _ = write_ws_frame(
                                &self.writer,
                                OpCode::Control(Control::Pong),
                                payload,
                                self.mask,
                            );
                        }
                        OpCode::Control(Control::Close) => {
                            let _ = write_ws_frame(
                                &self.writer,
                                OpCode::Control(Control::Close),
                                Vec::new(),
                                self.mask,
                            );
                            self.eof = true;
                            return Ok(0);
                        }
                        _ => {}
                    }
                }
                Err(tungstenite::Error::Io(e)) => return Err(e),
                Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
            }
        }
    }
}

impl Write for RawStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        write_ws_frame(
            &self.writer,
            OpCode::Data(Data::Binary),
            buf.to_vec(),
            self.mask,
        )?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush()
    }
}
