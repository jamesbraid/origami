//! The Android half of importing: a hardware buffer the producer filled is bound to a Vulkan
//! image and wrapped as a wgpu texture, with no copy. The device is opened through the hal with the
//! buffer extensions added, as in [`super::vulkan`]. The image's ownership moves between the
//! producer's side of the system (the foreign queue family) and ours around each frame.
//!
//! wgpu will not take raw commands in its own encoder, so each barrier is a command buffer of its
//! own, submitted before and after the draw ([`Handoff`]). Nothing here names Android: the
//! extension is a capability, and a device without it opens as it would have.

use ash::vk;
use origami_display::v4::hardware::HardwareBuffer;
use origami_display::v4::wire::{import_reason as why, GpuRegion};
use origami_display::GpuImportError;
use origami_engine::GpuMemory;
use std::any::Any;
use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::hal::api::Vulkan;

const REQUIRED: [&CStr; 2] = [
    ash::android::external_memory_android_hardware_buffer::NAME,
    ash::ext::queue_family_foreign::NAME,
];
/// Named when the device lists them; core in Vulkan 1.1 and up.
const DEPENDENCIES: [&CStr; 3] = [
    ash::khr::external_memory::NAME,
    ash::khr::dedicated_allocation::NAME,
    ash::khr::sampler_ycbcr_conversion::NAME,
];

/// What the opened device was given.
#[derive(Clone, Debug)]
pub struct Caps {
    pub name: String,
    pub enabled: Vec<String>,
}

