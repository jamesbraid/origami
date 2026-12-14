//! Bindings for `origami-core`, in two planes.
//!
//! The control plane is UniFFI: `OrigamiCore`, `OrigamiMachine`,
//! `OrigamiOperation`, the observer, records and `CoreError`, for Swift and
//! C#. The frame plane is a small C ABI (`include/origami_frame.h`) for
//! pixels, the wake-up, input and presenting into a window, which UniFFI
//! cannot express without a copy per frame. `OrigamiMachine::frame_plane_handle`
//! joins them.

macro_rules! mirror {
    ($name:ident, $core:ty, $($v:ident),*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
        pub enum $name { $($v),* }
        impl From<$core> for $name {
            fn from(v: $core) -> Self { match v { $(<$core>::$v => Self::$v),* } }
        }
        impl From<$name> for $core {
            fn from(v: $name) -> Self { match v { $($name::$v => <$core>::$v),* } }
        }
    };
}

mod control;
#[cfg(feature = "render")]
mod cube;
mod engines;
mod flow;
mod frame;
#[cfg(all(target_os = "android", feature = "render"))]
mod jni;
mod keys;
#[cfg(all(unix, any(target_os = "android", test)))]
mod stderr_log;
mod terminal;
mod ux;
#[cfg(any(all(target_os = "android", feature = "render"), test))]
mod view_handle;
mod wake;
mod window_hold;
mod workspace;

pub use control::*;
#[cfg(feature = "render")]
pub use cube::*;
pub use flow::*;
pub use frame::*;
pub use keys::{origami_key, OrigamiKey};
pub use terminal::*;
pub use ux::*;
pub use workspace::*;

uniffi::setup_scaffolding!();
