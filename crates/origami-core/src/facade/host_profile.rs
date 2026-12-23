//! What a host offers and how it behaves, as data the core reads. The shells
//! pick one; the core never asks which operating system it was built for.

use super::Platform;
use crate::NetworkMode;
use origami_machine::profiles::{AndroidConfiguration, ANDROID_CONFIGURATIONS};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct HostProfile {
    /// The platform whose words this host shows, such as how Bridged is set up.
    pub platform: Platform,
    /// The configurations this host runs, or every one the engines list.
    pub offerings: Option<&'static [AndroidConfiguration]>,
    /// Start newly created machines with networking disabled.
    pub offline_by_default: bool,
    /// Hold machines to the host's memory and launch rules.
    pub memory_admission: bool,
    /// Engines whose firmware the person supplies; none now that Iris embeds its PROMs.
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
    /// Words name the device the machine runs on, not a computer.
    pub device_words: bool,
    /// How long a blank screen waits before it counts as no picture; none means
    /// at once. A host that is slow to show a first frame waits.
    pub no_picture_after: Option<Duration>,
    /// The version list names the install server even when none is set up.
    pub lists_install_server: bool,
}

impl HostProfile {
    pub const fn desktop() -> Self {
        Self {
            platform: Platform::Linux,
            offerings: None,
            offline_by_default: false,
            memory_admission: false,
            user_firmware_engines: &[],
            bridged_mode: Some(NetworkMode::Tap),
            startable_modes: None,
            media_copied_in: false,
            publish_after_copy: false,
            guarded_removal: false,
            device_words: false,
            no_picture_after: None,
            lists_install_server: false,
        }
    }

    pub const fn android() -> Self {
        Self {
            platform: Platform::Android,
            offerings: Some(ANDROID_CONFIGURATIONS),
            offline_by_default: true,
            memory_admission: true,
            user_firmware_engines: &[],
            bridged_mode: None,
            startable_modes: Some(&[NetworkMode::None, NetworkMode::User, NetworkMode::Private]),
            media_copied_in: true,
            publish_after_copy: true,
            guarded_removal: true,
            device_words: true,
            no_picture_after: Some(Duration::from_secs(90)),
            lists_install_server: true,
        }
    }

    /// The profile of `platform`; the desktops differ only in how Bridged is done.
    pub const fn for_platform(platform: Platform) -> Self {
        match platform {
            Platform::Android => Self::android(),
            Platform::Macos => Self {
                platform: Platform::Macos,
                bridged_mode: Some(NetworkMode::Vmnet),
                ..Self::desktop()
            },
            Platform::Windows => Self {
                platform: Platform::Windows,
                ..Self::desktop()
            },
            Platform::Linux => Self::desktop(),
        }
    }

    /// The profile of the platform this build runs on.
    pub const fn host() -> Self {
        Self::for_platform(Platform::host())
    }
}

/// Where the engines' programs and the machine library are, as the shell
/// found them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostLayout {
    /// The folder whose children are machine directories.
    pub library_root: PathBuf,
    /// Installed engine files at known paths, as an app package lays them
    /// out; none where the engines sit beside this program.
    pub installed: Option<InstalledLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledLayout {
    pub native_dir: PathBuf,
    pub qemu_data: PathBuf,
    pub release_digest: String,
    /// Where downloaded media and firmware are kept.
    pub media_cache: PathBuf,
    /// A private folder for the runners' sockets.
    pub socket_root: PathBuf,
}

impl HostLayout {
    /// The desktop layout: engines beside this program.
    pub fn desktop(library_root: impl Into<PathBuf>) -> Self {
        Self {
            library_root: library_root.into(),
            installed: None,
        }
    }
}
