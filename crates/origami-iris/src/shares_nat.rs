//! Connect the share switch's network side to Iris's NAT backend.

use iris::net::{GatewayConfig, Link};
use origami_machine::shares::Listen;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAX_FRAME: usize = 1518;

/// The switch's network side, over a Unix socket or loopback TCP.
enum Wire {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(UnixStream),
}

impl Wire {
    fn connect(endpoint: &Listen) -> io::Result<Self> {
        match endpoint {
            Listen::Tcp(port) => {
                let port = port.parse().map_err(io::Error::other)?;
                Ok(Self::Tcp(TcpStream::connect((Ipv4Addr::LOCALHOST, port))?))
            }
            #[cfg(unix)]
            Listen::Unix(path) => Ok(Self::Unix(UnixStream::connect(path)?)),
            #[cfg(not(unix))]
            Listen::Unix(_) => Err(io::Error::other("this host has no Unix sockets")),
        }
    }

    fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Tcp(s) => Self::Tcp(s.try_clone()?),
            #[cfg(unix)]
            Self::Unix(s) => Self::Unix(s.try_clone()?),
        })
    }

    fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.shutdown(how),
            #[cfg(unix)]
            Self::Unix(s) => s.shutdown(how),
        }
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(buf),
            #[cfg(unix)]
            Self::Unix(s) => s.read(buf),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(buf),
            #[cfg(unix)]
            Self::Unix(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            #[cfg(unix)]
            Self::Unix(s) => s.flush(),
        }
    }
}

pub(crate) struct NatPeer {
    stop: Arc<AtomicBool>,
    socket: Wire,
    threads: Vec<JoinHandle<()>>,
    nat: Arc<iris::net::Running>,
}

impl NatPeer {
    pub(crate) fn start(endpoint: &Listen, config: GatewayConfig) -> io::Result<Self> {
        let socket = Wire::connect(endpoint)?;
        let mut reader = socket.try_clone()?;
        let mut writer = socket.try_clone()?;
        let mut link = Link::with_gateway(config)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("share NAT is disabled"))?;
        let mut rings = link
            .take_rings()
            .ok_or_else(|| io::Error::other("share NAT rings are unavailable"))?;
        let nat = Arc::new(
            link.spawn("origami-share-nat")
                .ok_or_else(|| io::Error::other("share NAT failed to start"))?,
        );
        let stop = Arc::new(AtomicBool::new(false));
        let read_stop = stop.clone();
        let read_nat = nat.clone();
        let read = thread::Builder::new()
            .name("origami-share-rx".into())
            .spawn(move || {
                while !read_stop.load(Ordering::Acquire) {
                    let mut header = [0u8; 4];
                    if reader.read_exact(&mut header).is_err() {
                        break;
                    }
                    let len = u32::from_be_bytes(header) as usize;
                    if !(14..=MAX_FRAME).contains(&len) {
                        break;
                    }
                    let mut frame = vec![0; len];
                    if reader.read_exact(&mut frame).is_err() {
                        break;
                    }
                    loop {
                        match rings.to_net.push(frame) {
                            Ok(()) => {
                                rings.tx_wake.notify();
                                break;
                            }
                            Err(rtrb::PushError::Full(value)) => {
                                frame = value;
                                if read_stop.load(Ordering::Acquire) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(1));
                            }
                        }
                    }
                }
                read_stop.store(true, Ordering::Release);
                let _ = reader.shutdown(Shutdown::Both);
                read_nat.stop();
            })?;
        let write_stop = stop.clone();
        let write_nat = nat.clone();
        let write = match thread::Builder::new()
            .name("origami-share-tx".into())
            .spawn(move || {
                while !write_stop.load(Ordering::Acquire) {
                    match rings.from_net.pop() {
                        Ok(frame) => {
                            if !(14..=MAX_FRAME).contains(&frame.len()) {
                                break;
                            }
                            if writer
                                .write_all(&(frame.len() as u32).to_be_bytes())
                                .is_err()
                                || writer.write_all(&frame).is_err()
                            {
                                break;
                            }
                            rings.rx_wake.notify();
                        }
                        Err(_) => {
                            rings.rx_wake.wait(Duration::from_millis(50));
                        }
                    }
                }
                write_stop.store(true, Ordering::Release);
                let _ = writer.shutdown(Shutdown::Both);
                write_nat.stop();
            }) {
            Ok(thread) => thread,
            Err(error) => {
                stop.store(true, Ordering::Release);
                nat.stop();
                let _ = socket.shutdown(Shutdown::Both);
                let _ = read.join();
                return Err(error);
            }
        };
        Ok(Self {
            stop,
            socket,
            threads: vec![read, write],
            nat,
        })
    }
}

