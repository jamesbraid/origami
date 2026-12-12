// SPDX-License-Identifier: BSD-3-Clause
//! Vulkan import and presentation of Android hardware buffers.

use ash::{vk, Entry};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    io,
    rc::{Rc, Weak},
    sync::{Mutex, MutexGuard, TryLockError},
    time::{Duration, Instant},
};

static SUBMIT_GATE: Mutex<bool> = Mutex::new(false);
const DEFAULT_WAIT: Duration = Duration::from_secs(5);

fn remaining_ns(deadline: Instant) -> u64 {
    deadline
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

fn submit_gate_until(deadline: Instant) -> io::Result<MutexGuard<'static, bool>> {
    loop {
        match SUBMIT_GATE.try_lock() {
            Ok(gate) => return Ok(gate),
            Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                let remaining = remaining_ns(deadline);
                if remaining == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Android Vulkan submission busy",
                    ));
                }
                std::thread::sleep(Duration::from_nanos(remaining).min(Duration::from_millis(2)));
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct Description {
    width: u32,
    height: u32,
    layers: u32,
    format: u32,
    usage: u64,
    stride: u32,
    reserved0: u32,
    reserved1: u64,
}

#[link(name = "android")]
unsafe extern "C" {
    fn AHardwareBuffer_describe(buffer: *const c_void, desc: *mut Description);
    fn AHardwareBuffer_acquire(buffer: *mut c_void);
    fn AHardwareBuffer_release(buffer: *mut c_void);
}

fn error(what: &str, cause: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {cause}"))
}

fn select_family(
    queues: &[vk::QueueFamilyProperties],
    mut present: impl FnMut(u32) -> io::Result<bool>,
) -> io::Result<Option<u32>> {
    for (index, queue) in queues.iter().enumerate() {
        if queue.queue_count > 0
            && queue.queue_flags.contains(vk::QueueFlags::GRAPHICS)
            && present(index as u32)?
        {
            return Ok(Some(index as u32));
        }
    }
    Ok(None)
}

struct DeviceState {
    _entry: Entry,
    instance: ash::Instance,
    device: Option<ash::Device>,
    physical: vk::PhysicalDevice,
    family: u32,
    queue: vk::Queue,
    pool: vk::CommandPool,
    selection_surface: Option<vk::SurfaceKHR>,
}

impl DeviceState {
    unsafe fn new(window: Option<*mut c_void>) -> io::Result<Self> {
        unsafe {
            let entry = Entry::load().map_err(|e| error("load Vulkan", e))?;
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
            let instance_extensions = [
                ash::khr::surface::NAME.as_ptr(),
                ash::khr::android_surface::NAME.as_ptr(),
                ash::khr::get_surface_capabilities2::NAME.as_ptr(),
                ash::ext::surface_maintenance1::NAME.as_ptr(),
            ];
            let instance = entry
                .create_instance(
                    &vk::InstanceCreateInfo::default()
                        .application_info(&app)
                        .enabled_extension_names(&instance_extensions),
                    None,
                )
                .map_err(|e| error("create Vulkan instance", e))?;
            let mut renderer = Self {
                _entry: entry,
                instance,
                device: None,
                physical: vk::PhysicalDevice::null(),
                family: 0,
                queue: vk::Queue::null(),
                pool: vk::CommandPool::null(),
                selection_surface: None,
            };
            if let Some(window) = window {
                if window.is_null() {
                    return Err(io::Error::other("null Android native window"));
                }
                let android =
                    ash::khr::android_surface::Instance::new(&renderer._entry, &renderer.instance);
                renderer.selection_surface = Some(
                    android
                        .create_android_surface(
                            &vk::AndroidSurfaceCreateInfoKHR::default().window(window.cast()),
                            None,
                        )
                        .map_err(|e| error("create Android Vulkan surface", e))?,
                );
            }
            let surface_loader =
                ash::khr::surface::Instance::new(&renderer._entry, &renderer.instance);
            let physicals = renderer
                .instance
                .enumerate_physical_devices()
                .map_err(|e| error("enumerate Vulkan devices", e))?;
            let mut selected = None;
            let mut rejected = Vec::new();
            for physical in physicals {
                let properties = renderer.instance.get_physical_device_properties(physical);
                let name =
                    std::ffi::CStr::from_ptr(properties.device_name.as_ptr()).to_string_lossy();
                if properties.api_version < vk::API_VERSION_1_1 {
                    rejected.push(format!(
                        "{name}: Vulkan {:#x} is below 1.1",
                        properties.api_version
                    ));
                    continue;
                }
                let extensions = renderer
                    .instance
                    .enumerate_device_extension_properties(physical)
                    .map_err(|e| error("enumerate Vulkan extensions", e))?;
                let supports = |name: &std::ffi::CStr| {
                    extensions
                        .iter()
                        .any(|ext| std::ffi::CStr::from_ptr(ext.extension_name.as_ptr()) == name)
                };
                let missing: Vec<_> = [
                    ash::android::external_memory_android_hardware_buffer::NAME,
                    ash::ext::queue_family_foreign::NAME,
                    ash::khr::swapchain::NAME,
                    ash::ext::swapchain_maintenance1::NAME,
                ]
                .into_iter()
                .filter(|name| !supports(name))
                .map(|name| name.to_string_lossy())
                .collect();
                if !missing.is_empty() {
                    rejected.push(format!("{name}: lacks {}", missing.join(", ")));
                    continue;
                }
                let mut maintenance = vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default();
                let mut features =
                    vk::PhysicalDeviceFeatures2::default().push_next(&mut maintenance);
                renderer
                    .instance
                    .get_physical_device_features2(physical, &mut features);
                if maintenance.swapchain_maintenance1 == vk::FALSE {
                    rejected.push(format!("{name}: swapchainMaintenance1 feature is off"));
                    continue;
                }
                let queues = renderer
                    .instance
                    .get_physical_device_queue_family_properties(physical);
                let family = select_family(&queues, |family| match renderer.selection_surface {
                    Some(surface) => surface_loader
                        .get_physical_device_surface_support(physical, family, surface)
                        .map_err(|e| error("query Android presentation support", e)),
                    None => Ok(true),
                })?;
                if let Some(family) = family {
                    selected = Some((physical, family));
                    break;
                }
                rejected.push(format!("{name}: no graphics queue presents to the window"));
            }
            let (physical, family) = selected.ok_or_else(|| {
                io::Error::other(format!(
                    "no Vulkan graphics device supports Android hardware buffers and foreign queues ({})",
                    rejected.join("; ")
                ))
            })?;
            let priorities = [1.0];
            let queues = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&priorities)];
            let extensions = [
                ash::android::external_memory_android_hardware_buffer::NAME.as_ptr(),
                ash::ext::queue_family_foreign::NAME.as_ptr(),
                ash::khr::swapchain::NAME.as_ptr(),
                ash::ext::swapchain_maintenance1::NAME.as_ptr(),
            ];
            let mut maintenance = vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default()
                .swapchain_maintenance1(true);
            let device = renderer
                .instance
                .create_device(
                    physical,
                    &vk::DeviceCreateInfo::default()
                        .queue_create_infos(&queues)
                        .enabled_extension_names(&extensions)
                        .push_next(&mut maintenance),
                    None,
                )
                .map_err(|e| error("create Vulkan device", e))?;
            renderer.physical = physical;
            renderer.family = family;
            renderer.queue = device.get_device_queue(family, 0);
            renderer.device = Some(device);
            renderer.pool = renderer
                .device()
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default().queue_family_index(family),
                    None,
                )
                .map_err(|e| error("create command pool", e))?;
            Ok(renderer)
        }
    }

    fn device(&self) -> &ash::Device {
        self.device.as_ref().unwrap()
    }

    unsafe fn prepare_import(
        self: &Rc<Self>,
        buffer: *mut c_void,
        width: u32,
        height: u32,
        deadline: Instant,
    ) -> io::Result<Imported> {
        if *submit_gate_until(deadline)? {
            return Err(io::Error::other(
                "Vulkan submissions disabled after an incomplete fence",
            ));
        }
        if buffer.is_null() {
            return Err(io::Error::other("null Android hardware buffer"));
        }
        let mut desc = Description::default();
        unsafe { AHardwareBuffer_describe(buffer, &mut desc) };
        if width == 0
            || height == 0
            || desc.width != width
            || desc.height != height
            || desc.layers != 1
            || desc.format != 1
            || desc.usage & 0x100 == 0
            || !matches!(desc.usage & 0x30, 0x20 | 0x30)
        {
            return Err(io::Error::other(format!(
                "incompatible Android hardware buffer descriptor: {}x{} layers {} format {} usage {:#x}, expected {width}x{height}",
                desc.width, desc.height, desc.layers, desc.format, desc.usage
            )));
        }
        unsafe { AHardwareBuffer_acquire(buffer) };
        let mut imported = Imported {
            renderer: Rc::clone(self),
            buffer,
            image: vk::Image::null(),
            memory: vk::DeviceMemory::null(),
            #[cfg(feature = "android-vulkan-diagnostic")]
            width,
            #[cfg(feature = "android-vulkan-diagnostic")]
            height,
            quarantined: Cell::new(false),
            initial_release_done: false,
            #[cfg(test)]
            expire_after_initial_fence: false,
            caches: RefCell::new(Vec::new()),
        };
        unsafe { imported.initialize(width, height)? };
        Ok(imported)
    }
}

