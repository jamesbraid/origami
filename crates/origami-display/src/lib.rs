//! A client of the display protocol, version 3: a machine's pictures arrive
//! as shared memory named by messages on a local socket, and typed input goes
//! back on the same socket. Any engine that speaks the protocol can use it.
//!
//! The boundary is small on purpose, so a reader for a later protocol version
//! can sit behind the same shape: the transport that connects and runs the
//! link, region mapping, the frame and damage source ([`Display`]), the
//! cursor, and the input sender. The wire types are in [`proto`].
//! Nothing here names a window system or a GPU API.

mod control;
mod display;
mod import;
pub mod input;
pub mod proto;
mod region;
mod socket_input;
mod transport;
pub mod v4;

/// Test-only switches, built with the `test-hooks` feature.
#[cfg(feature = "test-hooks")]
pub mod test_hooks {
    /// Refuse the next Android regions as a PowerVR phone's producer made the viewer do.
    pub static BREAK_ANDROID_SESSION: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
}

pub use display::{Display, Stats, Taken};
pub use import::{GpuImportError, Importer};
pub use region::{Handle, Memory};
pub use socket_input::SocketInput;
pub use transport::{
    connect_socket, connect_socket_blocking, run, Conn, Exit, Interrupt, Link, Timing, Uplink,
};
