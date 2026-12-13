//! A host-neutral producer for display protocol version 4: the host is pulled
//! for lines at sample time, or pushes whole pictures when asked.

mod ahb;
#[cfg(target_os = "android")]
#[path = "ahb_ndk.rs"]
mod ahb_native;
#[cfg(not(target_os = "android"))]
#[path = "ahb_stub.rs"]
mod ahb_native;
pub mod capi;
mod control;
mod engine;
mod flow;
#[cfg(any(target_os = "android", test))]
mod handle;
mod input;
mod kinds;
mod lines;
mod path;
mod plat;
pub mod reference;
mod server;
mod steer;
mod storage;

pub use engine::{now_ns, Config, Engine, GpuAdapter, HeadSpec, Host, InputEvent, LogLevel};
pub use lines::{Lines, Marks, Waker};
pub use path::{GpuFault, GpuFaultKind, GpuState};
pub use server::{Handle, Producer};