pub struct Renderer(Rc<DeviceState>);

impl Renderer {
    pub fn new() -> io::Result<Self> {
        Ok(Self(Rc::new(unsafe { DeviceState::new(None)? })))
    }

    /// Import a live Android hardware buffer and release it to the producer.
    ///
    /// # Safety
    /// `buffer` must remain valid during this call and have no other Vulkan import.
    /// The producer must wait for this call, and all users must stop before drop.
    pub unsafe fn import(
        &self,
        buffer: *mut c_void,
        width: u32,
        height: u32,
    ) -> io::Result<Imported> {
        unsafe { self.import_until(buffer, width, height, Instant::now() + DEFAULT_WAIT) }
    }

    /// Imports with the caller's deadline for the initial ownership release.
    ///
    /// # Safety
    /// The buffer must meet the same requirements as for [Self::import].
    pub unsafe fn import_until(
        &self,
        buffer: *mut c_void,
        width: u32,
        height: u32,
        deadline: Instant,
    ) -> io::Result<Imported> {
        let mut imported = unsafe { self.prepare_import_until(buffer, width, height, deadline)? };
        unsafe { imported.release_initial_until(deadline)? };
        Ok(imported)
    }

    /// Bind external image memory before any GPU ownership transfer.
    ///
    /// # Safety
    /// The AHB must stay valid during import and have no other Vulkan import.
    pub unsafe fn prepare_import_until(
        &self,
        buffer: *mut c_void,
        width: u32,
        height: u32,
        deadline: Instant,
    ) -> io::Result<Imported> {
        unsafe { self.0.prepare_import(buffer, width, height, deadline) }
    }
}

impl Drop for DeviceState {
    fn drop(&mut self) {
        unsafe {
            if let Some(device) = &self.device {
                if self.pool != vk::CommandPool::null() {
                    device.destroy_command_pool(self.pool, None);
                }
                device.destroy_device(None);
            }
            if let Some(surface) = self.selection_surface.take() {
                ash::khr::surface::Instance::new(&self._entry, &self.instance)
                    .destroy_surface(surface, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

pub struct Imported {
    renderer: Rc<DeviceState>,
    buffer: *mut c_void,
    image: vk::Image,
    memory: vk::DeviceMemory,
    #[cfg(feature = "android-vulkan-diagnostic")]
    width: u32,
    #[cfg(feature = "android-vulkan-diagnostic")]
    height: u32,
    quarantined: Cell<bool>,
    initial_release_done: bool,
    #[cfg(test)]
    expire_after_initial_fence: bool,
    caches: RefCell<Vec<Weak<RefCell<SurfaceCache>>>>,
}

impl Imported {
    unsafe fn initialize(&mut self, width: u32, height: u32) -> io::Result<()> {
        let renderer = &self.renderer;
        let device = renderer.device();
        let android = ash::android::external_memory_android_hardware_buffer::Device::new(
            &renderer.instance,
            device,
        );
        let mut format = vk::AndroidHardwareBufferFormatPropertiesANDROID::default();
        let mut properties =
            vk::AndroidHardwareBufferPropertiesANDROID::default().push_next(&mut format);
        unsafe {
            (android.fp().get_android_hardware_buffer_properties_android)(
                device.handle(),
                self.buffer.cast(),
                &mut properties,
            )
            .result()
        }
        .map_err(|e| error("Android hardware buffer properties", e))?;
        let size = properties.allocation_size;
        let bits = properties.memory_type_bits;
        if format.format != vk::Format::R8G8B8A8_UNORM
            || !format
                .format_features
                .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
            || size == 0
            || bits == 0
        {
            return Err(io::Error::other(format!(
                "Android hardware buffer is not sampled RGBA8: format {:?}, external format {:#x}, features {:?}, size {size}, memory types {bits:#x}",
                format.format, format.external_format, format.format_features
            )));
        }
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::ANDROID_HARDWARE_BUFFER_ANDROID);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format.format)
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
        self.image = unsafe { device.create_image(&info, None) }
            .map_err(|e| error("create imported image", e))?;
        let memory_properties = unsafe {
            renderer
                .instance
                .get_physical_device_memory_properties(renderer.physical)
        };
        let index = (0..memory_properties.memory_type_count)
            .find(|i| bits & (1 << i) != 0)
            .ok_or_else(|| io::Error::other("no compatible Android hardware buffer memory type"))?;
        let mut import =
            vk::ImportAndroidHardwareBufferInfoANDROID::default().buffer(self.buffer.cast());
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(self.image);
        let allocation = vk::MemoryAllocateInfo::default()
            .allocation_size(size)
            .memory_type_index(index)
            .push_next(&mut import)
            .push_next(&mut dedicated);
        self.memory = unsafe { device.allocate_memory(&allocation, None) }
            .map_err(|e| error("import Android hardware buffer memory", e))?;
        unsafe { device.bind_image_memory(self.image, self.memory, 0) }
            .map_err(|e| error("bind imported image", e))?;
        Ok(())
    }

    /// Release an idle image before its first producer write.
    ///
    /// # Safety
    /// The producer must stay idle until the release has completed.
    pub unsafe fn release_initial_until(&mut self, deadline: Instant) -> io::Result<()> {
        if self.initial_release_done {
            return Ok(());
        }
        if remaining_ns(deadline) == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let renderer = &self.renderer;
        let device = renderer.device();
        let command = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(renderer.pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }
        .map_err(|e| error("allocate command buffer", e))?[0];
        let result = unsafe { self.release_initial(command, deadline) };
        if self.quarantined.get() {
            std::mem::forget(Rc::clone(renderer));
        } else {
            unsafe {
                device.free_command_buffers(renderer.pool, &[command]);
            }
        }
        result?;
        self.initial_release_done = true;
        Ok(())
    }

    unsafe fn release_initial(
        &self,
        command: vk::CommandBuffer,
        deadline: Instant,
    ) -> io::Result<()> {
        let renderer = &self.renderer;
        let device = renderer.device();
        unsafe {
            device.begin_command_buffer(
                command,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
        }
        .map_err(|e| error("begin initial release", e))?;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let release = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(renderer.family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .image(self.image)
            .subresource_range(range);
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[release],
            );
            device
                .end_command_buffer(command)
                .map_err(|e| error("end initial release", e))?;
            let mut poisoned = submit_gate_until(deadline)?;
            if *poisoned {
                return Err(io::Error::other(
                    "Vulkan submissions disabled after an incomplete fence",
                ));
            }
            if remaining_ns(deadline) == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Android Vulkan import deferred before submission",
                ));
            }
            let fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(|e| error("create release fence", e))?;
            #[cfg(test)]
            let deadline = if self.expire_after_initial_fence {
                Instant::now()
            } else {
                deadline
            };
            let commands = [command];
            let submits = [vk::SubmitInfo::default().command_buffers(&commands)];
            if remaining_ns(deadline) == 0 {
                device.destroy_fence(fence, None);
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let result = device
                .queue_submit(renderer.queue, &submits, fence)
                .and_then(|()| device.wait_for_fences(&[fence], true, remaining_ns(deadline)));
            if let Err(e) = result {
                *poisoned = true;
                self.quarantined.set(true);
                return Err(error("complete initial release", e));
            }
            device.destroy_fence(fence, None);
            Ok(())
        }
    }
}

impl Drop for Imported {
    fn drop(&mut self) {
        for cache in self
            .caches
            .get_mut()
            .drain(..)
            .filter_map(|cache| cache.upgrade())
        {
            let mut cache = cache.borrow_mut();
            cache.entries.retain(|entry| entry.source != self.image);
            cache.slots.retain(|image| *image != self.image);
        }
        if self.quarantined.get() {
            return;
        }
        unsafe {
            let device = self.renderer.device();
            if self.image != vk::Image::null() {
                device.destroy_image(self.image, None);
            }
            if self.memory != vk::DeviceMemory::null() {
                device.free_memory(self.memory, None);
            }
            AHardwareBuffer_release(self.buffer);
        }
    }
}

// Test readback path: the imported image itself is never mapped or copied by the CPU.
struct Sample {
    renderer: Rc<DeviceState>,
    image: vk::Image,
    owns_image: bool,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    source_view: vk::ImageView,
    buffer: vk::Buffer,
    buffer_memory: vk::DeviceMemory,
    sampler: vk::Sampler,
    descriptor_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    pipeline_layout: vk::PipelineLayout,
    render_pass: vk::RenderPass,
    framebuffer: vk::Framebuffer,
    vertex: vk::ShaderModule,
    fragment: vk::ShaderModule,
    pipeline: vk::Pipeline,
    command: vk::CommandBuffer,
    fence: vk::Fence,
}

impl Sample {
    fn new(renderer: Rc<DeviceState>) -> Self {
        Self {
            renderer,
            image: vk::Image::null(),
            owns_image: false,
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            source_view: vk::ImageView::null(),
            buffer: vk::Buffer::null(),
            buffer_memory: vk::DeviceMemory::null(),
            sampler: vk::Sampler::null(),
            descriptor_layout: vk::DescriptorSetLayout::null(),
            descriptor_pool: vk::DescriptorPool::null(),
            pipeline_layout: vk::PipelineLayout::null(),
            render_pass: vk::RenderPass::null(),
            framebuffer: vk::Framebuffer::null(),
            vertex: vk::ShaderModule::null(),
            fragment: vk::ShaderModule::null(),
            pipeline: vk::Pipeline::null(),
            command: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
        }
    }

