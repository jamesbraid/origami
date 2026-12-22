//! The runner, `origami-host`: it owns a running machine, shares its console
//! among clients through a broker, and serves the control socket. `client`
//! is the other side, for the command line.

pub mod broker;
pub mod client;
pub mod guest;
mod host;
mod link;
mod resets;
pub mod rfc2217;
mod runner;
pub mod serial_xfer;
mod tty;

pub use client::SessionInfo;
pub use host::{Host, SerialLineSpec};
pub use link::{Link, LinkSink};
#[cfg(unix)]
pub use runner::host_private;
pub use runner::{apply_host_tuning, host, serve, Exit, ExtraConsole, Hosted, ServeArgs};