/// Open the device through the hal with the hardware-buffer extensions added, or say why not.
pub fn open_device(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue, Caps), String> {
    // SAFETY: the caller checked this is a Vulkan adapter; it is only read here.
    let hal = unsafe { adapter.as_hal::<Vulkan>() }.ok_or("not a Vulkan adapter")?;
    let caps = hal.physical_device_capabilities();
    if let Some(missing) = REQUIRED.iter().find(|e| !caps.supports_extension(e)) {
        return Err(format!("the device lacks {}", missing.to_string_lossy()));
    }
    let wanted: Vec<&'static CStr> = REQUIRED
        .into_iter()
        .chain(
            DEPENDENCIES
                .into_iter()
                .filter(|e| caps.supports_extension(e)),
        )
        .collect();
    let callback = Box::new(
        move |args: wgpu::hal::vulkan::CreateDeviceCallbackArgs<'_, '_, '_>| {
            for ext in wanted {
                if !args.extensions.contains(&ext) {
                    args.extensions.push(ext);
                }
            }
        },
    );
    // SAFETY: the features and limits are the ones the adapter was asked for.
    let open = unsafe {
        hal.open_with_callback(
            descriptor.required_features,
            &descriptor.required_limits,
            &descriptor.memory_hints,
            Some(callback),
        )
    }
    .map_err(|e| format!("cannot open the Vulkan device with the buffer extensions: {e:?}"))?;
    drop(hal);
    // SAFETY: `open` came from this adapter with these features.
    let (device, queue) =
        pollster::block_on(async { unsafe { adapter.create_device_from_hal(open, descriptor) } })
            .map_err(|e| format!("cannot open the GPU: {e}"))?;
    // The extensions must be on the device that came out, not only asked for.
    // SAFETY: only reads the hal device's list.
    let enabled: Vec<String> = unsafe { device.as_hal::<Vulkan>() }
        .map(|d| {
            d.enabled_device_extensions()
                .iter()
                .map(|e| e.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    if let Some(e) = REQUIRED
        .iter()
        .find(|e| !enabled.iter().any(|x| x.as_str() == e.to_string_lossy()))
    {
        return Err(format!(
            "the device came up without {}",
            e.to_string_lossy()
        ));
    }
    let name = adapter.get_info().name;
    Ok((device, queue, Caps { name, enabled }))
}

/// A hardware buffer as a sampled texture on the device.
pub struct ImportedHardware {
    pub texture: wgpu::Texture,
    image: vk::Image,
    raw: ash::Device,
    family: u32,
    /// Nothing has taken the image from the producer's side yet.
    fresh: AtomicBool,
}

impl GpuMemory for ImportedHardware {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn refuse(reason: u32, what: &str, e: impl std::fmt::Display) -> GpuImportError {
    GpuImportError::new(reason, format!("{what}: {e}"))
}

fn vk_reason(e: vk::Result) -> u32 {
    match e {
        vk::Result::ERROR_OUT_OF_HOST_MEMORY | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY => why::OOM,
        vk::Result::ERROR_DEVICE_LOST => why::DEVICE_LOST,
        _ => why::REPRESENTATION,
    }
}

/// Import `buffer` (RGBA8, one layer, sampled by the GPU) as the texture `plane` describes. The
/// texture keeps the buffer alive until wgpu has destroyed it.
pub fn import(
    device: &wgpu::Device,
    buffer: HardwareBuffer,
    plane: &GpuRegion,
) -> Result<ImportedHardware, GpuImportError> {
    let ptr = buffer.as_ptr();
    if ptr.is_null() {
        return Err(GpuImportError::new(
            why::CLASS,
            "this host has no hardware buffers",
        ));
    }
    let (width, height) = (plane.width, plane.height);
    // SAFETY: the Vulkan calls follow the extension's rules; the hal device outlives them, and
    // the image and memory are released by the callback after wgpu has dropped the texture.
    unsafe {
        let hal = device
            .as_hal::<Vulkan>()
            .ok_or_else(|| GpuImportError::new(why::CLASS, "not a Vulkan device"))?;
        let raw = hal.raw_device().clone();
        let instance = hal.shared_instance().raw_instance();
        let phys = hal.raw_physical_device();
        let family = hal.queue_family_index();
        let ahb =
            ash::android::external_memory_android_hardware_buffer::Device::new(instance, &raw);
        let mut format = vk::AndroidHardwareBufferFormatPropertiesANDROID::default();
        let mut props =
            vk::AndroidHardwareBufferPropertiesANDROID::default().push_next(&mut format);
        ahb.get_android_hardware_buffer_properties(ptr.cast(), &mut props)
            .map_err(|e| {
                refuse(
                    vk_reason(e),
                    "vkGetAndroidHardwareBufferPropertiesANDROID",
                    e,
                )
            })?;
        let (size, bits) = (props.allocation_size, props.memory_type_bits);
        if format.format != vk::Format::R8G8B8A8_UNORM
            || !format
                .format_features
                .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
        {
            return Err(GpuImportError::new(
                why::REPRESENTATION,
                format!(
                    "the buffer is not sampled RGBA8: format {:?}, external format {:#x}, features {:?}",
                    format.format, format.external_format, format.format_features
                ),
            ));
        }
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::ANDROID_HARDWARE_BUFFER_ANDROID);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external);
        let image = raw
            .create_image(&info, None)
            .map_err(|e| refuse(vk_reason(e), "vkCreateImage", e))?;
        let types = instance.get_physical_device_memory_properties(phys);
        let Some(index) = (0..types.memory_type_count).find(|i| bits & (1 << i) != 0) else {
            raw.destroy_image(image, None);
            return Err(GpuImportError::new(
                why::REPRESENTATION,
                "no memory type fits the buffer",
            ));
        };
        let mut import = vk::ImportAndroidHardwareBufferInfoANDROID::default().buffer(ptr.cast());
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let alloc = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(index)
            .push_next(&mut import)
            .push_next(&mut dedicated);
        let memory = match raw.allocate_memory(&alloc, None) {
            Ok(m) => m,
            Err(e) => {
                raw.destroy_image(image, None);
                return Err(refuse(vk_reason(e), "vkAllocateMemory (import)", e));
            }
        };
        if let Err(e) = raw.bind_image_memory(image, memory, 0) {
            raw.free_memory(memory, None);
            raw.destroy_image(image, None);
            return Err(refuse(vk_reason(e), "vkBindImageMemory", e));
        }
        let release = {
            let raw = raw.clone();
            move || {
                raw.destroy_image(image, None);
                raw.free_memory(memory, None);
                drop(buffer);
            }
        };
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = hal.texture_from_raw(
            image,
            &wgpu::hal::TextureDescriptor {
                label: Some("hardware buffer"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUses::RESOURCE,
                memory_flags: wgpu::hal::MemoryFlags::empty(),
                view_formats: vec![],
            },
            Some(Box::new(release)),
            wgpu::hal::vulkan::TextureMemory::External,
        );
        drop(hal);
        // RESOURCE tells wgpu the image already sits in the sampled layout, so it never
        // transitions it; the barriers of a `Handoff` move it to and from the foreign queue.
        let texture = device.create_texture_from_hal::<Vulkan>(
            texture,
            &wgpu::TextureDescriptor {
                label: Some("hardware buffer"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::TextureUses::RESOURCE,
        );
        Ok(ImportedHardware {
            texture,
            image,
            raw,
            family,
            fresh: AtomicBool::new(true),
        })
    }
}

impl ImportedHardware {
    fn barrier(
        &self,
        device: &wgpu::Device,
        (from, to): (u32, u32),
        layouts: (vk::ImageLayout, vk::ImageLayout),
        stages: (vk::PipelineStageFlags, vk::PipelineStageFlags),
        access: (vk::AccessFlags, vk::AccessFlags),
    ) -> wgpu::CommandBuffer {
        let mut enc = device.create_command_encoder(&Default::default());
        // SAFETY: the callback only records one barrier into the encoder's open command buffer,
        // which holds nothing else.
        unsafe {
            enc.as_hal_mut::<Vulkan, _, _>(|e| {
                let cmd = e.expect("a Vulkan encoder").raw_handle();
                let barrier = vk::ImageMemoryBarrier::default()
                    .old_layout(layouts.0)
                    .new_layout(layouts.1)
                    .src_queue_family_index(from)
                    .dst_queue_family_index(to)
                    .src_access_mask(access.0)
                    .dst_access_mask(access.1)
                    .image(self.image)
                    .subresource_range(
                        vk::ImageSubresourceRange::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .level_count(1)
                            .layer_count(1),
                    );
                self.raw.cmd_pipeline_barrier(
                    cmd,
                    stages.0,
                    stages.1,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                );
            });
        }
        enc.finish()
    }

    /// Take the image from the producer's side before the pass that samples it. The first time
    /// the old layout is undefined, which an acquire from the foreign queue family keeps the
    /// contents through: the producer wrote the buffer before it was imported.
    fn acquire(&self, device: &wgpu::Device) -> wgpu::CommandBuffer {
        let old = if self.fresh.swap(false, Ordering::Relaxed) {
            vk::ImageLayout::UNDEFINED
        } else {
            vk::ImageLayout::GENERAL
        };
        self.barrier(
            device,
            (vk::QUEUE_FAMILY_FOREIGN_EXT, self.family),
            (old, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL),
            (
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
            ),
            (vk::AccessFlags::empty(), vk::AccessFlags::SHADER_READ),
        )
    }

    /// Give the image back after the pass.
    fn release(&self, device: &wgpu::Device) -> wgpu::CommandBuffer {
        self.barrier(
            device,
            (self.family, vk::QUEUE_FAMILY_FOREIGN_EXT),
            (
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::GENERAL,
            ),
            (
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
            ),
            (vk::AccessFlags::SHADER_READ, vk::AccessFlags::empty()),
        )
    }
}

/// The two barriers around one draw of an imported frame: submit [`Handoff::before`] ahead of the
/// view's draw and [`Handoff::after`] behind it, on the same queue, whatever the draw does.
pub struct Handoff {
    acquire: Option<wgpu::CommandBuffer>,
    release: Option<wgpu::CommandBuffer>,
}

impl Handoff {
    /// The barriers for `memory`, or None when it is not a hardware buffer.
    pub fn new(device: &wgpu::Device, memory: &dyn GpuMemory) -> Option<Handoff> {
        let image = memory.as_any().downcast_ref::<ImportedHardware>()?;
        Some(Handoff {
            acquire: Some(image.acquire(device)),
            release: Some(image.release(device)),
        })
    }

    pub fn before(&mut self, queue: &wgpu::Queue) {
        queue.submit(self.acquire.take());
    }

    pub fn after(&mut self, queue: &wgpu::Queue) {
        queue.submit(self.release.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Compose, Gpu, HeadTexture};
    use origami_engine::{FrameUpdate, ImportedUpdate};
    use std::sync::Arc;

    /// A texture made the plain way, standing where an imported one would: the draw does not
    /// care how the texture came to be. Only the foreign-queue barriers need a real import.
    fn stand_in(gpu: &Gpu, w: u32, h: u32, rgba: impl Fn(u32, u32) -> [u8; 4]) -> ImportedHardware {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("stand-in"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut bytes = Vec::new();
        for y in 0..h {
            for x in 0..w {
                bytes.extend(rgba(x, y));
            }
        }
        gpu.queue.write_texture(
            texture.as_image_copy(),
            &bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        // SAFETY: only reads the hal device's function table.
        let raw = unsafe { gpu.device.as_hal::<Vulkan>() }
            .expect("a Vulkan device")
            .raw_device()
            .clone();
        ImportedHardware {
            texture,
            image: vk::Image::null(),
            raw,
            family: 0,
            fresh: AtomicBool::new(true),
        }
    }

    fn read_back(gpu: &Gpu, t: &wgpu::Texture) -> Vec<u8> {
        let (w, h) = (t.width(), t.height());
        let padded = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            t.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        gpu.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        let mapped = buf.slice(..).get_mapped_range().expect("mapped");
        mapped
            .chunks(padded as usize)
            .flat_map(|row| &row[..(w * 4) as usize])
            .copied()
            .collect()
    }

    #[test]
    fn a_hardware_texture_is_drawn_into_the_head_by_its_damaged_lines_only() {
        let Ok(gpu) = Gpu::new() else { return };
        if gpu.adapter.get_info().backend != wgpu::Backend::Vulkan {
            return;
        }
        let frame = |runs| ImportedUpdate {
            update: FrameUpdate {
                seq: 1,
                width: 8,
                height: 4,
                runs,
                resized: false,
            },
            memory: Arc::new(stand_in(&gpu, 8, 4, |x, y| {
                [x as u8 + 1, y as u8 + 10, 200, 255]
            })),
            offset: 0,
            stride: 32,
            bottom_up: false,
            swap_rb: false,
            hold: None,
        };
        let compose = Compose::new(&gpu);
        let first = frame(vec![(0, 4)]);
        let head = HeadTexture::apply_imported(&gpu, &compose, None, &first);
        assert_eq!(head.rows_imported, 4);
        // Rows 1 and 2 of a different picture: the other rows stay.
        let mut second = frame(vec![(1, 3)]);
        second.memory = Arc::new(stand_in(&gpu, 8, 4, |_, _| [9, 8, 7, 255]));
        let head = HeadTexture::apply_imported(&gpu, &compose, Some(head), &second);
        assert_eq!(head.rows_imported, 6);
        let got = read_back(&gpu, &head.texture);
        for y in 0..4usize {
            for x in 0..8usize {
                // The head is blue first: a pixel's bytes are b, g, r, a.
                let want = if (1..3).contains(&y) {
                    [7, 8, 9, 255]
                } else {
                    [200, y as u8 + 10, x as u8 + 1, 255]
                };
                assert_eq!(&got[(y * 8 + x) * 4..][..4], want, "pixel {x},{y}");
            }
        }
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        assert_eq!(gpu.errors.count(), 0);
    }
}