    unsafe fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> io::Result<u32> {
        let properties = unsafe {
            self.renderer
                .instance
                .get_physical_device_memory_properties(self.renderer.physical)
        };
        (0..properties.memory_type_count)
            .find(|i| {
                bits & (1 << i) != 0
                    && properties.memory_types[*i as usize]
                        .property_flags
                        .contains(flags)
            })
            .ok_or_else(|| io::Error::other("no compatible Vulkan memory type"))
    }

    unsafe fn setup(
        &mut self,
        source: vk::Image,
        target: Option<(vk::Image, vk::Format, vk::Extent2D)>,
        layout: Option<crate::Layout>,
        swap_rb: bool,
        size: vk::Extent2D,
        whole: bool,
    ) -> io::Result<()> {
        let device = self.renderer.device();
        let window = target.is_some();
        let target_format = target.map_or(vk::Format::R8G8B8A8_UNORM, |t| t.1);
        let extent = vk::Extent3D {
            width: size.width,
            height: size.height,
            depth: 1,
        };
        if let Some((image, _, _)) = target {
            self.image = image;
        } else {
            self.owns_image = true;
            self.image = unsafe {
                device.create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(vk::Format::R8G8B8A8_UNORM)
                        .extent(extent)
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(
                            vk::ImageUsageFlags::COLOR_ATTACHMENT
                                | vk::ImageUsageFlags::TRANSFER_SRC,
                        ),
                    None,
                )
            }
            .map_err(|e| error("create sample target", e))?;
            let need = unsafe { device.get_image_memory_requirements(self.image) };
            let index = unsafe {
                self.memory_type(need.memory_type_bits, vk::MemoryPropertyFlags::empty())
            }?;
            self.memory = unsafe {
                device.allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(need.size)
                        .memory_type_index(index),
                    None,
                )
            }
            .map_err(|e| error("allocate sample target", e))?;
            unsafe { device.bind_image_memory(self.image, self.memory, 0) }
                .map_err(|e| error("bind sample target", e))?;
        }
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        self.view = unsafe {
            device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(self.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(target_format)
                    .subresource_range(range),
                None,
            )
        }
        .map_err(|e| error("create target view", e))?;
        self.source_view = unsafe {
            device.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(source)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .subresource_range(range),
                None,
            )
        }
        .map_err(|e| error("create source view", e))?;
        if !window {
            self.buffer = unsafe {
                device.create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(u64::from(size.width) * u64::from(size.height) * 4)
                        .usage(vk::BufferUsageFlags::TRANSFER_DST),
                    None,
                )
            }
            .map_err(|e| error("create sample readback", e))?;
            let need = unsafe { device.get_buffer_memory_requirements(self.buffer) };
            let index = unsafe {
                self.memory_type(
                    need.memory_type_bits,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                )
            }?;
            self.buffer_memory = unsafe {
                device.allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(need.size)
                        .memory_type_index(index),
                    None,
                )
            }
            .map_err(|e| error("allocate sample readback", e))?;
            unsafe { device.bind_buffer_memory(self.buffer, self.buffer_memory, 0) }
                .map_err(|e| error("bind sample readback", e))?;
        }
        self.sampler = unsafe {
            device.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )
        }
        .map_err(|e| error("create sampler", e))?;
        let binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        self.descriptor_layout = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&binding),
                None,
            )
        }
        .map_err(|e| error("create descriptor layout", e))?;
        let sizes = [vk::DescriptorPoolSize {
            ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            descriptor_count: 1,
        }];
        self.descriptor_pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )
        }
        .map_err(|e| error("create descriptor pool", e))?;
        let layouts = [self.descriptor_layout];
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.descriptor_pool)
                    .set_layouts(&layouts),
            )
        }
        .map_err(|e| error("allocate descriptor", e))?[0];
        let image = [vk::DescriptorImageInfo::default()
            .sampler(self.sampler)
            .image_view(self.source_view)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let writes = [vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&image)];
        unsafe {
            device.update_descriptor_sets(&writes, &[]);
        }
        self.pipeline_layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts),
                None,
            )
        }
        .map_err(|e| error("create pipeline layout", e))?;
        let attachments = [vk::AttachmentDescription::default()
            .format(target_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(if window {
                vk::ImageLayout::PRESENT_SRC_KHR
            } else {
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL
            })];
        let colors = [vk::AttachmentReference {
            attachment: 0,
            layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        }];
        let subpasses = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&colors)];
        self.render_pass = unsafe {
            device.create_render_pass(
                &vk::RenderPassCreateInfo::default()
                    .attachments(&attachments)
                    .subpasses(&subpasses),
                None,
            )
        }
        .map_err(|e| error("create sample render pass", e))?;
        let views = [self.view];
        self.framebuffer = unsafe {
            device.create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(self.render_pass)
                    .attachments(&views)
                    .width(size.width)
                    .height(size.height)
                    .layers(1),
                None,
            )
        }
        .map_err(|e| error("create sample framebuffer", e))?;
        let vertex = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!(
            "../tests/android_sample.vert.spv"
        )))
        .map_err(|e| error("read vertex shader", e))?;
        let fragment = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!(
            "../tests/android_sample.frag.spv"
        )))
        .map_err(|e| error("read fragment shader", e))?;
        self.vertex = unsafe {
            device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&vertex), None)
        }
        .map_err(|e| error("create vertex shader", e))?;
        self.fragment = unsafe {
            device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&fragment), None)
        }
        .map_err(|e| error("create fragment shader", e))?;
        let picture = layout.unwrap_or(crate::Layout {
            x: 0.0,
            y: 0.0,
            width: size.width as f32,
            height: size.height as f32,
            scale: 1.0,
        });
        let mut specialization_data = [0u8; 12];
        specialization_data[0..4].copy_from_slice(&u32::from(swap_rb).to_ne_bytes());
        specialization_data[4..8].copy_from_slice(&u32::from(whole).to_ne_bytes());
        specialization_data[8..12].copy_from_slice(&picture.scale.to_ne_bytes());
        let specialization_entries = [
            vk::SpecializationMapEntry::default()
                .constant_id(0)
                .offset(0)
                .size(4),
            vk::SpecializationMapEntry::default()
                .constant_id(1)
                .offset(4)
                .size(4),
            vk::SpecializationMapEntry::default()
                .constant_id(2)
                .offset(8)
                .size(4),
        ];
        let specialization = vk::SpecializationInfo::default()
            .map_entries(&specialization_entries)
            .data(&specialization_data);
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.vertex)
                .name(c"main"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.fragment)
                .name(c"main")
                .specialization_info(&specialization),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewports = [vk::Viewport {
            x: picture.x,
            y: picture.y,
            width: picture.width,
            height: picture.height,
            min_depth: 0.0,
            max_depth: 1.0,
        }];
        let rect = vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 0 },
            extent: size,
        };
        let scissors = [rect];
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewports(&viewports)
            .scissors(&scissors);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blends = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blends);
        let info = [vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&multisample)
            .color_blend_state(&blend)
            .layout(self.pipeline_layout)
            .render_pass(self.render_pass)];
        self.pipeline =
            unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &info, None) }
                .map_err(|(_, e)| error("create sample pipeline", e))?[0];
        self.command = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(self.renderer.pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )
        }
        .map_err(|e| error("allocate sample command", e))?[0];
        self.fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(|e| error("create sample fence", e))?;
        unsafe {
            device.begin_command_buffer(self.command, &vk::CommandBufferBeginInfo::default())
        }
        .map_err(|e| error("begin sampling", e))?;
        let acquire = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .dst_queue_family_index(self.renderer.family)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)
            .image(source)
            .subresource_range(range);
        let release = vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(self.renderer.family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .src_access_mask(vk::AccessFlags::SHADER_READ)
            .image(source)
            .subresource_range(range);
        unsafe {
            device.cmd_pipeline_barrier(
                self.command,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[acquire],
            );
            let clear = [vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: [0.0627, 0.0627, 0.0627, 1.0],
                },
            }];
            device.cmd_begin_render_pass(
                self.command,
                &vk::RenderPassBeginInfo::default()
                    .clear_values(&clear)
                    .render_pass(self.render_pass)
                    .framebuffer(self.framebuffer)
                    .render_area(rect),
                vk::SubpassContents::INLINE,
            );
            device.cmd_bind_pipeline(self.command, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            device.cmd_bind_descriptor_sets(
                self.command,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipeline_layout,
                0,
                &[set],
                &[],
            );
            device.cmd_draw(self.command, 3, 1, 0, 0);
            device.cmd_end_render_pass(self.command);
            device.cmd_pipeline_barrier(
                self.command,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[release],
            );
            if !window {
                let target = vk::ImageMemoryBarrier::default()
                    .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                    .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                    .image(self.image)
                    .subresource_range(range);
                device.cmd_pipeline_barrier(
                    self.command,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[target],
                );
                let copy = vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(extent);
                device.cmd_copy_image_to_buffer(
                    self.command,
                    self.image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    self.buffer,
                    &[copy],
                );
                let host = vk::BufferMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::HOST_READ)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(self.buffer)
                    .size(4);
                device.cmd_pipeline_barrier(
                    self.command,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::HOST,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[host],
                    &[],
                );
            }
            device
                .end_command_buffer(self.command)
                .map_err(|e| error("end sampling", e))?;
        }
        Ok(())
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        unsafe {
            let device = self.renderer.device();
            if self.fence != vk::Fence::null() {
                device.destroy_fence(self.fence, None);
            }
            if self.command != vk::CommandBuffer::null() {
                device.free_command_buffers(self.renderer.pool, &[self.command]);
            }
            if self.pipeline != vk::Pipeline::null() {
                device.destroy_pipeline(self.pipeline, None);
            }
            if self.fragment != vk::ShaderModule::null() {
                device.destroy_shader_module(self.fragment, None);
            }
            if self.vertex != vk::ShaderModule::null() {
                device.destroy_shader_module(self.vertex, None);
            }
            if self.framebuffer != vk::Framebuffer::null() {
                device.destroy_framebuffer(self.framebuffer, None);
            }
            if self.render_pass != vk::RenderPass::null() {
                device.destroy_render_pass(self.render_pass, None);
            }
            if self.pipeline_layout != vk::PipelineLayout::null() {
                device.destroy_pipeline_layout(self.pipeline_layout, None);
            }
            if self.descriptor_pool != vk::DescriptorPool::null() {
                device.destroy_descriptor_pool(self.descriptor_pool, None);
            }
            if self.descriptor_layout != vk::DescriptorSetLayout::null() {
                device.destroy_descriptor_set_layout(self.descriptor_layout, None);
            }
            if self.sampler != vk::Sampler::null() {
                device.destroy_sampler(self.sampler, None);
            }
            if self.buffer != vk::Buffer::null() {
                device.destroy_buffer(self.buffer, None);
            }
            if self.buffer_memory != vk::DeviceMemory::null() {
                device.free_memory(self.buffer_memory, None);
            }
            if self.source_view != vk::ImageView::null() {
                device.destroy_image_view(self.source_view, None);
            }
            if self.view != vk::ImageView::null() {
                device.destroy_image_view(self.view, None);
            }
            if self.owns_image && self.image != vk::Image::null() {
                device.destroy_image(self.image, None);
            }
            if self.memory != vk::DeviceMemory::null() {
                device.free_memory(self.memory, None);
            }
        }
    }
}