impl Drop for NatPeer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.nat.stop();
        let _ = self.socket.shutdown(Shutdown::Both);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use origami_net::{Endpoint, StackConfig, Switch, SwitchConfig};
    use std::net::Ipv4Addr;
    use std::sync::atomic::AtomicUsize;

    #[derive(Debug)]
    struct Resolver(AtomicUsize);
    impl iris::net::DnsResolver for Resolver {
        fn query(&self, packet: &[u8]) -> io::Result<Vec<u8>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let mut answer = packet.to_vec();
            answer[2] |= 0x80;
            Ok(answer)
        }
    }

    #[test]
    fn nat_and_share_stack_answer_on_the_same_guest_link() {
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
        let resolver = Arc::new(Resolver(AtomicUsize::new(0)));
        let gateway = GatewayConfig {
            gateway_ip: Ipv4Addr::new(10, 98, 0, 2),
            client_ip: Ipv4Addr::new(10, 98, 0, 65),
            isolate_host_loopback: true,
            dns_resolver: Some(resolver.clone()),
            ..Default::default()
        };
        let _nat = NatPeer::start(&Listen::Unix(network.clone()), gateway).unwrap();
        let Endpoint::Unix(guest) = switch.guest_endpoint() else {
            panic!("guest is not Unix")
        };
        let mut guest = UnixStream::connect(guest).unwrap();
        guest
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut gateway_mac = [0; 6];
        for target in [2u8, 4] {
            let mut arp = vec![0xff; 6];
            arp.extend_from_slice(&[8, 0, 0x69, 0x12, 0x34, 0x56, 8, 6]);
            arp.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1, 8, 0, 0x69, 0x12, 0x34, 0x56]);
            arp.extend_from_slice(&[10, 98, 0, 65, 0, 0, 0, 0, 0, 0, 10, 98, 0, target]);
            arp.resize(60, 0);
            let mut seen = false;
            for _ in 0..30 {
                guest.write_all(&(arp.len() as u32).to_be_bytes()).unwrap();
                guest.write_all(&arp).unwrap();
                let mut header = [0; 4];
                if guest.read_exact(&mut header).is_err() {
                    continue;
                }
                let mut reply = vec![0; u32::from_be_bytes(header) as usize];
                guest.read_exact(&mut reply).unwrap();
                if reply.len() >= 32
                    && reply[20..22] == [0, 2]
                    && reply[28..32] == [10, 98, 0, target]
                {
                    if target == 2 {
                        gateway_mac.copy_from_slice(&reply[6..12]);
                    }
                    seen = true;
                    break;
                }
            }
            assert!(seen, "no ARP answer for 10.98.0.{target}");
        }
        let route = iris::net::packet::Ipv4Route::new(
            gateway_mac,
            [8, 0, 0x69, 0x12, 0x34, 0x56],
            Ipv4Addr::new(10, 98, 0, 65),
            Ipv4Addr::new(10, 98, 0, 2),
        );
        let query = [0x12, 0x34, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let frame = route.udp(1, 40000, 53, &query);
        guest
            .write_all(&(frame.len() as u32).to_be_bytes())
            .unwrap();
        guest.write_all(&frame).unwrap();
        let mut answered = false;
        for _ in 0..30 {
            let mut header = [0; 4];
            if guest.read_exact(&mut header).is_err() {
                continue;
            }
            let mut reply = vec![0; u32::from_be_bytes(header) as usize];
            guest.read_exact(&mut reply).unwrap();
            if let Some(udp) = iris::net::packet::Ether::parse(&reply)
                .and_then(|e| e.ipv4())
                .and_then(|ip| ip.udp())
            {
                if udp.sport() == 53 && udp.payload().starts_with(&[0x12, 0x34, 0x81]) {
                    answered = true;
                    break;
                }
            }
        }
        assert!(answered, "no private DNS response through the switch");
        assert_eq!(resolver.0.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn the_nat_peer_joins_a_switch_on_loopback_tcp() {
        let cfg = SwitchConfig::new(StackConfig {
            mac: [8, 0, 0x69, 0, 0, 4],
            ip: Ipv4Addr::new(10, 98, 0, 4),
            prefix: 24,
            aliases: vec![],
            addressing: None,
        });
        let switch = Switch::start(cfg, None).unwrap();
        let (Endpoint::Tcp(network), Endpoint::Tcp(guest)) =
            (switch.network_endpoint(), switch.guest_endpoint())
        else {
            panic!("a switch with no socket directory listens on TCP")
        };
        let gateway = GatewayConfig {
            gateway_ip: Ipv4Addr::new(10, 98, 0, 2),
            client_ip: Ipv4Addr::new(10, 98, 0, 65),
            ..Default::default()
        };
        let _nat = NatPeer::start(&Listen::Tcp(network.port().to_string()), gateway).unwrap();
        let mut guest = TcpStream::connect(guest).unwrap();
        guest
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut arp = vec![0xff; 6];
        arp.extend_from_slice(&[8, 0, 0x69, 0x12, 0x34, 0x56, 8, 6]);
        arp.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1, 8, 0, 0x69, 0x12, 0x34, 0x56]);
        arp.extend_from_slice(&[10, 98, 0, 65, 0, 0, 0, 0, 0, 0, 10, 98, 0, 2]);
        arp.resize(60, 0);
        let mut seen = false;
        for _ in 0..30 {
            guest.write_all(&(arp.len() as u32).to_be_bytes()).unwrap();
            guest.write_all(&arp).unwrap();
            let mut header = [0; 4];
            if guest.read_exact(&mut header).is_err() {
                continue;
            }
            let mut reply = vec![0; u32::from_be_bytes(header) as usize];
            guest.read_exact(&mut reply).unwrap();
            if reply.len() >= 32 && reply[20..22] == [0, 2] && reply[28..32] == [10, 98, 0, 2] {
                seen = true;
                break;
            }
        }
        assert!(seen, "the NAT gateway did not answer over TCP");
    }
}
