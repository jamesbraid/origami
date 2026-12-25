use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use origami_core::{
    Change, FirmwareRequest, GraphicsRequest, IdentityRequest, MachineSpec, ModuleChange,
    ModuleEdit, NetworkChange, ProductRequest, ScsiAddress,
};
use origami_machine::{Cable, Module};
use origami_qemu::runtime::{Display, GpuUuid};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "origami",
    about = "Experimental SGI emulation",
    arg_required_else_help = true
)]
pub struct Cli {
    /// Show version and Git identity for each bundled executable
    #[arg(short = 'V', long, conflicts_with = "machine")]
    pub version: bool,
    /// Emit structured JSON on stdout
    #[arg(long, global = true)]
    pub json: bool,
    /// Target machine directory, running session ID, or unique basename
    #[arg(short = 'm', long = "machine", global = true, value_name = "DIR_OR_ID")]
    pub machine: Option<String>,
    #[command(subcommand)]
    pub command: Option<Action>,
}

#[derive(Debug, Subcommand)]
pub enum Action {
    /// List running machines
    Ps,
    /// List machine presets, or show one preset's graphics and processor choices
    #[command(after_help = "Example: origami presets octane2-vpro")]
    Presets {
        /// Show this preset in detail
        #[arg(value_name = "PRESET", conflicts_with = "all")]
        preset: Option<String>,
        /// Show every preset in detail
        #[arg(long)]
        all: bool,
    },
    /// Create a machine configuration and acquire its verified PROM
    #[command(
        after_help = "Examples:\n  origami create o200 --preset origin200-1\n  origami create o200 --product origin200 --processors 2 --processor r12000-270mhz-4mb"
    )]
    Create(Box<CreateArgs>),
    /// Clone a stopped machine into a standalone copy
    #[command(after_help = "Example: origami clone o200 o200-copy")]
    Clone {
        /// Stopped machine to copy
        #[arg(value_name = "SRC_DIR")]
        src: PathBuf,
        /// Directory to create for the copy
        #[arg(value_name = "DST_DIR")]
        dst: PathBuf,
        /// Preserve the source machine's MAC address and machine ID
        #[arg(long)]
        keep_mac: bool,
    },
    /// Show machine configuration and live runtime status
    Info(InfoArgs),
    /// Start a guest
    #[command(
        after_help = "Examples:\n  origami run -m o200\n  origami run -m o200 -d\n  origami run -m o200 --display vnc --vnc-port 5900"
    )]
    Run(RunArgs),
    /// Host a guest in the foreground with its control socket
    Serve(Box<ServeArgs>),
    /// Stop a background guest
    #[command(
        after_help = "Without --halt this does not halt the guest system, which can lose recent writes."
    )]
    Stop(StopArgs),
    /// Reset a running guest, as its reset button would
    Reset,
    /// Pause a running guest
    Pause,
    /// Resume a paused guest
    Resume,
    /// Connect to a background guest's serial console
    Console {
        /// Serial line to connect (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
    },
    /// Open the running machine in the desktop app (needs --display shm)
    Attach,
    /// Serve an RFB 3.8 (VNC) bridge over a running VM's display.sock
    Vnc {
        /// Address to listen on
        #[arg(long, default_value = "127.0.0.1:5900", value_name = "HOST:PORT")]
        listen: String,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Open an SSH session to a running guest via its loopback port forward
    Ssh(SshArgs),
    /// Show runner, serial, or share logs
    Logs(LogsArgs),
    /// Inspect files and metadata inside a stopped disk image
    Disk {
        #[command(subcommand)]
        action: DiskAction,
    },
    /// Inspect or modify machine configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// List, attach, or load drives and removable media
    Drive {
        #[command(subcommand)]
        action: DriveAction,
    },
    /// Configure networking and port forwards
    Net {
        #[command(subcommand)]
        action: NetAction,
    },
    /// List, add, or remove NFS shares
    Share {
        #[command(subcommand)]
        action: ShareAction,
    },
    /// Inspect, read, send, or wait on serial console lines
    Serial {
        #[command(subcommand)]
        action: SerialAction,
    },
    /// List, bind, or unbind secondary UART and parallel peripheral ports
    Port {
        #[command(subcommand)]
        action: PortAction,
    },
    /// Inspect, boot, execute commands, copy files, and script guest consoles
    Guest {
        #[command(subcommand)]
        action: GuestAction,
    },
    /// Capture screenshots, sample pixels, and wait for screen stability
    Screen {
        #[command(subcommand)]
        action: ScreenAction,
    },
    /// Send keyboard and pointer input to a running shm VM
    Input {
        #[command(subcommand)]
        action: InputAction,
    },
    /// Inspect CPU state, memory, hangs, symbols, crashes, and GDB stub
    Debug {
        #[command(subcommand)]
        action: DebugAction,
    },
    /// Serve the 7-tool MCP JSON-RPC 2.0 server over stdio
    Mcp,
    /// Configure and drive guest OS installation
    Install {
        #[command(subcommand)]
        action: InstallAction,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Show machine configuration
    Show,
    /// Change a stopped machine's processor, memory, console, or settings
    #[command(
        after_help = "Example: origami config set -m o200 --memory-per-node 512 --set prid=0xe24",
        group = clap::ArgGroup::new("what").required(true).multiple(true)
    )]
    Set {
        /// Engine to run the machine on from now on
        #[arg(long, value_enum, group = "what")]
        engine: Option<EngineChoice>,
        /// Processor module (changing module requires a new machine)
        #[arg(long, value_name = "ID", group = "what")]
        processor: Option<String>,
        /// CPUs per node, where the processor module offers more than one
        #[arg(long, value_name = "N", group = "what")]
        cpus_per_node: Option<u32>,
        /// Memory per node in MiB
        #[arg(long, value_name = "MiB", group = "what")]
        memory_per_node: Option<u32>,
        /// Serial console line (or "default" for the machine's default)
        #[arg(long, value_name = "PORT", group = "what")]
        console: Option<String>,
        /// Guest RTC mode (`host`, `vm`, ISO-8601 timestamp, or "default")
        #[arg(long, value_name = "ISO8601|host|vm", group = "what")]
        rtc: Option<String>,
        /// Give a machine setting a new value, such as prid=0xe24; repeatable
        #[arg(long = "set", value_name = "NAME[.SLOT]=VALUE", value_parser = parse_setting, group = "what")]
        settings: Vec<(String, String)>,
    },
    /// List the modules a machine is made of and their cables, or change them while it is stopped
    #[command(after_help = "Examples:\n  origami config modules -m o3400\n  \
                      origami config modules -m o3400 --module 001c17=c-brick:4\n  \
                      origami config modules -m o3400 --remove 001c17")]
    Modules(ModulesArgs),
    /// List or change a stopped machine's PROM environment in its NVRAM
    #[command(after_help = "Examples:\n  origami config nvram -m octane\n  \
                      origami config nvram -m octane get console\n  \
                      origami config nvram -m octane set console=d AutoLoad=Yes")]
    Nvram {
        #[command(subcommand)]
        action: Option<NvramAction>,
    },
    /// Check a machine configuration
    Validate,
    /// Upgrade a stopped machine created by an earlier Origami
    Upgrade {
        /// Local boot PROM instead of a download, for a machine that needs one
        #[arg(long, value_name = "FILE")]
        prom: Option<PathBuf>,
        /// Local IO PROM for a machine with a BASEIO or GIGAchannel board
        #[arg(long, value_name = "FILE")]
        io_prom: Option<PathBuf>,
    },
}