impl Imported {
    /// Render one sampled pixel to a diagnostic target and wait for its release.
    #[cfg(feature = "android-vulkan-diagnostic")]
    pub fn sample_rgba(&self) -> io::Result<[u8; 4]> {
        self.sample_rgba_inner(false, false, (1, 1), crate::ScaleMode::Fit)
            .map(|pixels| pixels[0])
    }

    #[cfg(feature = "android-vulkan-diagnostic")]
    pub fn sample_rgba_swapped(&self) -> io::Result<[u8; 4]> {
        self.sample_rgba_inner(false, true, (1, 1), crate::ScaleMode::Fit)
            .map(|pixels| pixels[0])
    }

    #[cfg(all(feature = "android-vulkan-diagnostic", debug_assertions))]
    pub fn sample_rgba_inject_fence_error(&self) -> io::Result<[u8; 4]> {
        self.sample_rgba_inner(true, false, (1, 1), crate::ScaleMode::Fit)
            .map(|pixels| pixels[0])
    }

    #[cfg(feature = "android-vulkan-diagnostic")]
    pub fn sample_first_row(
        &self,
        width: u32,
        height: u32,
        mode: crate::ScaleMode,
    ) -> io::Result<Vec<[u8; 4]>> {
        self.sample_rgba_inner(false, false, (width, height), mode)
    }

