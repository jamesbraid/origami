//! Taking memory QEMU shares into the GPU without copying it.
//!
//! On Vulkan (Linux and Windows, one code path) QEMU allocates host-visible
//! device memory, exports it as a handle, and the device imports that handle
//! as a buffer. On Metal the shared-memory mapping is wrapped as a buffer
//! with no copy. Either way the result is a `wgpu::Buffer` the pass in
//! [`super::compose`] reads in place.
//!
//! What is detected is a capability, not a vendor: the device extension, the
//! handle type's importability for a storage buffer, and an adapter and
//! driver QEMU's export matches. Anything missing leaves the device as it
//! would be without this (and the GUI asks QEMU for plain shared memory).

use origami_display::proto::Region;
#[cfg(target_os = "macos")]
use origami_display::proto::CAP_METAL;
#[cfg(any(target_os = "linux", windows))]
use origami_display::proto::CAP_VULKAN;
use origami_display::v4::gpu_buffers::KindOffer;
use origami_display::v4::hardware::USAGE_GPU_SAMPLED;
use origami_display::v4::regions::GpuSlot;
use origami_display::v4::wire;
use origami_display::{GpuImportError, Handle, Importer, Memory};
use origami_engine::GpuMemory;
use std::any::Any;
use std::io;
use std::sync::Arc;

#[cfg(any(target_os = "linux", target_os = "android", windows))]
use super::android;
#[cfg(windows)]
use super::d3d12;
#[cfg(target_os = "macos")]
use super::metal as native;
#[cfg(any(target_os = "linux", windows))]
use super::vulkan as native;

/// A region on the device, as a storage buffer.
pub struct ImportedBuffer {
    pub buffer: wgpu::Buffer,
    /// What the buffer needs alive besides itself (a Direct3D heap).
    pub keep: Option<Box<dyn Any + Send + Sync>>,
}

impl ImportedBuffer {
    pub fn new(buffer: wgpu::Buffer) -> ImportedBuffer {
        ImportedBuffer { buffer, keep: None }
    }
}

impl GpuMemory for ImportedBuffer {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A slot of GPU memory as a texture: an IOSurface on macOS.
pub struct ImportedTexture {
    pub texture: wgpu::Texture,
}

impl GpuMemory for ImportedTexture {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What the device was opened able to import.
pub enum Kind {
    #[cfg(any(target_os = "linux", windows))]
    Vulkan(native::Caps),
    #[cfg(target_os = "macos")]
    Metal,
    /// Vulkan with the hardware-buffer extensions: the producer's buffers become textures.
    #[cfg(any(target_os = "linux", target_os = "android", windows))]
    Hardware(android::Caps),
    /// Direct3D 12 opens QEMU's shared-memory section as a heap.
    #[cfg(windows)]
    D3d12,
}

pub struct ImportSupport {
    pub kind: Option<Kind>,
    /// Why the device imports nothing, for the debug output.
    pub why_not: String,
}

impl ImportSupport {
    fn none(why: impl Into<String>) -> ImportSupport {
        ImportSupport {
            kind: None,
            why_not: why.into(),
        }
    }

    /// Open the device the adapter offers, with what importing needs added
    /// when `wanted` and the adapter can.
    pub fn open_device(
        adapter: &wgpu::Adapter,
        descriptor: &wgpu::DeviceDescriptor<'_>,
        wanted: bool,
    ) -> Result<(wgpu::Device, wgpu::Queue, ImportSupport), String> {
        let plain = |why: String| {
            pollster::block_on(adapter.request_device(descriptor))
                .map(|(d, q)| (d, q, ImportSupport::none(why)))
                .map_err(|e| format!("cannot open the GPU: {e}"))
        };
        if !wanted {
            return plain(format!("off ({})", super::device::ZERO_COPY_ENV));
        }
        #[cfg(any(target_os = "linux", target_os = "android", windows))]
        if adapter.get_info().backend == wgpu::Backend::Vulkan {
            // Hardware buffers first: a device that has the extensions takes the producer's own
            // buffers, and one that lacks them (every desktop one) opens as it did.
            let not_hardware = match android::open_device(adapter, descriptor) {
                Ok((d, q, caps)) => {
                    return Ok((
                        d,
                        q,
                        ImportSupport {
                            kind: Some(Kind::Hardware(caps)),
                            why_not: String::new(),
                        },
                    ))
                }
                Err(why) => why,
            };
            #[cfg(not(any(target_os = "linux", windows)))]
            return plain(not_hardware);
            #[cfg(any(target_os = "linux", windows))]
            return match native::open_device(adapter, descriptor) {
                Ok((d, q, caps)) => Ok((
                    d,
                    q,
                    ImportSupport {
                        kind: Some(Kind::Vulkan(caps)),
                        why_not: String::new(),
                    },
                )),
                Err(why) => plain(format!("{why}; {not_hardware}")),
            };
        }
        #[cfg(windows)]
        if adapter.get_info().backend == wgpu::Backend::Dx12 {
            let (d, q, _) = plain(String::new())?;
            let support = match d3d12::probe(&d) {
                Ok(()) => ImportSupport {
                    kind: Some(Kind::D3d12),
                    why_not: String::new(),
                },
                Err(why) => ImportSupport::none(why),
            };
            return Ok((d, q, support));
        }
        #[cfg(target_os = "macos")]
        if adapter.get_info().backend == wgpu::Backend::Metal {
            let (d, q, _) = plain(String::new())?;
            return Ok((
                d,
                q,
                ImportSupport {
                    kind: Some(Kind::Metal),
                    why_not: String::new(),
                },
            ));
        }
        plain(format!(
            "the {:?} backend cannot import memory",
            adapter.get_info().backend
        ))
    }