/// Applied in the order they are listed here.
#[derive(Debug, Args)]
pub struct ModulesArgs {
    /// Take out the module at this location; its files stay for when it comes back
    #[arg(long, value_name = "AT")]
    pub remove: Vec<String>,
    /// Move a module, with its files, to another location
    #[arg(long = "move", value_name = "FROM=TO", value_parser = parse_setting)]
    pub moves: Vec<(String, String)>,
    /// Add a module, or give the one there other processors, such as 001c04=c-brick:4
    #[arg(long, value_name = MODULE, value_parser = parse_module)]
    pub module: Vec<Module>,
    /// Cable the modules the standard way
    #[arg(long)]
    pub standard_cables: bool,
    /// Take out a cable, such as 001c04/link,001r19/2
    #[arg(long, value_name = "PORT,PORT", value_parser = parse_cable)]
    pub no_cable: Vec<Cable>,
    /// Add a cable, such as 001c04/link,001r19/2
    #[arg(long, value_name = "PORT,PORT", value_parser = parse_cable)]
    pub cable: Vec<Cable>,
    /// Local boot PROM instead of a download, for a new module's node boards
    #[arg(long, value_name = "FILE")]
    pub prom: Option<PathBuf>,
    /// Local IO PROM for a new module that holds one
    #[arg(long, value_name = "FILE")]
    pub io_prom: Option<PathBuf>,
}