    #[cfg(feature = "android-vulkan-diagnostic")]
    fn sample_rgba_inner(
        &self,
        inject_fence_error: bool,
        swap_rb: bool,
        size: (u32, u32),
        mode: crate::ScaleMode,
    ) -> io::Result<Vec<[u8; 4]>> {
        if size.0 == 0 || size.1 == 0 || u64::from(size.0) * u64::from(size.1) > 1_048_576 {
            return Err(io::Error::other("invalid diagnostic target size"));
        }
        let layout = crate::layout(size, (self.width, self.height), mode);
        let whole = mode == crate::ScaleMode::Integer && layout.scale >= 1.0;
        let mut sample = Sample::new(Rc::clone(&self.renderer));
        unsafe {
            sample.setup(
                self.image,
                None,
                Some(layout),
                swap_rb,
                vk::Extent2D {
                    width: size.0,
                    height: size.1,
                },
                whole,
            )?;
        }
        let mut poisoned = SUBMIT_GATE.lock().unwrap_or_else(|e| e.into_inner());
        if *poisoned {
            return Err(io::Error::other(
                "Vulkan submissions disabled after an incomplete fence",
            ));
        }
        let device = self.renderer.device();
        let commands = [sample.command];
        let submits = [vk::SubmitInfo::default().command_buffers(&commands)];
        let result = unsafe {
            device
                .queue_submit(self.renderer.queue, &submits, sample.fence)
                .and_then(|()| {
                    if inject_fence_error {
                        Err(vk::Result::ERROR_DEVICE_LOST)
                    } else {
                        device.wait_for_fences(&[sample.fence], true, 5_000_000_000)
                    }
                })
        };
        if let Err(e) = result {
            *poisoned = true;
            self.quarantined.set(true);
            std::mem::forget(sample);
            return Err(error("complete sample", e));
        }
        drop(poisoned);
        let bytes = u64::from(size.0) * u64::from(size.1) * 4;
        let ptr = unsafe {
            device.map_memory(sample.buffer_memory, 0, bytes, vk::MemoryMapFlags::empty())
        }
        .map_err(|e| error("map sample readback", e))?;
        let mut pixels = vec![[0; 4]; (size.0 * size.1) as usize];
        unsafe {
            std::ptr::copy_nonoverlapping(
                ptr.cast::<u8>(),
                pixels.as_mut_ptr().cast::<u8>(),
                bytes as usize,
            );
            device.unmap_memory(sample.buffer_memory);
        }
        Ok(pixels[..size.0 as usize].to_vec())
    }
}

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_getWidth(window: *mut c_void) -> i32;
    fn ANativeWindow_getHeight(window: *mut c_void) -> i32;
}

struct CachedPass {
    source: vk::Image,
    target: u32,
    layout: crate::Layout,
    swap_rb: bool,
    whole: bool,
    sample: Sample,
}

#[derive(Default)]
struct SurfaceCache {
    slots: Vec<vk::Image>,
    entries: Vec<CachedPass>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentOutcome {
    Presented,
    SurfaceInvalidated,
    Suboptimal,
}

pub struct WindowSurface {
    renderer: Rc<DeviceState>,
    surface_loader: ash::khr::surface::Instance,
    swapchain_loader: ash::khr::swapchain::Device,
    surface: vk::SurfaceKHR,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    format: vk::Format,
    extent: vk::Extent2D,
    acquire_fence: vk::Fence,
    present_fence: vk::Fence,
    rendered: vk::Semaphore,
    quarantined: bool,
    invalid: bool,
    #[cfg(feature = "android-vulkan-diagnostic")]
    test_present_error: Option<vk::Result>,
    cache: Rc<RefCell<SurfaceCache>>,
}

impl Renderer {
    /// Attach a retained Android native window to this renderer.
    ///
    /// # Safety
    /// The caller must keep `window` alive and use it on its owning render
    /// thread until the returned surface has been dropped.
    pub unsafe fn attach_window(&self, window: *mut c_void) -> io::Result<WindowSurface> {
        if window.is_null() {
            return Err(io::Error::other("null Android native window"));
        }
        let android = ash::khr::android_surface::Instance::new(&self.0._entry, &self.0.instance);
        let surface = unsafe {
            android.create_android_surface(
                &vk::AndroidSurfaceCreateInfoKHR::default().window(window.cast()),
                None,
            )
        }
        .map_err(|e| error("create Android Vulkan surface", e))?;
        unsafe { self.attach_surface(window, surface) }
    }

    /// Create a renderer using a graphics queue that supports this window.
    ///
    /// # Safety
    /// `window` must remain valid on its render thread until the surface drops.
    pub unsafe fn for_window(window: *mut c_void) -> io::Result<(Self, WindowSurface)> {
        let mut state = unsafe { DeviceState::new(Some(window))? };
        let surface = state
            .selection_surface
            .take()
            .expect("window surface was created");
        let renderer = Self(Rc::new(state));
        let attached = unsafe { renderer.attach_surface(window, surface)? };
        Ok((renderer, attached))
    }

    unsafe fn attach_surface(
        &self,
        window: *mut c_void,
        surface: vk::SurfaceKHR,
    ) -> io::Result<WindowSurface> {
        let renderer = Rc::clone(&self.0);
        let surface_loader = ash::khr::surface::Instance::new(&renderer._entry, &renderer.instance);
        let swapchain_loader =
            ash::khr::swapchain::Device::new(&renderer.instance, renderer.device());
        let mut result = WindowSurface {
            renderer,
            surface_loader,
            swapchain_loader,
            surface,
            swapchain: vk::SwapchainKHR::null(),
            images: Vec::new(),
            format: vk::Format::UNDEFINED,
            extent: vk::Extent2D::default(),
            acquire_fence: vk::Fence::null(),
            present_fence: vk::Fence::null(),
            rendered: vk::Semaphore::null(),
            quarantined: false,
            invalid: false,
            #[cfg(feature = "android-vulkan-diagnostic")]
            test_present_error: None,
            cache: Rc::new(RefCell::new(SurfaceCache::default())),
        };
        unsafe {
            result.initialize(window)?;
        }
        Ok(result)
    }
}

fn surface_pre_transform(
    caps: &vk::SurfaceCapabilitiesKHR,
) -> io::Result<vk::SurfaceTransformFlagsKHR> {
    let identity = vk::SurfaceTransformFlagsKHR::IDENTITY;
    if !caps.supported_transforms.contains(identity) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Android surface does not support upright presentation",
        ));
    }
    // The guest image is upright. Android's compositor applies device rotation.
    Ok(identity)
}

impl WindowSurface {
    #[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
    fn image_count(&self) -> usize {
        self.images.len()
    }

    #[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
    fn cached_pass_count(&self) -> usize {
        self.cache.borrow().entries.len()
    }

