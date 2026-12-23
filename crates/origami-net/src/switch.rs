//! The switch: two listening sockets for QEMU's stream netdevs and the
//! rule that moves frames between them and the stack.

use std::io::{self, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
#[cfg(windows)]
use std::time::Duration;

use origami_nfs::Server;

use crate::frame::{frames, push_frame, route, Framer, Route};
use crate::hub::{mac_at, Hub, Joined};
use crate::pcap::{Capture, Subscription};
use crate::stack::{Stack, StackConfig};
use crate::transport::{self, Bind, Conn, Endpoint, Listener};

/// Configures [`Switch::start`].
#[derive(Clone, Debug)]
pub struct SwitchConfig {
    pub stack: StackConfig,
    /// Where QEMU's guest NIC (A) connects. Port 0 takes any free port.
    pub guest: SocketAddr,
    /// Where QEMU's hub port on the machine's network (B) connects.
    pub network: SocketAddr,
    /// Listen on Unix sockets made in this directory instead of on
    /// loopback ports, for any side whose address is left at port 0. The
    /// switch removes the directory when it stops.
    pub socket_dir: Option<PathBuf>,
    /// Listen for the guest on a Unix socket made at this path.
    pub guest_path: Option<PathBuf>,
    /// Carry several guests at once. Otherwise each new guest connection
    /// replaces the last.
    pub shared: bool,
    /// Optional path to write classic libpcap captures of forwarded frames.
    pub pcap_file: Option<PathBuf>,
}

impl SwitchConfig {
    pub fn new(stack: StackConfig) -> SwitchConfig {
        let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        SwitchConfig {
            stack,
            guest: any,
            network: any,
            socket_dir: None,
            guest_path: None,
            shared: false,
            pcap_file: None,
        }
    }

    fn bind(&self, addr: SocketAddr, name: &str) -> Bind {
        match &self.socket_dir {
            Some(dir) if addr.port() == 0 => Bind::Unix(dir.join(name)),
            _ => Bind::Tcp(addr),
        }
    }
}

/// One QEMU connection, replaced when QEMU reconnects.
#[derive(Default)]
struct Slot(Mutex<SlotState>);

#[derive(Default)]
struct SlotState {
    connection: Option<SlotConnection>,
    /// Set by `close`: a connection accepted just before the switch stopped
    /// must not be installed after it, or nothing would wake its reader.
    closed: bool,
}

struct SlotConnection {
    writer: Arc<Mutex<Conn>>,
    shutdown: Conn,
}

impl Slot {
    /// Sends frames already carrying their lengths, in one write.
    fn send_framed(&self, framed: &[u8]) {
        if framed.is_empty() {
            return;
        }
        let writer = self
            .0
            .lock()
            .unwrap()
            .connection
            .as_ref()
            .map(|c| c.writer.clone());
        if let Some(writer) = writer {
            let failed = writer.lock().unwrap().write_all(framed).is_err();
            if failed {
                let mut slot = self.0.lock().unwrap();
                if slot
                    .connection
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(&current.writer, &writer))
                {
                    if let Some(old) = slot.connection.take() {
                        let _ = old.shutdown.shutdown(Shutdown::Both);
                    }
                }
            }
        }
    }

    fn replace(&self, s: Conn) {
        let Ok(shutdown) = s.try_clone() else {
            let _ = s.shutdown(Shutdown::Both);
            return;
        };
        let connection = SlotConnection {
            writer: Arc::new(Mutex::new(s)),
            shutdown,
        };
        let mut slot = self.0.lock().unwrap();
        if slot.closed {
            let _ = connection.shutdown.shutdown(Shutdown::Both);
            return;
        }
        if let Some(old) = slot.connection.replace(connection) {
            let _ = old.shutdown.shutdown(Shutdown::Both);
        }
    }

    #[cfg(test)]
    fn is_connected(&self) -> bool {
        self.0.lock().unwrap().connection.is_some()
    }

    /// Drops the connection and refuses any later one.
    fn close(&self) {
        let mut slot = self.0.lock().unwrap();
        slot.closed = true;
        if let Some(connection) = slot.connection.take() {
            let _ = connection.shutdown.shutdown(Shutdown::Both);
        }
    }
}

