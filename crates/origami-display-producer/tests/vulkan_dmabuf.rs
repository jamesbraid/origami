//! A real GPU's dma-buf through the producer to a second Vulkan device: the host exports a buffer
//! from one device, composes into it on the GPU, the producer lends it, and the viewer imports the
//! descriptor and reads the picture back. Skipped, and says so, without a Vulkan device that
//! exports dma-bufs; `ORIGAMI_REQUIRE_GPU=1` makes that a failure. Run the built test binary in a
//! container with a Vulkan loader: `podman run --device nvidia.com/gpu=1
//! --annotation run.oci.keep_original_groups=1` (a Slurm job drops the render group).
#![cfg(target_os = "linux")]

use ash::vk;
use origami_display::v4::gpu_buffers::{self as gb, KindOffer};
use origami_display::v4::session::{Backing, Event, HelloParams, Session};
use origami_display::v4::sys::UnixListener;
use origami_display::v4::testext::{pattern_line, pattern_picture};
use origami_display::v4::wire::{self, Offer};
use origami_display_producer::{
    Completer, Config, GpuHandle, GpuImage, GpuState, HeadSpec, Host, Marks, Producer,
};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const W: u32 = 192;
const H: u32 = 48;
const SOLID: u32 = 1;
const LINES: u32 = 3;
const SEED: u64 = 0xC0FFEE;

struct Device {
    _entry: ash::Entry,
    instance: ash::Instance,
    pd: vk::PhysicalDevice,
    device: ash::Device,
    queue: vk::Queue,
    family: u32,
    fd: ash::khr::external_memory_fd::Device,
}

