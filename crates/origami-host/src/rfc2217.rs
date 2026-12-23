//! Pure-Rust synchronous RFC 2217 (Telnet COM-PORT-OPTION) codec and fallback bridge.
//! QEMU uses `-chardev rfc2217` directly so guest UART ioctls reach the peer.

use crate::broker::{Broker, Reader};
use crate::link::LinkSink;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
pub const SE: u8 = 240;

pub const OPT_BINARY: u8 = 0;
pub const OPT_SGA: u8 = 3;
pub const OPT_COM_PORT: u8 = 44;

pub const CMD_SIGNATURE: u8 = 0;
pub const CMD_SET_BAUDRATE: u8 = 1;
pub const CMD_SET_DATASIZE: u8 = 2;
pub const CMD_SET_PARITY: u8 = 3;
pub const CMD_SET_STOPSIZE: u8 = 4;
pub const CMD_SET_CONTROL: u8 = 5;
pub const CMD_SET_LINESTATE_MASK: u8 = 10;
pub const CMD_SET_MODEMSTATE_MASK: u8 = 11;
pub const CMD_PURGE_DATA: u8 = 12;
pub const SERVER_OFFSET: u8 = 100;

/// Serial line parameters negotiated over RFC 2217.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortState {
    pub baudrate: u32,
    pub datasize: u8,
    pub parity: u8,
    pub stopsize: u8,
    pub break_on: bool,
    pub dtr: bool,
    pub rts: bool,
    pub linestate_mask: u8,
    pub modemstate_mask: u8,
    pub com_port_negotiated: bool,
}

impl Default for PortState {
    fn default() -> Self {
        Self {
            baudrate: 9600,
            datasize: 8,
            parity: 1,
            stopsize: 1,
            break_on: false,
            dtr: true,
            rts: true,
            linestate_mask: 0,
            modemstate_mask: 0,
            com_port_negotiated: false,
        }
    }
}

/// Escape raw payload bytes for Telnet (`0xFF` -> `0xFF 0xFF`).
pub fn escape_telnet(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.iter().filter(|&&b| b == IAC).count());
    for &b in data {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        }
    }
    out
}

