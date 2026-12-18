use super::import::ImportSupport;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What the device has reported. Anything here after a run is a failure the
/// tests look for.
#[derive(Default)]
pub struct GpuErrors {
    pub uncaptured: AtomicU64,
    pub lost: AtomicBool,
    pub first: Mutex<Option<String>>,
}

impl GpuErrors {
    pub fn count(&self) -> u64 {
        self.uncaptured.load(Ordering::Relaxed) + u64::from(self.lost.load(Ordering::Relaxed))
    }

    fn note(&self, what: String) {
        eprintln!("origami-gui: GPU: {what}");
        let mut first = self.first.lock().unwrap_or_else(|e| e.into_inner());
        first.get_or_insert(what);
    }
}

/// The instance, adapter, device and queue every window draws with. Slint is
/// handed these, so a texture made here can be shown in any window.
#[derive(Clone)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub errors: Arc<GpuErrors>,
    /// What the device can import from another process, or why not.
    pub import: Arc<ImportSupport>,
    /// Drops what a frame lends until the GPU has finished with it.
    reaper: Arc<Reaper>,
}

type Hold = Arc<dyn std::any::Any + Send + Sync>;

/// A thread that runs `idle` (wait for the device) and then drops what it was handed, so the
/// caller never blocks on the GPU.
struct Reaper {
    tx: std::sync::Mutex<Option<std::sync::mpsc::Sender<Hold>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Reaper {
    fn new(mut idle: impl FnMut() + Send + 'static) -> Reaper {
        let (tx, rx) = std::sync::mpsc::channel::<Hold>();
        let thread = std::thread::Builder::new()
            .name("gpu-reaper".into())
            .spawn(move || {
                while let Ok(hold) = rx.recv() {
                    idle();
                    drop(hold);
                }
            })
            .expect("a thread");
        Reaper {
            tx: std::sync::Mutex::new(Some(tx)),
            thread: Some(thread),
        }
    }
}

impl Drop for Reaper {
    /// Wait for the thread's device handle to go, so the last one is the dropper's: Vulkan
    /// objects freed on this thread are then destroyed here, in order, not by a racing thread.
    fn drop(&mut self) {
        self.tx.get_mut().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = self.thread.take() {
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// Set to `0` to keep the device from importing memory, so a machine's
/// pictures take the copying path (for comparing the two).
pub const ZERO_COPY_ENV: &str = "ORIGAMI_GUI_ZERO_COPY";

impl Gpu {
    /// Vulkan on Linux and Direct3D 12 on Windows, which import QEMU's memory,
    /// else whatever wgpu finds. `WGPU_BACKEND` overrides.
    pub fn new() -> Result<Gpu, String> {
        if wgpu::Backends::from_env().is_none() {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let first = Some(wgpu::Backends::VULKAN);
            #[cfg(windows)]
            let first = Some(wgpu::Backends::DX12);
            #[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
            let first = None;
            if let Some(gpu) = first.and_then(|b| Gpu::open(b).ok()) {
                return Ok(gpu);
            }
        }
        Gpu::open(wgpu::Backends::from_env().unwrap_or_default())
    }

    fn open(backends: wgpu::Backends) -> Result<Gpu, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::from_env().unwrap_or_default(),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
            compatible_surface: None,
        }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;
        // The device Slint's own setup would make: everything the adapter
        // offers, and limits big enough for a swapchain-sized image.
        let descriptor = wgpu::DeviceDescriptor {
            label: Some("origami-gui"),
            required_features: adapter.features() - wgpu::Features::all_experimental_mask(),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            trace: wgpu::Trace::default(),
        };
        let wanted = std::env::var(ZERO_COPY_ENV).map_or(true, |v| v != "0");
        let (device, queue, import) = ImportSupport::open_device(&adapter, &descriptor, wanted)?;
        let errors = Arc::new(GpuErrors::default());
        {
            let errors = errors.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                errors.uncaptured.fetch_add(1, Ordering::Relaxed);
                errors.note(format!("uncaptured error: {e}"));
            }));
        }
        {
            let errors = errors.clone();
            device.set_device_lost_callback(move |reason, message| {
                errors.lost.store(true, Ordering::Relaxed);
                errors.note(format!("device lost ({reason:?}): {message}"));
            });
        }
        let reaper = Arc::new(Reaper::new({
            let device = device.clone();
            move || {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            }
        }));
        Ok(Gpu {
            instance,
            adapter,
            device,
            queue,
            errors,
            import: Arc::new(import),
            reaper,
        })
    }

    /// Keep `hold` alive until everything submitted so far has finished.
    pub fn release_when_idle(&self, hold: Hold) {
        let tx = self.reaper.tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = tx.as_ref() {
            let _ = tx.send(hold);
        }
    }

    /// The adapter is a CPU renderer (lavapipe, llvmpipe).
    pub fn is_software(&self) -> bool {
        self.adapter.get_info().device_type == wgpu::DeviceType::Cpu
    }

    pub fn describe(&self) -> String {
        let i = self.adapter.get_info();
        format!("{} ({:?}, {:?})", i.name, i.backend, i.device_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drops slowly, so the reaper thread is still busy when its owner goes.
    struct Slow;

    impl Drop for Slow {
        fn drop(&mut self) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    #[test]
    fn dropping_the_reaper_waits_for_its_thread_and_what_it_captured() {
        let device = Arc::new(());
        let reaper = Reaper::new({
            let device = device.clone();
            move || {
                let _ = &device;
            }
        });
        let tx = reaper.tx.lock().unwrap();
        tx.as_ref().unwrap().send(Arc::new(Slow)).unwrap();
        drop(tx);
        drop(reaper);
        assert_eq!(Arc::strong_count(&device), 1);
    }
}
