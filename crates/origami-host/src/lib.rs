//! The runner, `origami-host`: it owns a running machine, shares its console
//! among clients through a broker, and serves the control socket. `client`
//! is the other side, for the command line.

pub mod broker;
pub mod client;
mod host;
mod link;
mod resets;
mod runner;
mod tty;

pub use host::Host;
pub use link::{Link, LinkSink};
#[cfg(unix)]
pub use runner::host_private;
pub use runner::{host, serve, Exit, Hosted, ServeArgs};
