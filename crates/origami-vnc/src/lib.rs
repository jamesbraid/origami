//! Synchronous pure-std RFB 3.8 (VNC) server for local framebuffer bridges.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const RFB_VERSION_3_8: &[u8; 12] = b"RFB 003.008\n";
const SECURITY_TYPE_NONE: u8 = 1;
const SECURITY_RESULT_OK: u32 = 0;
const SECURITY_RESULT_FAILED: u32 = 1;
const ENCODING_RAW: i32 = 0;

const MSG_C2S_SET_PIXEL_FORMAT: u8 = 0;
const MSG_C2S_SET_ENCODINGS: u8 = 2;
const MSG_C2S_FRAMEBUFFER_UPDATE_REQUEST: u8 = 3;
const MSG_C2S_KEY_EVENT: u8 = 4;
const MSG_C2S_POINTER_EVENT: u8 = 5;
const MSG_C2S_CLIENT_CUT_TEXT: u8 = 6;

const MSG_S2C_FRAMEBUFFER_UPDATE: u8 = 0;

const POLL_TIMEOUT: Duration = Duration::from_millis(50);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_WAKE_TIMEOUT: Duration = Duration::from_millis(200);
const MAX_CUT_TEXT_LEN: usize = 1024 * 1024;

/// Byte layout of a 4-byte-per-pixel [`Frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameFormat {
    Rgba,
    Bgra,
    Rgbx,
}

/// Owned 32-bit-per-pixel framebuffer snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u16,
    pub height: u16,
    pub format: FrameFormat,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn rgba(width: u16, height: u16, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            format: FrameFormat::Rgba,
            data,
        }
    }

    pub fn bgra(width: u16, height: u16, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            format: FrameFormat::Bgra,
            data,
        }
    }

    pub fn rgbx(width: u16, height: u16, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            format: FrameFormat::Rgbx,
            data,
        }
    }

    fn is_valid(&self) -> bool {
        let expected = usize::from(self.width) * usize::from(self.height) * 4;
        self.data.len() >= expected
    }

    fn signature(&self) -> (u16, u16, u64) {
        let mut hasher = DefaultHasher::new();
        self.width.hash(&mut hasher);
        self.height.hash(&mut hasher);
        self.format.hash(&mut hasher);
        self.data.hash(&mut hasher);
        (self.width, self.height, hasher.finish())
    }
}

