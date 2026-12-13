//! Display protocol version 4: wire layouts, framing, regions, the viewer
//! session and the `qemu.test` extension.

pub mod attach;
pub mod follow;
#[cfg(target_os = "macos")]
pub mod mach;
pub mod serve;
pub mod session;
pub mod viewer;

// Moved to origami-display-wire, which the producer shares; the old paths still work.
pub use origami_display_wire::{gpu_buffers, hardware, regions, sys, testext, transport, wire};
