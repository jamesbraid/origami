//! The iris engine: machines the iris emulator runs, behind the engine
//! interface.
//!
//! iris runs linked into the runner process (`origami _serve`), never in the
//! process that launches it. [`IrisEngine`] is the launching side and links no
//! iris code; the `runner` feature adds [`runner`], which builds the machine
//! in the runner and hosts it.

mod clock;
pub mod config;
mod describe;
pub mod display;
mod engine;
pub mod external;
pub mod nvram;
#[cfg(unix)]
mod overlay;
mod session;

#[cfg(feature = "runner")]
mod keys;
#[cfg(feature = "runner")]
mod publish;
#[cfg(feature = "runner")]
pub mod runner;

/// The engine id, and the key of this engine's data in its description.
pub const ENGINE: &str = "iris";

pub use engine::IrisEngine;

/// Launch options for an Iris machine hosted by the runner.
pub struct ServeOptions {
    pub foreground: bool,
    pub hold: bool,
    pub display: bool,
    pub no_audio: bool,
    /// Discard what the guest writes, to its disks and its settings.
    pub ephemeral: bool,
    /// The directory a background starter made for the disposable run.
    pub ephemeral_dir: Option<std::path::PathBuf>,
    /// The machine file given is what `machine.toml` said when the start was planned.
    pub planned: bool,
    pub runner: origami_engine::RunnerOptions,
}

/// Where a machine in `dir` serves its display, in a directory of its own because the
/// producer binds only in one nobody else can write; the temp directory when the
/// path is too long, as for QEMU's display socket.
pub fn display_socket(dir: &std::path::Path) -> std::path::PathBuf {
    let dir = &origami_qemu::runtime::plain_path(dir);
    let own = dir.join("state").join("display").join("v4.sock");
    // A sockaddr_un holds 104 bytes on macOS and 108 on Linux.
    if own.as_os_str().len() <= SOCKET_PATH_MAX {
        return own;
    }
    let base = if cfg!(windows) {
        std::env::temp_dir()
    } else {
        std::path::PathBuf::from("/tmp")
    };
    base.join(origami_qemu::runtime::shm_name(dir))
        .join("v4.sock")
}

/// The longest socket path the hosts take: a `sockaddr_un` holds 104 bytes on macOS.
pub(crate) const SOCKET_PATH_MAX: usize = 100;

#[cfg(feature = "runner")]
mod shares_nat;
