//! Host folders shared with the guest over NFS.
//!
//! A machine with shares runs behind a switch in the process that waits on
//! QEMU (see [`origami_net`]): the guest's NIC and the machine's own
//! network each connect to it as QEMU stream netdevs, and a userspace
//! stack on the same network serves the shares.
//!
//! A private network is the exception. Its only host is Instigator's
//! install server, or, when none is listening, this process: the stack
//! then is the network, answers BOOTP and DHCP as Instigator does, and
//! serves any shares at the host's own address, 10.98.0.2, and at 10.98.0.4,
//! where a user network has them. When the machine names the endpoint, later
//! machines with the same one join that network.

use crate::{
    addressing::{self, Addresses},
    MachineFile, Result, Share,
};
use origami_net::{Addressing, Client, Endpoint, StackConfig, Switch, SwitchConfig};
use origami_nfs::{LogLevel, Options, Server};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FIXED_MAC: [u8; 6] = [0x08, 0x00, 0x69, 0x00, 0x00, 0x04];
const PRIVATE_MAC: [u8; 6] = [0x08, 0x00, 0x69, 0x00, 0x00, 0x02];

/// Where the stack sits on the machine's network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub mac: [u8; 6],
}

/// Where one end of the switch listens: loopback TCP, whose port may be a
/// placeholder, or a Unix socket where the platform has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listen {
    Tcp(String),
    Unix(PathBuf),
}

/// Where the switch listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ports {
    /// The guest NIC's stream.
    pub guest: Listen,
    /// The machine's network, behind a hub.
    pub network: Listen,
}

impl Ports {
    /// Stand-ins for `show-command`, which starts no switch.
    pub fn placeholder() -> Ports {
        Ports {
            guest: Listen::Tcp("<guest-port>".into()),
            network: Listen::Tcp("<network-port>".into()),
        }
    }
}

fn listen(endpoint: &Endpoint) -> Listen {
    match endpoint {
        Endpoint::Tcp(addr) => Listen::Tcp(addr.port().to_string()),
        Endpoint::Unix(path) => Listen::Unix(path.clone()),
    }
}

/// Where the stack lives for this machine's network mode.
pub fn address(file: &MachineFile) -> Result<Address> {
    let subnet = Addresses::of(file)?;
    let (ip, prefix) = match file.network.mode.as_str() {
        // Beside slirp's host.
        "user" => (subnet.shares(), addressing::PREFIX),
        // The stack is the host Instigator would be.
        "private" => (subnet.host(), addressing::PREFIX),
        "tap" | "vmnet" => {
            let text = file.network.share_address.as_deref().ok_or_else(|| {
                format!(
                    "shares on a {} network need an address on it: \
                     origami net set -m DIR --mode {} --share-address ADDRESS/PREFIX",
                    file.network.mode, file.network.mode
                )
            })?;
            parse_address(text)?
        }
        _ => return Err(NEEDS_NETWORK.into()),
    };
    if file.network.mode == "private" {
        return Ok(Address {
            ip,
            prefix,
            mac: PRIVATE_MAC,
        });
    }
    // On a shared LAN the stack's MAC must differ per machine. The
    // machine's own is unique, so borrow its last three bytes.
    let mac = match (file.network.mode.as_str(), &file.identity) {
        ("tap" | "vmnet", Some(identity)) => {
            let bytes: Vec<u8> = identity
                .mac
                .split(':')
                .filter_map(|b| u8::from_str_radix(b, 16).ok())
                .collect();
            let mut mac = [0x08, 0x00, 0x69, 0, 0, 0];
            if bytes.len() == 6 {
                mac[3] = bytes[3] ^ 0x80;
                mac[4] = bytes[4];
                mac[5] = bytes[5];
            }
            mac
        }
        _ => FIXED_MAC,
    };
    Ok(Address { ip, prefix, mac })
}

const NEEDS_NETWORK: &str = "shares need user networking: origami net set -m DIR --mode user";