/// Initial server negotiation banner for an RFC 2217 connection.
pub fn server_greeting() -> Vec<u8> {
    vec![
        IAC,
        WILL,
        OPT_COM_PORT,
        IAC,
        WILL,
        OPT_BINARY,
        IAC,
        DO,
        OPT_BINARY,
        IAC,
        WILL,
        OPT_SGA,
        IAC,
        DO,
        OPT_SGA,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParseState {
    Data,
    Iac,
    Cmd(u8),
    Sub,
    SubIac,
}

/// Stateful RFC 2217 server-side Telnet option decoder.
#[derive(Debug, Default)]
pub struct Decoder {
    state: Option<ParseState>,
    sub: Vec<u8>,
    pub port: PortState,
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            state: Some(ParseState::Data),
            sub: Vec::new(),
            port: PortState::default(),
        }
    }

    /// Feed incoming socket bytes; returns `(payload_to_guest, telnet_replies)`.
    pub fn feed(&mut self, input: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut data = Vec::with_capacity(input.len());
        let mut replies = Vec::new();
        let mut state = self.state.unwrap_or(ParseState::Data);

        for &b in input {
            match state {
                ParseState::Data => {
                    if b == IAC {
                        state = ParseState::Iac;
                    } else {
                        data.push(b);
                    }
                }
                ParseState::Iac => match b {
                    IAC => {
                        data.push(IAC);
                        state = ParseState::Data;
                    }
                    DO | DONT | WILL | WONT => state = ParseState::Cmd(b),
                    SB => {
                        self.sub.clear();
                        state = ParseState::Sub;
                    }
                    _ => state = ParseState::Data,
                },
                ParseState::Cmd(verb) => {
                    self.handle_cmd(verb, b, &mut replies);
                    state = ParseState::Data;
                }
                ParseState::Sub => {
                    if b == IAC {
                        state = ParseState::SubIac;
                    } else {
                        self.sub.push(b);
                    }
                }
                ParseState::SubIac => match b {
                    IAC => {
                        self.sub.push(IAC);
                        state = ParseState::Sub;
                    }
                    SE => {
                        self.handle_sub(&mut replies);
                        self.sub.clear();
                        state = ParseState::Data;
                    }
                    _ => {
                        self.sub.clear();
                        state = ParseState::Data;
                    }
                },
            }
        }
        self.state = Some(state);
        (data, replies)
    }

    fn handle_cmd(&mut self, verb: u8, opt: u8, replies: &mut Vec<u8>) {
        let supported = matches!(opt, OPT_COM_PORT | OPT_BINARY | OPT_SGA);
        match verb {
            DO => {
                if opt == OPT_COM_PORT {
                    self.port.com_port_negotiated = true;
                }
                if !supported {
                    replies.extend_from_slice(&[IAC, WONT, opt]);
                }
            }
            DONT => {
                if opt == OPT_COM_PORT {
                    self.port.com_port_negotiated = false;
                }
                if supported {
                    replies.extend_from_slice(&[IAC, WONT, opt]);
                }
            }
            WILL => {
                if !supported {
                    replies.extend_from_slice(&[IAC, DONT, opt]);
                } else if opt == OPT_COM_PORT {
                    self.port.com_port_negotiated = true;
                    replies.extend_from_slice(&[IAC, DO, opt]);
                }
            }
            WONT if opt == OPT_COM_PORT => {
                self.port.com_port_negotiated = false;
            }
            _ => {}
        }
    }

    fn push_sub_reply(replies: &mut Vec<u8>, cmd: u8, payload: &[u8]) {
        replies.extend_from_slice(&[IAC, SB, OPT_COM_PORT, cmd + SERVER_OFFSET]);
        for &b in payload {
            replies.push(b);
            if b == IAC {
                replies.push(IAC);
            }
        }
        replies.extend_from_slice(&[IAC, SE]);
    }

    fn handle_sub(&mut self, replies: &mut Vec<u8>) {
        if self.sub.len() < 2 || self.sub[0] != OPT_COM_PORT {
            return;
        }
        let cmd = self.sub[1];
        let args = &self.sub[2..];
        match cmd {
            CMD_SIGNATURE => Self::push_sub_reply(replies, CMD_SIGNATURE, b"origami"),
            CMD_SET_BAUDRATE => {
                if args.len() == 4 {
                    let rate = u32::from_be_bytes([args[0], args[1], args[2], args[3]]);
                    if rate != 0 {
                        self.port.baudrate = rate;
                    }
                    Self::push_sub_reply(
                        replies,
                        CMD_SET_BAUDRATE,
                        &self.port.baudrate.to_be_bytes(),
                    );
                }
            }
            CMD_SET_DATASIZE => {
                if let Some(&sz) = args.first() {
                    if (5..=8).contains(&sz) {
                        self.port.datasize = sz;
                    }
                    Self::push_sub_reply(replies, CMD_SET_DATASIZE, &[self.port.datasize]);
                }
            }
            CMD_SET_PARITY => {
                if let Some(&p) = args.first() {
                    if (1..=5).contains(&p) {
                        self.port.parity = p;
                    }
                    Self::push_sub_reply(replies, CMD_SET_PARITY, &[self.port.parity]);
                }
            }
            CMD_SET_STOPSIZE => {
                if let Some(&s) = args.first() {
                    if (1..=3).contains(&s) {
                        self.port.stopsize = s;
                    }
                    Self::push_sub_reply(replies, CMD_SET_STOPSIZE, &[self.port.stopsize]);
                }
            }
            CMD_SET_CONTROL => {
                if let Some(&ctl) = args.first() {
                    let answer = match ctl {
                        4 => {
                            if self.port.break_on {
                                5
                            } else {
                                6
                            }
                        }
                        5 => {
                            self.port.break_on = true;
                            5
                        }
                        6 => {
                            self.port.break_on = false;
                            6
                        }
                        7 => {
                            if self.port.dtr {
                                8
                            } else {
                                9
                            }
                        }
                        8 => {
                            self.port.dtr = true;
                            8
                        }
                        9 => {
                            self.port.dtr = false;
                            9
                        }
                        10 => {
                            if self.port.rts {
                                11
                            } else {
                                12
                            }
                        }
                        11 => {
                            self.port.rts = true;
                            11
                        }
                        12 => {
                            self.port.rts = false;
                            12
                        }
                        other => other,
                    };
                    Self::push_sub_reply(replies, CMD_SET_CONTROL, &[answer]);
                }
            }
            CMD_SET_LINESTATE_MASK => {
                if let Some(&m) = args.first() {
                    self.port.linestate_mask = m;
                    Self::push_sub_reply(replies, CMD_SET_LINESTATE_MASK, &[m]);
                }
            }
            CMD_SET_MODEMSTATE_MASK => {
                if let Some(&m) = args.first() {
                    self.port.modemstate_mask = m;
                    Self::push_sub_reply(replies, CMD_SET_MODEMSTATE_MASK, &[m]);
                }
            }
            CMD_PURGE_DATA => {
                if let Some(&m) = args.first() {
                    Self::push_sub_reply(replies, CMD_PURGE_DATA, &[m]);
                }
            }
            _ => {}
        }
    }
}