    unsafe fn initialize(&mut self, window: *mut c_void) -> io::Result<()> {
        let renderer = &self.renderer;
        let device = renderer.device();
        let supported = unsafe {
            self.surface_loader.get_physical_device_surface_support(
                renderer.physical,
                renderer.family,
                self.surface,
            )
        }
        .map_err(|e| error("query Android presentation support", e))?;
        if !supported {
            return Err(io::Error::other(
                "Vulkan graphics queue cannot present to the Android surface",
            ));
        }
        let caps = unsafe {
            self.surface_loader
                .get_physical_device_surface_capabilities(renderer.physical, self.surface)
        }
        .map_err(|e| error("query Android surface capabilities", e))?;
        if !caps
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        {
            return Err(io::Error::other(
                "Android surface cannot be a color attachment",
            ));
        }
        let formats = unsafe {
            self.surface_loader
                .get_physical_device_surface_formats(renderer.physical, self.surface)
        }
        .map_err(|e| error("query Android surface formats", e))?;
        let format = formats
            .into_iter()
            .find(|f| {
                matches!(
                    f.format,
                    vk::Format::R8G8B8A8_UNORM | vk::Format::B8G8R8A8_UNORM
                ) && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            })
            .ok_or_else(|| io::Error::other("no compatible Android surface format"))?;
        let (width, height) = unsafe {
            (
                ANativeWindow_getWidth(window),
                ANativeWindow_getHeight(window),
            )
        };
        if width <= 0 || height <= 0 {
            return Err(io::Error::other("Android window has no drawable extent"));
        }
        let extent = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D {
                width: (width as u32)
                    .clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: (height as u32)
                    .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        };
        if extent.width == 0 || extent.height == 0 {
            return Err(io::Error::other("Android surface has no drawable extent"));
        }
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ]
        .into_iter()
        .find(|a| caps.supported_composite_alpha.contains(*a))
        .ok_or_else(|| io::Error::other("Android surface has no supported alpha mode"))?;
        let count = if caps.max_image_count == 0 {
            caps.min_image_count + 1
        } else {
            (caps.min_image_count + 1).min(caps.max_image_count)
        };
        let create = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(surface_pre_transform(&caps)?)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true);
        self.swapchain = unsafe { self.swapchain_loader.create_swapchain(&create, None) }
            .map_err(|e| error("create Android swapchain", e))?;
        self.images = unsafe { self.swapchain_loader.get_swapchain_images(self.swapchain) }
            .map_err(|e| error("get Android swapchain images", e))?;
        self.format = format.format;
        self.extent = extent;
        self.acquire_fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(|e| error("create acquire fence", e))?;
        self.present_fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(|e| error("create present fence", e))?;
        self.rendered =
            unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }
                .map_err(|e| error("create render semaphore", e))?;
        Ok(())
    }

    pub fn is_quarantined(&self) -> bool {
        self.quarantined
    }

    pub fn extent(&self) -> (u32, u32) {
        (self.extent.width, self.extent.height)
    }

    /// Present an imported image and wait for both rendering and presentation.
    pub fn present(&mut self, imported: &Imported) -> io::Result<()> {
        let layout = crate::Layout {
            x: 0.0,
            y: 0.0,
            width: self.extent.width as f32,
            height: self.extent.height as f32,
            scale: 1.0,
        };
        self.present_with_layout(imported, layout, false, crate::ScaleMode::Fit)
    }

    pub fn present_with_layout(
        &mut self,
        imported: &Imported,
        layout: crate::Layout,
        swap_rb: bool,
        mode: crate::ScaleMode,
    ) -> io::Result<()> {
        match self.present_with_layout_until(
            imported,
            layout,
            swap_rb,
            mode,
            Instant::now() + DEFAULT_WAIT,
        )? {
            PresentOutcome::Presented => Ok(()),
            PresentOutcome::SurfaceInvalidated | PresentOutcome::Suboptimal => Err(
                io::Error::other("Android surface changed; reattach required"),
            ),
        }
    }

    pub fn validate_layout(&self, layout: crate::Layout) -> io::Result<()> {
        if !layout.scale.is_finite()
            || layout.scale <= 0.0
            || !layout.x.is_finite()
            || !layout.y.is_finite()
            || !layout.width.is_finite()
            || !layout.height.is_finite()
            || layout.width <= 0.0
            || layout.height <= 0.0
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "invalid presentation layout",
            ));
        }
        let limits = unsafe {
            self.renderer
                .instance
                .get_physical_device_properties(self.renderer.physical)
        }
        .limits;
        if layout.width > limits.max_viewport_dimensions[0] as f32
            || layout.height > limits.max_viewport_dimensions[1] as f32
            || layout.x < limits.viewport_bounds_range[0]
            || layout.y < limits.viewport_bounds_range[0]
            || layout.x + layout.width > limits.viewport_bounds_range[1]
            || layout.y + layout.height > limits.viewport_bounds_range[1]
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "picture exceeds Vulkan viewport limits",
            ));
        }
        Ok(())
    }

    pub fn present_with_layout_until(
        &mut self,
        imported: &Imported,
        layout: crate::Layout,
        swap_rb: bool,
        mode: crate::ScaleMode,
        deadline: Instant,
    ) -> io::Result<PresentOutcome> {
        self.validate_layout(layout)?;
        if !Rc::ptr_eq(&self.renderer, &imported.renderer) {
            return Err(io::Error::other(
                "image and window use different Vulkan devices",
            ));
        }
        let mut poisoned = submit_gate_until(deadline)?;
        if *poisoned || self.quarantined {
            return Err(io::Error::other(
                "Vulkan presentation disabled after an incomplete fence",
            ));
        }
        if self.invalid {
            return Ok(PresentOutcome::SurfaceInvalidated);
        }
        let device = self.renderer.device();
        let mut cache = self.cache.borrow_mut();
        let whole = mode == crate::ScaleMode::Integer && layout.scale >= 1.0;
        cache.entries.retain(|entry| {
            entry.layout == layout && entry.swap_rb == swap_rb && entry.whole == whole
        });
        if !cache.slots.contains(&imported.image) && cache.slots.len() >= 16 {
            return Err(io::Error::other("Android presentation slot limit reached"));
        }
        if remaining_ns(deadline) == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Android presentation timed out",
            ));
        }
        let acquired = unsafe {
            self.swapchain_loader.acquire_next_image(
                self.swapchain,
                remaining_ns(deadline),
                vk::Semaphore::null(),
                self.acquire_fence,
            )
        };
        let (index, suboptimal) = match acquired {
            Ok(acquired) => acquired,
            Err(error) if invalidates_surface(error) => {
                self.invalid = true;
                return Ok(PresentOutcome::SurfaceInvalidated);
            }
            Err(e) => return Err(error("acquire Android swapchain image", e)),
        };
        if let Err(e) =
            unsafe { device.wait_for_fences(&[self.acquire_fence], true, remaining_ns(deadline)) }
        {
            *poisoned = true;
            self.quarantined = true;
            std::mem::forget(Rc::clone(&self.renderer));
            return Err(error("complete Android swapchain acquire", e));
        }
        unsafe { device.reset_fences(&[self.acquire_fence]) }
            .map_err(|e| error("reset Android acquire fence", e))?;
        let position = if let Some(position) = cache
            .entries
            .iter()
            .position(|entry| entry.source == imported.image && entry.target == index)
        {
            position
        } else {
            let mut sample = Sample::new(Rc::clone(&self.renderer));
            if let Err(e) = unsafe {
                sample.setup(
                    imported.image,
                    Some((self.images[index as usize], self.format, self.extent)),
                    Some(layout),
                    swap_rb,
                    self.extent,
                    whole,
                )
            } {
                self.quarantined = true;
                *poisoned = true;
                std::mem::forget(Rc::clone(&self.renderer));
                return Err(e);
            }
            if !cache.slots.contains(&imported.image) {
                cache.slots.push(imported.image);
                let mut caches = imported.caches.borrow_mut();
                caches.retain(|cache| cache.strong_count() != 0);
                caches.push(Rc::downgrade(&self.cache));
            }
            cache.entries.push(CachedPass {
                source: imported.image,
                target: index,
                layout,
                swap_rb,
                whole,
                sample,
            });
            cache.entries.len() - 1
        };
        if remaining_ns(deadline) == 0 {
            self.invalid = true;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Android presentation timed out before submit",
            ));
        }
        let sample = &cache.entries[position].sample;
        let commands = [sample.command];
        let signals = [self.rendered];
        let submits = [vk::SubmitInfo::default()
            .command_buffers(&commands)
            .signal_semaphores(&signals)];
        let result = unsafe { device.queue_submit(self.renderer.queue, &submits, sample.fence) };
        if let Err(e) = result {
            *poisoned = true;
            self.quarantined = true;
            imported.quarantined.set(true);
            let failed = cache.entries.swap_remove(position);
            std::mem::forget(failed);
            return Err(error("submit Android presentation", e));
        }
        let swapchains = [self.swapchain];
        let indices = [index];
        let fences = [self.present_fence];
        let mut present_fences = vk::SwapchainPresentFenceInfoEXT::default().fences(&fences);
        let present = vk::PresentInfoKHR::default()
            .wait_semaphores(&signals)
            .swapchains(&swapchains)
            .image_indices(&indices)
            .push_next(&mut present_fences);
        let presented = unsafe {
            self.swapchain_loader
                .queue_present(self.renderer.queue, &present)
        };
        #[cfg(feature = "android-vulkan-diagnostic")]
        let presented = presented
            .and_then(|suboptimal| self.test_present_error.take().map_or(Ok(suboptimal), Err));
        let render_done =
            unsafe { device.wait_for_fences(&[sample.fence], true, remaining_ns(deadline)) };
        let present_done = wait_for_present_fence(presented, || unsafe {
            device.wait_for_fences(&[self.present_fence], true, remaining_ns(deadline))
        });
        if render_done.is_err() || present_done.is_err() {
            *poisoned = true;
            self.quarantined = true;
            imported.quarantined.set(true);
            let failed = cache.entries.swap_remove(position);
            std::mem::forget(failed);
            return Err(io::Error::other(format!(
                "Android presentation did not complete: present {presented:?}, render fence {render_done:?}, present fence {present_done:?}"
            )));
        }
        let outcome = match presented {
            Err(_) => PresentOutcome::SurfaceInvalidated,
            Ok(present_suboptimal) if suboptimal || present_suboptimal => {
                PresentOutcome::Suboptimal
            }
            Ok(_) => PresentOutcome::Presented,
        };
        if outcome != PresentOutcome::Presented {
            self.invalid = true;
            return Ok(outcome);
        }
        if let Err(e) = unsafe { device.reset_fences(&[self.present_fence, sample.fence]) } {
            self.invalid = true;
            return Err(error("reset Android presentation fences", e));
        }
        Ok(outcome)
    }
}

