//! A host-neutral producer for display protocol version 4: the host is pulled
//! for lines at sample time, or pushes whole pictures when asked.

mod ahb;
#[cfg(target_os = "android")]
#[path = "ahb_ndk.rs"]
mod ahb_native;
#[cfg(not(target_os = "android"))]
#[path = "ahb_stub.rs"]
mod ahb_native;
mod board;
pub mod capi;
mod control;
mod engine;
mod flow;
mod gpu_kinds;
#[cfg(any(target_os = "android", test))]
mod handle;
mod input;
mod kinds;
mod lines;
#[cfg(target_os = "macos")]
mod mach;
mod path;
mod plat;
pub mod reference;
pub mod reference_board;
mod server;
mod steer;
mod storage;

pub use board::{Completer, GpuHandle, GpuImage};
pub use engine::{now_ns, Config, Engine, GpuAdapter, HeadSpec, Host, InputEvent, LogLevel};
pub use lines::{Lines, Marks, Waker};
#[cfg(target_os = "macos")]
pub use mach::MachPort;
pub use path::{GpuFault, GpuFaultKind, GpuState};
pub use server::{Handle, Producer};