/// Active peripheral socket bridge for one UART (`raw` or `rfc2217`).
pub struct PortBridge {
    pub socket: String,
    pub protocol: String,
    state: Arc<Mutex<PortState>>,
    stop: Arc<AtomicBool>,
    unix_path: Option<PathBuf>,
    tcp_addr: Option<SocketAddr>,
    thread: Option<JoinHandle<()>>,
}

enum Endpoint {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

fn parse_endpoint(socket: &str) -> io::Result<Endpoint> {
    if let Some(rest) = socket.strip_prefix("tcp:") {
        let addr: SocketAddr = rest
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid TCP address"))?;
        return Ok(Endpoint::Tcp(addr));
    }
    if let Some(rest) = socket.strip_prefix("unix:") {
        return Ok(Endpoint::Unix(PathBuf::from(rest)));
    }
    if !socket.starts_with('/') && !socket.contains(std::path::MAIN_SEPARATOR) {
        if let Ok(addr) = socket.parse::<SocketAddr>() {
            return Ok(Endpoint::Tcp(addr));
        }
    }
    Ok(Endpoint::Unix(PathBuf::from(socket)))
}

impl PortBridge {
    pub fn bind(socket: &str, protocol: &str, broker: Arc<Broker<LinkSink>>) -> io::Result<Self> {
        let rfc2217 = match protocol {
            "raw" => false,
            "rfc2217" => true,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("unsupported port protocol '{other}'"),
                ))
            }
        };
        let state = Arc::new(Mutex::new(PortState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        match parse_endpoint(socket)? {
            Endpoint::Tcp(addr) => {
                let listener = TcpListener::bind(addr)?;
                listener.set_nonblocking(true)?;
                let local = listener.local_addr()?;
                let (st, sp) = (state.clone(), stop.clone());
                let handle = thread::Builder::new()
                    .name("port-bridge-tcp".into())
                    .spawn(move || accept_tcp(listener, broker, rfc2217, st, sp))?;
                Ok(Self {
                    socket: local.to_string(),
                    protocol: protocol.into(),
                    state,
                    stop,
                    unix_path: None,
                    tcp_addr: Some(local),
                    thread: Some(handle),
                })
            }
            Endpoint::Unix(path) => {
                #[cfg(unix)]
                {
                    if path.exists() {
                        let _ = std::fs::remove_file(&path);
                    }
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let listener = std::os::unix::net::UnixListener::bind(&path)?;
                    listener.set_nonblocking(true)?;
                    let (st, sp) = (state.clone(), stop.clone());
                    let handle = thread::Builder::new()
                        .name("port-bridge-unix".into())
                        .spawn(move || accept_unix(listener, broker, rfc2217, st, sp))?;
                    Ok(Self {
                        socket: path.display().to_string(),
                        protocol: protocol.into(),
                        state,
                        stop,
                        unix_path: Some(path),
                        tcp_addr: None,
                        thread: Some(handle),
                    })
                }
                #[cfg(not(unix))]
                {
                    let _ = (path, broker, rfc2217, state, stop);
                    Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Unix domain sockets are not supported on this platform",
                    ))
                }
            }
        }
    }

    pub fn state(&self) -> PortState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn socket_path(&self) -> Option<&Path> {
        self.unix_path.as_deref()
    }

    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.tcp_addr
    }
}