fn invalidates_surface(error: vk::Result) -> bool {
    matches!(
        error,
        vk::Result::ERROR_OUT_OF_DATE_KHR | vk::Result::ERROR_SURFACE_LOST_KHR
    )
}

fn wait_for_present_fence(
    presented: Result<bool, vk::Result>,
    wait: impl FnOnce() -> Result<(), vk::Result>,
) -> Result<(), vk::Result> {
    // Surface errors still enqueue the present semaphore wait.
    match presented {
        Err(error) if !invalidates_surface(error) => Err(error),
        _ => wait(),
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        self.cache.borrow_mut().entries.clear();
        if self.quarantined {
            return;
        }
        unsafe {
            let device = self.renderer.device();
            if self.rendered != vk::Semaphore::null() {
                device.destroy_semaphore(self.rendered, None);
            }
            if self.present_fence != vk::Fence::null() {
                device.destroy_fence(self.present_fence, None);
            }
            if self.acquire_fence != vk::Fence::null() {
                device.destroy_fence(self.acquire_fence, None);
            }
            if self.swapchain != vk::SwapchainKHR::null() {
                self.swapchain_loader
                    .destroy_swapchain(self.swapchain, None);
            }
            self.surface_loader.destroy_surface(self.surface, None);
        }
    }
}

#[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
#[link(name = "android")]
unsafe extern "C" {
    fn AHardwareBuffer_allocate(desc: *const Description, buffer: *mut *mut c_void) -> i32;
    fn AHardwareBuffer_lock(
        buffer: *mut c_void,
        usage: u64,
        fence: i32,
        rect: *const c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn AHardwareBuffer_unlock(buffer: *mut c_void, fence: *mut i32) -> i32;
}

#[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
struct TestBuffer(*mut c_void);

#[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
impl Drop for TestBuffer {
    fn drop(&mut self) {
        unsafe {
            AHardwareBuffer_release(self.0);
        }
    }
}

/// Owns the native producer until the surface capture is complete.
#[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
#[doc(hidden)]
pub struct TestPattern {
    imported: Option<Imported>,
    surface: Option<WindowSurface>,
    buffer: TestBuffer,
}

#[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
impl TestPattern {
    pub fn present_color(&mut self, rgba: [u8; 4]) -> io::Result<()> {
        self.present_color_impl(rgba, None).map(|_| ())
    }

    /// # Safety
    /// The caller holds the pattern's original native window on the render thread.
    #[cfg(feature = "android-vulkan-diagnostic")]
    pub unsafe fn test_surface_recovery(
        &mut self,
        window: *mut c_void,
        lost: bool,
        rgba: [u8; 4],
    ) -> io::Result<()> {
        let surface = self.surface.as_mut().expect("test pattern surface");
        surface.test_present_error = Some(if lost {
            vk::Result::ERROR_SURFACE_LOST_KHR
        } else {
            vk::Result::ERROR_OUT_OF_DATE_KHR
        });
        let result = self.present_color(rgba);
        let surface = self.surface.as_ref().expect("test pattern surface");
        if result.is_ok() || !surface.invalid || surface.quarantined {
            return Err(io::Error::other(format!(
                "expected a completed surface invalidation: {result:?}"
            )));
        }
        let renderer = Renderer(Rc::clone(&surface.renderer));
        self.surface = None;
        self.surface = Some(unsafe { renderer.attach_window(window)? });
        self.present_color(rgba)
    }

    #[cfg(feature = "android-vulkan-diagnostic")]
    pub fn present_spatial(&mut self, crop: bool) -> io::Result<()> {
        let imported = self
            .imported
            .as_ref()
            .ok_or_else(|| io::Error::other("test slot closed"))?;
        let surface = self
            .surface
            .as_mut()
            .ok_or_else(|| io::Error::other("test surface closed"))?;
        if *SUBMIT_GATE.lock().unwrap_or_else(|e| e.into_inner())
            || imported.quarantined.get()
            || surface.quarantined
            || surface.invalid
        {
            return Err(io::Error::other("test producer is unavailable"));
        }
        if !crop {
            let mut desc = Description::default();
            unsafe { AHardwareBuffer_describe(self.buffer.0, &mut desc) };
            let mut pixels = std::ptr::null_mut();
            let code = unsafe {
                AHardwareBuffer_lock(self.buffer.0, 0x30, -1, std::ptr::null(), &mut pixels)
            };
            if code != 0 {
                return Err(io::Error::other(format!(
                    "lock test hardware buffer: {code}"
                )));
            }
            if pixels.is_null() {
                unsafe { AHardwareBuffer_unlock(self.buffer.0, std::ptr::null_mut()) };
                return Err(io::Error::other("hardware buffer lock returned null"));
            }
            for y in 0..desc.height as usize {
                for x in 0..desc.width as usize {
                    let color = [(x * 4) as u8, (y * 4) as u8, 51, 255];
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            color.as_ptr(),
                            pixels.cast::<u8>().add((y * desc.stride as usize + x) * 4),
                            4,
                        )
                    };
                }
            }
            let code = unsafe { AHardwareBuffer_unlock(self.buffer.0, std::ptr::null_mut()) };
            if code != 0 {
                return Err(io::Error::other(format!(
                    "unlock test hardware buffer: {code}"
                )));
            }
        }
        if surface.extent() != (64, 64) {
            return Err(io::Error::other("expected a 64px surface"));
        }
        let layout = if crop {
            crate::Layout {
                x: -32.0,
                y: -32.0,
                width: 128.0,
                height: 128.0,
                scale: 2.0,
            }
        } else {
            crate::layout((64, 64), (64, 64), crate::ScaleMode::Integer)
        };
        for _ in 0..surface.image_count() * 4 {
            surface.present_with_layout(imported, layout, false, crate::ScaleMode::Integer)?;
        }
        Ok(())
    }

    pub fn present_geometry(
        &mut self,
        rgba: [u8; 4],
        mode: crate::ScaleMode,
        swap_rb: bool,
    ) -> io::Result<crate::Layout> {
        self.present_color_impl(rgba, Some((mode, swap_rb)))
    }

    fn present_color_impl(
        &mut self,
        rgba: [u8; 4],
        geometry: Option<(crate::ScaleMode, bool)>,
    ) -> io::Result<crate::Layout> {
        if *SUBMIT_GATE.lock().unwrap_or_else(|e| e.into_inner())
            || self
                .imported
                .as_ref()
                .is_none_or(|slot| slot.quarantined.get())
            || self
                .surface
                .as_ref()
                .is_none_or(|surface| surface.quarantined || surface.invalid)
        {
            return Err(io::Error::other("test producer is unavailable"));
        }
        let mut desc = Description::default();
        unsafe {
            AHardwareBuffer_describe(self.buffer.0, &mut desc);
        }
        let mut pixels = std::ptr::null_mut();
        let code =
            unsafe { AHardwareBuffer_lock(self.buffer.0, 0x30, -1, std::ptr::null(), &mut pixels) };
        if code != 0 {
            return Err(io::Error::other(format!(
                "lock test hardware buffer: {code}"
            )));
        }
        if pixels.is_null() {
            unsafe {
                AHardwareBuffer_unlock(self.buffer.0, std::ptr::null_mut());
            }
            return Err(io::Error::other("hardware buffer lock returned null"));
        }
        for y in 0..desc.height as usize {
            for x in 0..desc.width as usize {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        rgba.as_ptr(),
                        pixels.cast::<u8>().add((y * desc.stride as usize + x) * 4),
                        4,
                    );
                }
            }
        }
        let code = unsafe { AHardwareBuffer_unlock(self.buffer.0, std::ptr::null_mut()) };
        if code != 0 {
            return Err(io::Error::other(format!(
                "unlock test hardware buffer: {code}"
            )));
        }
        let surface = self
            .surface
            .as_mut()
            .ok_or_else(|| io::Error::other("test surface closed"))?;
        let imported = self
            .imported
            .as_ref()
            .ok_or_else(|| io::Error::other("test slot closed"))?;
        let (width, height) = surface.extent();
        let layout = geometry.map_or(
            crate::Layout {
                x: 0.0,
                y: 0.0,
                width: width as f32,
                height: height as f32,
                scale: 1.0,
            },
            |(mode, _)| crate::layout((width, height), (desc.width, desc.height), mode),
        );
        let swap_rb = geometry.is_some_and(|(_, swap)| swap);
        let mode = geometry.map_or(crate::ScaleMode::Fit, |(mode, _)| mode);
        for _ in 0..surface.image_count() * 4 {
            surface.present_with_layout(imported, layout, swap_rb, mode)?;
        }
        let cached = surface.cached_pass_count();
        for _ in 0..surface.image_count() * 4 {
            surface.present_with_layout(imported, layout, swap_rb, mode)?;
        }
        if surface.cached_pass_count() != cached {
            return Err(io::Error::other("presentation cache grew after warmup"));
        }
        Ok(layout)
    }

    #[cfg(feature = "android-vulkan-diagnostic")]
    pub fn window_quarantined(&self) -> bool {
        self.surface
            .as_ref()
            .is_some_and(WindowSurface::is_quarantined)
    }

    pub fn close(mut self) -> io::Result<()> {
        drop(self.imported.take());
        if self
            .surface
            .as_ref()
            .is_some_and(|surface| surface.cached_pass_count() != 0)
        {
            return Err(io::Error::other(
                "retired slot retained presentation resources",
            ));
        }
        Ok(())
    }
}

