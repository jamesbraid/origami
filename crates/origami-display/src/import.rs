//! How the GUI's GPU takes a region without copying it. The engine does not
//! know a graphics API: it hands each region QEMU passes to an [`Importer`]
//! and keeps what comes back beside the region's mapping.

use crate::proto::Region;
use crate::region::{Handle, Memory};
use crate::v4::gpu_buffers::KindOffer;
use crate::v4::regions::GpuSlot;
use origami_engine::GpuMemory;
use std::io;
use std::sync::Arc;

/// Why a GPU slot could not be imported: `reason` is the `IMPORT_FAILED` code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuImportError {
    pub reason: u32,
    pub why: String,
}

impl GpuImportError {
    pub fn new(reason: u32, why: impl Into<String>) -> GpuImportError {
        GpuImportError {
            reason,
            why: why.into(),
        }
    }
}

pub trait Importer: Send + Sync {
    /// The `HELLO` capability bits this importer earns (`CAP_VULKAN`,
    /// `CAP_METAL`).
    fn caps(&self) -> u32;

    /// The adapter's Vulkan `deviceUUID` for `HELLO`, zero for Metal.
    fn device_uuid(&self) -> [u8; 16];

    /// The adapter QEMU should export on, if this importer imports exported
    /// memory at all: what the runtime passes as `display-shm-gpu`.
    fn export_uuid(&self) -> Option<[u8; 16]>;

    /// Whether memory QEMU exported on `device_uuid` and `driver_uuid` can be
    /// imported here. The error says why not.
    fn accepts(&self, device_uuid: &[u8; 16], driver_uuid: &[u8; 16]) -> Result<(), String>;

    /// Import a region QEMU allocated as exportable GPU memory (backends 1
    /// and 2). The handle is consumed either way.
    fn import(&self, region: &Region, handle: Handle) -> io::Result<Arc<dyn GpuMemory>>;

    /// Wrap a region that is plain shared memory for the GPU without copying
    /// it, where the API can (Metal). None leaves the region to the copying
    /// path.
    fn wrap(&self, region: &Region, memory: &Arc<dyn Memory>) -> Option<Arc<dyn GpuMemory>>;

    /// Take plain shared memory from its handle before it is mapped, where
    /// the API opens the section itself (Direct3D 12). An error, saying why,
    /// leaves it to `wrap`.
    fn open_section(
        &self,
        _region: &Region,
        _handle: &Handle,
    ) -> Result<Arc<dyn GpuMemory>, String> {
        Err("this GPU does not open shared-memory sections".into())
    }

    /// Version 4: `size` bytes of mapped shared memory as GPU memory with no
    /// copy (Metal, Vulkan host memory). An error, saying why, leaves it to
    /// CPU upload.
    fn wrap_shm(
        &self,
        _size: u64,
        _memory: &Arc<dyn Memory>,
    ) -> Result<Arc<dyn GpuMemory>, String> {
        Err("this GPU cannot read shared memory in place".into())
    }

    /// Version 4: whether `wrap_shm` needs slots mapped writable, because the
    /// API refuses read-only memory. The viewer then asks for `RW_PIXELS`.
    fn shm_needs_write(&self) -> bool {
        false
    }

    /// Version 4: the kinds of GPU slot this importer can import now, as
    /// measured on its own device. The viewer offers each in `HELLO`.
    fn gpu_kinds(&self) -> Vec<KindOffer> {
        vec![]
    }

    /// Version 4: import a slot the producer's GPU drew. The slot keeps its
    /// handle; take a copy of it if the API consumes one.
    fn import_gpu(&self, _slot: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
        Err(GpuImportError::new(
            crate::v4::wire::import_reason::CLASS,
            "this GPU imports no GPU slots",
        ))
    }

    /// macOS: how the Mach ports of IOSurface slots reach this viewer. Offered only
    /// with `gpu_class`.
    fn mach_start(&self) -> Option<crate::v4::session::MachStart> {
        None
    }

    /// A few words naming the way regions reach the GPU, for the debug output.
    fn name(&self) -> &'static str;
}