impl Drop for PortBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Some(path) = self.unix_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn accept_tcp(
    listener: TcpListener,
    broker: Arc<Broker<LinkSink>>,
    rfc2217: bool,
    state: Arc<Mutex<PortState>>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                let Ok(writer) = stream.try_clone() else {
                    continue;
                };
                let (b, st, sp) = (broker.clone(), state.clone(), stop.clone());
                let _ = thread::Builder::new()
                    .name("port-client".into())
                    .spawn(move || {
                        let closer = writer.try_clone().ok();
                        bridge_client(stream, writer, b, rfc2217, st, sp, move || {
                            if let Some(c) = &closer {
                                let _ = c.shutdown(Shutdown::Both);
                            }
                        });
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

#[cfg(unix)]
fn accept_unix(
    listener: std::os::unix::net::UnixListener,
    broker: Arc<Broker<LinkSink>>,
    rfc2217: bool,
    state: Arc<Mutex<PortState>>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let Ok(writer) = stream.try_clone() else {
                    continue;
                };
                let (b, st, sp) = (broker.clone(), state.clone(), stop.clone());
                let _ = thread::Builder::new()
                    .name("port-client".into())
                    .spawn(move || {
                        let closer = writer.try_clone().ok();
                        bridge_client(stream, writer, b, rfc2217, st, sp, move || {
                            if let Some(c) = &closer {
                                let _ = c.shutdown(Shutdown::Both);
                            }
                        });
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

fn bridge_client<R, W>(
    mut from_client: R,
    to_client: W,
    broker: Arc<Broker<LinkSink>>,
    rfc2217: bool,
    state: Arc<Mutex<PortState>>,
    stop: Arc<AtomicBool>,
    shutdown: impl Fn() + Sync,
) where
    R: Read,
    W: Write + Send,
{
    let out = Arc::new(Mutex::new(to_client));
    if rfc2217 {
        let mut g = out.lock().unwrap_or_else(|e| e.into_inner());
        if g.write_all(&server_greeting())
            .and_then(|()| g.flush())
            .is_err()
        {
            return;
        }
    }
    let conn = broker.connect(None);
    let mut reader: Reader = broker.reader_live();
    let done = AtomicBool::new(false);
    let out_tx = out.clone();
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut buf = vec![0u8; 4096];
            while !done.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                let o = reader.read_wait(&mut buf, Some(Duration::from_millis(100)));
                if o.n > 0 {
                    let bytes = if rfc2217 {
                        escape_telnet(&buf[..o.n])
                    } else {
                        buf[..o.n].to_vec()
                    };
                    let mut g = out_tx.lock().unwrap_or_else(|e| e.into_inner());
                    if g.write_all(&bytes).and_then(|()| g.flush()).is_err() {
                        break;
                    }
                }
                if o.eof {
                    break;
                }
            }
            done.store(true, Ordering::Release);
            shutdown();
        });
        let mut decoder = Decoder::new();
        let mut buf = [0u8; 4096];
        while !done.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
            match from_client.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if rfc2217 {
                        let (payload, replies) = decoder.feed(&buf[..n]);
                        *state.lock().unwrap_or_else(|e| e.into_inner()) = decoder.port.clone();
                        if !replies.is_empty() {
                            let mut g = out.lock().unwrap_or_else(|e| e.into_inner());
                            if g.write_all(&replies).and_then(|()| g.flush()).is_err() {
                                break;
                            }
                        }
                        if !payload.is_empty() {
                            let _ = conn.send(&payload);
                        }
                    } else {
                        let _ = conn.send(&buf[..n]);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        done.store(true, Ordering::Release);
        drop(conn);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc2217_decoder_negotiates_com_port_baud_framing_and_control() {
        let mut dec = Decoder::new();
        let mut req = Vec::new();
        req.extend_from_slice(&[IAC, DO, OPT_COM_PORT]);
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SIGNATURE, IAC, SE]);
        req.extend_from_slice(&[
            IAC,
            SB,
            OPT_COM_PORT,
            CMD_SET_BAUDRATE,
            0,
            0,
            0x4b,
            0x00,
            IAC,
            SE,
        ]);
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SET_DATASIZE, 7, IAC, SE]);
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SET_PARITY, 3, IAC, SE]);
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SET_STOPSIZE, 2, IAC, SE]);
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SET_CONTROL, 5, IAC, SE]); // break on
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SET_CONTROL, 9, IAC, SE]); // DTR off
        req.extend_from_slice(&[IAC, SB, OPT_COM_PORT, CMD_SET_CONTROL, 12, IAC, SE]); // RTS off
        req.extend_from_slice(b"hi\xff\xff!");

        let (data, replies) = dec.feed(&req);
        assert_eq!(data, b"hi\xff!");
        assert!(dec.port.com_port_negotiated);
        assert_eq!(dec.port.baudrate, 19200);
        assert_eq!(dec.port.datasize, 7);
        assert_eq!(dec.port.parity, 3);
        assert_eq!(dec.port.stopsize, 2);
        assert!(dec.port.break_on);
        assert!(!dec.port.dtr);
        assert!(!dec.port.rts);

        assert!(replies
            .windows(4 + 7 + 2)
            .any(|w| w == b"\xff\xfa\x2c\x64origami\xff\xf0"));
        assert!(replies
            .windows(10)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 101, 0, 0, 0x4b, 0x00, IAC, SE]));
        assert!(replies
            .windows(7)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 102, 7, IAC, SE]));
        assert!(replies
            .windows(7)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 103, 3, IAC, SE]));
        assert!(replies
            .windows(7)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 104, 2, IAC, SE]));
        assert!(replies
            .windows(7)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 105, 5, IAC, SE]));
        assert!(replies
            .windows(7)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 105, 9, IAC, SE]));
        assert!(replies
            .windows(7)
            .any(|w| w == [IAC, SB, OPT_COM_PORT, 105, 12, IAC, SE]));
    }
}