impl Device {
    fn new() -> Result<Device, String> {
        // SAFETY: plain Vulkan setup on the system loader; destroyed in Drop.
        unsafe {
            let entry = ash::Entry::load().map_err(|e| format!("vulkan loader: {e}"))?;
            let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
            let instance = entry
                .create_instance(
                    &vk::InstanceCreateInfo::default().application_info(&app),
                    None,
                )
                .map_err(|e| format!("create_instance: {e}"))?;
            let pd = instance
                .enumerate_physical_devices()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|&pd| {
                    instance.get_physical_device_properties(pd).device_type
                        != vk::PhysicalDeviceType::CPU
                })
                .ok_or("no GPU")?;
            let family = instance
                .get_physical_device_queue_family_properties(pd)
                .iter()
                .position(|q| q.queue_flags.contains(vk::QueueFlags::TRANSFER))
                .ok_or("no transfer queue")? as u32;
            let exts = [
                ash::khr::external_memory_fd::NAME.as_ptr(),
                ash::ext::external_memory_dma_buf::NAME.as_ptr(),
            ];
            let prio = [1.0f32];
            let q = [vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(&prio)];
            let device = instance
                .create_device(
                    pd,
                    &vk::DeviceCreateInfo::default()
                        .queue_create_infos(&q)
                        .enabled_extension_names(&exts),
                    None,
                )
                .map_err(|e| format!("create_device: {e}"))?;
            let queue = device.get_device_queue(family, 0);
            let fd = ash::khr::external_memory_fd::Device::new(&instance, &device);
            Ok(Device {
                _entry: entry,
                instance,
                pd,
                device,
                queue,
                family,
                fd,
            })
        }
    }

    fn name(&self) -> String {
        // SAFETY: a query on a live physical device.
        let p = unsafe { self.instance.get_physical_device_properties(self.pd) };
        p.device_name_as_c_str()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn memory_type(&self, bits: u32, want: vk::MemoryPropertyFlags) -> Option<u32> {
        // SAFETY: a query on a live physical device.
        let mp = unsafe { self.instance.get_physical_device_memory_properties(self.pd) };
        (0..mp.memory_type_count).find(|&i| {
            bits & (1 << i) != 0 && mp.memory_types[i as usize].property_flags.contains(want)
        })
    }

    /// A host-visible buffer of `size` bytes and its memory.
    fn host_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
    ) -> Result<(vk::Buffer, vk::DeviceMemory), String> {
        // SAFETY: Vulkan calls on this device; the caller destroys what comes back.
        unsafe {
            let d = &self.device;
            let b = d
                .create_buffer(
                    &vk::BufferCreateInfo::default().size(size).usage(usage),
                    None,
                )
                .map_err(|e| e.to_string())?;
            let req = d.get_buffer_memory_requirements(b);
            let t = self
                .memory_type(
                    req.memory_type_bits,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
                )
                .ok_or("no host memory")?;
            let m = d
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(t),
                    None,
                )
                .map_err(|e| e.to_string())?;
            d.bind_buffer_memory(b, m, 0).map_err(|e| e.to_string())?;
            Ok((b, m))
        }
    }

    /// Copy `size` bytes from `src` to `dst` on the queue and wait for it.
    fn copy(
        &self,
        src: vk::Buffer,
        dst: vk::Buffer,
        size: u64,
        acquire: bool,
    ) -> Result<(), String> {
        // SAFETY: every object made here is destroyed before returning.
        unsafe {
            let d = &self.device;
            let pool = d
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default().queue_family_index(self.family),
                    None,
                )
                .map_err(|e| e.to_string())?;
            let cb = d
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .command_buffer_count(1),
                )
                .map_err(|e| e.to_string())?[0];
            d.begin_command_buffer(
                cb,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .map_err(|e| e.to_string())?;
            if acquire {
                // Take the buffer from the producer's device, as a viewer does.
                let b = [vk::BufferMemoryBarrier::default()
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                    .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                    .dst_queue_family_index(self.family)
                    .buffer(src)
                    .size(vk::WHOLE_SIZE)];
                d.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &b,
                    &[],
                );
            }
            d.cmd_copy_buffer(cb, src, dst, &[vk::BufferCopy::default().size(size)]);
            d.end_command_buffer(cb).map_err(|e| e.to_string())?;
            let fence = d
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .map_err(|e| e.to_string())?;
            let cbs = [cb];
            let r = d
                .queue_submit(
                    self.queue,
                    &[vk::SubmitInfo::default().command_buffers(&cbs)],
                    fence,
                )
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    d.wait_for_fences(&[fence], true, 10_000_000_000)
                        .map_err(|e| e.to_string())
                });
            d.destroy_fence(fence, None);
            d.destroy_command_pool(pool, None);
            r
        }
    }

    fn write(&self, mem: vk::DeviceMemory, bytes: &[u8]) -> Result<(), String> {
        // SAFETY: a mapping of host-visible memory at least `bytes.len()` long.
        unsafe {
            let p = self
                .device
                .map_memory(mem, 0, bytes.len() as u64, vk::MemoryMapFlags::empty())
                .map_err(|e| e.to_string())?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast(), bytes.len());
            self.device.unmap_memory(mem);
        }
        Ok(())
    }

    fn read(&self, mem: vk::DeviceMemory, len: usize) -> Result<Vec<u8>, String> {
        // SAFETY: a mapping of host-visible memory at least `len` long.
        unsafe {
            let p = self
                .device
                .map_memory(mem, 0, len as u64, vk::MemoryMapFlags::empty())
                .map_err(|e| e.to_string())?;
            let mut out = vec![0u8; len];
            std::ptr::copy_nonoverlapping(p.cast::<u8>(), out.as_mut_ptr(), len);
            self.device.unmap_memory(mem);
            Ok(out)
        }
    }

    /// Import `fd` as a buffer of `size` bytes and read it back through a transfer.
    fn import_and_read(&self, fd: OwnedFd, size: u64) -> Result<Vec<u8>, String> {
        let h = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        // SAFETY: Vulkan calls on this device; the descriptor is the driver's once imported.
        unsafe {
            let d = &self.device;
            let mut fp = vk::MemoryFdPropertiesKHR::default();
            self.fd
                .get_memory_fd_properties(h, fd.as_raw_fd(), &mut fp)
                .map_err(|e| format!("memory fd properties: {e}"))?;
            let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(h);
            let src = d
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(size)
                        .usage(vk::BufferUsageFlags::TRANSFER_SRC)
                        .push_next(&mut ext),
                    None,
                )
                .map_err(|e| e.to_string())?;
            let req = d.get_buffer_memory_requirements(src);
            let t = self
                .memory_type(
                    req.memory_type_bits & fp.memory_type_bits,
                    vk::MemoryPropertyFlags::empty(),
                )
                .ok_or("no memory type takes the dma-buf")?;
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(h)
                .fd(fd.as_raw_fd());
            let mut ded = vk::MemoryDedicatedAllocateInfo::default().buffer(src);
            let mem = d
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size.max(size))
                        .memory_type_index(t)
                        .push_next(&mut import)
                        .push_next(&mut ded),
                    None,
                )
                .map_err(|e| format!("import: {e}"))?;
            std::mem::forget(fd); // the driver owns it now
            d.bind_buffer_memory(src, mem, 0)
                .map_err(|e| e.to_string())?;
            let (dst, dmem) = self.host_buffer(size, vk::BufferUsageFlags::TRANSFER_DST)?;
            let r = self
                .copy(src, dst, size, true)
                .and_then(|_| self.read(dmem, size as usize));
            d.destroy_buffer(dst, None);
            d.free_memory(dmem, None);
            d.destroy_buffer(src, None);
            d.free_memory(mem, None);
            r
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: nothing of this device's is in use.
        unsafe {
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// One exported image: its buffer and memory, which the host frees with it.
struct Image {
    buf: vk::Buffer,
    mem: vk::DeviceMemory,
    size: u64,
}

struct Board {
    dev: Device,
    images: HashMap<u32, Image>,
    completer: Option<Completer>,
    marks: Option<Arc<Marks>>,
    pattern: (u32, u32),
}

struct VkHost(Arc<Mutex<Board>>);

const STRIDE: u32 = (W * 4).div_ceil(256) * 256;

impl Host for VkHost {
    fn attach(&mut self, _head: u32, marks: Arc<Marks>) {
        self.0.lock().unwrap().marks = Some(marks);
    }
    fn resolve_line(&mut self, _head: u32, y: u32, row: &mut [u32]) {
        let (pat, step) = self.0.lock().unwrap().pattern;
        pattern_line(pat, SEED, step, H, y, &mut row[..W as usize]);
    }
    fn gpu_completer(&mut self, c: Completer) {
        self.0.lock().unwrap().completer = Some(c);
    }
    fn gpu_image_new(
        &mut self,
        _head: u32,
        id: u32,
        kind: u32,
        w: u32,
        h: u32,
    ) -> Result<GpuImage, String> {
        assert_eq!((kind, w, h), (wire::STORAGE_DMABUF, W, H));
        let mut b = self.0.lock().unwrap();
        let dev = &b.dev;
        let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let usage = vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let size = u64::from(STRIDE) * u64::from(H);
        // SAFETY: Vulkan calls on this device; failures free what was made.
        let (buf, mem, fd) = unsafe {
            let d = &dev.device;
            let info = vk::PhysicalDeviceExternalBufferInfo::default()
                .usage(usage)
                .handle_type(handle);
            let mut props = vk::ExternalBufferProperties::default();
            dev.instance
                .get_physical_device_external_buffer_properties(dev.pd, &info, &mut props);
            let f = props.external_memory_properties.external_memory_features;
            if !f.contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE) {
                return Err(format!("dma-buf buffers are not exportable here ({f:?})"));
            }
            let mut e = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handle);
            let buf = d
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(size)
                        .usage(usage)
                        .push_next(&mut e),
                    None,
                )
                .map_err(|e| e.to_string())?;
            let req = d.get_buffer_memory_requirements(buf);
            let t = dev
                .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
                .or_else(|| dev.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::empty()))
                .ok_or("no memory type")?;
            let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(handle);
            let mut ded = vk::MemoryDedicatedAllocateInfo::default().buffer(buf);
            let mut mai = vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(t)
                .push_next(&mut export);
            if f.contains(vk::ExternalMemoryFeatureFlags::DEDICATED_ONLY) {
                mai = mai.push_next(&mut ded);
            }
            let mem = d.allocate_memory(&mai, None).map_err(|e| e.to_string())?;
            d.bind_buffer_memory(buf, mem, 0)
                .map_err(|e| e.to_string())?;
            let fd = dev
                .fd
                .get_memory_fd(
                    &vk::MemoryGetFdInfoKHR::default()
                        .memory(mem)
                        .handle_type(handle),
                )
                .map_err(|e| format!("vkGetMemoryFdKHR: {e}"))?;
            (buf, mem, fd)
        };
        b.images.insert(id, Image { buf, mem, size });
        Ok(GpuImage {
            // SAFETY: a fresh descriptor the driver gave us.
            handle: GpuHandle::DmaBuf(unsafe { OwnedFd::from_raw_fd(fd) }),
            width: W,
            height: H,
            stride: STRIDE,
            fourcc: wire::FOURCC_XR24,
            modifier: 0,
        })
    }
    fn gpu_image_free(&mut self, _head: u32, id: u32) {
        let mut b = self.0.lock().unwrap();
        if let Some(i) = b.images.remove(&id) {
            // SAFETY: the producer frees an image once no viewer or compose uses it.
            unsafe {
                b.dev.device.device_wait_idle().ok();
                b.dev.device.destroy_buffer(i.buf, None);
                b.dev.device.free_memory(i.mem, None);
            }
        }
    }
    fn gpu_compose(&mut self, _head: u32, id: u32, token: u64) -> bool {
        let b = self.0.lock().unwrap();
        let Some(img) = b.images.get(&id) else {
            return false;
        };
        // Stage the board's picture in host memory, then copy it into the image on the GPU.
        let mut bytes = vec![0u8; img.size as usize];
        let mut row = vec![0u32; W as usize];
        for y in 0..H {
            pattern_line(b.pattern.0, SEED, b.pattern.1, H, y, &mut row);
            for (x, px) in row.iter().enumerate() {
                let at = y as usize * STRIDE as usize + x * 4;
                bytes[at..at + 4].copy_from_slice(&px.to_le_bytes());
            }
        }
        let done = (|| {
            let (sb, sm) = b
                .dev
                .host_buffer(img.size, vk::BufferUsageFlags::TRANSFER_SRC)?;
            let r = b
                .dev
                .write(sm, &bytes)
                .and_then(|_| b.dev.copy(sb, img.buf, img.size, false));
            // SAFETY: the copy has finished.
            unsafe {
                b.dev.device.destroy_buffer(sb, None);
                b.dev.device.free_memory(sm, None);
            }
            r
        })();
        let ok = done.is_ok();
        if let Some(c) = &b.completer {
            c.done(token, ok, &done.err().unwrap_or_default());
        }
        true
    }
}

