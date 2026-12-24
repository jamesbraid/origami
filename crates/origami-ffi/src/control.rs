//! The UniFFI control plane over the facade. Names carry an `Origami` prefix
//! so they cannot collide with platform frameworks. One module per topic; the
//! types stay reachable as `control::*`.

use crate::engines;
use crate::keys::OrigamiKey;
use origami_core::facade as f;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

mod catalogue;
mod core;
mod display;
mod machine;
mod media;
mod modules;
mod words;

pub use self::catalogue::*;
pub use self::core::*;
pub use self::display::*;
pub use self::machine::*;
pub use self::media::*;
pub use self::modules::*;
pub use self::words::*;