struct Shared {
    stack: Mutex<Option<Stack>>,
    guest: Slot,
    /// Holds the guests instead of `guest` on a shared network.
    hub: Option<Hub>,
    network: Slot,
    cfg: StackConfig,
    /// The stack's address and its aliases.
    ips: Vec<Ipv4Addr>,
    capture: Capture,
}

/// Cloneable handle for subscribing to live pcap frames from a [`Switch`].
#[derive(Clone)]
pub struct PcapHandle(Arc<Shared>);

impl PcapHandle {
    pub fn subscribe(&self) -> Subscription {
        self.0.capture.subscribe()
    }
}

/// A running switch and stack. Dropping it stops both.
pub struct Switch {
    shared: Arc<Shared>,
    guest_endpoint: Endpoint,
    network_endpoint: Endpoint,
    socket_dir: Option<PathBuf>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Switch {
    pub fn start(cfg: SwitchConfig, server: Option<Arc<Server>>) -> io::Result<Switch> {
        let guest_l = Listener::bind(&match &cfg.guest_path {
            Some(path) => Bind::Unix(path.clone()),
            None => cfg.bind(cfg.guest, "guest.sock"),
        })?;
        let network_l = Listener::bind(&cfg.bind(cfg.network, "net.sock"))?;
        let guest_endpoint = guest_l.endpoint()?;
        let network_endpoint = network_l.endpoint()?;
        let capture = Capture::new();
        if let Some(path) = cfg.pcap_file.as_deref() {
            capture.set_file(Some(path))?;
        }
        let shared = Arc::new(Shared {
            stack: Mutex::new(None),
            guest: Slot::default(),
            hub: cfg.shared.then(Hub::default),
            network: Slot::default(),
            cfg: cfg.stack.clone(),
            ips: std::iter::once(cfg.stack.ip)
                .chain(cfg.stack.aliases.iter().copied())
                .collect(),
            capture,
        });
        let out = shared.clone();
        let stack = Stack::start(cfg.stack, server, move |f| {
            out.capture.capture_frame(&f);
            if let Some(hub) = &out.hub {
                return hub.forward(None, &f);
            }
            let mut framed = Vec::with_capacity(4 + f.len());
            push_frame(&mut framed, &f);
            out.guest.send_framed(&framed)
        });
        *shared.stack.lock().unwrap() = Some(stack);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let threads = vec![
            spawn_accept(shared.clone(), guest_l, true, stop.clone()),
            spawn_accept(shared.clone(), network_l, false, stop.clone()),
        ];
        Ok(Switch {
            shared,
            guest_endpoint,
            network_endpoint,
            socket_dir: cfg.socket_dir,
            stop,
            threads,
        })
    }

    /// Where the guest NIC's stream netdev connects, for a switch
    /// listening on loopback TCP.
    ///
    /// # Panics
    ///
    /// If the switch listens on a Unix socket; see
    /// [`Switch::guest_endpoint`].
    pub fn guest_addr(&self) -> SocketAddr {
        match &self.guest_endpoint {
            Endpoint::Tcp(a) => *a,
            Endpoint::Unix(_) => panic!("the guest side listens on a Unix socket"),
        }
    }

    /// Where the machine's network joins, for a switch listening on
    /// loopback TCP.
    ///
    /// # Panics
    ///
    /// If the switch listens on a Unix socket; see
    /// [`Switch::network_endpoint`].
    pub fn network_addr(&self) -> SocketAddr {
        match &self.network_endpoint {
            Endpoint::Tcp(a) => *a,
            Endpoint::Unix(_) => panic!("the network side listens on a Unix socket"),
        }
    }

    /// Where the guest NIC's stream netdev connects.
    pub fn guest_endpoint(&self) -> &Endpoint {
        &self.guest_endpoint
    }

    /// Where the machine's network joins.
    pub fn network_endpoint(&self) -> &Endpoint {
        &self.network_endpoint
    }

    /// Enables classic libpcap capture to `path`, or flushes and closes it.
    pub fn set_pcap_file(&self, path: Option<&Path>) -> io::Result<()> {
        self.shared.capture.set_file(path)
    }

    /// Subscribes to a live classic libpcap byte stream of forwarded frames.
    pub fn subscribe_pcap(&self) -> Subscription {
        self.shared.capture.subscribe()
    }

    /// Returns a cloneable handle for subscribing to live pcap frames.
    pub fn pcap_handle(&self) -> PcapHandle {
        PcapHandle(self.shared.clone())
    }

    pub fn stop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.shared.guest.close();
        if let Some(hub) = &self.shared.hub {
            hub.close();
        }
        self.shared.network.close();
        // Wake the accept loops.
        self.guest_endpoint.poke();
        self.network_endpoint.poke();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        self.shared.stack.lock().unwrap().take();
        self.shared.capture.close();
        if let Some(dir) = self.socket_dir.take() {
            transport::remove_dir(&dir);
        }
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How often an idle reader looks at whether it should stop.
#[cfg(windows)]
const READ_POLL: Duration = Duration::from_millis(250);

/// Waits until a read would not block, or false once the reader should stop.
/// Windows' `shutdown` does not wake a read, and a receive timeout can lose data.
#[cfg(windows)]
fn wait_for_data(
    conn: &Conn,
    stop: &std::sync::atomic::AtomicBool,
    current: &AtomicU64,
    id: u64,
) -> bool {
    loop {
        match conn.wait_readable(READ_POLL) {
            Ok(true) => return true,
            Ok(false) => {
                if stop.load(Ordering::Relaxed) || current.load(Ordering::SeqCst) != id {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
}

/// Elsewhere `shutdown` wakes a blocked read, so reads just block.
#[cfg(not(windows))]
fn wait_for_data(
    _conn: &Conn,
    _stop: &std::sync::atomic::AtomicBool,
    _current: &AtomicU64,
    _id: u64,
) -> bool {
    true
}

fn spawn_accept(
    shared: Arc<Shared>,
    listener: Listener,
    guest: bool,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        // A superseded reader may be blocked writing to a stalled peer, so
        // join readers when the switch stops, not before the next connection.
        let mut readers: Vec<JoinHandle<()>> = Vec::new();
        let current = Arc::new(AtomicU64::new(0));
        loop {
            let conn = listener.accept();
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let Ok(conn) = conn else { continue };
            let Ok(mut read_half) = conn.try_clone() else {
                continue;
            };
            let slot = if guest {
                &shared.guest
            } else {
                &shared.network
            };
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            readers.retain(|r| !r.is_finished());
            let hub = shared.hub.as_ref().filter(|_| guest);
            let (id, current) = match hub {
                Some(hub) => {
                    let Some(Joined { id, live, writer }) = hub.join(conn) else {
                        continue;
                    };
                    readers.push(writer);
                    (id, live)
                }
                None => {
                    let id = current.fetch_add(1, Ordering::SeqCst) + 1;
                    slot.replace(conn);
                    (id, current.clone())
                }
            };
            let shared = shared.clone();
            let stop = stop.clone();
            readers.push(thread::spawn(move || {
                let mut framer = Framer::new();
                let mut out = Vec::new();
                // Each read takes whatever QEMU has sent, many frames
                // during a transfer, and goes on with one write.
                while wait_for_data(&read_half, &stop, &current, id) {
                    let Ok(n) = framer.fill(&mut read_half) else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let Ok(whole) = framer.whole() else { break };
                    if current.load(Ordering::SeqCst) != id {
                        break;
                    }
                    if guest {
                        from_guest(&shared, id, whole, &mut out);
                    } else {
                        for frame in frames(whole) {
                            shared.capture.capture_frame(frame);
                        }
                        match &shared.hub {
                            Some(hub) => frames(whole).for_each(|f| hub.forward(None, f)),
                            None => shared.guest.send_framed(whole),
                        }
                    }
                    let len = whole.len();
                    framer.consume(len);
                }
                if let Some(hub) = shared.hub.as_ref().filter(|_| guest) {
                    hub.leave(id);
                }
            }));
        }
        for reader in readers {
            let _ = reader.join();
        }
    })
}

/// Sends on what the guest wrote: `whole` is whole frames with their
/// lengths, `out` a buffer to reuse. A frame for the network is copied once,
/// into the buffer; only one for the stack is allocated.
fn from_guest(shared: &Shared, id: u64, whole: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let mut to_stack = Vec::new();
    for frame in frames(whole) {
        shared.capture.capture_frame(frame);
        let r = route(frame, shared.cfg.mac, &shared.ips);
        if let Some(hub) = shared.hub.as_ref().filter(|_| frame.len() >= 14) {
            hub.learn(id, mac_at(frame, 6));
            if matches!(r, Route::Network | Route::Both) {
                hub.forward(Some(id), frame);
            }
        }
        if matches!(r, Route::Network | Route::Both) {
            push_frame(out, frame);
        }
        if matches!(r, Route::Stack | Route::Both) {
            to_stack.push(frame.to_vec());
        }
    }
    // The stack first: a network peer that has stopped reading blocks the
    // write below, and must not keep the stack from answering the guest.
    if !to_stack.is_empty() {
        if let Some(s) = shared.stack.lock().unwrap().as_ref() {
            for frame in to_stack {
                s.receive(frame);
            }
        }
    }
    shared.network.send_framed(out);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn switch_stops_with_stalled_peer_and_reconnecting_guest() {
        let root = tempfile::tempdir().unwrap();
        let sockets = root.path().join("switch");
        std::fs::create_dir(&sockets).unwrap();
        let mut cfg = SwitchConfig::new(StackConfig {
            mac: [8, 0, 0x69, 0, 0, 4],
            ip: Ipv4Addr::new(10, 98, 0, 4),
            prefix: 24,
            aliases: vec![],
            addressing: None,
        });
        cfg.socket_dir = Some(sockets);
        let switch = Switch::start(cfg, None).unwrap();
        let Endpoint::Unix(network) = switch.network_endpoint() else {
            panic!("network is not Unix")
        };
        let peer = UnixStream::connect(network).unwrap();
        let Endpoint::Unix(guest) = switch.guest_endpoint() else {
            panic!("guest is not Unix")
        };
        let guest_path = guest.clone();
        let mut guest = UnixStream::connect(&guest_path).unwrap();
        thread::sleep(Duration::from_millis(100));
        let writer = thread::spawn(move || {
            let mut frame = vec![0; 1514];
            frame[..6].copy_from_slice(&[0x52, 0x55, 0, 0, 0, 2]);
            frame[12..14].copy_from_slice(&[8, 0]);
            let mut packet = (frame.len() as u32).to_be_bytes().to_vec();
            packet.extend_from_slice(&frame);
            for _ in 0..10_000 {
                if guest.write_all(&packet).is_err() {
                    break;
                }
            }
        });
        thread::sleep(Duration::from_millis(100));
        let reconnects: Vec<_> = (0..8)
            .map(|_| UnixStream::connect(&guest_path).unwrap())
            .collect();
        let (done_tx, done_rx) = mpsc::channel();
        let shutdown = thread::spawn(move || {
            drop(switch);
            done_tx.send(()).unwrap();
        });
        let stopped = done_rx.recv_timeout(Duration::from_secs(3)).is_ok();
        drop(reconnects);
        drop(peer);
        writer.join().unwrap();
        shutdown.join().unwrap();
        assert!(stopped, "switch stop waited on a stalled peer");
    }

    #[test]
    fn reconnecting_guest_is_served_while_the_peer_is_stalled() {
        use std::io::Read;
        let root = tempfile::tempdir().unwrap();
        let sockets = root.path().join("switch");
        std::fs::create_dir(&sockets).unwrap();
        let mut cfg = SwitchConfig::new(StackConfig {
            mac: [8, 0, 0x69, 0, 0, 4],
            ip: Ipv4Addr::new(10, 98, 0, 4),
            prefix: 24,
            aliases: vec![],
            addressing: None,
        });
        cfg.socket_dir = Some(sockets);
        let switch = Switch::start(cfg, None).unwrap();
        let Endpoint::Unix(network) = switch.network_endpoint() else {
            panic!("network is not Unix")
        };
        // Connects and never reads.
        let peer = UnixStream::connect(network).unwrap();
        let Endpoint::Unix(guest_path) = switch.guest_endpoint().clone() else {
            panic!("guest is not Unix")
        };
        let mut first = UnixStream::connect(&guest_path).unwrap();
        thread::sleep(Duration::from_millis(100));
        let flood = thread::spawn(move || {
            let mut frame = vec![0; 1514];
            frame[..6].copy_from_slice(&[0x52, 0x55, 0, 0, 0, 2]);
            frame[12..14].copy_from_slice(&[8, 0]);
            let mut packet = (frame.len() as u32).to_be_bytes().to_vec();
            packet.extend_from_slice(&frame);
            for _ in 0..10_000 {
                if first.write_all(&packet).is_err() {
                    break;
                }
            }
        });
        thread::sleep(Duration::from_millis(300));
        let mut second = UnixStream::connect(&guest_path).unwrap();
        second
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut arp = vec![0xff; 6];
        arp.extend_from_slice(&[0x52, 0x55, 0, 0, 0, 3, 8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
        arp.extend_from_slice(&[0x52, 0x55, 0, 0, 0, 3, 10, 98, 0, 9]);
        arp.extend_from_slice(&[0; 6]);
        arp.extend_from_slice(&[10, 98, 0, 4]);
        let mut packet = (arp.len() as u32).to_be_bytes().to_vec();
        packet.extend_from_slice(&arp);
        second.write_all(&packet).unwrap();
        let mut len = [0; 4];
        let reply = second.read_exact(&mut len);
        drop(peer);
        drop(second);
        flood.join().unwrap();
        drop(switch);
        reply.expect("the reconnected guest got no ARP reply");
    }

    #[test]
    fn old_writer_failure_does_not_clear_replacement() {
        use std::io::Read;
        let (first, first_peer) = UnixStream::pair().unwrap();
        let slot = Arc::new(Slot::default());
        slot.replace(Conn::Unix(first));
        let writing = slot.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            started_tx.send(()).unwrap();
            writing.send_framed(&vec![0; 8 * 1024 * 1024]);
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        thread::sleep(Duration::from_millis(100));
        let (second, mut second_peer) = UnixStream::pair().unwrap();
        second_peer
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        slot.replace(Conn::Unix(second));
        writer.join().unwrap();
        slot.send_framed(b"new");
        let mut got = [0; 3];
        second_peer.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"new");
        drop(first_peer);
    }

    #[test]
    fn a_connection_replaced_in_after_close_is_shut() {
        use std::io::Read;
        let (ours, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let slot = Slot::default();
        slot.close();
        slot.replace(Conn::Unix(ours));
        let mut byte = [0; 1];
        assert_eq!(
            peer.read(&mut byte).unwrap(),
            0,
            "the late connection stayed open"
        );
    }

    #[test]
    fn close_interrupts_a_backpressured_writer() {
        let (sender, peer) = UnixStream::pair().unwrap();
        let slot = Arc::new(Slot::default());
        slot.replace(Conn::Unix(sender));
        let (started_tx, started_rx) = mpsc::channel();
        let writing = slot.clone();
        let writer = thread::spawn(move || {
            started_tx.send(()).unwrap();
            writing.send_framed(&vec![0; 8 * 1024 * 1024]);
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        thread::sleep(Duration::from_millis(100));
        let (closed_tx, closed_rx) = mpsc::channel();
        let closing = slot.clone();
        let closer = thread::spawn(move || {
            closing.close();
            closed_tx.send(()).unwrap();
        });
        let closed = closed_rx.recv_timeout(Duration::from_secs(2)).is_ok();
        drop(peer);
        writer.join().unwrap();
        closer.join().unwrap();
        assert!(closed, "slot close waited for the blocked writer");
    }
}

#[cfg(test)]
mod tcp_tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpStream;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn stopping_does_not_wait_for_a_peer_that_stays_connected() {
        let cfg = SwitchConfig::new(StackConfig {
            mac: [8, 0, 0x69, 0, 0, 4],
            ip: Ipv4Addr::new(10, 98, 0, 4),
            prefix: 24,
            aliases: vec![],
            addressing: None,
        });
        let switch = Switch::start(cfg, None).unwrap();
        let guest = TcpStream::connect(switch.guest_addr()).unwrap();
        let network = TcpStream::connect(switch.network_addr()).unwrap();
        // Let both accept threads install their connection and start reading.
        thread::sleep(Duration::from_millis(300));
        let (done_tx, done_rx) = mpsc::channel();
        let stopper = thread::spawn(move || {
            drop(switch);
            done_tx.send(()).unwrap();
        });
        let stopped = done_rx.recv_timeout(Duration::from_secs(10)).is_ok();
        drop((guest, network));
        stopper.join().unwrap();
        assert!(stopped, "the switch's stop waited on a connected peer");
    }

    fn numbered_frame(n: u32) -> Vec<u8> {
        let mut frame = vec![n as u8; 100];
        frame[..6].copy_from_slice(&[0x52, 0x55, 0, 0, 0, 2]);
        frame[12..14].copy_from_slice(&[0x88, 0xb5]);
        frame[14..18].copy_from_slice(&n.to_be_bytes());
        let mut packet = (frame.len() as u32).to_be_bytes().to_vec();
        packet.extend_from_slice(&frame);
        packet
    }

    /// Sends frames 0.. with an idle gap before each, then a burst.
    fn send_across_gaps(mut to: TcpStream, count: u32) {
        for n in 0..count {
            // Around the poll interval, so arrivals meet its expiry.
            let gap = if n < 24 { 238 + n as u64 } else { 0 };
            thread::sleep(Duration::from_millis(gap));
            to.write_all(&numbered_frame(n)).unwrap();
        }
    }

    fn expect_in_order(mut from: TcpStream, count: u32) {
        from.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        for n in 0..count {
            let mut packet = numbered_frame(n);
            from.read_exact(&mut packet)
                .unwrap_or_else(|e| panic!("frame {n}: {e}"));
            assert_eq!(
                packet,
                numbered_frame(n),
                "frame {n} arrived damaged or out of order"
            );
        }
    }

    #[test]
    fn frames_sent_across_idle_gaps_all_arrive_in_order() {
        let cfg = SwitchConfig::new(StackConfig {
            mac: [8, 0, 0x69, 0, 0, 4],
            ip: Ipv4Addr::new(10, 98, 0, 4),
            prefix: 24,
            aliases: vec![],
            addressing: None,
        });
        let switch = Switch::start(cfg, None).unwrap();
        let guest = TcpStream::connect(switch.guest_addr()).unwrap();
        let network = TcpStream::connect(switch.network_addr()).unwrap();
        // A frame sent before the connection is installed is dropped.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !(switch.shared.guest.is_connected() && switch.shared.network.is_connected()) {
            assert!(
                std::time::Instant::now() < deadline,
                "a connection was never installed"
            );
            thread::sleep(Duration::from_millis(5));
        }
        const COUNT: u32 = 224;
        let (guest_tx, network_tx) = (guest.try_clone().unwrap(), network.try_clone().unwrap());
        let senders = [
            thread::spawn(move || send_across_gaps(guest_tx, COUNT)),
            thread::spawn(move || send_across_gaps(network_tx, COUNT)),
        ];
        let receivers = [
            thread::spawn(move || expect_in_order(network, COUNT)),
            thread::spawn(move || expect_in_order(guest, COUNT)),
        ];
        for t in senders.into_iter().chain(receivers) {
            t.join().unwrap();
        }
        drop(switch);
    }
}
