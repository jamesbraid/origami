//! What a host offers and how it behaves, as data the core reads. The shells
//! pick one; the core never asks which operating system it was built for.

use super::Platform;
use crate::NetworkMode;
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
    /// The Bridged mode this host runs (a tap device or socket_vmnet), if any.
    pub bridged_mode: Option<NetworkMode>,
    /// The network modes a machine may start in, or any.
    pub startable_modes: Option<&'static [NetworkMode]>,
    /// Media are copied into the library, never used in place.
    pub media_copied_in: bool,
    /// Build a new machine in a private folder and publish it once its media are copied and checked.
    pub publish_after_copy: bool,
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
            bridged_mode: Some(NetworkMode::Tap),
            startable_modes: None,
            media_copied_in: false,
            publish_after_copy: false,
            guarded_removal: false,
        }
    }

    pub const fn android() -> Self {
        Self {
            offerings: Some(ANDROID_OFFERINGS),
            offline_by_default: true,
            memory_admission: true,
            user_firmware_engines: &["iris"],
            bridged_mode: None,
            startable_modes: Some(&[NetworkMode::None, NetworkMode::User]),
            media_copied_in: true,
            publish_after_copy: true,
            guarded_removal: true,
        }
    }

    /// The profile of `platform`; the desktops differ only in how Bridged is done.
    pub fn for_platform(platform: Platform) -> Self {
        match platform {
            Platform::Android => Self::android(),
            Platform::Macos => Self {
                bridged_mode: Some(NetworkMode::Vmnet),
                ..Self::desktop()
            },
            Platform::Windows | Platform::Linux => Self::desktop(),
        }
    }

    /// The profile of the platform this build runs on.
    pub const fn host() -> Self {
        if cfg!(target_os = "android") {
            Self::android()
        } else if cfg!(target_os = "macos") {
            Self {
                bridged_mode: Some(NetworkMode::Vmnet),
                ..Self::desktop()
            }
        } else {
            Self::desktop()
        }
    }
}