/// RFB wire pixel format (RFC 6143 §7.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_color: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    /// 32-bit true-color little-endian matching RGBA8888 byte order.
    pub const RGBA8888_LE: Self = Self {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_color: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 0,
        green_shift: 8,
        blue_shift: 16,
    };

    /// 32-bit true-color little-endian matching BGRA/BGRX byte order.
    pub const BGRX8888_LE: Self = Self {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_color: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    pub fn validate(&self) -> io::Result<()> {
        if !self.true_color {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported non-true-color pixel format",
            ));
        }
        match self.bits_per_pixel {
            8 | 16 | 32 => Ok(()),
            bpp => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported bits_per_pixel: {bpp}"),
            )),
        }
    }

    pub fn bytes_per_pixel(&self) -> usize {
        usize::from(self.bits_per_pixel) / 8
    }

    fn write_bytes(&self, out: &mut [u8; 16]) {
        out[0] = self.bits_per_pixel;
        out[1] = self.depth;
        out[2] = u8::from(self.big_endian);
        out[3] = u8::from(self.true_color);
        out[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        out[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        out[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        out[10] = self.red_shift;
        out[11] = self.green_shift;
        out[12] = self.blue_shift;
        out[13..16].fill(0);
    }

    fn from_bytes(buf: &[u8; 16]) -> Self {
        Self {
            bits_per_pixel: buf[0],
            depth: buf[1],
            big_endian: buf[2] != 0,
            true_color: buf[3] != 0,
            red_max: u16::from_be_bytes([buf[4], buf[5]]),
            green_max: u16::from_be_bytes([buf[6], buf[7]]),
            blue_max: u16::from_be_bytes([buf[8], buf[9]]),
            red_shift: buf[10],
            green_shift: buf[11],
            blue_shift: buf[12],
        }
    }
}

impl Default for PixelFormat {
    fn default() -> Self {
        Self::RGBA8888_LE
    }
}

/// Framebuffer and input sink implemented by the display bridge.
pub trait FramebufferSource: Send + Sync + 'static {
    fn latest_frame(&self) -> Option<Frame>;
    fn on_key_event(&self, keysym: u32, down: bool);
    fn on_pointer_event(&self, x: u16, y: u16, button_mask: u8);
    fn on_clipboard(&self, _text: &str) {}
}

/// Running loopback RFB 3.8 server; shuts down and joins threads on drop.
pub struct Server {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Binds `addr` and spawns the accept loop thread.
    pub fn bind<A: ToSocketAddrs>(
        addr: A,
        source: Arc<dyn FramebufferSource>,
        name: impl Into<String>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let local_addr = listener.local_addr()?;
        let desktop_name: Arc<str> = Arc::from(name.into());
        let shutdown = Arc::new(AtomicBool::new(false));
        let accept_shutdown = Arc::clone(&shutdown);

        let accept_thread = thread::Builder::new()
            .name("origami-vnc-accept".into())
            .spawn(move || accept_loop(listener, source, desktop_name, accept_shutdown))?;

        Ok(Self {
            addr: local_addr,
            shutdown,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Signals shutdown, wakes the accept loop, and waits for all threads.
    pub fn shutdown(&mut self) {
        if !self.shutdown.swap(true, Ordering::AcqRel) {
            wake_listener(self.addr);
        }
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn wake_listener(addr: SocketAddr) {
    let target = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), addr.port())
        }
        _ => addr,
    };
    let _ = TcpStream::connect_timeout(&target, SHUTDOWN_WAKE_TIMEOUT);
}

fn accept_loop(
    listener: TcpListener,
    source: Arc<dyn FramebufferSource>,
    name: Arc<str>,
    shutdown: Arc<AtomicBool>,
) {
    let mut clients: Vec<JoinHandle<()>> = Vec::new();
    loop {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                if shutdown.load(Ordering::Acquire) {
                    break;
                }
                clients.retain(|h| !h.is_finished());
                let src = Arc::clone(&source);
                let client_name = Arc::clone(&name);
                let client_shutdown = Arc::clone(&shutdown);
                if let Ok(handle) = thread::Builder::new()
                    .name("origami-vnc-client".into())
                    .spawn(move || {
                        let _ = handle_client(stream, src, &client_name, &client_shutdown);
                    })
                {
                    clients.push(handle);
                }
            }
            Err(_) => {
                if shutdown.load(Ordering::Acquire) {
                    break;
                }
            }
        }
    }
    for handle in clients {
        let _ = handle.join();
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}

fn handle_client(
    mut stream: TcpStream,
    source: Arc<dyn FramebufferSource>,
    name: &str,
    shutdown: &AtomicBool,
) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(POLL_TIMEOUT))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

    // Version handshake (RFC 6143 §7.1.1).
    stream.write_all(RFB_VERSION_3_8)?;
    stream.flush()?;
    let mut client_version = [0u8; 12];
    if !read_exact_checking_shutdown(&mut stream, &mut client_version, shutdown)? {
        return Ok(());
    }
    if &client_version != RFB_VERSION_3_8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported RFB protocol version",
        ));
    }

    // Security negotiation: only None (1) is offered (RFC 6143 §7.1.2).
    stream.write_all(&[1, SECURITY_TYPE_NONE])?;
    stream.flush()?;
    let mut chosen_security = [0u8; 1];
    if !read_exact_checking_shutdown(&mut stream, &mut chosen_security, shutdown)? {
        return Ok(());
    }
    if chosen_security[0] != SECURITY_TYPE_NONE {
        write_security_failure(&mut stream, "only security type None (1) is supported")?;
        return Ok(());
    }
    stream.write_all(&SECURITY_RESULT_OK.to_be_bytes())?;
    stream.flush()?;

    // ClientInit (RFC 6143 §7.3.1).
    let mut shared_flag = [0u8; 1];
    if !read_exact_checking_shutdown(&mut stream, &mut shared_flag, shutdown)? {
        return Ok(());
    }

    // ServerInit (RFC 6143 §7.3.2).
    let mut pixel_format = PixelFormat::default();
    let (init_w, init_h) = source
        .latest_frame()
        .map_or((0, 0), |f| (f.width, f.height));
    write_server_init(&mut stream, init_w, init_h, &pixel_format, name)?;

    let mut last_sent: Option<(u16, u16, u64)> = None;
    let mut pending_incremental: Option<Rect> = None;

    while !shutdown.load(Ordering::Acquire) {
        let mut msg_type = [0u8; 1];
        match stream.read(&mut msg_type) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(err) if is_timeout(&err) => {
                if let Some(rect) = pending_incremental {
                    if send_frame_if_changed(
                        &mut stream,
                        &*source,
                        rect,
                        &pixel_format,
                        &mut last_sent,
                    )? {
                        pending_incremental = None;
                    }
                }
                continue;
            }
            Err(err) => return Err(err),
        }

        match msg_type[0] {
            MSG_C2S_SET_PIXEL_FORMAT => {
                let mut buf = [0u8; 19];
                if !read_exact_checking_shutdown(&mut stream, &mut buf, shutdown)? {
                    return Ok(());
                }
                let pf_bytes: &[u8; 16] = buf[3..19].try_into().expect("16-byte pixel format");
                let pf = PixelFormat::from_bytes(pf_bytes);
                pf.validate()?;
                pixel_format = pf;
                last_sent = None;
            }
            MSG_C2S_SET_ENCODINGS => {
                let mut hdr = [0u8; 3];
                if !read_exact_checking_shutdown(&mut stream, &mut hdr, shutdown)? {
                    return Ok(());
                }
                let count = u16::from_be_bytes([hdr[1], hdr[2]]);
                let mut enc = [0u8; 4];
                for _ in 0..count {
                    if !read_exact_checking_shutdown(&mut stream, &mut enc, shutdown)? {
                        return Ok(());
                    }
                }
            }
            MSG_C2S_FRAMEBUFFER_UPDATE_REQUEST => {
                let mut buf = [0u8; 9];
                if !read_exact_checking_shutdown(&mut stream, &mut buf, shutdown)? {
                    return Ok(());
                }
                let incremental = buf[0] != 0;
                let rect = Rect {
                    x: u16::from_be_bytes([buf[1], buf[2]]),
                    y: u16::from_be_bytes([buf[3], buf[4]]),
                    width: u16::from_be_bytes([buf[5], buf[6]]),
                    height: u16::from_be_bytes([buf[7], buf[8]]),
                };
                if incremental {
                    if send_frame_if_changed(
                        &mut stream,
                        &*source,
                        rect,
                        &pixel_format,
                        &mut last_sent,
                    )? {
                        pending_incremental = None;
                    } else {
                        pending_incremental = Some(rect);
                    }
                } else {
                    pending_incremental = None;
                    send_frame_now(
                        &mut stream,
                        source.latest_frame().as_ref(),
                        rect,
                        &pixel_format,
                        &mut last_sent,
                    )?;
                }
            }
            MSG_C2S_KEY_EVENT => {
                let mut buf = [0u8; 7];
                if !read_exact_checking_shutdown(&mut stream, &mut buf, shutdown)? {
                    return Ok(());
                }
                let down = buf[0] != 0;
                let keysym = u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]);
                source.on_key_event(keysym, down);
            }
            MSG_C2S_POINTER_EVENT => {
                let mut buf = [0u8; 5];
                if !read_exact_checking_shutdown(&mut stream, &mut buf, shutdown)? {
                    return Ok(());
                }
                let button_mask = buf[0];
                let x = u16::from_be_bytes([buf[1], buf[2]]);
                let y = u16::from_be_bytes([buf[3], buf[4]]);
                source.on_pointer_event(x, y, button_mask);
            }
            MSG_C2S_CLIENT_CUT_TEXT => {
                let mut hdr = [0u8; 7];
                if !read_exact_checking_shutdown(&mut stream, &mut hdr, shutdown)? {
                    return Ok(());
                }
                let len = u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]) as usize;
                if len > MAX_CUT_TEXT_LEN {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("ClientCutText length {len} exceeds limit"),
                    ));
                }
                let mut data = vec![0u8; len];
                if !read_exact_checking_shutdown(&mut stream, &mut data, shutdown)? {
                    return Ok(());
                }
                // RFC 6143 §7.5.6 specifies ISO 8859-1, mapping bytes directly to Unicode scalars.
                let text: String = data.iter().map(|&b| char::from(b)).collect();
                source.on_clipboard(&text);
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported RFB client message type: {other}"),
                ));
            }
        }
    }
    Ok(())
}

