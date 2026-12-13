//! A hardware buffer the producer filled, bound to a Vulkan image and wrapped as a wgpu texture
//! with no copy. [`Handoff`] moves the image between the foreign queue family and ours around a draw.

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

    /// Take the image from the producer's side before the pass that samples it. The first old
    /// layout is undefined, which an acquire from the foreign family keeps the contents through.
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
        // SAFETY: only reads the hal device's function table and the texture's handle.
        let (raw, family) = unsafe {
            let hal = gpu.device.as_hal::<Vulkan>().expect("a Vulkan device");
            (hal.raw_device().clone(), hal.queue_family_index())
        };
        // SAFETY: as above.
        let image = unsafe {
            texture
                .as_hal::<Vulkan>()
                .expect("a Vulkan texture")
                .raw_handle()
        };
        ImportedHardware {
            texture,
            image,
            raw,
            family,
            fresh: AtomicBool::new(true),
        }
    }

    /// Whether the device was opened with the hardware-buffer extensions, which the barriers
    /// need: a lavapipe or a phone has them, an adapter without them opens as it would have.
    fn hardware(gpu: &Gpu) -> bool {
        gpu.adapter.get_info().backend == wgpu::Backend::Vulkan
            && matches!(gpu.import.kind, Some(crate::import::Kind::Hardware(_)))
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

    fn frame_of(memory: &Arc<ImportedHardware>, w: u32, h: u32, stride: u32) -> ImportedUpdate {
        ImportedUpdate {
            update: FrameUpdate {
                seq: 1,
                width: w,
                height: h,
                runs: vec![(0, h)],
                resized: false,
            },
            memory: memory.clone(),
            offset: 0,
            stride,
            bottom_up: false,
            swap_rb: false,
            hold: None,
        }
    }

    /// One draw of `memory` into `head`, with the ownership barriers around it.
    fn draw_handed_off(
        gpu: &Gpu,
        compose: &Compose,
        head: Option<HeadTexture>,
        memory: &Arc<ImportedHardware>,
        stride: u32,
    ) -> HeadTexture {
        let frame = frame_of(
            memory,
            memory.texture.width(),
            memory.texture.height(),
            stride,
        );
        let mut handoff = Handoff::new(&gpu.device, &*frame.memory).expect("a hardware texture");
        handoff.before(&gpu.queue);
        let head = HeadTexture::apply_imported(gpu, compose, head, &frame);
        handoff.after(&gpu.queue);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        head
    }

    #[test]
    fn a_device_opened_for_hardware_buffers_has_the_extensions_it_asked_for() {
        let Ok(gpu) = Gpu::new() else { return };
        let Some(crate::import::Kind::Hardware(caps)) = &gpu.import.kind else {
            return;
        };
        for want in REQUIRED {
            assert!(
                caps.enabled
                    .iter()
                    .any(|e| e.as_str() == want.to_string_lossy()),
                "{want:?} missing from {:?}",
                caps.enabled
            );
        }
        assert_eq!(gpu.errors.count(), 0);
    }

    #[test]
    fn the_handoff_barriers_wrap_a_draw_twice_and_keep_the_pixels() {
        let Ok(gpu) = Gpu::new() else { return };
        if !hardware(&gpu) {
            return;
        }
        let memory = Arc::new(stand_in(&gpu, 8, 4, |x, y| {
            [x as u8 + 1, y as u8 + 10, 200, 255]
        }));
        let compose = Compose::new(&gpu);
        assert!(memory.fresh.load(Ordering::Relaxed));
        let mut head = None;
        // The second round acquires from the layout the first release left.
        for _ in 0..2 {
            head = Some(draw_handed_off(&gpu, &compose, head, &memory, 32));
            assert!(!memory.fresh.load(Ordering::Relaxed));
        }
        let got = read_back(&gpu, &head.unwrap().texture);
        for y in 0..4usize {
            for x in 0..8usize {
                let want = [200, y as u8 + 10, x as u8 + 1, 255];
                assert_eq!(&got[(y * 8 + x) * 4..][..4], want, "pixel {x},{y}");
            }
        }
        assert_eq!(gpu.errors.count(), 0);
    }

    #[test]
    fn memory_that_is_not_a_hardware_buffer_has_no_handoff() {
        let Ok(gpu) = Gpu::new() else { return };
        if !hardware(&gpu) {
            return;
        }
        struct Plain;
        impl GpuMemory for Plain {
            fn as_any(&self) -> &dyn Any {
                self
            }
        }
        assert!(Handoff::new(&gpu.device, &Plain).is_none());
    }

    /// The NDK's hardware-buffer calls, found at run time so the tests build everywhere and
    /// skip where `libandroid.so` is absent. The instrumented run executes them on a device.
    mod ndk {
        use std::ffi::c_void;

        #[repr(C)]
        #[derive(Default)]
        pub struct Desc {
            pub width: u32,
            pub height: u32,
            pub layers: u32,
            pub format: u32,
            pub usage: u64,
            pub stride: u32,
            rfu0: u32,
            rfu1: u64,
        }

        /// The function `name` in `lib`, as the type `T` the NDK declares it with.
        ///
        /// # Safety
        /// `T` is a function pointer type that matches the symbol.
        unsafe fn sym<T: Copy>(lib: *mut c_void, name: &std::ffi::CStr) -> Option<T> {
            let p = libc::dlsym(lib, name.as_ptr());
            (!p.is_null()).then(|| std::mem::transmute_copy(&p))
        }

        pub struct Lib {
            allocate: unsafe extern "C" fn(*const Desc, *mut *mut c_void) -> i32,
            release: unsafe extern "C" fn(*mut c_void),
            describe: unsafe extern "C" fn(*const c_void, *mut Desc),
            lock:
                unsafe extern "C" fn(*mut c_void, u64, i32, *const c_void, *mut *mut c_void) -> i32,
            unlock: unsafe extern "C" fn(*mut c_void, *mut i32) -> i32,
            send: unsafe extern "C" fn(*const c_void, i32) -> i32,
        }

        /// A buffer this test allocated and releases.
        pub struct Owned(pub *mut c_void);

        impl Lib {
            pub fn open() -> Option<Lib> {
                // SAFETY: the symbols are looked up by name and typed as the NDK declares them.
                unsafe {
                    let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
                    if lib.is_null() {
                        return None;
                    }
                    Some(Lib {
                        allocate: sym(lib, c"AHardwareBuffer_allocate")?,
                        release: sym(lib, c"AHardwareBuffer_release")?,
                        describe: sym(lib, c"AHardwareBuffer_describe")?,
                        lock: sym(lib, c"AHardwareBuffer_lock")?,
                        unlock: sym(lib, c"AHardwareBuffer_unlock")?,
                        send: sym(lib, c"AHardwareBuffer_sendHandleToUnixSocket")?,
                    })
                }
            }

            /// An RGBA8 buffer the CPU writes and the GPU samples, with `cpu` as its CPU usage.
            pub fn allocate(&self, side: u32, cpu: u64) -> Owned {
                let desc = Desc {
                    width: side,
                    height: side,
                    layers: 1,
                    format: 1,
                    usage: cpu | 0x100,
                    ..Default::default()
                };
                let mut buffer = std::ptr::null_mut();
                // SAFETY: a described buffer and a writable out pointer.
                assert_eq!(unsafe { (self.allocate)(&desc, &mut buffer) }, 0);
                Owned(buffer)
            }

            pub fn describe(&self, b: &Owned) -> Desc {
                let mut d = Desc::default();
                // SAFETY: a live buffer.
                unsafe { (self.describe)(b.0, &mut d) };
                d
            }

            /// Fill the buffer with one colour, rows at the allocator's stride.
            pub fn fill(&self, b: &Owned, rgba: [u8; 4]) {
                let d = self.describe(b);
                let mut base = std::ptr::null_mut();
                // SAFETY: the lock covers the whole buffer for the CPU write.
                unsafe {
                    assert_eq!((self.lock)(b.0, 0x30, -1, std::ptr::null(), &mut base), 0);
                    for y in 0..d.height as usize {
                        for x in 0..d.width as usize {
                            let at = base.cast::<u8>().add((y * d.stride as usize + x) * 4);
                            std::ptr::copy_nonoverlapping(rgba.as_ptr(), at, 4);
                        }
                    }
                    assert_eq!((self.unlock)(b.0, std::ptr::null_mut()), 0);
                }
            }

            pub fn send(&self, b: &Owned, socket: i32) {
                // SAFETY: a live buffer and a connected Unix socket.
                assert_eq!(unsafe { (self.send)(b.0, socket) }, 0);
            }

            pub fn release(&self, b: Owned) {
                // SAFETY: the allocation's own reference.
                unsafe { (self.release)(b.0) };
            }
        }
    }

    /// The buffer as the viewer receives it: sent on a side socket and taken from its table.
    fn received(lib: &ndk::Lib, b: &ndk::Owned) -> (HardwareBuffer, GpuRegion) {
        use origami_display::v4::hardware::BufferTable;
        use origami_display::v4::sys::UnixStream;
        use origami_display::v4::wire;
        use std::io::Write;
        use std::os::fd::{AsRawFd, OwnedFd};
        let (mut mine, theirs) = UnixStream::pair().unwrap();
        let table = BufferTable::new();
        table.start(OwnedFd::from(theirs)).unwrap();
        let mut header = [0u8; 8];
        header[..4].copy_from_slice(&wire::AHB_MAGIC.to_le_bytes());
        header[4..].copy_from_slice(&1u32.to_le_bytes());
        mine.write_all(&header).unwrap();
        lib.send(b, mine.as_raw_fd());
        let buffer = table.take(1, std::time::Duration::from_secs(10)).unwrap();
        table.close();
        let d = lib.describe(b);
        let plane = GpuRegion {
            fourcc: wire::FOURCC_AB24,
            flags: wire::GPU_WRITTEN,
            modifier: 0,
            offset: 0,
            stride: d.stride * 4,
            width: d.width,
            height: d.height,
        };
        (buffer, plane)
    }

    /// A device and the library, or None, saying why, where there is no NDK or no
    /// hardware-buffer device.
    fn on_device() -> Option<(Gpu, ndk::Lib)> {
        let Some(lib) = ndk::Lib::open() else {
            eprintln!("skipped: no libandroid.so");
            return None;
        };
        let gpu = match Gpu::new() {
            Ok(gpu) => gpu,
            Err(why) => {
                eprintln!("skipped: {why}");
                return None;
            }
        };
        if !hardware(&gpu) {
            eprintln!("skipped: {}", gpu.import.describe());
            return None;
        }
        Some((gpu, lib))
    }

    fn imported(gpu: &Gpu, lib: &ndk::Lib, b: &ndk::Owned) -> (Arc<ImportedHardware>, u32) {
        let (buffer, plane) = received(lib, b);
        let image = import(&gpu.device, buffer, &plane).expect("the buffer imports");
        assert_eq!(
            (image.texture.width(), image.texture.height()),
            (plane.width, plane.height)
        );
        (Arc::new(image), plane.stride)
    }

    #[test]
    fn two_buffers_import_on_one_device() {
        let Some((gpu, lib)) = on_device() else {
            return;
        };
        let (a, b) = (lib.allocate(64, 0x30), lib.allocate(64, 0x30));
        let (first, _) = imported(&gpu, &lib, &a);
        let (second, _) = imported(&gpu, &lib, &b);
        drop((first, second));
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        lib.release(a);
        lib.release(b);
        assert_eq!(gpu.errors.count(), 0);
    }

    #[test]
    fn a_buffer_the_cpu_writes_rarely_imports() {
        let Some((gpu, lib)) = on_device() else {
            return;
        };
        let b = lib.allocate(64, 0x20);
        let (image, _) = imported(&gpu, &lib, &b);
        drop(image);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        lib.release(b);
        assert_eq!(gpu.errors.count(), 0);
    }

    #[test]
    fn pixels_written_before_the_import_and_between_frames_reach_the_head() {
        let Some((gpu, lib)) = on_device() else {
            return;
        };
        let b = lib.allocate(64, 0x30);
        // The producer wrote the picture before the viewer bound it.
        lib.fill(&b, [17, 34, 51, 255]);
        let (image, stride) = imported(&gpu, &lib, &b);
        let compose = Compose::new(&gpu);
        let mut head = None;
        for color in [[17, 34, 51, 255], [68, 34, 51, 255]] {
            if head.is_some() {
                // The producer rewrites a frame the viewer handed back.
                lib.fill(&b, color);
            }
            head = Some(draw_handed_off(&gpu, &compose, head, &image, stride));
            let got = read_back(&gpu, &head.as_ref().unwrap().texture);
            // The head is blue first.
            let want = [color[2], color[1], color[0], color[3]];
            for pixel in got.chunks(4) {
                assert_eq!(pixel, want);
            }
        }
        drop(image);
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).ok();
        lib.release(b);
        assert_eq!(gpu.errors.count(), 0);
    }
}
