//! The runner, `origami-host`: it owns a running machine, shares its console
//! among clients through a broker, and serves the control socket. `client`
//! is the other side, for the command line.

pub mod broker;
pub mod client;
pub mod debug;
pub mod display_bridge;
pub mod guest;
mod host;
pub mod input;
mod link;
mod resets;
pub mod rfc2217;
mod runner;
pub mod serial_xfer;
mod tty;

pub use client::SessionInfo;
pub use debug::{
    analyze_hang, iris_cpu, mips64_physical_address, mips64_regs, retain_tlb_entries_mapping,
    DebugBackend, DebugError, IrisDebugBackend, QemuDebugBackend,
};
pub use display_bridge::DisplayBridge;
pub use host::{Host, SerialLineSpec};
pub use input::{InputExecutor, PacingPolicy, RgbFrame, ScreenSource, SteerOpts};
pub use link::{Link, LinkSink};
#[cfg(unix)]
pub use runner::host_private;
pub use runner::{
    apply_host_tuning, host, host_session, serve, Exit, ExtraConsole, Hosted, ServeArgs,
};