fn parse_address(text: &str) -> Result<(Ipv4Addr, u8)> {
    let bad = || format!("share address '{text}' must look like 192.168.1.50/24");
    let (ip, prefix) = text.split_once('/').ok_or_else(bad)?;
    let prefix: u8 = prefix.parse().map_err(|_| bad())?;
    if !(1..=30).contains(&prefix) {
        return Err(bad().into());
    }
    Ok((ip.parse().map_err(|_| bad())?, prefix))
}

/// The commands that mount a share in IRIX.
pub fn mount_lines(file: &MachineFile, share: &Share) -> Result<[String; 2]> {
    let address = address(file)?;
    Ok([
        format!("mkdir -p /mnt/{}", share.name),
        format!("mount {}:/{} /mnt/{}", address.ip, share.name, share.name),
    ])
}

/// Checks the machine's shares and the network they need.
pub fn validate(file: &MachineFile) -> Result<()> {
    if file.network.share_address.is_some()
        && !matches!(file.network.mode.as_str(), "tap" | "vmnet")
    {
        return Err("--share-address applies to tap and vmnet networks".into());
    }
    if file.share.is_empty() {
        return Ok(());
    }
    let mut names = std::collections::HashSet::new();
    for share in &file.share {
        check_name(&share.name)?;
        if !names.insert(&share.name) {
            return Err(format!("duplicate share name: {}", share.name).into());
        }
        if !share.path.is_absolute() {
            return Err(format!("share {} needs an absolute path", share.name).into());
        }
    }
    address(file).map(|_| ())
}

/// A share name is a single path component the guest can type.
pub fn check_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || name.starts_with('.')
    {
        return Err(
            "share name must use letters, digits, hyphens, underscores or dots, and not start with a dot"
                .into(),
        );
    }
    Ok(())
}

/// A running switch and stack for one machine. Dropping it stops them.
pub struct Running {
    switch: Switch,
    /// Whether the stack is the private network itself, with the NIC
    /// connected straight to it.
    hosted: bool,
}

impl Running {
    /// The ports for the hub wiring around the machine's own network.
    pub fn ports(&self) -> Ports {
        Ports {
            guest: listen(self.switch.guest_endpoint()),
            network: listen(self.switch.network_endpoint()),
        }
    }

    /// For a hosted private network, the endpoint the NIC connects to.
    pub fn hosted_endpoint(&self) -> Option<String> {
        self.hosted.then(|| match self.switch.guest_endpoint() {
            Endpoint::Tcp(address) => format!("tcp:{address}"),
            Endpoint::Unix(path) => path.to_string_lossy().into_owned(),
        })
    }

    /// Returns a cloneable factory for streaming live pcap frames.
    pub fn pcap_subscriber(&self) -> Arc<dyn Fn() -> Box<dyn io::Read + Send> + Send + Sync> {
        let handle = self.switch.pcap_handle();
        Arc::new(move || Box::new(handle.subscribe()))
    }
}

/// Starts the switch for a machine that needs one: a machine with shares,
/// or a private network with no server listening. Returns None for any
/// other.
pub fn start(dir: &Path, file: &MachineFile) -> Result<Option<Running>> {
    start_inner(dir, dir, file, None, None)
}

/// Like [`start`], also starting the switch for user networking when
/// `pcap_file` is requested so packet capture works without NFS shares.
/// The guest's name and a relative endpoint come from `machine`, which `dir`,
/// holding the run's state, is not when the run is disposable.
pub fn start_with_pcap(
    dir: &Path,
    machine: &Path,
    file: &MachineFile,
    pcap_file: Option<&Path>,
) -> Result<Option<Running>> {
    start_inner(dir, machine, file, None, pcap_file)
}

#[cfg(unix)]
pub fn start_private(
    dir: &Path,
    file: &MachineFile,
    socket_root: &Path,
) -> Result<Option<Running>> {
    start_private_with_pcap(dir, dir, file, socket_root, None)
}

