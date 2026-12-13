//! A host-neutral producer for display protocol version 4: the host is pulled
//! for lines at sample time, or pushes whole pictures when asked.

#[cfg(target_os = "android")]
mod android;
#[cfg(any(target_os = "android", test))]
mod android_protocol;
pub mod capi;
mod control;
mod engine;
mod flow;
#[cfg(any(target_os = "android", test))]
mod handle;
mod input;
mod kinds;
mod lines;
mod plat;
pub mod reference;
mod server;
mod storage;

pub use engine::{now_ns, Config, Engine, HeadSpec, Host, InputEvent};
pub use lines::{Lines, Marks, Waker};
pub use server::{Handle, Producer};
