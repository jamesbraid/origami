//! The display side of the control plane: counters, the display backend, screendumps,
//! the frame plane's handle and version, and the behaviour table.

use super::*;

/// The ABI version of the frame plane (`origami_frame.h`).
#[uniffi::export]
pub fn origami_frame_plane_version() -> u32 {
    crate::frame::ABI_VERSION
}

/// What the machine window must show, as one JSON document (see
/// `origami_core::behaviour`): the table each app's self-test drives.
#[cfg(feature = "fake")]
#[uniffi::export]
pub fn origami_behaviour_json() -> String {
    origami_core::behaviour::JSON.to_owned()
}

/// Whether a row can run here and what is wrong with what a self-test read
/// back (see `origami_core::behaviour::evaluate`): JSON in, JSON out.
#[cfg(feature = "fake")]
#[uniffi::export]
pub fn origami_behaviour_evaluate(request: String) -> String {
    origami_core::behaviour::evaluate(&request)
}

#[cfg(target_os = "android")]
#[uniffi::export]
impl OrigamiCore {
    /// Permit the copy renderer for subsequent starts after the user enables it.
    pub fn set_android_copy_mode(&self, enabled: bool) {
        #[cfg(all(target_os = "android", feature = "qemu", not(feature = "fake")))]
        self.android.set_copy_mode(enabled);
        #[cfg(any(feature = "fake", not(feature = "qemu")))]
        let _ = enabled;
    }
}

#[cfg(target_os = "android")]
#[derive(uniffi::Record)]
pub struct OrigamiDisplayCounters {
    pub frames: u64,
    pub lines: u64,
    pub imported_lines: u64,
    pub copied_bytes: u64,
}

#[cfg(target_os = "android")]
#[uniffi::export]
impl OrigamiMachine {
    /// Whether the running machine has an in-process display source.
    pub fn android_has_frame_source(&self) -> bool {
        self.0.has_frame_source()
    }

    /// Counts frames and bytes when the current display path can measure them.
    pub fn android_display_counters(&self) -> Option<OrigamiDisplayCounters> {
        self.0.frame_stats().map(|stats| OrigamiDisplayCounters {
            frames: stats.frames,
            lines: stats.lines,
            imported_lines: stats.imported_lines,
            copied_bytes: stats.copied_bytes,
        })
    }
}

#[uniffi::export]
impl OrigamiMachine {
    /// How pictures reach the GPU, such as "imported, gpu (iosurface)", or
    /// why they are copied; None before the first picture.
    pub fn display_backend(&self) -> Option<String> {
        self.0.display_backend()
    }

    pub fn screendump(&self, head: u32, path: String) -> Res<()> {
        Ok(self
            .0
            .screendump(head as usize, std::path::Path::new(&path))?)
    }

    /// An owned `origami_machine*` for the C frame plane, as an integer. The
    /// caller releases it with `origami_machine_release`.
    pub fn frame_plane_handle(&self) -> u64 {
        crate::frame::retain_machine(&self.0) as usize as u64
    }
}