#[cfg(unix)]
pub fn start_private_with_pcap(
    dir: &Path,
    machine: &Path,
    file: &MachineFile,
    socket_root: &Path,
    pcap_file: Option<&Path>,
) -> Result<Option<Running>> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(socket_root)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err("share socket root must be private and owned by this user".into());
    }
    start_inner(dir, machine, file, Some(socket_root), pcap_file)
}

fn start_inner(
    dir: &Path,
    machine: &Path,
    file: &MachineFile,
    socket_root: Option<&Path>,
    pcap_file: Option<&Path>,
) -> Result<Option<Running>> {
    let private = file.network.mode == "private";
    if socket_root.is_some() && private && file.network.endpoint.is_some() {
        return Err("Android private network cannot use an external endpoint".into());
    }
    let mut guest = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let mut guest_path = None;
    if private {
        // Hosting means listening where the NIC will connect. Whatever
        // listens there already, Instigator's install server, keeps the
        // machine, and shares are its to serve.
        if let Some(endpoint) = file.network.endpoint.as_deref() {
            match crate::tcp_endpoint(endpoint)? {
                Some(address) => guest = address.into(),
                None => match unused_socket(machine, endpoint) {
                    Some(path) => guest_path = Some(path),
                    None => return Ok(None),
                },
            }
        }
    } else if file.share.is_empty() && !(pcap_file.is_some() && file.network.mode == "user") {
        return Ok(None);
    }
    let address = address(file)?;
    let server = if file.share.is_empty() {
        None
    } else {
        Some(Arc::new(server(dir, file)?))
    };
    let addressing = if private {
        let identity = file
            .identity
            .as_ref()
            .ok_or("private networking needs the machine's MAC; supply --mac")?;
        let mut mac = [0u8; 6];
        for (byte, text) in mac.iter_mut().zip(identity.mac.split(':')) {
            *byte = u8::from_str_radix(text, 16)?;
        }
        Some(Addressing {
            client: Client {
                mac,
                ip: Addresses::of(file)?.guest(),
                hostname: crate::addressing::dhcp_hostname(machine).map(str::to_string),
            },
            others: file.network.endpoint.is_some(),
            dhcp: true,
            server_id: None,
        })
    } else {
        None
    };
    let mut cfg = SwitchConfig::new(StackConfig {
        mac: address.mac,
        ip: address.ip,
        prefix: address.prefix,
        // The same share address as in a user network, so one mount line
        // works in every mode.
        aliases: if private {
            vec![Addresses::of(file)?.shares()]
        } else {
            vec![]
        },
        addressing,
    });
    cfg.guest = guest;
    cfg.guest_path = guest_path;
    cfg.shared = private && file.network.endpoint.is_some();
    cfg.pcap_file = pcap_file.map(Path::to_path_buf);
    // Behind slirp the switch carries a guest's whole traffic, and QEMU
    // sends each frame with a call of its own, which a Unix socket makes
    // cheaper than loopback TCP. A hosted private network keeps the
    // address Instigator's contract names.
    if let Some(root) = socket_root {
        let dir = tempfile::Builder::new().prefix("sw-").tempdir_in(root)?;
        if dir.path().as_os_str().len() > 80 {
            return Err("share socket path is too long".into());
        }
        cfg.socket_dir = Some(dir.keep());
    } else if !private {
        cfg.socket_dir = origami_net::socket_dir();
    }
    let socket_dir = cfg.socket_dir.clone();
    let result = Switch::start(cfg, server);
    if result.is_err() {
        if let Some(dir) = socket_dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
    match result {
        Ok(switch) => Ok(Some(Running {
            switch,
            hosted: private,
        })),
        Err(error) if private && error.kind() == io::ErrorKind::AddrInUse => {
            if !file.share.is_empty() {
                eprintln!(
                    "a server is listening at the private network endpoint; \
                     it serves the shares, if it was started with them"
                );
            }
            Ok(None)
        }
        Err(error) => match &file.network.endpoint {
            Some(endpoint) if private => {
                Err(format!("private network endpoint {endpoint}: {error}").into())
            }
            _ => Err(error.into()),
        },
    }
}

/// The path of a Unix-socket endpoint nobody is listening at, clearing away
/// the socket a killed host left.
fn unused_socket(dir: &Path, endpoint: &str) -> Option<PathBuf> {
    let path = crate::resolve(dir, endpoint);
    #[cfg(unix)]
    let stale = dead_socket(&path) && fs::remove_file(&path).is_ok();
    #[cfg(not(unix))]
    let stale = false;
    (stale || !path.exists()).then_some(path)
}

/// A datagram connect tells a dead socket from a listening one without
/// connecting: Instigator serves only the first connection it accepts.
#[cfg(unix)]
fn dead_socket(path: &Path) -> bool {
    use std::os::unix::{fs::FileTypeExt, net::UnixDatagram};
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
        && UnixDatagram::unbound()
            .and_then(|probe| probe.connect(path))
            .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
}

fn server(dir: &Path, file: &MachineFile) -> Result<Server> {
    let mut shares = Vec::new();
    for share in &file.share {
        if !share.path.is_dir() {
            return Err(format!(
                "share {}: {} is not a directory",
                share.name,
                share.path.display()
            )
            .into());
        }
        // Windows hosts have no inode numbers, so handles map paths
        // through a table that persists in the machine directory.
        let path_table =
            cfg!(windows).then(|| dir.join(format!("state/share-{}.handles", share.name)));
        shares.push(origami_nfs::Share::open(
            &share.name,
            &share.path,
            Options {
                path_table,
                // Where the host keeps no file birth times, as on an NFS
                // mount, handles come from this table instead of inodes.
                table_fallback: Some(dir.join(format!("state/share-{}.handles", share.name))),
                ..Options::default()
            },
        )?);
    }
    let log_path: PathBuf = dir.join("logs/shares.log");
    fs::create_dir_all(dir.join("logs"))?;
    let logger: origami_nfs::Logger = Arc::new(move |level, message| {
        if level >= LogLevel::Info {
            if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(&log_path) {
                let _ = writeln!(log, "{message}");
            }
        }
    });
    Ok(Server::new(Arc::new(origami_nfs::Shares::new(shares))).with_logger(logger))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Identity, Machine, Network};

    fn file(mode: &str) -> MachineFile {
        let machines = crate::test_machines();
        let offer = crate::preset(&machines, "origin200-1").unwrap();
        MachineFile {
            format: crate::MACHINE_FORMAT,
            machine: Machine {
                topology: None,
                population: vec![],
                inputs: Default::default(),
                model: offer.product.clone(),
                nodes: offer.nodes,
                cpus_per_node: offer.cpus_per_node[0],
                memory_per_node: format!("{}MiB", offer.memory.default),
                console: None,
                rtc: None,
                processor: None,
            },
            identity: None,
            network: Network {
                mode: mode.into(),
                ..Network::default()
            },
            pipe: vec![],
            drive: vec![],
            board: vec![],
            part: vec![],
            share: vec![Share {
                name: "src".into(),
                path: std::env::temp_dir(),
            }],
            port: vec![],
            firmware: None,
            firstboot: None,
            engine: crate::model::EngineChoice::qemu(&[]),
        }
    }

    #[test]
    fn the_address_follows_the_network_mode() {
        let a = address(&file("user")).unwrap();
        assert_eq!((a.ip.to_string(), a.prefix), ("10.98.0.4".into(), 24));
        assert_eq!(a.mac, [0x08, 0x00, 0x69, 0, 0, 4]);
        let private = address(&file("private")).unwrap();
        assert_eq!(private.ip.to_string(), "10.98.0.2");
        assert_eq!(private.mac, [0x08, 0x00, 0x69, 0, 0, 2]);
        let none = address(&file("none")).unwrap_err().to_string();
        assert_eq!(
            none,
            "shares need user networking: origami net set -m DIR --mode user"
        );
        let tap = address(&file("tap")).unwrap_err().to_string();
        assert!(tap.contains("--share-address"), "{tap}");
        let mut f = file("tap");
        f.network.share_address = Some("192.168.1.50/24".into());
        f.identity = Some(Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let a = address(&f).unwrap();
        assert_eq!((a.ip.to_string(), a.prefix), ("192.168.1.50".into(), 24));
        assert_eq!(a.mac, [0x08, 0x00, 0x69, 0x92, 0x34, 0x56]);
    }

    #[test]
    fn every_network_uses_the_one_scheme() {
        let subnet = Addresses::default();
        assert_eq!(address(&file("user")).unwrap().ip, subnet.shares());
        assert_eq!(address(&file("private")).unwrap().ip, subnet.host());
        assert_eq!(subnet.guest().to_string(), "10.98.0.65");
    }

    #[test]
    fn the_share_addresses_follow_the_subnet() {
        let mut user = file("user");
        user.network.subnet = Some("172.20.5.0/24".into());
        let a = address(&user).unwrap();
        assert_eq!((a.ip.to_string(), a.prefix), ("172.20.5.4".into(), 24));
        assert_eq!(
            mount_lines(&user, &user.share[0]).unwrap()[1],
            "mount 172.20.5.4:/src /mnt/src"
        );
        let mut private = file("private");
        private.network.subnet = Some("172.20.5.0/24".into());
        assert_eq!(address(&private).unwrap().ip.to_string(), "172.20.5.2");
        assert_eq!(
            mount_lines(&private, &private.share[0]).unwrap()[1],
            "mount 172.20.5.2:/src /mnt/src"
        );
        private.network.subnet = Some("8.8.8.0/24".into());
        assert!(address(&private).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_socket_root_keeps_share_endpoints_inside_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let shared = root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        let machine = root.path().join("machine");
        std::fs::create_dir(&machine).unwrap();
        std::fs::create_dir(machine.join("state")).unwrap();
        let mut f = file("user");
        f.share[0].path = shared;
        let running = start_private(&machine, &f, root.path()).unwrap().unwrap();
        for endpoint in [running.ports().guest, running.ports().network] {
            match endpoint {
                Listen::Unix(path) => assert!(path.starts_with(root.path())),
                Listen::Tcp(_) => panic!("private share used TCP"),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn android_hosted_private_unix_stack_answers_both_addresses() {
        use std::io::{Read, Write};
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let machine = root.path().join("machine");
        std::fs::create_dir(&machine).unwrap();
        let mut f = file("private");
        f.share.clear();
        f.identity = Some(Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let running = start_private(&machine, &f, root.path()).unwrap().unwrap();
        let endpoint = running.hosted_endpoint().unwrap();
        assert!(Path::new(&endpoint).starts_with(root.path()));
        let mut nic = std::os::unix::net::UnixStream::connect(&endpoint).unwrap();
        nic.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        for last in [2u8, 4] {
            let mut arp = vec![0xff; 6];
            arp.extend_from_slice(&[8, 0, 0x69, 0x12, 0x34, 0x56, 8, 6]);
            arp.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1, 8, 0, 0x69, 0x12, 0x34, 0x56]);
            arp.extend_from_slice(&[10, 98, 0, 65, 0, 0, 0, 0, 0, 0, 10, 98, 0, last]);
            arp.resize(60, 0);
            nic.write_all(&(arp.len() as u32).to_be_bytes()).unwrap();
            nic.write_all(&arp).unwrap();
            let mut header = [0; 4];
            nic.read_exact(&mut header).unwrap();
            let mut reply = vec![0; u32::from_be_bytes(header) as usize];
            nic.read_exact(&mut reply).unwrap();
            assert_eq!(&reply[20..22], &[0, 2]);
            assert_eq!(&reply[28..32], &[10, 98, 0, last]);
        }
        f.network.endpoint = Some("tcp:127.0.0.1:1234".into());
        assert!(start_private(&machine, &f, root.path()).is_err());
    }

    #[test]
    fn bad_addresses_and_names_are_refused() {
        for text in [
            "192.168.1.50",
            "192.168.1.50/0",
            "192.168.1.50/31",
            "nope/24",
            "1.2.3.4/x",
        ] {
            assert!(parse_address(text).is_err(), "{text}");
        }
        for name in ["", ".hidden", "a/b", "a b", "naïve"] {
            assert!(check_name(name).is_err(), "{name}");
        }
        for name in ["src", "my-code_2.0"] {
            check_name(name).unwrap();
        }
        let mut f = file("user");
        f.share.push(f.share[0].clone());
        assert!(validate(&f).unwrap_err().to_string().contains("duplicate"));
        f.share.pop();
        f.share[0].path = "relative".into();
        assert!(validate(&f).unwrap_err().to_string().contains("absolute"));
        let mut f = file("user");
        f.network.share_address = Some("192.168.1.50/24".into());
        assert!(validate(&f).is_err());
    }

    #[test]
    fn the_mount_lines_name_the_stack_address() {
        let f = file("user");
        assert_eq!(
            mount_lines(&f, &f.share[0]).unwrap(),
            ["mkdir -p /mnt/src", "mount 10.98.0.4:/src /mnt/src"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_named_socket_is_hosted_once_and_never_probed_by_connecting() {
        use std::os::unix::net::UnixListener;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("lab.sock");
        let mut f = file("private");
        f.share.clear();
        f.identity = Some(Identity::new("08:00:69:12:34:56", None));
        f.network.endpoint = Some(path.to_str().unwrap().into());

        // Another server's socket is left alone, with no connection made.
        let server = UnixListener::bind(&path).unwrap();
        server.set_nonblocking(true).unwrap();
        assert!(start(root.path(), &f).unwrap().is_none());
        assert_eq!(
            server.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // Dropping the listener leaves the file, as a killed host does.
        drop(server);
        // A program another test is starting holds a copy of the listener until it execs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !dead_socket(&path) {
            assert!(std::time::Instant::now() < deadline, "still listening");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let host = start(root.path(), &f).unwrap().expect("hosted");
        assert_eq!(host.hosted_endpoint().as_deref(), path.to_str());
        assert!(start(root.path(), &f).unwrap().is_none(), "a second host");
        drop(host);
        assert!(!path.exists());
    }

    #[test]
    fn a_private_network_without_a_server_is_hosted() {
        use std::io::{Read, Write};
        let mut f = file("private");
        f.share.clear();
        f.identity = Some(Identity {
            mac: "08:00:69:12:34:56".into(),
            emu_id: None,
            serial: None,
        });
        let dir = Path::new("/nonexistent/machine");
        let running = start(dir, &f).unwrap().expect("hosted");
        let endpoint = running.hosted_endpoint().unwrap();
        let address = endpoint.strip_prefix("tcp:").unwrap();
        // The NIC's end: ask who has 10.98.0.2 and hear the stack answer.
        let mut nic = std::net::TcpStream::connect(address).unwrap();
        let mut arp = vec![0xff; 6];
        arp.extend_from_slice(&[0x08, 0, 0x69, 0x12, 0x34, 0x56, 0x08, 0x06]);
        arp.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1, 0x08, 0, 0x69, 0x12, 0x34, 0x56]);
        arp.extend_from_slice(&[10, 98, 0, 65, 0, 0, 0, 0, 0, 0, 10, 98, 0, 2]);
        arp.resize(60, 0);
        let mut framed = (arp.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(&arp);
        nic.write_all(&framed).unwrap();
        nic.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut head = [0u8; 4];
        nic.read_exact(&mut head).unwrap();
        let mut reply = vec![0u8; u32::from_be_bytes(head) as usize];
        nic.read_exact(&mut reply).unwrap();
        assert_eq!(reply[6..12], [0x08, 0x00, 0x69, 0, 0, 2]);
        assert_eq!(reply[20..22], [0, 2], "an ARP reply");
        assert_eq!(reply[28..32], [10, 98, 0, 2]);

        // The share address of the user network answers here too.
        let mut arp = arp.clone();
        arp[38..42].copy_from_slice(&[10, 98, 0, 4]);
        let mut framed = (arp.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(&arp);
        nic.write_all(&framed).unwrap();
        let mut head = [0u8; 4];
        nic.read_exact(&mut head).unwrap();
        let mut reply = vec![0u8; u32::from_be_bytes(head) as usize];
        nic.read_exact(&mut reply).unwrap();
        assert_eq!(reply[20..22], [0, 2], "an ARP reply");
        assert_eq!(reply[28..32], [10, 98, 0, 4]);

        // A server already listening at the endpoint keeps the machine.
        let mut taken = f.clone();
        taken.network.endpoint = Some(endpoint);
        assert!(start(dir, &taken).unwrap().is_none());
    }

    #[test]
    fn a_disposable_run_offers_the_machine_name_not_its_state_directory() {
        use std::io::{Read, Write};
        let mut f = file("private");
        f.share.clear();
        f.identity = Some(Identity::new("08:00:69:12:34:56", None));
        let state = Path::new("/nonexistent/eph-1-2");
        let machine = Path::new("/nonexistent/indy");
        let running = start_with_pcap(state, machine, &f, None).unwrap().unwrap();
        let endpoint = running.hosted_endpoint().unwrap();
        let mut nic = std::net::TcpStream::connect(endpoint.strip_prefix("tcp:").unwrap()).unwrap();
        nic.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        // A broadcast BOOTP request, as the PROM sends one.
        let mut request = vec![0xff; 6];
        request.extend_from_slice(&[8, 0, 0x69, 0x12, 0x34, 0x56, 8, 0]);
        request.extend_from_slice(&[0x45, 0, 1, 72, 0, 0, 0, 0, 64, 17, 0, 0]);
        request.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 255]);
        request.extend_from_slice(&[0, 68, 0, 67, 1, 52, 0, 0, 1, 1, 6, 0]);
        request.resize(14 + 20 + 8 + 28, 0);
        request.extend_from_slice(&[8, 0, 0x69, 0x12, 0x34, 0x56]);
        request.resize(14 + 20 + 8 + 300, 0);
        nic.write_all(&(request.len() as u32).to_be_bytes())
            .unwrap();
        nic.write_all(&request).unwrap();
        let mut head = [0u8; 4];
        nic.read_exact(&mut head).unwrap();
        let mut reply = vec![0u8; u32::from_be_bytes(head) as usize];
        nic.read_exact(&mut reply).unwrap();
        // Option 12, after the cookie and the netmask option.
        let name = &reply[14 + 20 + 8 + 236 + 10..];
        assert_eq!(&name[..6], b"\x0c\x04indy");
    }

    #[cfg(unix)]
    #[test]
    fn a_disposable_run_finds_a_relative_endpoint_in_the_machine_directory() {
        let root = tempfile::tempdir().unwrap();
        let [state, machine] = ["state", "machine"].map(|name| root.path().join(name));
        fs::create_dir(&state).unwrap();
        fs::create_dir(&machine).unwrap();
        let mut f = file("private");
        f.share.clear();
        f.network.endpoint = Some("lab.sock".into());
        let _server = std::os::unix::net::UnixListener::bind(machine.join("lab.sock")).unwrap();
        assert!(start_with_pcap(&state, &machine, &f, None)
            .unwrap()
            .is_none());
    }
}