    /// The adapter's `deviceUUID` as `--display-gpu` and `display-shm-gpu`
    /// take it, when QEMU can export on it for this device to import.
    pub fn export_uuid(&self) -> Option<String> {
        match &self.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(c)) => Some(native::hex(&c.device_uuid)),
            _ => None,
        }
    }

    /// One line for the debug output.
    pub fn describe(&self) -> String {
        match &self.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(c)) => format!("vulkan import ({})", c.describe()),
            #[cfg(target_os = "macos")]
            Some(Kind::Metal) => "metal no-copy".to_string(),
            #[cfg(windows)]
            Some(Kind::D3d12) => "d3d12 section heap".to_string(),
            #[cfg(any(target_os = "linux", target_os = "android", windows))]
            Some(Kind::Hardware(c)) => format!("hardware buffers ({})", c.name),
            _ => format!("none: {}", self.why_not),
        }
    }
}

/// Imports QEMU's regions into the device the GUI draws with.
pub struct GpuImporter {
    device: wgpu::Device,
    support: Arc<ImportSupport>,
}

impl GpuImporter {
    /// The importer for `gpu`, or None when its device imports nothing.
    pub fn new(gpu: &super::Gpu) -> Option<Arc<GpuImporter>> {
        gpu.import.kind.as_ref()?;
        Some(Arc::new(GpuImporter {
            device: gpu.device.clone(),
            support: gpu.import.clone(),
        }))
    }
}

#[cfg(any(target_os = "linux", target_os = "android", windows))]
impl GpuImporter {
    fn import_hardware(&self, slot: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
        use origami_display::v4::regions::GpuPlane;
        use origami_display::v4::wire::import_reason as why;
        let GpuPlane::Ahb(plane) = &slot.plane else {
            return Err(GpuImportError::new(
                why::CLASS,
                "not a hardware-buffer slot",
            ));
        };
        let buffer = slot
            .take_hardware_buffer(std::time::Duration::from_secs(2))
            .map_err(|e| GpuImportError::new(why::REPRESENTATION, e))?;
        Ok(Arc::new(android::import(&self.device, buffer, plane)?))
    }
}

#[cfg(target_os = "macos")]
impl GpuImporter {
    fn import_iosurface(
        &self,
        slot: &origami_display::v4::regions::GpuSlot,
    ) -> Result<Arc<dyn GpuMemory>, origami_display::GpuImportError> {
        use origami_display::v4::wire::import_reason as why;
        use origami_display::GpuImportError;
        if !matches!(
            slot.plane,
            origami_display::v4::regions::GpuPlane::Iosurface(_)
        ) {
            return Err(GpuImportError::new(why::CLASS, "not an IOSurface slot"));
        }
        let (w, h) = slot.size_px();
        // The port is ours: the surface lookup does not consume it, so give it back either way.
        let port = slot
            .take_mach_port(std::time::Duration::from_secs(2))
            .map_err(|e| GpuImportError::new(why::REPRESENTATION, e))?;
        let texture = native::iosurface_texture(&self.device, port, w, h);
        origami_display::v4::mach::release(port);
        texture
            .map(|texture| Arc::new(ImportedTexture { texture }) as Arc<dyn GpuMemory>)
            .map_err(|e| GpuImportError::new(why::REPRESENTATION, e))
    }
}