/// Present a synthetic image and retain its producer until the guard is closed.
///
/// # Safety
/// The caller must keep `window` alive and use its owning render thread.
#[cfg(any(debug_assertions, feature = "android-vulkan-diagnostic"))]
#[doc(hidden)]
pub unsafe fn present_test_pattern(window: *mut c_void, rgba: [u8; 4]) -> io::Result<TestPattern> {
    let requested = Description {
        width: 64,
        height: 64,
        layers: 1,
        format: 1,
        usage: 0x130,
        ..Default::default()
    };
    let mut ptr = std::ptr::null_mut();
    let code = unsafe { AHardwareBuffer_allocate(&requested, &mut ptr) };
    if code != 0 || ptr.is_null() {
        return Err(io::Error::other(format!(
            "allocate test hardware buffer: {code}"
        )));
    }
    let buffer = TestBuffer(ptr);
    let (renderer, surface) = unsafe { Renderer::for_window(window)? };
    let imported = unsafe { renderer.import(buffer.0, requested.width, requested.height)? };
    let mut result = TestPattern {
        imported: Some(imported),
        surface: Some(surface),
        buffer,
    };
    result.present_color(rgba)?;
    Ok(result)
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn lets_android_rotate_the_upright_window_image() {
        let identity = vk::SurfaceTransformFlagsKHR::IDENTITY;
        for rotation in [
            identity,
            vk::SurfaceTransformFlagsKHR::ROTATE_90,
            vk::SurfaceTransformFlagsKHR::ROTATE_180,
            vk::SurfaceTransformFlagsKHR::ROTATE_270,
        ] {
            let caps = vk::SurfaceCapabilitiesKHR {
                current_transform: rotation,
                supported_transforms: identity | rotation,
                ..Default::default()
            };
            assert_eq!(surface_pre_transform(&caps).unwrap(), identity);
        }
    }

    #[test]
    fn selects_a_later_presentable_graphics_family() {
        let queues = [
            vk::QueueFamilyProperties {
                queue_flags: vk::QueueFlags::GRAPHICS,
                queue_count: 1,
                ..Default::default()
            },
            vk::QueueFamilyProperties {
                queue_flags: vk::QueueFlags::GRAPHICS,
                queue_count: 1,
                ..Default::default()
            },
        ];
        assert_eq!(
            select_family(&queues, |family| Ok(family == 1)).unwrap(),
            Some(1)
        );
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[cfg(feature = "android-vulkan-diagnostic")]
    #[test]
    fn an_initial_release_retries_if_the_budget_expires_after_fence_creation() {
        let desc = Description {
            width: 64,
            height: 64,
            layers: 1,
            format: 1,
            usage: 0x130,
            ..Default::default()
        };
        let mut pointer = std::ptr::null_mut();
        assert_eq!(unsafe { AHardwareBuffer_allocate(&desc, &mut pointer) }, 0);
        let buffer = TestBuffer(pointer);
        let renderer = Renderer::new().unwrap();
        let deadline = Instant::now() + DEFAULT_WAIT;
        let mut imported = unsafe {
            renderer
                .prepare_import_until(buffer.0, desc.width, desc.height, deadline)
                .unwrap()
        };
        imported.expire_after_initial_fence = true;
        let error = unsafe { imported.release_initial_until(deadline).unwrap_err() };
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(!imported.quarantined.get());
        assert!(!imported.initial_release_done);

        imported.expire_after_initial_fence = false;
        unsafe {
            imported
                .release_initial_until(Instant::now() + DEFAULT_WAIT)
                .unwrap()
        };
        assert!(imported.initial_release_done);
    }

    #[test]
    fn queued_surface_errors_wait_for_the_real_present_fence() {
        for error in [
            vk::Result::ERROR_OUT_OF_DATE_KHR,
            vk::Result::ERROR_SURFACE_LOST_KHR,
        ] {
            assert_eq!(wait_for_present_fence(Err(error), || Ok(())), Ok(()));
            assert_eq!(
                wait_for_present_fence(Err(error), || Err(vk::Result::TIMEOUT)),
                Err(vk::Result::TIMEOUT)
            );
        }
        let device_lost = vk::Result::ERROR_DEVICE_LOST;
        assert_eq!(
            wait_for_present_fence(Err(device_lost), || panic!("device lost")),
            Err(device_lost)
        );
    }

    #[test]
    fn submit_lock_respects_an_expired_deadline() {
        let _gate = SUBMIT_GATE.lock().unwrap();
        let deadline = std::time::Instant::now();
        assert_eq!(
            submit_gate_until(deadline).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(remaining_ns(deadline), 0);
    }
}
