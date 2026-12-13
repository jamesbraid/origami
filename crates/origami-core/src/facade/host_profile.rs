//! What a host offers and how it behaves, as data the core reads. The shells
//! pick one; the core never asks which operating system it was built for.

use origami_machine::profiles::{AndroidOffering, ANDROID_OFFERINGS};

#[derive(Clone, Copy, Debug)]
pub struct HostProfile {
    /// The offerings this host runs, or every one the engines list.
    pub offerings: Option<&'static [AndroidOffering]>,
    /// Start newly created machines with networking disabled.
    pub offline_by_default: bool,
    /// Hold machines to the host's memory and launch rules.
    pub memory_admission: bool,
    /// Engines whose firmware the person supplies, such as Iris's PROM on Android.
    pub user_firmware_engines: &'static [&'static str],
    /// Delete a machine under the library lock instead of moving it to the trash.
    pub guarded_removal: bool,
}

impl HostProfile {
    pub const fn desktop() -> Self {
        Self {
            offerings: None,
            offline_by_default: false,
            memory_admission: false,
            user_firmware_engines: &[],
            guarded_removal: false,
        }
    }

    pub const fn android() -> Self {
        Self {
            offerings: Some(ANDROID_OFFERINGS),
            offline_by_default: true,
            memory_admission: true,
            user_firmware_engines: &["iris"],
            guarded_removal: true,
        }
    }

    /// The profile of the platform this build runs on.
    pub const fn host() -> Self {
        if cfg!(target_os = "android") {
            Self::android()
        } else {
            Self::desktop()
        }
    }
}