fn is_timeout(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn read_exact_checking_shutdown(
    stream: &mut TcpStream,
    buf: &mut [u8],
    shutdown: &AtomicBool,
) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        if shutdown.load(Ordering::Acquire) {
            return Ok(false);
        }
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "client closed connection",
                ));
            }
            Ok(n) => filled += n,
            Err(err) if is_timeout(&err) => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

fn write_security_failure(stream: &mut TcpStream, reason: &str) -> io::Result<()> {
    let bytes = reason.as_bytes();
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    stream.write_all(&SECURITY_RESULT_FAILED.to_be_bytes())?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(&bytes[..len as usize])?;
    stream.flush()
}

fn write_server_init(
    stream: &mut TcpStream,
    width: u16,
    height: u16,
    pixel_format: &PixelFormat,
    name: &str,
) -> io::Result<()> {
    let name_bytes = name.as_bytes();
    let name_len = u32::try_from(name_bytes.len()).unwrap_or(u32::MAX);
    let mut pf_bytes = [0u8; 16];
    pixel_format.write_bytes(&mut pf_bytes);

    stream.write_all(&width.to_be_bytes())?;
    stream.write_all(&height.to_be_bytes())?;
    stream.write_all(&pf_bytes)?;
    stream.write_all(&name_len.to_be_bytes())?;
    stream.write_all(&name_bytes[..name_len as usize])?;
    stream.flush()
}