impl Importer for GpuImporter {
    fn caps(&self) -> u32 {
        match self.support.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(_)) => CAP_VULKAN,
            #[cfg(target_os = "macos")]
            Some(Kind::Metal) => CAP_METAL,
            // QEMU's plain sections are what Direct3D opens: no export asked.
            #[cfg(windows)]
            Some(Kind::D3d12) => 0,
            _ => 0,
        }
    }

    fn device_uuid(&self) -> [u8; 16] {
        match &self.support.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(c)) => c.device_uuid,
            _ => [0; 16],
        }
    }

    fn export_uuid(&self) -> Option<[u8; 16]> {
        match &self.support.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(c)) => Some(c.device_uuid),
            _ => None,
        }
    }

    fn accepts(&self, device_uuid: &[u8; 16], driver_uuid: &[u8; 16]) -> Result<(), String> {
        match &self.support.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(c)) => c.accepts(device_uuid, driver_uuid),
            _ => {
                let _ = (device_uuid, driver_uuid);
                Err("this device imports no exported memory".into())
            }
        }
    }

    #[cfg_attr(not(any(target_os = "linux", windows)), allow(unused_variables))]
    fn import(&self, region: &Region, handle: Handle) -> io::Result<Arc<dyn GpuMemory>> {
        match &self.support.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(c)) => {
                let buffer = native::import(&self.device, c, region, handle)?;
                Ok(Arc::new(ImportedBuffer::new(buffer)))
            }
            _ => Err(io::Error::other("this device imports no exported memory")),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    fn wrap(&self, region: &Region, memory: &Arc<dyn Memory>) -> Option<Arc<dyn GpuMemory>> {
        #[cfg(target_os = "macos")]
        if let Some(Kind::Metal) = self.support.kind {
            return match native::wrap(&self.device, memory, region.size) {
                Ok(buffer) => Some(Arc::new(ImportedBuffer::new(buffer))),
                Err(why) => {
                    eprintln!("origami-gui: region {}: {why}; copying", region.id);
                    None
                }
            };
        }
        None
    }

    #[cfg(target_os = "macos")]
    fn mach_start(&self) -> Option<origami_display::v4::session::MachStart> {
        matches!(self.support.kind, Some(Kind::Metal)).then(origami_display::v4::mach::start)
    }

    #[cfg_attr(not(windows), allow(unused_variables))]
    fn open_section(&self, region: &Region, handle: &Handle) -> Result<Arc<dyn GpuMemory>, String> {
        match self.support.kind {
            #[cfg(windows)]
            Some(Kind::D3d12) => match d3d12::open(&self.device, region, handle) {
                Ok(buffer) => Ok(Arc::new(buffer)),
                Err(why) => Err(why.to_string()),
            },
            _ => Err(format!("{} does not open sections", self.name())),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wrap_shm(&self, size: u64, memory: &Arc<dyn Memory>) -> Result<Arc<dyn GpuMemory>, String> {
        let buffer = match &self.support.kind {
            #[cfg(target_os = "macos")]
            Some(Kind::Metal) => native::wrap(&self.device, memory, size),
            #[cfg(target_os = "linux")]
            Some(Kind::Vulkan(c)) => {
                native::import_host(&self.device, c, memory, size).map_err(|e| e.to_string())
            }
            _ => Err(format!(
                "{} cannot read shared memory in place",
                self.name()
            )),
        };
        Ok(Arc::new(ImportedBuffer::new(buffer?)))
    }

    fn gpu_kinds(&self) -> Vec<KindOffer> {
        // The planes this importer draws are blue-first 32-bit ones.
        #[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_variables))]
        let fourcc = [wire::FOURCC_XR24, wire::FOURCC_BGRA];
        match self.support.kind {
            // The texture is RGBA, so the plane says so.
            #[cfg(any(target_os = "linux", target_os = "android", windows))]
            Some(Kind::Hardware(_)) => {
                let mut offer = KindOffer::new(
                    origami_display::v4::gpu_buffers::KIND_AHB,
                    &[wire::FOURCC_AB24],
                );
                offer.usage = USAGE_GPU_SAMPLED;
                vec![offer]
            }
            #[cfg(windows)]
            Some(Kind::D3d12) => vec![KindOffer::new(
                origami_display::v4::gpu_buffers::KIND_D3D12,
                &fourcc,
            )],
            #[cfg(target_os = "macos")]
            Some(Kind::Metal) => vec![KindOffer::new(
                origami_display::v4::gpu_buffers::KIND_IOSURFACE,
                &fourcc,
            )],
            _ => vec![],
        }
    }

    #[cfg_attr(not(windows), allow(unused_variables))]
    fn import_gpu(&self, slot: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
        match self.support.kind {
            #[cfg(any(target_os = "linux", target_os = "android", windows))]
            Some(Kind::Hardware(_)) => self.import_hardware(slot),
            #[cfg(windows)]
            Some(Kind::D3d12) => Ok(Arc::new(d3d12::open_shared(&self.device, slot)?)),
            #[cfg(target_os = "macos")]
            Some(Kind::Metal) => self.import_iosurface(slot),
            _ => Err(GpuImportError::new(
                origami_display::v4::wire::import_reason::CLASS,
                format!("{} imports no GPU slots", self.name()),
            )),
        }
    }

    fn shm_needs_write(&self) -> bool {
        // OpenExistingHeapFromFileMapping is measured on writable sections only.
        #[cfg(windows)]
        if let Some(Kind::D3d12) = self.support.kind {
            return true;
        }
        // The driver pins a host pointer for writing as well as reading.
        #[cfg(target_os = "linux")]
        if let Some(Kind::Vulkan(c)) = &self.support.kind {
            return c.host_align.is_some();
        }
        false
    }

    fn name(&self) -> &'static str {
        match self.support.kind {
            #[cfg(any(target_os = "linux", windows))]
            Some(Kind::Vulkan(_)) => "vulkan import",
            #[cfg(target_os = "macos")]
            Some(Kind::Metal) => "metal no-copy",
            #[cfg(windows)]
            Some(Kind::D3d12) => "d3d12 section heap",
            #[cfg(any(target_os = "linux", target_os = "android", windows))]
            Some(Kind::Hardware(_)) => "hardware buffers",
            _ => "none",
        }
    }
}
