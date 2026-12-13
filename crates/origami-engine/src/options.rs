//! What a runner process is started with, one option per behaviour. A host
//! picks values from its profile; nothing here asks which platform it is.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Whether the runner outlives the process that started it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lifetime {
    /// It keeps running after its starter exits.
    #[default]
    Detached,
    /// It and its engine are killed when the starter dies.
    TiedToHost,
}

/// Where the runner's control, console and display endpoints live.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sockets {
    /// Loopback TCP ports, found when the machine starts.
    #[default]
    Ports,
    /// Unix sockets under a directory only the host can enter, and no ports.
    PrivateDir(PathBuf),
}

impl Sockets {
    /// The private directory, if sockets are private.
    pub fn private_dir(&self) -> Option<&Path> {
        match self {
            Self::Ports => None,
            Self::PrivateDir(root) => Some(root),
        }
    }
}

/// The cache mode drives get, by image format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveCache {
    /// Write a writable qcow2 image through, so a killed engine loses no
    /// write the guest saw complete.
    pub qcow2_write_through: bool,
}

/// The runner's start-up options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerOptions {
    pub lifetime: Lifetime,
    pub sockets: Sockets,
    /// The memory contract the runner checks against the machine before it
    /// launches, as the host serialised it; none is checked when absent.
    pub admission: Option<String>,
    pub drive_cache: DriveCache,
    /// Start with host audio muted, until the host unmutes it.
    pub start_muted: bool,
    /// The host app, not the person, asked for the muted start and lifts it
    /// itself, so the machine does not report it as the person's mute.
    pub start_mute_is_host_silence: bool,
    /// Pause the guest when a disk write fails for lack of space, and report
    /// it as a run problem.
    pub disk_full_detection: bool,
}

impl RunnerOptions {
    /// What the desktop apps start runners with: the defaults, plus a pause
    /// and a message when a disk write runs out of space.
    pub fn desktop() -> Self {
        Self {
            disk_full_detection: true,
            ..Self::default()
        }
    }

    /// What the Android app starts QEMU runners with: tied to the app,
    /// private sockets, qcow2 write-through. Its memory contract is added per start.
    pub fn android(socket_root: impl Into<PathBuf>) -> Self {
        Self {
            lifetime: Lifetime::TiedToHost,
            sockets: Sockets::PrivateDir(socket_root.into()),
            admission: None,
            drive_cache: DriveCache {
                qcow2_write_through: true,
            },
            start_muted: true,
            start_mute_is_host_silence: true,
            disk_full_detection: true,
        }
    }

    /// How a machine started with these options has its host audio.
    pub fn start_mute(&self) -> crate::StartMute {
        match (self.start_muted, self.start_mute_is_host_silence) {
            (false, _) => crate::StartMute::No,
            (true, false) => crate::StartMute::User,
            (true, true) => crate::StartMute::Host,
        }
    }

    /// The runner's command-line arguments for these options.
    pub fn arguments(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        if self.lifetime == Lifetime::TiedToHost {
            args.push("--tied-to-host".into());
        }
        if let Sockets::PrivateDir(root) = &self.sockets {
            args.push("--private-sockets".into());
            args.push(root.into());
        }
        if let Some(contract) = &self.admission {
            args.push("--admission".into());
            args.push(contract.into());
        }
        if self.drive_cache.qcow2_write_through {
            args.push("--qcow2-write-through".into());
        }
        if self.start_muted {
            args.push("--start-muted".into());
        }
        if self.disk_full_detection {
            args.push("--detect-disk-full".into());
        }
        args
    }

    /// These options with `contract` as the admission.
    pub fn with_admission(&self, contract: Option<String>) -> Self {
        Self {
            admission: contract,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_options_add_no_arguments() {
        assert!(RunnerOptions::default().arguments().is_empty());
    }

    #[test]
    fn the_desktop_set_only_adds_disk_full_detection() {
        let options = RunnerOptions::desktop();
        assert!(options.disk_full_detection);
        assert_eq!(
            RunnerOptions {
                disk_full_detection: false,
                ..options
            },
            RunnerOptions::default()
        );
    }

    #[test]
    fn the_android_set_is_tied_private_and_writes_through() {
        let options = RunnerOptions::android("/data/s");
        assert_eq!(options.lifetime, Lifetime::TiedToHost);
        assert_eq!(options.sockets.private_dir(), Some(Path::new("/data/s")));
        assert!(options.drive_cache.qcow2_write_through);
        assert_eq!(options.admission, None);
        assert!(options.start_muted && options.disk_full_detection);
        assert_eq!(options.start_mute(), crate::StartMute::Host);
        assert_eq!(
            RunnerOptions {
                start_muted: true,
                ..RunnerOptions::default()
            }
            .start_mute(),
            crate::StartMute::User
        );
    }

    #[test]
    fn every_option_is_its_own_argument() {
        let options = RunnerOptions {
            lifetime: Lifetime::TiedToHost,
            sockets: Sockets::PrivateDir("/run/s".into()),
            admission: Some("{}".into()),
            drive_cache: DriveCache {
                qcow2_write_through: true,
            },
            start_muted: true,
            start_mute_is_host_silence: false,
            disk_full_detection: true,
        };
        let args: Vec<_> = options
            .arguments()
            .iter()
            .map(|a| a.to_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            args,
            [
                "--tied-to-host",
                "--private-sockets",
                "/run/s",
                "--admission",
                "{}",
                "--qcow2-write-through",
                "--start-muted",
                "--detect-disk-full"
            ]
        );
    }
}