impl ModulesArgs {
    pub fn change(self) -> ModuleChange {
        let moves = self.moves.into_iter();
        let removed = self.remove.into_iter().map(ModuleEdit::Remove);
        let edits = removed
            .chain(moves.map(|(from, to)| ModuleEdit::Move { from, to }))
            .chain(self.module.into_iter().map(ModuleEdit::Set))
            .chain(self.standard_cables.then_some(ModuleEdit::StandardCables))
            .chain(
                self.no_cable
                    .into_iter()
                    .map(|c| ModuleEdit::Disconnect(c.ends)),
            )
            .chain(self.cable.into_iter().map(|c| ModuleEdit::Connect(c.ends)));
        ModuleChange {
            edits: edits.collect(),
            boot_prom: self.prom,
            io_prom: self.io_prom,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum NvramAction {
    /// Show one variable
    Get {
        /// PROM variable name, such as console
        name: String,
    },
    /// Set variables and recompute the checksum
    Set {
        /// Variables to set, such as console=d
        #[arg(value_name = "NAME=VALUE", required = true, value_parser = parse_setting)]
        settings: Vec<(String, String)>,
    },
}

#[derive(Debug, Subcommand)]
pub enum DriveAction {
    /// List configured drives
    Ls,
    /// Create and attach a new system disk
    Create {
        /// Disk size in MiB, 1 to 131072
        #[arg(value_name = "SIZE-MiB", value_parser = clap::value_parser!(u64).range(1..=131072))]
        size: u64,
    },
    /// Attach an existing disk, CD, or tape image
    #[command(
        after_help = "Example: origami drive attach -m o200 --type disk --target 1 irix.qcow2"
    )]
    Attach {
        /// Disk image (raw, qcow2 or CHD), ISO for a CD, or SIMH .tap for a tape
        #[arg(value_name = "FILE")]
        file: PathBuf,
        /// Kind of drive to attach the image as
        #[arg(long = "type", value_enum)]
        kind: DriveKind,
        /// SCSI target, or BUS:TARGET for a bus other than the first (as `drive ls` prints it)
        #[arg(long, value_name = "[BUS:]TARGET", value_parser = parse_scsi_address)]
        target: ScsiAddress,
        /// Keep writes in an overlay file instead of modifying the base image
        #[arg(long)]
        overlay: bool,
        /// SCSI INQUIRY vendor string override (max 8 bytes recommended)
        #[arg(long, value_name = "STR")]
        vendor: Option<String>,
        /// SCSI INQUIRY product string override (max 16 bytes recommended)
        #[arg(long, value_name = "STR")]
        product: Option<String>,
        /// SCSI INQUIRY serial string override
        #[arg(long, value_name = "STR")]
        serial: Option<String>,
        /// SCSI INQUIRY vendor-specific string override
        #[arg(long, value_name = "STR")]
        vendor_specific: Option<String>,
    },
    /// Detach a drive without deleting its image
    Detach {
        /// Drive name, as `drive ls` prints it
        name: String,
    },
    /// Write a disk and its overlay to a new image that every engine reads
    ///
    /// The machine uses the new image from then on, in its drives folder. The
    /// image the disk had is not changed. It needs room for all the disk holds.
    Fold {
        /// Drive name, as `drive ls` prints it
        name: String,
    },
    /// Hot-load media into a removable drive on a running guest
    Load {
        /// Removable drive name (or media file when only one positional argument is given)
        #[arg(value_name = "DRIVE_OR_FILE")]
        first: Option<String>,
        /// Media file to load when DRIVE is given first
        #[arg(value_name = "FILE")]
        second: Option<PathBuf>,
        /// Removable drive name (default: first removable drive)
        #[arg(long)]
        drive: Option<String>,
        /// Pack a host directory or file into ISO9660 or SIMH .tap media on the fly
        #[arg(long = "from", value_name = "HOST_PATH")]
        from: Option<PathBuf>,
        /// Media format for --from (defaults to tap for tape drives, iso otherwise)
        #[arg(long, value_enum)]
        format: Option<MediaFormat>,
        /// ISO9660 volume identifier (for --from iso)
        #[arg(long, value_name = "ID")]
        volume_id: Option<String>,
    },
    /// Eject media from a removable drive on a running guest
    Eject {
        /// Removable drive name (default: first removable drive)
        #[arg(value_name = "DRIVE")]
        drive_pos: Option<String>,
        /// Removable drive name (default: first removable drive)
        #[arg(long)]
        drive: Option<String>,
        /// Extract a .tap tape's contents into HOST_DIR after ejecting
        #[arg(long, value_name = "HOST_DIR")]
        extract: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum MediaFormat {
    Iso,
    Tap,
}

impl MediaFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Iso => "iso",
            Self::Tap => "tap",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum NetAction {
    /// Change networking on a stopped guest
    Set {
        /// How the guest is networked
        #[arg(long, value_enum, required_unless_present = "mac")]
        mode: Option<NetworkMode>,
        /// Instigator's private network endpoint, or the socket_vmnet socket
        #[arg(long, required_if_eq("mode", "vmnet"), requires = "mode")]
        endpoint: Option<String>,
        /// Tap device on Linux, or TAP-Windows6 adapter name on Windows
        #[arg(long, required_if_eq("mode", "tap"), requires = "mode")]
        interface: Option<String>,
        /// Address on a tap or vmnet network where shares are served, such as 192.168.1.50/24
        #[arg(long, value_name = "ADDRESS/PREFIX", requires = "mode")]
        share_address: Option<String>,
        /// Private /24 for user and private networking (default 10.98.0.0/24)
        #[arg(long, value_name = "A.B.C.0/24", requires = "mode")]
        subnet: Option<String>,
        /// The machine's station address; alone, it leaves the network as it is
        #[arg(long)]
        mac: Option<String>,
    },
    /// Manage loopback port forwards
    Forward {
        #[command(subcommand)]
        action: ForwardAction,
    },
    /// Stream live libpcap packets from a running machine's userspace switch
    Pcap {
        /// Write capture to FILE instead of stdout
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
pub struct SshArgs {
    /// Guest user name
    #[arg(short = 'l', long, value_name = "USER")]
    pub user: Option<String>,
    /// Forwarded guest TCP port
    #[arg(short = 'p', long, default_value_t = 22, value_name = "GUEST_PORT")]
    pub port: u16,
    /// Remote command to execute
    #[arg(last = true, value_name = "CMD")]
    pub command: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum DiskAction {
    /// Show image format, backing chain, partition table, and detected OS
    Info {
        /// Disk image, or a machine directory to read its first disk
        #[arg(value_name = "IMAGE_OR_MACHINE")]
        target: PathBuf,
    },
    /// List directory entries inside a disk image
    Ls {
        /// Disk image, or a machine directory to read its first disk
        #[arg(value_name = "IMAGE_OR_MACHINE")]
        target: PathBuf,
        /// Path inside the guest filesystem
        #[arg(value_name = "PATH", default_value = "/")]
        path: String,
    },
    /// Write a file from inside a disk image to stdout
    Cat {
        /// Disk image, or a machine directory to read its first disk
        #[arg(value_name = "IMAGE_OR_MACHINE")]
        target: PathBuf,
        /// Path inside the guest filesystem
        #[arg(value_name = "PATH")]
        path: String,
    },
    /// Extract a file from inside a disk image to a host path
    Get {
        /// Disk image, or a machine directory to read its first disk
        #[arg(value_name = "IMAGE_OR_MACHINE")]
        target: PathBuf,
        /// Path inside the guest filesystem
        #[arg(value_name = "GUEST_PATH")]
        guest_path: String,
        /// Destination file on the host
        #[arg(value_name = "HOST_DEST")]
        dest: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum DebugAction {
    /// Show per-vCPU run state, current PC, architecture, and GDB stub port
    Status,
    /// Halt guest execution for debugging
    Pause,
    /// Resume halted guest execution
    Resume,
    /// Dump structured register banks for a vCPU
    Regs {
        /// vCPU to dump, counting from 0
        #[arg(long, default_value_t = 0)]
        cpu: u32,
    },
    /// Read virtual or physical guest memory
    #[command(after_help = "Example: origami debug mem -m o200 --physical 0x1000 --len 128")]
    Mem {
        /// Address to read from, decimal or 0x hex; virtual unless --physical
        #[arg(value_name = "ADDR")]
        addr: String,
        /// Number of bytes to read
        #[arg(long, default_value_t = 64)]
        len: usize,
        /// Read ADDR as a physical address (QEMU machines only)
        #[arg(long)]
        physical: bool,
        /// vCPU whose address space to read
        #[arg(long, default_value_t = 0)]
        cpu: u32,
        /// Write the raw bytes to FILE instead of printing them in hex
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Translate a virtual address or dump TLB entries
    Tlb {
        /// Show only the entries that map this virtual address
        #[arg(long)]
        addr: Option<String>,
        /// vCPU whose TLB to read
        #[arg(long, default_value_t = 0)]
        cpu: u32,
    },
    /// Show JIT translation rate, 1-instruction block storm flag, and host CPU stats
    Jit,
    /// Run a spaced multi-sample hang and livelock probe
    Hang {
        /// Number of samples to take, 1 to 20
        #[arg(long, default_value_t = 3)]
        samples: u32,
        /// Milliseconds between samples, at most 5000
        #[arg(long, default_value_t = 250)]
        interval_ms: u64,
    },
    /// Resolve an address or symbol name in a local ELF32/ELF64 binary
    Sym {
        /// ELF file on the host to look in
        #[arg(value_name = "ELF")]
        elf: PathBuf,
        /// Address (decimal or 0x hex) or symbol name
        #[arg(value_name = "ADDR_OR_NAME")]
        target: String,
    },
    /// Decode IRIX putbuf/eframe_s or Linux __log_buf crash state from live memory
    Crash {
        /// The running guest kernel's ELF file, such as a copy of /unix
        #[arg(value_name = "ELF")]
        elf: PathBuf,
        /// Address of an IRIX eframe_s to decode too, decimal or 0x hex
        #[arg(long, value_name = "ADDR")]
        eframe: Option<String>,
        /// vCPU whose address space to read
        #[arg(long, default_value_t = 0)]
        cpu: u32,
    },
    /// Print or launch gdb attached to the runner's uncontended GDB stub port
    Gdb {
        /// ELF file for gdb to read symbols from
        #[arg(long, value_name = "ELF")]
        elf: Option<PathBuf>,
        /// Print the target remote command instead of launching gdb
        #[arg(long)]
        print: bool,
    },
    /// Send a multiplexed raw QMP/HMP or monitor command
    Raw {
        /// QMP command name or JSON object, an HMP line with --hmp; on iris, a monitor command
        #[arg(value_name = "COMMAND")]
        command: String,
        /// Interpret COMMAND as an HMP command line instead of QMP JSON
        #[arg(long)]
        hmp: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ForwardAction {
    /// List configured port forwards
    Ls,
    /// Forward a host loopback port to a guest port
    #[command(after_help = "Example: origami net forward add -m o200 ssh 2222:22/tcp")]
    Add {
        /// Name for the forward: letters, digits, hyphens or underscores
        name: String,
        /// Port mapping as [HOST:]GUEST[/tcp|/udp]
        #[arg(value_name = "[HOST:]GUEST[/PROTO]", value_parser = parse_forward_spec)]
        spec: ForwardSpec,
    },
    /// Remove a port forward
    Rm {
        /// Forward name, as `net forward ls` prints it
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ShareAction {
    /// List configured NFS shares
    Ls,
    /// Share a host folder with the guest over NFS
    #[command(after_help = "Example: origami share add -m o200 work /home/me/work")]
    Add {
        /// The name the guest mounts, as ADDRESS:/NAME
        name: String,
        /// The host folder to share
        #[arg(value_name = "HOSTDIR")]
        host_dir: PathBuf,
    },
    /// Remove a share
    Rm {
        /// Share name, as `share ls` prints it
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SerialAction {
    /// List serial lines for the machine
    Ls,
    /// Read buffered output from a running guest's serial console
    Read {
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Start at this absolute byte offset (default: tail)
        #[arg(long)]
        since: Option<u64>,
        /// Maximum bytes to read
        #[arg(long)]
        max: Option<usize>,
    },
    /// Send text to a running guest's serial console
    #[command(after_help = "Example: origami serial send -m o200 --enter 'uname -a'")]
    Send {
        /// Text to send, as it is
        data: String,
        /// Press Return after the text
        #[arg(long)]
        enter: bool,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
    },
    /// Wait until a pattern appears on a running guest's serial console
    #[command(after_help = "\
Exit status: 0 a pattern matched, 3 timed out, 4 the machine ended, 2 bad
usage, 1 any other error.

Example: origami serial wait -m o200 'login:' 'PANIC:'")]
    Wait {
        /// Text to wait for, matched literally; the first to appear wins
        #[arg(required = true, value_name = "PATTERN")]
        patterns: Vec<String>,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Timeout in milliseconds
        #[arg(long, default_value_t = 30_000)]
        timeout_ms: u64,
        /// Start searching at this absolute byte offset (default: tail)
        #[arg(long)]
        since: Option<u64>,
    },
    /// Copy a local file to a running guest over serial with POSIX cksum verification
    Put {
        /// File on the host to send
        #[arg(value_name = "LOCAL_PATH")]
        local: PathBuf,
        /// Path to write it to on the guest
        #[arg(value_name = "REMOTE_PATH")]
        remote: String,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Wire encoding (auto probes base64 then falls back to uuencode)
        #[arg(long, value_enum, default_value = "auto")]
        encoding: SerialEncodingArg,
        /// Compress payload with gzip on the wire
        #[arg(long)]
        gzip: bool,
    },
    /// Copy a file from a running guest over serial with POSIX cksum verification
    Get {
        /// Path of the file on the guest
        #[arg(value_name = "REMOTE_PATH")]
        remote: String,
        /// Path to write it to on the host
        #[arg(value_name = "LOCAL_PATH")]
        local: PathBuf,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Wire encoding (auto probes base64 then falls back to uuencode)
        #[arg(long, value_enum, default_value = "auto")]
        encoding: SerialEncodingArg,
        /// Compress payload with gzip on the wire
        #[arg(long)]
        gzip: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SerialEncodingArg {
    Auto,
    Uuencode,
    Base64,
}

#[derive(Debug, Subcommand)]
pub enum PortAction {
    /// List configured and live peripheral port bindings
    Ls,
    /// Bind a secondary UART or parallel port (plp0) to a Unix or TCP socket.
    /// Origami listens on it; the peripheral connects
    Bind {
        /// Serial line, as `serial ls` prints it, or plp0
        #[arg(value_name = "PORT")]
        port: String,
        /// Unix socket path, or IP:PORT for TCP
        #[arg(value_name = "SOCKET")]
        socket: String,
        /// Wire protocol (`raw` or `rfc2217`)
        #[arg(long, value_enum, default_value = "raw")]
        protocol: PortProtocol,
    },
    /// Remove a port binding. On a running machine this lasts until it stops.
    /// Stop the machine to remove a saved binding
    #[command(after_help = "Example: origami port unbind -m o200 ioc3_b")]
    Unbind {
        /// Bound port, as `port ls` prints it
        #[arg(value_name = "PORT")]
        port: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum PortProtocol {
    Raw,
    Rfc2217,
}

impl PortProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Rfc2217 => "rfc2217",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum GuestAction {
    /// Classify the active console prompt
    State {
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
    },
    /// Drive guest boot transitions to firmware, login, shell, or desktop
    Boot {
        /// State to bring the guest to
        #[arg(long, value_enum)]
        to: GuestBootTarget,
        /// Account to log in as
        #[arg(long, default_value = "root")]
        user: String,
        /// Password to give if the guest asks for one
        #[arg(long)]
        password: Option<String>,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Timeout in milliseconds
        #[arg(long)]
        timeout_ms: Option<u64>,
        /// Force-release an existing console input lease
        #[arg(long)]
        take_lease: bool,
    },
    /// Execute a command or script inside a normalized guest /bin/sh
    #[command(after_help = "Example: origami guest exec -m o200 'uname -a'")]
    Exec {
        /// Command line to run in the guest's /bin/sh
        #[arg(
            value_name = "COMMAND",
            required_unless_present = "script",
            conflicts_with = "script"
        )]
        command: Option<String>,
        /// Host script file to stage and execute on the guest
        #[arg(long, value_name = "FILE", conflicts_with = "command")]
        script: Option<PathBuf>,
        /// Account to log in as, if the console is at a login prompt
        #[arg(long, default_value = "root")]
        user: String,
        /// Password to give if the guest asks for one
        #[arg(long)]
        password: Option<String>,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Timeout in milliseconds
        #[arg(long)]
        timeout_ms: Option<u64>,
        /// Force-release an existing console input lease
        #[arg(long)]
        take_lease: bool,
    },
    /// Copy a file between host and guest (use guest:<PATH> prefix)
    #[command(after_help = "Example: origami guest cp -m o200 notes.txt guest:/tmp/notes.txt")]
    Cp {
        /// File on the host, or guest:PATH for one on the guest
        #[arg(value_name = "SRC")]
        src: String,
        /// Destination; exactly one of SRC and DST takes guest:
        #[arg(value_name = "DST")]
        dst: String,
        /// Transport selection (auto prefers nfs -> ssh -> tape -> cdrom -> serial)
        #[arg(long, value_enum, default_value = "auto")]
        via: GuestCpVia,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Force-release an existing console input lease
        #[arg(long)]
        take_lease: bool,
    },
    /// Run a TOML console interaction scenario
    Interact {
        /// File of [[step]] tables: expect, send, exec, cp or sleep_ms
        #[arg(value_name = "SCENARIO.toml")]
        scenario: PathBuf,
        /// Serial line (default: primary console)
        #[arg(short = 'l', long, value_name = "UART")]
        line: Option<String>,
        /// Force-release an existing console input lease
        #[arg(long)]
        take_lease: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GuestBootTarget {
    Prom,
    Login,
    Shell,
    Desktop,
}

impl GuestBootTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prom => "prom",
            Self::Login => "login",
            Self::Shell => "shell",
            Self::Desktop => "desktop",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GuestCpVia {
    Auto,
    Nfs,
    Ssh,
    Tape,
    Cdrom,
    Serial,
}

impl GuestCpVia {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Nfs => "nfs",
            Self::Ssh => "ssh",
            Self::Tape => "tape",
            Self::Cdrom => "cdrom",
            Self::Serial => "serial",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ScreenAction {
    /// Capture a PNG screenshot from a display head
    #[command(after_help = "Example: origami screen shot -m octane -o screen.png")]
    Shot {
        /// Write PNG bytes to FILE instead of stdout
        #[arg(short = 'o', long = "output", value_name = "FILE")]
        output: Option<PathBuf>,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
        /// Crop rectangle as x,y,w,h
        #[arg(long, value_name = "x,y,w,h")]
        crop: Option<String>,
        /// Downscale proportionally if wider than W pixels
        #[arg(long, value_name = "W")]
        max_width: Option<u32>,
    },
    /// Read one RGB pixel and the current frame hash
    Pixel {
        /// Pixels from the left edge of the screen
        #[arg(value_name = "X")]
        x: u32,
        /// Pixels from the top edge of the screen
        #[arg(value_name = "Y")]
        y: u32,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Wait for frame-hash stability or golden PNG match
    Wait {
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
        /// Milliseconds the frame hash must remain unchanged
        #[arg(long, default_value_t = 500)]
        quiet_ms: u64,
        /// Maximum wait time in milliseconds
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
        /// Optional golden PNG file to match against
        #[arg(long, value_name = "PNG")]
        golden: Option<PathBuf>,
        /// Maximum mean absolute normalized pixel diff for --golden
        #[arg(long, value_name = "F")]
        max_diff: Option<f64>,
    },
}

#[derive(Debug, Subcommand)]
pub enum InputAction {
    /// Press and release a key by name or single character, or a combination such as ctrl+c
    Key {
        /// Key name such as enter or f1, one character, or ctrl+c
        #[arg(value_name = "KEY")]
        key: String,
        /// How long to hold it down, in milliseconds
        #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(..=origami_host::input::MAX_HOLD_MS))]
        hold_ms: Option<u64>,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Type text using PS/2-paced keystrokes
    Type {
        /// Text to type
        #[arg(value_name = "TEXT")]
        text: String,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Move the pointer to (X, Y), or by (X, Y) with --relative
    Move {
        /// Pixels from the left edge of the screen
        #[arg(value_name = "X", allow_negative_numbers = true)]
        x: i32,
        /// Pixels from the top edge of the screen
        #[arg(value_name = "Y", allow_negative_numbers = true)]
        y: i32,
        /// Send X and Y as mouse motion, right and down being positive
        #[arg(long)]
        relative: bool,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Click a pointer button (optionally moving to X Y first)
    Click {
        /// Where to click, from the left in pixels; omit to click in place
        #[arg(value_name = "X")]
        x: Option<i32>,
        /// Where to click, from the top in pixels
        #[arg(value_name = "Y", requires = "x")]
        y: Option<i32>,
        /// Pointer button (left, middle, right)
        #[arg(long, default_value = "left")]
        button: String,
        /// How long to hold it down, in milliseconds
        #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(..=origami_host::input::MAX_HOLD_MS))]
        hold_ms: Option<u64>,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Press or release a pointer button; it stays down until released
    Button {
        /// Whether to press or release it
        #[arg(value_name = "STATE")]
        state: ButtonState,
        /// Pointer button (left, middle, right)
        #[arg(long, default_value = "left")]
        button: String,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
    /// Drag from (X1, Y1) to (X2, Y2)
    Drag {
        /// Start, in pixels from the left
        #[arg(value_name = "X1")]
        x1: i32,
        /// Start, in pixels from the top
        #[arg(value_name = "Y1")]
        y1: i32,
        /// End, in pixels from the left
        #[arg(value_name = "X2")]
        x2: i32,
        /// End, in pixels from the top
        #[arg(value_name = "Y2")]
        y2: i32,
        /// Pointer button (left, middle, right)
        #[arg(long, default_value = "left")]
        button: String,
        /// Display head index
        #[arg(long, default_value_t = 0)]
        head: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ButtonState {
    Down,
    Up,
}

#[derive(Debug, Subcommand)]
pub enum InstallAction {
    /// Configure install media and private networking without starting the guest
    Init {
        /// Local mirror of the install media; omit to read them over HTTPS
        #[arg(long, value_name = "DIR")]
        media_root: Option<PathBuf>,
        /// Machine MAC, when it has none yet
        #[arg(long)]
        mac: Option<String>,
        /// Software set to install
        #[arg(long, value_enum, default_value = "standard")]
        profile: Profile,
        /// IRIX release to install
        #[arg(long, value_enum, default_value = "6.5.30")]
        release: Release,
    },
    /// Add an optional package source to an installation
    Addon {
        /// Add-on name; mipspro and rad4 need no --source
        #[arg(long)]
        name: String,
        /// Package file or directory on the host, or an https URL
        #[arg(long, value_name = "PATH-OR-URL", requires = "install")]
        source: Option<String>,
        /// Package to install from --source; repeatable
        #[arg(long, action = clap::ArgAction::Append, requires = "source")]
        install: Vec<String>,
        /// Directory within --source to use as its top
        #[arg(long, requires = "source")]
        base: Option<String>,
        /// Directory under that top holding the distribution (default dist)
        #[arg(long, requires = "source")]
        dist: Option<String>,
        /// Local media for a named add-on, the directory containing mipspro/
        #[arg(long, value_name = "DIR", conflicts_with = "source")]
        media_root: Option<PathBuf>,
    },
    /// Check install media without installing IRIX; remote media are only probed
    Check {
        /// Also read remote media and assemble the install tree, as install serve does
        #[arg(long)]
        full: bool,
        /// Path to the Instigator binary
        #[arg(long, value_name = "PATH")]
        instigator: Option<PathBuf>,
    },
    /// Serve installation media until stopped
    Serve {
        /// Path to the Instigator binary
        #[arg(long, value_name = "PATH")]
        instigator: Option<PathBuf>,
    },
    /// At Inst>, install the selected profile and its add-ons, then restart
    Apply,
}

#[derive(Debug, Args)]
pub struct InfoArgs {
    /// Print the resolved engine command instead of machine info
    #[arg(long)]
    pub command: bool,
    /// Packaged QEMU runtime directory or raw Meson build directory
    #[arg(long, value_name = "DIR")]
    pub qemu: Option<PathBuf>,
    #[command(flatten)]
    pub display: DisplayArgs,
    /// With --command, count instructions with shift SHIFT (0..=10), or `off` to not count
    #[arg(long, requires = "command", value_name = "SHIFT|off")]
    pub icount: Option<origami_qemu::runtime::Icount>,
    /// Extra engine argument (repeatable; unsupported and not validated)
    #[arg(long = "engine-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub engine_args: Vec<String>,
}

#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Log stream to read (runner, serial, shares, or a UART name)
    #[arg(short = 's', long, default_value = "runner", value_name = "STREAM")]
    pub stream: String,
    /// Follow appended output
    #[arg(short = 'f', long)]
    pub follow: bool,
    /// Number of trailing lines to show
    #[arg(short = 'n', long, value_name = "LINES")]
    pub lines: Option<usize>,
}

#[derive(Debug, Args)]
pub struct StopArgs {
    /// Kill the engine instead of asking it to quit
    #[arg(short = 'f', long)]
    pub force: bool,
    /// Run `halt -p` in IRIX and wait for the machine to power off
    #[arg(long, conflicts_with = "force")]
    pub halt: bool,
    /// How long --halt waits before giving up and leaving the machine running
    #[arg(long, requires = "halt", default_value_t = 300_000)]
    pub timeout_ms: u64,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("machine_kind").required(true)))]
pub struct CreateArgs {
    /// Destination machine directory
    #[arg(value_name = "DIR")]
    pub dir: PathBuf,
    /// Machine preset from origami presets
    #[arg(long, group = "machine_kind")]
    pub preset: Option<String>,
    /// SGI product instead of a preset, such as origin200; a wrong one lists them
    #[arg(long, value_name = "ID", group = "machine_kind")]
    pub product: Option<String>,
    /// Node boards, each with the one number --processors gives or the usual one
    #[arg(long, value_name = "N", requires = "product", conflicts_with = "module",
          value_parser = clap::value_parser!(u32).range(1..=1024))]
    pub nodes: Option<u32>,
    /// Processors on each node board, such as 2,2
    #[arg(
        long,
        value_name = "N,...",
        value_delimiter = ',',
        requires = "product"
    )]
    pub processors: Option<Vec<u32>>,
    /// A module the machine is made of, by its location, such as 001c04=c-brick:4 or 001c07=c-brick:4,partition=2; repeatable
    #[arg(long, value_name = MODULE, value_parser = parse_module, requires = "product",
          conflicts_with = "processors")]
    pub module: Vec<Module>,
    /// A cable, such as 001c04/link,001r19/2; repeatable, omit for the standard ones
    #[arg(long, value_name = "PORT,PORT", value_parser = parse_cable, requires = "module")]
    pub cable: Vec<Cable>,
    /// Engine to create the machine for; omit for one that can build it
    #[arg(long, value_enum)]
    pub engine: Option<EngineChoice>,
    #[command(flatten)]
    pub options: CreateOptions,
}

impl CreateArgs {
    /// The machine this command line describes.
    pub fn spec(&self) -> Result<MachineSpec, String> {
        let options = &self.options;
        let preset = self.preset.clone().unwrap_or_default();
        let mut spec = MachineSpec::new(&self.dir, preset);
        spec.processor = options.processor.clone();
        spec.memory_per_node_mib = options.memory_per_node;
        spec.graphics = options.graphics.request()?;
        spec.settings = options.hardware.inputs()?;
        spec.identity = IdentityRequest {
            mac: options.mac.clone(),
            emu_id: options.emu_id,
        };
        spec.firmware = FirmwareRequest {
            boot_prom: options.prom.clone(),
            io_prom: options.io_prom.clone(),
        };
        Ok(spec)
    }

    /// The machine by its product, where it is not named by a preset.
    pub fn product(&self) -> Result<Option<ProductRequest>, String> {
        let Some(product) = self.product.clone() else {
            return Ok(None);
        };
        let processors = match (self.nodes, self.processors.as_deref()) {
            (Some(nodes), Some(&[each])) => Some(vec![each; nodes as usize]),
            (Some(_), Some(_)) => return Err("--nodes takes one number in --processors".into()),
            (_, given) => given.map(<[_]>::to_vec),
        };
        Ok(Some(ProductRequest {
            product,
            nodes: self.nodes,
            processors,
            modules: self.module.clone(),
            cables: self.cable.clone(),
        }))
    }
}

#[derive(Debug, Default, Args)]
pub struct CreateOptions {
    /// Local boot PROM instead of a download
    #[arg(long, value_name = "FILE")]
    pub prom: Option<PathBuf>,
    /// Local IO PROM for presets with a BASEIO or GIGAchannel board
    #[arg(long, value_name = "FILE")]
    pub io_prom: Option<PathBuf>,
    /// Processor module, where there is a choice (see origami presets)
    #[arg(long, value_name = "ID")]
    pub processor: Option<String>,
    /// Memory per node in MiB
    #[arg(long, visible_alias = "memory", value_name = "MiB")]
    pub memory_per_node: Option<u32>,
    #[command(flatten)]
    pub graphics: GraphicsArgs,
    /// The machine's Ethernet address, for its identity and onboard network
    #[arg(long, help_heading = "Hardware options")]
    pub mac: Option<String>,
    /// The machine's emu-id, 1 to 2999, which derives the host id and default MAC
    #[arg(long, help_heading = "Hardware options", value_name = "N")]
    pub emu_id: Option<u32>,
    #[command(flatten)]
    pub hardware: HardwareArgs,
}

/// A graphics pipe as `origami presets` lists them.
#[derive(Debug, Default, Args)]
#[command(next_help_heading = "Graphics options")]
pub struct GraphicsArgs {
    /// Graphics product, such as si, v12 or ir2, or none for no graphics;
    /// omit for the preset's
    #[arg(long, value_name = "PRODUCT")]
    pub graphics: Option<String>,
    /// Slot for the pipe, such as io3 or widget-11; omit for the preset's
    /// or the machine's usual slot
    #[arg(long, value_name = "SLOT")]
    pub graphics_slot: Option<String>,
    /// How many pipes of that product the machine fits; see origami presets PRESET
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub graphics_pipes: Option<u32>,
    /// A pipe setting other than its default, such as rm-count=1; repeatable
    #[arg(long = "graphics-setting", value_name = "NAME=VALUE", value_parser = parse_setting)]
    pub graphics_settings: Vec<(String, String)>,
}

impl GraphicsArgs {
    pub fn request(&self) -> Result<GraphicsRequest, String> {
        Ok(GraphicsRequest {
            product: self.graphics.clone(),
            slot: self.graphics_slot.clone(),
            pipes: self.graphics_pipes,
            settings: self.settings()?,
        })
    }

    fn settings(&self) -> Result<BTreeMap<String, String>, String> {
        let mut settings = BTreeMap::new();
        for (key, value) in &self.graphics_settings {
            if settings.insert(key.clone(), value.clone()).is_some() {
                return Err(format!("--graphics-setting {key} given twice"));
            }
        }
        Ok(settings)
    }
}

#[derive(Debug, Default, Args)]
#[command(next_help_heading = "Hardware options")]
pub struct HardwareArgs {
    /// Give a machine input its preset takes, such as board-id-word=0x4000,
    /// prid=0xe24 or, for a list, chassis-eeprom.0=FILE; repeatable.
    /// origami presets PRESET lists them
    #[arg(long = "set", value_name = "NAME[.SLOT]=VALUE", value_parser = parse_setting)]
    pub settings: Vec<(String, String)>,
}

const MODULE: &str = "AT=TYPE:CPUS";

/// `001c04=c-brick:4`, with the processors on each of its node boards and, at
/// the end, `,partition=N`.
fn parse_module(text: &str) -> Result<Module, String> {
    let wrong = || format!("expected {MODULE}, such as 001c04=c-brick:4, got {text}");
    let (at, rest) = text.split_once('=').ok_or_else(wrong)?;
    let (rest, partition) = match rest.split_once(",partition=") {
        Some((rest, number)) => (rest, Some(number.parse().map_err(|_| wrong())?)),
        None => (rest, None),
    };
    let mut parts = rest.split(':');
    let kind = parts.next().unwrap_or_default();
    if at.is_empty() || kind.is_empty() {
        return Err(wrong());
    }
    let nodes = parts.map(|count| count.parse::<u32>());
    Ok(Module {
        at: at.into(),
        kind: kind.into(),
        nodes: nodes.collect::<Result<_, _>>().map_err(|_| wrong())?,
        partition,
    })
}

/// `001c04/link,001r19/2`.
fn parse_cable(text: &str) -> Result<Cable, String> {
    match text.split_once(',') {
        Some((a, b)) if a.contains('/') && b.contains('/') => Ok(Cable {
            ends: [a.into(), b.into()],
        }),
        _ => Err(format!(
            "expected two ports, such as 001c04/link,001r19/2, got {text}"
        )),
    }
}

fn parse_setting(text: &str) -> Result<(String, String), String> {
    let (key, value) = text
        .split_once('=')
        .ok_or_else(|| format!("expected NAME=VALUE, got {text}"))?;
    if key.is_empty() {
        return Err(format!("expected NAME=VALUE, got {text}"));
    }
    Ok((key.into(), value.into()))
}

fn parse_scsi_address(text: &str) -> Result<ScsiAddress, String> {
    let (bus, target) = text.split_once(':').unwrap_or(("0", text));
    let number = |part: &str| {
        part.parse()
            .map_err(|_| format!("expected TARGET or BUS:TARGET, got {text}"))
    };
    Ok(ScsiAddress {
        bus: number(bus.strip_prefix("scsi.").unwrap_or(bus))?,
        target: number(target)?,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardSpec {
    pub host_port: u16,
    pub guest_port: u16,
    pub protocol: Protocol,
}

fn parse_forward_spec(text: &str) -> Result<ForwardSpec, String> {
    let (ports, protocol) = match text.rsplit_once('/') {
        Some((ports, proto)) => {
            let protocol = match proto {
                "tcp" => Protocol::Tcp,
                "udp" => Protocol::Udp,
                other => return Err(format!("expected protocol tcp or udp, got {other}")),
            };
            (ports, protocol)
        }
        None => (text, Protocol::Tcp),
    };
    let (host_port, guest_str) = match ports.split_once(':') {
        Some((host, guest)) => {
            let host_port: u16 = host
                .parse()
                .map_err(|_| format!("invalid host port in '{text}'"))?;
            (host_port, guest)
        }
        None => (0, ports),
    };
    let guest_port: u16 = guest_str
        .parse()
        .map_err(|_| format!("invalid guest port in '{text}'"))?;
    if guest_port == 0 {
        return Err("guest port must be between 1 and 65535".into());
    }
    Ok(ForwardSpec {
        host_port,
        guest_port,
        protocol,
    })
}

impl HardwareArgs {
    pub fn inputs(&self) -> Result<BTreeMap<String, String>, String> {
        let mut inputs = BTreeMap::new();
        for (key, value) in &self.settings {
            if inputs.insert(key.clone(), value.clone()).is_some() {
                return Err(format!("--set {key} given twice"));
            }
        }
        Ok(inputs)
    }
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Run detached with control socket (defaults to --display shm when graphics are enabled)
    #[arg(short = 'd', long)]
    pub detach: bool,
    /// Boot against disposable overlays outside the machine directory
    #[arg(long)]
    pub ephemeral: bool,
    /// Boot with drives detached (diskless to firmware)
    #[arg(long)]
    pub prom_only: bool,
    /// Guest RTC mode (`host`, `vm`, or ISO-8601 timestamp)
    #[arg(long, value_name = "ISO8601|host|vm")]
    pub rtc: Option<String>,
    /// Count instructions with shift SHIFT (0..=10), or `off` to not count
    #[arg(long, value_name = "SHIFT|off")]
    pub icount: Option<origami_qemu::runtime::Icount>,
    /// Engine to run the machine with, from now on
    #[arg(long, value_enum)]
    pub engine: Option<EngineChoice>,
    /// Let the engine fit its own part for one the machine records a part
    /// number or revision of, such as `system` or `graphics/xbow` (repeatable)
    #[arg(long = "stand-in", value_name = "PART")]
    pub stand_ins: Vec<String>,
    /// Packaged QEMU runtime directory or raw Meson build directory
    #[arg(long, value_name = "DIR")]
    pub qemu: Option<PathBuf>,
    /// External iris binary to run instead of the linked-in iris crate
    #[arg(long, value_name = "BIN")]
    pub iris: Option<PathBuf>,
    #[command(flatten)]
    pub display: DisplayArgs,
    /// Start the guest paused until resumed
    #[arg(long)]
    pub hold: bool,
    /// Give the guest no sound
    #[arg(long)]
    pub no_audio: bool,
    /// Write classic libpcap packet captures of forwarded network frames
    #[arg(long, value_name = "FILE")]
    pub pcap: Option<PathBuf>,
    /// Enable QEMU GDB stub on TCP PORT (default ephemeral loopback port when flag is passed)
    #[arg(long, value_name = "PORT", num_args = 0..=1, default_missing_value = "0")]
    pub gdb: Option<u16>,
    /// Extra engine argument, appended after the machine's own extra-args (repeatable)
    #[arg(long = "engine-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub engine_args: Vec<String>,
}

/// What the background runner process is started with.
#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Machine directory
    #[arg(value_name = "DIR")]
    pub dir: PathBuf,
    /// Packaged QEMU runtime directory or raw Meson build directory
    #[arg(long, value_name = "DIR")]
    pub qemu: Option<PathBuf>,
    /// Engine to run the machine with
    #[arg(long, value_enum)]
    pub engine: Option<EngineChoice>,
    /// External iris binary to run instead of the linked-in iris crate
    #[arg(long, value_name = "BIN")]
    pub iris: Option<PathBuf>,
    #[command(flatten)]
    pub display: DisplayArgs,
    /// Extra engine argument, appended after the machine's own extra-args (repeatable)
    #[arg(long = "engine-arg", value_name = "ARG", allow_hyphen_values = true)]
    pub engine_args: Vec<String>,
    /// Start the guest paused until resumed
    #[arg(long)]
    pub hold: bool,
    /// Give the guest no sound
    #[arg(long)]
    pub no_audio: bool,
    /// Boot against disposable overlays outside the machine directory
    #[arg(long)]
    pub ephemeral: bool,
    /// Existing ephemeral scratch directory allocated by a background starter
    #[arg(long, hide = true, value_name = "DIR")]
    pub ephemeral_dir: Option<PathBuf>,
    /// Boot with drives detached (diskless to firmware)
    #[arg(long)]
    pub prom_only: bool,
    /// Guest RTC mode (`host`, `vm`, or ISO-8601 timestamp)
    #[arg(long, value_name = "ISO8601|host|vm")]
    pub rtc: Option<String>,
    /// Count instructions with shift SHIFT (0..=10), or `off` to not count
    #[arg(long, value_name = "SHIFT|off")]
    pub icount: Option<origami_qemu::runtime::Icount>,
    /// Write classic libpcap packet captures of forwarded network frames
    #[arg(long, value_name = "FILE")]
    pub pcap: Option<PathBuf>,
    /// Enable QEMU GDB stub on TCP PORT (default ephemeral loopback port when flag is passed)
    #[arg(long, value_name = "PORT", num_args = 0..=1, default_missing_value = "0")]
    pub gdb: Option<u16>,
    /// `cli` or `app`, for the run record
    #[arg(long, default_value = "cli")]
    pub started_by: String,
    /// Run the machine this file describes, not `machine.toml`; an iris
    /// machine only
    #[arg(long, value_name = "FILE")]
    pub machine_file: Option<PathBuf>,
    /// The machine file is what `machine.toml` said when the start was planned
    #[arg(long, hide = true, requires = "machine_file")]
    pub planned: bool,
    /// Keep the runner and its engine on the host's lifetime
    #[arg(long, hide = true)]
    pub tied_to_host: bool,
    /// Bind the runner's sockets under this directory, and no TCP ports
    #[arg(long, hide = true)]
    pub private_sockets: Option<PathBuf>,
    /// The memory contract to check the machine against before launching
    #[arg(long, hide = true)]
    pub admission: Option<String>,
    /// Write a writable qcow2 image through
    #[arg(long, hide = true)]
    pub qcow2_write_through: bool,
    /// Start with host audio muted
    #[arg(long, hide = true)]
    pub start_muted: bool,
    /// Pause the guest when a disk write runs out of space
    #[arg(long, hide = true)]
    pub detect_disk_full: bool,
    #[arg(long, hide = true)]
    pub qemu_executable: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub qemu_img_executable: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub machine_init_executable: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub qemu_data: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub cache_dir: Option<PathBuf>,
    #[arg(long, hide = true)]
    pub android_release_digest: Option<String>,
    #[arg(long, hide = true)]
    pub instigator_executable: Option<PathBuf>,
}

impl ServeArgs {
    /// The options the starting process asked this runner to run with.
    pub fn runner_options(&self) -> origami_engine::RunnerOptions {
        use origami_engine::{DriveCache, Lifetime, RunnerOptions, Sockets};
        RunnerOptions {
            lifetime: if self.tied_to_host {
                Lifetime::TiedToHost
            } else {
                Lifetime::Detached
            },
            sockets: self
                .private_sockets
                .clone()
                .map_or(Sockets::Ports, Sockets::PrivateDir),
            admission: self.admission.clone(),
            drive_cache: DriveCache {
                qcow2_write_through: self.qcow2_write_through,
            },
            start_muted: self.start_muted,
            start_mute_is_host_silence: false,
            disk_full_detection: self.detect_disk_full,
        }
    }
}

#[derive(Debug, Default, Args)]
pub struct DisplayArgs {
    /// Local window, VNC server, shared-memory display or no graphics
    #[arg(long, value_enum)]
    pub display: Option<DisplayMode>,
    /// VNC TCP port (default 5900)
    #[arg(long, requires = "display", value_parser = clap::value_parser!(u16).range(5900..))]
    pub vnc_port: Option<u16>,
    /// With --display shm: the Vulkan deviceUUID (32 hex digits) of the
    /// viewer's adapter, so QEMU exports scanout memory the viewer imports
    /// without a copy
    #[arg(long, value_name = "UUID", requires = "display")]
    pub display_gpu: Option<GpuUuid>,
}

impl DisplayArgs {
    pub fn resolve(&self, graphics: bool) -> origami_machine::Result<Display> {
        self.resolve_for(graphics, false)
    }

    pub fn resolve_for(&self, graphics: bool, detached: bool) -> origami_machine::Result<Display> {
        let mode = self.display.unwrap_or(if !graphics {
            DisplayMode::None
        } else if detached {
            DisplayMode::Shm
        } else {
            DisplayMode::Local
        });
        if self.vnc_port.is_some() && mode != DisplayMode::Vnc {
            return Err("--vnc-port requires --display vnc".into());
        }
        if self.display_gpu.is_some() && mode != DisplayMode::Shm {
            return Err("--display-gpu requires --display shm".into());
        }
        Ok(match mode {
            DisplayMode::Local => Display::Local,
            DisplayMode::None => Display::None,
            DisplayMode::Shm => Display::Shm {
                gpu: self.display_gpu,
            },
            DisplayMode::Vnc => Display::Vnc {
                port: self.vnc_port.unwrap_or(5900),
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum EngineChoice {
    Qemu,
    Iris,
}

impl EngineChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Qemu => "qemu",
            Self::Iris => "iris",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DisplayMode {
    Local,
    Vnc,
    /// Publish the display through shared memory for origami-gui
    Shm,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DriveKind {
    Disk,
    Cdrom,
    Tape,
}

impl From<DriveKind> for origami_core::DriveKind {
    fn from(kind: DriveKind) -> Self {
        match kind {
            DriveKind::Disk => Self::Disk,
            DriveKind::Cdrom => Self::Cdrom,
            DriveKind::Tape => Self::Tape,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum NetworkMode {
    User,
    None,
    Private,
    Tap,
    Vmnet,
}

impl From<NetworkMode> for origami_core::NetworkMode {
    fn from(mode: NetworkMode) -> Self {
        match mode {
            NetworkMode::User => Self::User,
            NetworkMode::None => Self::None,
            NetworkMode::Private => Self::Private,
            NetworkMode::Tap => Self::Tap,
            NetworkMode::Vmnet => Self::Vmnet,
        }
    }
}

/// The network change `net set` asks for, once its options agree with the mode.
pub fn network_change(
    mode: Option<NetworkMode>,
    endpoint: Option<String>,
    interface: Option<String>,
    share_address: Option<String>,
    subnet: Option<String>,
    mac: Option<String>,
) -> Result<Change, String> {
    use NetworkMode::{Private, Tap, User, Vmnet};
    let Some(mode) = mode else {
        return Ok(Change::SetMac(mac.ok_or("--mode or --mac is required")?));
    };
    if subnet.is_some() && !matches!(mode, User | Private) {
        return Err("--subnet requires --mode user or private".into());
    }
    if endpoint.is_some() && !matches!(mode, Private | Vmnet) {
        return Err("--endpoint requires --mode private or vmnet".into());
    }
    if interface.is_some() && mode != Tap {
        return Err("--interface requires --mode tap".into());
    }
    Ok(Change::SetNetwork(NetworkChange {
        mode: mode.into(),
        endpoint,
        interface,
        share_address,
        subnet,
        mac,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Release {
    #[value(name = "5.3")]
    R5_3,
    #[value(name = "6.2")]
    R6_2,
    #[value(name = "6.5.22")]
    R6_5_22,
    #[value(name = "6.5.30")]
    R6_5_30,
}

impl Release {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::R5_3 => "5.3",
            Self::R6_2 => "6.2",
            Self::R6_5_22 => "6.5.22",
            Self::R6_5_30 => "6.5.30",
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Profile {
    Minimal,
    Standard,
    #[value(hide = true)]
    Base,
    #[value(hide = true)]
    Desktop,
    #[value(hide = true)]
    Development,
}

impl Profile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal | Self::Base => "minimal",
            Self::Standard | Self::Desktop => "standard",
            Self::Development => "development",
        }
    }

    /// The name an earlier release used, when this is one.
    pub fn old_name(self) -> Option<&'static str> {
        match self {
            Self::Base => Some("base"),
            Self::Desktop => Some("desktop"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_forward_spec, Action, Cli, DisplayArgs, ForwardSpec, Protocol};
    use clap::Parser;
    use origami_qemu::runtime::Display;

    #[test]
    fn every_visible_command_and_argument_has_help() {
        fn walk(command: &clap::Command, path: &str, missing: &mut Vec<String>) {
            for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
                if arg.get_help().is_none() {
                    missing.push(format!("{path}: {}", arg.get_id()));
                }
            }
            for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
                let path = format!("{path} {}", sub.get_name());
                if sub.get_about().is_none() {
                    missing.push(path.clone());
                }
                walk(sub, &path, missing);
            }
        }
        let mut command = <Cli as clap::CommandFactory>::command();
        command.build();
        let mut missing = Vec::new();
        walk(&command, "origami", &mut missing);
        assert!(missing.is_empty(), "no help:\n{}", missing.join("\n"));
    }

    #[test]
    fn a_scsi_address_may_name_the_bus() {
        let parse = |text| {
            super::parse_scsi_address(text)
                .ok()
                .map(|a| (a.bus, a.target))
        };
        assert_eq!(parse("2"), Some((0, 2)));
        assert_eq!(parse("1:3"), Some((1, 3)));
        assert_eq!(parse("scsi.1:3"), Some((1, 3)));
        assert_eq!(parse("1:"), None);
    }

    #[test]
    fn a_runner_reads_back_the_options_its_starter_wrote() {
        use origami_engine::{DriveCache, Lifetime, RunnerOptions, Sockets};
        let sent = RunnerOptions {
            lifetime: Lifetime::TiedToHost,
            sockets: Sockets::PrivateDir("/run/s".into()),
            admission: Some(r#"{"engine":"qemu"}"#.into()),
            drive_cache: DriveCache {
                qcow2_write_through: true,
            },
            start_muted: true,
            start_mute_is_host_silence: false,
            disk_full_detection: true,
        };
        let mut argv = vec!["origami".into(), "serve".into(), "/machines/m".into()];
        argv.extend(sent.arguments());
        let Some(Action::Serve(args)) = Cli::try_parse_from(argv).unwrap().command else {
            panic!("expected Serve action");
        };
        assert_eq!(args.runner_options(), sent);
        let Some(Action::Serve(plain)) = Cli::try_parse_from(["origami", "serve", "/m"])
            .unwrap()
            .command
        else {
            panic!("expected Serve action");
        };
        assert_eq!(plain.runner_options(), RunnerOptions::default());
    }

    #[test]
    fn hidden_serve_arguments_carry_the_android_release_digest() {
        let digest = "ab".repeat(32);
        let cli = Cli::try_parse_from([
            "origami",
            "serve",
            "/machines/octane",
            "--android-release-digest",
            &digest,
        ])
        .unwrap();
        let Some(Action::Serve(args)) = cli.command else {
            panic!("expected Serve action");
        };
        assert_eq!(
            args.android_release_digest.as_deref(),
            Some(digest.as_str())
        );
    }

    #[test]
    fn detached_runs_default_to_shm_when_graphics_are_present() {
        let args = DisplayArgs::default();
        assert_eq!(
            args.resolve_for(true, true).unwrap(),
            Display::Shm { gpu: None }
        );
        assert_eq!(args.resolve_for(true, false).unwrap(), Display::Local);
        assert_eq!(args.resolve_for(false, true).unwrap(), Display::None);
    }

    #[test]
    fn forward_spec_parses_host_guest_and_protocol() {
        assert_eq!(
            parse_forward_spec("2222:22/tcp").unwrap(),
            ForwardSpec {
                host_port: 2222,
                guest_port: 22,
                protocol: Protocol::Tcp,
            }
        );
        assert_eq!(
            parse_forward_spec("22/udp").unwrap(),
            ForwardSpec {
                host_port: 0,
                guest_port: 22,
                protocol: Protocol::Udp,
            }
        );
        assert!(parse_forward_spec("0").is_err());
        assert!(parse_forward_spec("22/icmp").is_err());
    }

    #[test]
    fn legacy_flat_commands_are_removed() {
        for legacy in [
            "machines",
            "show",
            "show-command",
            "validate",
            "upgrade",
            "status",
            "drive-create",
            "drive-attach",
            "drive-detach",
            "graphics-set",
            "machine-set",
            "console-set",
            "nvram",
            "network-set",
            "network-forward-add",
            "network-forward-remove",
            "install-init",
            "install-addon",
            "install-check",
            "install-serve",
            "install-apply",
        ] {
            assert!(
                Cli::try_parse_from(["origami", legacy]).is_err(),
                "legacy command {legacy} should not parse"
            );
        }
    }
}