fn send_frame_if_changed(
    stream: &mut TcpStream,
    source: &dyn FramebufferSource,
    rect: Rect,
    pf: &PixelFormat,
    last_sent: &mut Option<(u16, u16, u64)>,
) -> io::Result<bool> {
    let Some(frame) = source.latest_frame() else {
        return Ok(false);
    };
    if !frame.is_valid() {
        return Ok(false);
    }
    let sig = frame.signature();
    if *last_sent == Some(sig) {
        return Ok(false);
    }
    write_framebuffer_update(stream, &frame, rect, pf)?;
    *last_sent = Some(sig);
    Ok(true)
}

fn send_frame_now(
    stream: &mut TcpStream,
    frame: Option<&Frame>,
    rect: Rect,
    pf: &PixelFormat,
    last_sent: &mut Option<(u16, u16, u64)>,
) -> io::Result<()> {
    let Some(frame) = frame.filter(|f| f.is_valid()) else {
        stream.write_all(&[MSG_S2C_FRAMEBUFFER_UPDATE, 0, 0, 0])?;
        return stream.flush();
    };
    write_framebuffer_update(stream, frame, rect, pf)?;
    *last_sent = Some(frame.signature());
    Ok(())
}

fn clamp_rect(rect: Rect, frame_w: u16, frame_h: u16) -> Rect {
    let x = rect.x.min(frame_w);
    let y = rect.y.min(frame_h);
    let width = rect.width.min(frame_w.saturating_sub(x));
    let height = rect.height.min(frame_h.saturating_sub(y));
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn write_framebuffer_update(
    stream: &mut TcpStream,
    frame: &Frame,
    requested: Rect,
    pf: &PixelFormat,
) -> io::Result<()> {
    let rect = clamp_rect(requested, frame.width, frame.height);
    if rect.width == 0 || rect.height == 0 {
        stream.write_all(&[MSG_S2C_FRAMEBUFFER_UPDATE, 0, 0, 0])?;
        return stream.flush();
    }

    let mut header = [0u8; 16];
    header[0] = MSG_S2C_FRAMEBUFFER_UPDATE;
    header[1] = 0;
    header[2..4].copy_from_slice(&1u16.to_be_bytes());
    header[4..6].copy_from_slice(&rect.x.to_be_bytes());
    header[6..8].copy_from_slice(&rect.y.to_be_bytes());
    header[8..10].copy_from_slice(&rect.width.to_be_bytes());
    header[10..12].copy_from_slice(&rect.height.to_be_bytes());
    header[12..16].copy_from_slice(&ENCODING_RAW.to_be_bytes());

    let encoded = encode_raw_rect(frame, rect, pf);
    stream.write_all(&header)?;
    stream.write_all(&encoded)?;
    stream.flush()
}

fn encode_raw_rect(frame: &Frame, rect: Rect, pf: &PixelFormat) -> Vec<u8> {
    let bpp = pf.bytes_per_pixel();
    let stride = usize::from(frame.width) * 4;
    let rw = usize::from(rect.width);
    let rh = usize::from(rect.height);
    let rx = usize::from(rect.x);
    let ry = usize::from(rect.y);
    let mut out = Vec::with_capacity(rw * rh * bpp);

    let verbatim_copy = (*pf == PixelFormat::RGBA8888_LE && frame.format == FrameFormat::Rgba)
        || (*pf == PixelFormat::BGRX8888_LE && frame.format == FrameFormat::Bgra);

    if verbatim_copy {
        for row in ry..(ry + rh) {
            let start = row * stride + rx * 4;
            let end = start + rw * 4;
            out.extend_from_slice(&frame.data[start..end]);
        }
        return out;
    }

    for row in ry..(ry + rh) {
        let row_start = row * stride + rx * 4;
        for col in 0..rw {
            let px = &frame.data[row_start + col * 4..row_start + col * 4 + 4];
            let (r, g, b) = match frame.format {
                FrameFormat::Rgba | FrameFormat::Rgbx => (px[0], px[1], px[2]),
                FrameFormat::Bgra => (px[2], px[1], px[0]),
            };
            let rv = scale_channel(r, pf.red_max);
            let gv = scale_channel(g, pf.green_max);
            let bv = scale_channel(b, pf.blue_max);
            let packed = shift_or(rv, pf.red_shift)
                | shift_or(gv, pf.green_shift)
                | shift_or(bv, pf.blue_shift);

            match pf.bits_per_pixel {
                32 => {
                    if pf.big_endian {
                        out.extend_from_slice(&packed.to_be_bytes());
                    } else {
                        out.extend_from_slice(&packed.to_le_bytes());
                    }
                }
                16 => {
                    let v = packed as u16;
                    if pf.big_endian {
                        out.extend_from_slice(&v.to_be_bytes());
                    } else {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
                8 => out.push(packed as u8),
                _ => unreachable!("pixel format validated on receipt"),
            }
        }
    }
    out
}

fn scale_channel(value: u8, max: u16) -> u32 {
    if max == 0 {
        0
    } else if max == 255 {
        u32::from(value)
    } else {
        (u32::from(value) * u32::from(max) + 127) / 255
    }
}

fn shift_or(value: u32, shift: u8) -> u32 {
    if shift < 32 {
        value << shift
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct TestSource {
        frame: Mutex<Option<Frame>>,
        keys: Mutex<Vec<(u32, bool)>>,
        pointers: Mutex<Vec<(u16, u16, u8)>>,
        clipboard: Mutex<Vec<String>>,
    }

    impl FramebufferSource for TestSource {
        fn latest_frame(&self) -> Option<Frame> {
            self.frame.lock().unwrap().clone()
        }

        fn on_key_event(&self, keysym: u32, down: bool) {
            self.keys.lock().unwrap().push((keysym, down));
        }

        fn on_pointer_event(&self, x: u16, y: u16, button_mask: u8) {
            self.pointers.lock().unwrap().push((x, y, button_mask));
        }

        fn on_clipboard(&self, text: &str) {
            self.clipboard.lock().unwrap().push(text.to_string());
        }
    }

    struct ClientInitInfo {
        width: u16,
        height: u16,
        pixel_format: PixelFormat,
        name: String,
    }

    fn connect_rfb(addr: SocketAddr, shared: u8) -> (TcpStream, ClientInitInfo) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(2))).unwrap();

        let mut ver = [0u8; 12];
        s.read_exact(&mut ver).unwrap();
        assert_eq!(&ver, b"RFB 003.008\n");
        s.write_all(b"RFB 003.008\n").unwrap();

        let mut sec_count = [0u8; 1];
        s.read_exact(&mut sec_count).unwrap();
        assert_eq!(sec_count[0], 1);
        let mut sec_types = [0u8; 1];
        s.read_exact(&mut sec_types).unwrap();
        assert_eq!(sec_types[0], SECURITY_TYPE_NONE);
        s.write_all(&[SECURITY_TYPE_NONE]).unwrap();

        let mut sec_result = [0u8; 4];
        s.read_exact(&mut sec_result).unwrap();
        assert_eq!(u32::from_be_bytes(sec_result), SECURITY_RESULT_OK);

        s.write_all(&[shared]).unwrap();

        let mut hdr = [0u8; 24];
        s.read_exact(&mut hdr).unwrap();
        let width = u16::from_be_bytes([hdr[0], hdr[1]]);
        let height = u16::from_be_bytes([hdr[2], hdr[3]]);
        let pf = PixelFormat::from_bytes(hdr[4..20].try_into().unwrap());
        let name_len = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]) as usize;
        let mut name_bytes = vec![0u8; name_len];
        s.read_exact(&mut name_bytes).unwrap();
        let name = String::from_utf8(name_bytes).unwrap();

        (
            s,
            ClientInitInfo {
                width,
                height,
                pixel_format: pf,
                name,
            },
        )
    }

    fn send_update_request(s: &mut TcpStream, incremental: bool, x: u16, y: u16, w: u16, h: u16) {
        let mut msg = [0u8; 10];
        msg[0] = MSG_C2S_FRAMEBUFFER_UPDATE_REQUEST;
        msg[1] = u8::from(incremental);
        msg[2..4].copy_from_slice(&x.to_be_bytes());
        msg[4..6].copy_from_slice(&y.to_be_bytes());
        msg[6..8].copy_from_slice(&w.to_be_bytes());
        msg[8..10].copy_from_slice(&h.to_be_bytes());
        s.write_all(&msg).unwrap();
    }

    fn read_update_single_rect(
        s: &mut TcpStream,
        bpp: usize,
    ) -> (u16, u16, u16, u16, i32, Vec<u8>) {
        let mut hdr = [0u8; 16];
        s.read_exact(&mut hdr).unwrap();
        assert_eq!(hdr[0], MSG_S2C_FRAMEBUFFER_UPDATE);
        assert_eq!(u16::from_be_bytes([hdr[2], hdr[3]]), 1);
        let x = u16::from_be_bytes([hdr[4], hdr[5]]);
        let y = u16::from_be_bytes([hdr[6], hdr[7]]);
        let w = u16::from_be_bytes([hdr[8], hdr[9]]);
        let h = u16::from_be_bytes([hdr[10], hdr[11]]);
        let enc = i32::from_be_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
        let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * bpp];
        s.read_exact(&mut pixels).unwrap();
        (x, y, w, h, enc, pixels)
    }

    fn send_set_pixel_format(s: &mut TcpStream, pf: PixelFormat) {
        let mut msg = [0u8; 20];
        msg[0] = MSG_C2S_SET_PIXEL_FORMAT;
        let mut pf_bytes = [0u8; 16];
        pf.write_bytes(&mut pf_bytes);
        msg[4..20].copy_from_slice(&pf_bytes);
        s.write_all(&msg).unwrap();
    }

    fn make_2x2_rgba() -> Frame {
        Frame::rgba(
            2,
            2,
            vec![
                0x11, 0x22, 0x33, 0xff, // (0,0)
                0x44, 0x55, 0x66, 0xee, // (1,0)
                0x77, 0x88, 0x99, 0xdd, // (0,1)
                0xaa, 0xbb, 0xcc, 0xcc, // (1,1)
            ],
        )
    }

    #[test]
    fn handshake_and_server_init() {
        let source = Arc::new(TestSource::default());
        *source.frame.lock().unwrap() = Some(make_2x2_rgba());
        let mut server = Server::bind("127.0.0.1:0", source, "origami-test").unwrap();

        let (_client, init) = connect_rfb(server.local_addr(), 1);
        assert_eq!(init.width, 2);
        assert_eq!(init.height, 2);
        assert_eq!(init.pixel_format, PixelFormat::RGBA8888_LE);
        assert_eq!(init.name, "origami-test");

        server.shutdown();
    }

    #[test]
    fn rejects_unsupported_security_type() {
        let source = Arc::new(TestSource::default());
        let mut server = Server::bind("127.0.0.1:0", source, "sec-test").unwrap();

        let mut s = TcpStream::connect(server.local_addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut ver = [0u8; 12];
        s.read_exact(&mut ver).unwrap();
        s.write_all(b"RFB 003.008\n").unwrap();
        let mut offered = [0u8; 2];
        s.read_exact(&mut offered).unwrap();
        assert_eq!(offered, [1, SECURITY_TYPE_NONE]);
        s.write_all(&[2]).unwrap(); // VNC Auth (unsupported)

        let mut result = [0u8; 4];
        s.read_exact(&mut result).unwrap();
        assert_eq!(u32::from_be_bytes(result), SECURITY_RESULT_FAILED);
        let mut reason_len = [0u8; 4];
        s.read_exact(&mut reason_len).unwrap();
        let mut reason = vec![0u8; u32::from_be_bytes(reason_len) as usize];
        s.read_exact(&mut reason).unwrap();
        assert!(!reason.is_empty());

        server.shutdown();
    }

    #[test]
    fn raw_framebuffer_update_and_clamping() {
        let frame = make_2x2_rgba();
        let source = Arc::new(TestSource::default());
        *source.frame.lock().unwrap() = Some(frame.clone());
        let mut server = Server::bind("127.0.0.1:0", source, "fb-test").unwrap();

        let (mut s, _init) = connect_rfb(server.local_addr(), 1);
        send_update_request(&mut s, false, 0, 0, 10, 10);
        let (x, y, w, h, enc, pixels) = read_update_single_rect(&mut s, 4);
        assert_eq!((x, y, w, h, enc), (0, 0, 2, 2, ENCODING_RAW));
        assert_eq!(pixels, frame.data);

        // Sub-rectangle clamped on the right/bottom edges.
        send_update_request(&mut s, false, 1, 1, 5, 5);
        let (x, y, w, h, enc, pixels) = read_update_single_rect(&mut s, 4);
        assert_eq!((x, y, w, h, enc), (1, 1, 1, 1, ENCODING_RAW));
        assert_eq!(pixels, vec![0xaa, 0xbb, 0xcc, 0xcc]);

        server.shutdown();
    }

    #[test]
    fn key_pointer_and_clipboard_events() {
        let source = Arc::new(TestSource::default());
        let mut server = Server::bind(
            "127.0.0.1:0",
            Arc::clone(&source) as Arc<dyn FramebufferSource>,
            "input-test",
        )
        .unwrap();

        let (mut s, _init) = connect_rfb(server.local_addr(), 1);

        // KeyEvent down + up for 'A' (0x0041).
        s.write_all(&[MSG_C2S_KEY_EVENT, 1, 0, 0, 0, 0, 0, 0x41])
            .unwrap();
        s.write_all(&[MSG_C2S_KEY_EVENT, 0, 0, 0, 0, 0, 0, 0x41])
            .unwrap();
        // PointerEvent mask=0x05 at (320, 240).
        s.write_all(&[MSG_C2S_POINTER_EVENT, 0x05, 0x01, 0x40, 0x00, 0xf0])
            .unwrap();
        // ClientCutText: "hi\xe9" (ISO 8859-1 -> "hié").
        s.write_all(&[
            MSG_C2S_CLIENT_CUT_TEXT,
            0,
            0,
            0,
            0,
            0,
            0,
            3,
            b'h',
            b'i',
            0xe9,
        ])
        .unwrap();
        // Follow with SetEncodings + update request to synchronize server processing.
        s.write_all(&[MSG_C2S_SET_ENCODINGS, 0, 0, 1, 0, 0, 0, 0])
            .unwrap();
        send_update_request(&mut s, false, 0, 0, 0, 0);
        let mut empty_update = [0u8; 4];
        s.read_exact(&mut empty_update).unwrap();
        assert_eq!(empty_update, [MSG_S2C_FRAMEBUFFER_UPDATE, 0, 0, 0]);

        assert_eq!(
            *source.keys.lock().unwrap(),
            vec![(0x41, true), (0x41, false)]
        );
        assert_eq!(*source.pointers.lock().unwrap(), vec![(320, 240, 0x05)]);
        assert_eq!(*source.clipboard.lock().unwrap(), vec!["hié".to_string()]);

        server.shutdown();
    }

    #[test]
    fn set_pixel_format_conversions() {
        let frame = Frame::rgba(2, 1, vec![255, 0, 128, 255, 0, 255, 0, 255]);
        let source = Arc::new(TestSource::default());
        *source.frame.lock().unwrap() = Some(frame);
        let mut server = Server::bind("127.0.0.1:0", source, "fmt-test").unwrap();
        let (mut s, _init) = connect_rfb(server.local_addr(), 1);

        // BGRX8888 little-endian swap.
        send_set_pixel_format(&mut s, PixelFormat::BGRX8888_LE);
        send_update_request(&mut s, false, 0, 0, 2, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 4);
        assert_eq!(px, vec![128, 0, 255, 0, 0, 255, 0, 0]);

        // 32-bit big-endian with custom shifts (0xRRGGBB00).
        let custom_be = PixelFormat {
            bits_per_pixel: 32,
            depth: 24,
            big_endian: true,
            true_color: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 24,
            green_shift: 16,
            blue_shift: 8,
        };
        send_set_pixel_format(&mut s, custom_be);
        send_update_request(&mut s, false, 0, 0, 2, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 4);
        assert_eq!(px, vec![255, 0, 128, 0, 0, 255, 0, 0]);

        // 16-bit RGB565 little-endian.
        let rgb565 = PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            big_endian: false,
            true_color: true,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
        };
        send_set_pixel_format(&mut s, rgb565);
        send_update_request(&mut s, false, 0, 0, 2, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 2);
        let p0 = (31u16 << 11) | 16u16; // r=255->31, g=0->0, b=128->16
        let p1 = 63u16 << 5; // r=0, g=255->63, b=0
        let mut expected = Vec::new();
        expected.extend_from_slice(&p0.to_le_bytes());
        expected.extend_from_slice(&p1.to_le_bytes());
        assert_eq!(px, expected);

        // 8-bit RGB332.
        let rgb332 = PixelFormat {
            bits_per_pixel: 8,
            depth: 8,
            big_endian: false,
            true_color: true,
            red_max: 7,
            green_max: 7,
            blue_max: 3,
            red_shift: 5,
            green_shift: 2,
            blue_shift: 0,
        };
        send_set_pixel_format(&mut s, rgb332);
        send_update_request(&mut s, false, 0, 0, 2, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 1);
        // p0: r=7<<5 | g=0<<2 | b=2 (128*3+127)/255 = 2 -> 0xe2
        // p1: r=0 | g=7<<2 | b=0 -> 0x1c
        assert_eq!(px, vec![0xe2, 0x1c]);

        server.shutdown();
    }

    #[test]
    fn incremental_update_waits_for_frame_change() {
        let source = Arc::new(TestSource::default());
        let first = Frame::rgba(1, 1, vec![10, 20, 30, 255]);
        let second = Frame::rgba(1, 1, vec![40, 50, 60, 255]);
        *source.frame.lock().unwrap() = Some(first.clone());
        let mut server = Server::bind(
            "127.0.0.1:0",
            Arc::clone(&source) as Arc<dyn FramebufferSource>,
            "inc-test",
        )
        .unwrap();

        let (mut s, _init) = connect_rfb(server.local_addr(), 1);
        send_update_request(&mut s, false, 0, 0, 1, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 4);
        assert_eq!(px, first.data);

        // Request incremental before updating the frame; client thread delivers once it changes.
        send_update_request(&mut s, true, 0, 0, 1, 1);
        thread::sleep(Duration::from_millis(20));
        *source.frame.lock().unwrap() = Some(second.clone());

        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 4);
        assert_eq!(px, second.data);

        server.shutdown();
    }

    #[test]
    fn bgra_frame_conversion_and_verbatim_copy() {
        let frame = Frame::bgra(2, 1, vec![0x33, 0x22, 0x11, 0xff, 0x66, 0x55, 0x44, 0xee]);
        let source = Arc::new(TestSource::default());
        *source.frame.lock().unwrap() = Some(frame.clone());
        let mut server = Server::bind("127.0.0.1:0", source, "bgra-test").unwrap();
        let (mut s, _init) = connect_rfb(server.local_addr(), 1);

        // Default server format is RGBA8888_LE, so BGRA input swaps R and B.
        send_update_request(&mut s, false, 0, 0, 2, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 4);
        assert_eq!(px, vec![0x11, 0x22, 0x33, 0, 0x44, 0x55, 0x66, 0]);

        // Matching BGRX8888_LE copies BGRA bytes verbatim.
        send_set_pixel_format(&mut s, PixelFormat::BGRX8888_LE);
        send_update_request(&mut s, false, 0, 0, 2, 1);
        let (_, _, _, _, _, px) = read_update_single_rect(&mut s, 4);
        assert_eq!(px, frame.data);

        server.shutdown();
    }

    #[test]
    fn shutdown_stops_accept_and_client_threads() {
        let source = Arc::new(TestSource::default());
        *source.frame.lock().unwrap() = Some(make_2x2_rgba());
        let mut server = Server::bind("127.0.0.1:0", source, "shutdown-test").unwrap();
        let addr = server.local_addr();

        // Keep an idle client open to verify shutdown joins it without hanging.
        let mut client = connect_rfb(addr, 1).0;
        server.shutdown();
        server.shutdown(); // idempotent

        // Wait briefly for socket teardown and verify new connections are refused.
        assert!(TcpStream::connect(addr).is_err());
        let mut buf = [0u8; 1];
        assert!(matches!(client.read(&mut buf), Ok(0) | Err(_)));
    }
}