fn require() -> bool {
    std::env::var_os("ORIGAMI_REQUIRE_GPU").is_some()
}

fn picture(dev: &Device, fd: OwnedFd, stride: u32, size: u64) -> Result<Vec<u32>, String> {
    let raw = dev.import_and_read(fd, size)?;
    let mut out = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let at = y as usize * stride as usize + x as usize * 4;
            out.push(u32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) & 0xFF_FFFF);
        }
    }
    Ok(out)
}

#[test]
fn a_gpu_composed_dmabuf_is_lent_and_a_second_device_reads_the_picture() {
    let (exporter, viewer) = match (Device::new(), Device::new()) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => {
            assert!(!require(), "no Vulkan GPU: {why}");
            eprintln!("SKIPPED: no Vulkan GPU: {why}");
            return;
        }
    };
    eprintln!("GPU: {}", exporter.name());
    let board = Arc::new(Mutex::new(Board {
        dev: exporter,
        images: HashMap::new(),
        completer: None,
        marks: None,
        pattern: (SOLID, 3),
    }));
    let dir = std::env::temp_dir().join(format!("odp-vulkan-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("d.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let p = Producer::start(
        Config::default(),
        listener,
        Box::new(VkHost(board.clone())),
        Producer::waker().unwrap(),
    )
    .unwrap();
    p.with(|e| {
        e.add_head(HeadSpec {
            width: W,
            height: H,
            ..Default::default()
        })
        .unwrap();
        e.set_gpu_state(0, GpuState::Ready);
    });
    let stream = origami_display::v4::sys::UnixStream::connect(&path).unwrap();
    let mut offer = KindOffer::new(gb::KIND_DMABUF, &[wire::FOURCC_XR24]);
    offer.modifier = vec![0];
    let params = HelloParams {
        storage: vec![wire::STORAGE_DMABUF, wire::STORAGE_SHM],
        offers: vec![Offer {
            name: gb::NAME.into(),
            version_min: 1,
            version_max: 1,
            payload: gb::encode_offer(&[offer]),
        }],
        ..HelloParams::default()
    };
    let mut session = Session::connect(stream, &params).unwrap();
    let next = |session: &mut Session| -> (Vec<u32>, u32) {
        let t = Instant::now();
        loop {
            let ev = session.recv(Some(Duration::from_millis(100))).unwrap();
            match ev {
                Some(Event::Path(p)) => {
                    assert_eq!((p.kind, p.reason), (gb::KIND_DMABUF, 0), "{}", p.text)
                }
                Some(Event::Frame(f)) => {
                    let Backing::Gpu(slot) = &f.backing else {
                        panic!("the frame is on shared memory: the kind was not lent");
                    };
                    let fd = slot.handle.as_ref().unwrap().try_clone().unwrap();
                    let pic = picture(&viewer, fd, f.stride, slot.size).expect("import and read");
                    let region = f.frame.region;
                    f.release();
                    return (pic, region);
                }
                _ => {}
            }
            assert!(t.elapsed() < Duration::from_secs(20), "no frame");
        }
    };
    session.request(0, true).unwrap();
    let (first, r1) = next(&mut session);
    assert_eq!(
        first,
        pattern_picture(SOLID, SEED, 3, W, H),
        "first picture"
    );
    // A new picture: the board changes its source and the head's lines are marked.
    {
        let mut b = board.lock().unwrap();
        b.pattern = (LINES, 4);
        let m = b.marks.clone().unwrap();
        m.mark_all();
    }
    session.request(0, false).unwrap();
    let (second, r2) = next(&mut session);
    assert_eq!(
        second,
        pattern_picture(LINES, SEED, 4, W, H),
        "second picture"
    );
    assert_ne!(r1, r2, "the first image was composed into again");
    let n = p.with(|e| e.head_count());
    assert_eq!(n, 1);
    drop(session);
    p.stop();
    let _ = std::fs::remove_dir_all(dir);
}
