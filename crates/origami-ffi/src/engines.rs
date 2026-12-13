//! The engines a build links: FakeEngine alone under `fake`, else QEMU.

// `fake` replaces the real engines, but `qemu` and `iris` still link their crates.
#[cfg(all(feature = "iris", feature = "fake"))]
use origami_iris as _;
#[cfg(all(feature = "qemu", feature = "fake"))]
use origami_qemu as _;

use origami_core::facade::CoreError;
use origami_engine::Engine;
use std::sync::Arc;

pub(crate) struct Engines {
    pub list: Vec<Arc<dyn Engine>>,
    /// The install media server's program, when the build has one.
    pub instigator: Option<std::path::PathBuf>,
    #[cfg(all(target_os = "android", feature = "qemu", not(feature = "fake")))]
    pub android: AndroidEngines,
    #[cfg(feature = "fake")]
    pub fake: Arc<origami_engine::fake::FakeEngine>,
}

#[cfg(all(target_os = "android", feature = "qemu", not(feature = "fake")))]
pub(crate) struct AndroidEngines {
    qemu: Arc<origami_qemu::RunnerEngine>,
    #[cfg(feature = "iris")]
    iris: Arc<origami_iris::IrisEngine>,
}

#[cfg(all(target_os = "android", feature = "qemu", not(feature = "fake")))]
impl AndroidEngines {
    pub fn set_copy_mode(&self, enabled: bool) {
        self.qemu.allow_android_copy(enabled);
        #[cfg(feature = "iris")]
        self.iris.allow_android_copy(enabled);
    }
}

#[cfg(feature = "fake")]
pub(crate) fn build() -> Result<Engines, CoreError> {
    let fake = Arc::new(origami_engine::fake::FakeEngine::new());
    Ok(Engines {
        list: vec![fake.clone()],
        instigator: fake_instigator(),
        fake,
    })
}

/// A stand-in for Instigator: `check` passes and `serve` runs until it is
/// killed, as the install self-tests need.
#[cfg(feature = "fake")]
fn fake_instigator() -> Option<std::path::PathBuf> {
    // Other cores can be executing the same test program.
    static INSTIGATOR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);
    let mut ready = INSTIGATOR.lock().ok()?;
    if ready.is_some() {
        return ready.clone();
    }
    let dir = std::env::temp_dir().join(format!("origami-fake-instigator-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(windows)]
    let (path, text) = (
        dir.join("instigator.cmd"),
        "@echo off\r\nif \"%1\"==\"serve\" ping -n 3600 127.0.0.1 >nul\r\nexit /b 0\r\n",
    );
    #[cfg(not(windows))]
    let (path, text) = (
        dir.join("instigator"),
        "#!/bin/sh\ncase \"$1\" in serve) exec sleep 3600;; esac\ncat >/dev/null\n",
    );
    std::fs::write(&path, text).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).ok()?;
    }
    *ready = Some(path);
    ready.clone()
}

#[cfg(all(test, feature = "fake", unix))]
#[test]
fn opening_another_fake_core_does_not_rewrite_the_instigator() {
    let path = fake_instigator().unwrap();
    let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1234);
    std::fs::File::open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(fake_instigator().as_deref(), Some(path.as_path()));
    assert_eq!(
        std::fs::metadata(path).unwrap().modified().unwrap(),
        modified
    );
}

/// QEMU runs in the `origami` runner beside this library; this process
/// attaches to its display as a viewer.
#[cfg(all(feature = "qemu", not(feature = "fake"), not(target_os = "android")))]
pub(crate) fn build() -> Result<Engines, CoreError> {
    let runtime = origami_qemu::Runtime::locate().map_err(CoreError::machine)?;
    let instigator = runtime.instigator().ok().map(std::path::Path::to_path_buf);
    let runner = origami_qemu::RunnerEngine::locate_runner().map_err(CoreError::machine)?;
    let engine = origami_qemu::RunnerEngine::with_options(
        runtime,
        runner,
        origami_engine::RunnerOptions::desktop(),
    );
    #[cfg(feature = "render")]
    engine.set_importer(Arc::new(lazy::LazyImporter::default()));
    #[allow(unused_mut)]
    let mut list: Vec<Arc<dyn Engine>> = vec![Arc::new(engine)];
    #[cfg(feature = "iris")]
    {
        let iris = origami_iris::IrisEngine::with_options(
            origami_qemu::RunnerEngine::locate_runner().map_err(CoreError::machine)?,
            origami_engine::RunnerOptions::desktop(),
        );
        #[cfg(feature = "render")]
        iris.attach_display(Some(Arc::new(lazy::LazyImporter::default())));
        #[cfg(not(feature = "render"))]
        iris.attach_display(None);
        list.push(Arc::new(iris));
    }
    Ok(Engines { list, instigator })
}

#[cfg(all(target_os = "android", feature = "qemu", not(feature = "fake")))]
pub(crate) fn build() -> Result<Engines, CoreError> {
    Err(CoreError::new(
        origami_core::facade::ErrorKind::Invalid,
        "Origami needs the Android application's installed paths.",
    ))
}

#[cfg(all(target_os = "android", any(feature = "fake", not(feature = "qemu"))))]
pub(crate) fn build_android(
    _: &std::path::Path,
    _: &std::path::Path,
    _: &str,
    _: &std::path::Path,
    _: &std::path::Path,
) -> Result<Engines, CoreError> {
    build()
}

#[cfg(any(
    all(target_os = "android", feature = "qemu", not(feature = "fake")),
    all(test, unix)
))]
fn android_instigator(native_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = native_dir.join("libinstigator.so");
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    (path.is_absolute() && metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .then_some(path)
}

#[cfg(all(target_os = "android", feature = "qemu", not(feature = "fake")))]
pub(crate) fn build_android(
    native_dir: &std::path::Path,
    qemu_data: &std::path::Path,
    release_digest: &str,
    socket_root: &std::path::Path,
    media_cache: &std::path::Path,
) -> Result<Engines, CoreError> {
    use origami_core::facade::ErrorKind;
    let runner = native_dir.join("liborigami.so");
    let qemu = native_dir.join("libqemu-system-mips64.so");
    let qemu_img = native_dir.join("libqemu-img.so");
    let machine_init = native_dir.join("libqemu-sgi-machine-init.so");
    for path in [&runner, &qemu, &qemu_img, &machine_init] {
        if !path.is_absolute() || !path.is_file() {
            return Err(CoreError::new(
                ErrorKind::NotFound,
                "An installed engine file is missing.",
            )
            .with_detail(path.display().to_string()));
        }
    }
    if !qemu_data.is_absolute()
        || (!qemu_data.join("release.json").is_file() && !qemu_data.join("keymaps/en-us").is_file())
    {
        return Err(
            CoreError::new(ErrorKind::NotFound, "The QEMU runtime data is missing.")
                .with_detail(qemu_data.display().to_string()),
        );
    }
    let instigator = android_instigator(native_dir);
    let runtime = origami_qemu::Runtime::with_executables(
        qemu,
        qemu_img,
        machine_init,
        qemu_data,
        instigator.clone(),
    )
    .with_cache_dir(media_cache)
    .with_release_digest(release_digest);
    let qemu = Arc::new(origami_qemu::RunnerEngine::for_android(
        runtime,
        runner.clone(),
        socket_root.to_owned(),
    ));
    #[allow(unused_mut)]
    let mut list: Vec<Arc<dyn Engine>> = vec![qemu.clone()];
    #[cfg(feature = "iris")]
    let iris = Arc::new(origami_iris::IrisEngine::with_options(
        runner,
        origami_engine::RunnerOptions {
            drive_cache: Default::default(),
            ..origami_engine::RunnerOptions::android(socket_root)
        },
    ));
    #[cfg(feature = "iris")]
    {
        iris.attach_display(None);
        list.push(iris.clone());
    }
    Ok(Engines {
        list,
        instigator,
        android: AndroidEngines {
            qemu,
            #[cfg(feature = "iris")]
            iris,
        },
    })
}

/// The adapter's name for the About egg, when the GPU can be opened.
#[cfg(feature = "render")]
pub(crate) fn gpu_name() -> Option<String> {
    Some(gpu::shared().ok()?.adapter.get_info().name)
}

#[cfg(not(feature = "render"))]
pub(crate) fn gpu_name() -> Option<String> {
    None
}

/// The graphics API the adapter is reached through, such as `Vulkan` or `Metal`.
#[cfg(feature = "render")]
pub(crate) fn gpu_backend() -> Option<String> {
    Some(format!(
        "{:?}",
        gpu::shared().ok()?.adapter.get_info().backend
    ))
}

#[cfg(not(feature = "render"))]
pub(crate) fn gpu_backend() -> Option<String> {
    None
}

/// The one GPU device of the process: views draw with it and the display
/// client imports the guest's picture into it.
#[cfg(feature = "render")]
pub(crate) mod gpu {
    use origami_render::Gpu;
    use std::sync::OnceLock;

    pub(crate) fn shared() -> Result<Gpu, String> {
        static GPU: OnceLock<Result<Gpu, String>> = OnceLock::new();
        GPU.get_or_init(|| {
            let gpu = Gpu::new()?;
            eprintln!("origami: GPU {}; {}", gpu.describe(), gpu.import.describe());
            Ok(gpu)
        })
        .clone()
    }
}

/// Imports into [`gpu::shared`], opened at the first machine start. With no
/// GPU that imports, pictures take the copying path.
#[cfg(all(
    feature = "qemu",
    feature = "render",
    not(feature = "fake"),
    not(target_os = "android")
))]
mod lazy {
    use super::gpu::shared;
    use origami_display::v4::regions::GpuSlot;
    use origami_display::v4::wire::import_reason;
    use origami_display::{GpuImportError, Handle, Importer, Memory};
    use origami_engine::GpuMemory;
    use origami_render::GpuImporter;
    use std::sync::{Arc, OnceLock};

    #[derive(Default)]
    pub(crate) struct LazyImporter(OnceLock<Option<Arc<GpuImporter>>>);

    impl LazyImporter {
        fn get(&self) -> Option<&Arc<GpuImporter>> {
            self.0
                .get_or_init(|| shared().ok().and_then(|gpu| GpuImporter::new(&gpu)))
                .as_ref()
        }
    }

    const NO_GPU: &str = "this process has no GPU that imports memory";

    impl Importer for LazyImporter {
        fn caps(&self) -> u32 {
            self.get().map_or(0, |i| i.caps())
        }
        fn device_uuid(&self) -> [u8; 16] {
            self.get().map_or([0; 16], |i| i.device_uuid())
        }
        fn export_uuid(&self) -> Option<[u8; 16]> {
            self.get()?.export_uuid()
        }
        fn accepts(&self, device: &[u8; 16], driver: &[u8; 16]) -> Result<(), String> {
            match self.get() {
                Some(i) => i.accepts(device, driver),
                None => Err(NO_GPU.into()),
            }
        }
        fn import(
            &self,
            region: &origami_display::proto::Region,
            handle: Handle,
        ) -> std::io::Result<Arc<dyn GpuMemory>> {
            match self.get() {
                Some(i) => i.import(region, handle),
                None => Err(std::io::Error::other("no GPU that imports memory")),
            }
        }
        fn wrap(
            &self,
            region: &origami_display::proto::Region,
            memory: &Arc<dyn Memory>,
        ) -> Option<Arc<dyn GpuMemory>> {
            self.get()?.wrap(region, memory)
        }
        fn open_section(
            &self,
            region: &origami_display::proto::Region,
            handle: &Handle,
        ) -> Result<Arc<dyn GpuMemory>, String> {
            self.get().ok_or(NO_GPU)?.open_section(region, handle)
        }
        fn wrap_shm(
            &self,
            size: u64,
            memory: &Arc<dyn Memory>,
        ) -> Result<Arc<dyn GpuMemory>, String> {
            self.get().ok_or(NO_GPU)?.wrap_shm(size, memory)
        }
        fn shm_needs_write(&self) -> bool {
            self.get().is_some_and(|i| i.shm_needs_write())
        }
        fn gpu_class(&self) -> Option<u32> {
            self.get()?.gpu_class()
        }
        fn mach_start(&self) -> Option<origami_display::v4::session::MachStart> {
            self.get()?.mach_start()
        }
        fn import_gpu(&self, slot: &GpuSlot) -> Result<Arc<dyn GpuMemory>, GpuImportError> {
            match self.get() {
                Some(i) => i.import_gpu(slot),
                None => Err(GpuImportError::new(import_reason::CLASS, NO_GPU)),
            }
        }
        fn name(&self) -> &'static str {
            self.get().map_or("none", |i| i.name())
        }
    }
}

#[cfg(not(any(feature = "fake", feature = "qemu")))]
pub(crate) fn build() -> Result<Engines, CoreError> {
    Err(CoreError::new(
        origami_core::facade::ErrorKind::Unsupported,
        "this build of origami-ffi links no engine",
    ))
}

#[cfg(all(test, unix))]
mod android_instigator_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn android_instigator_requires_an_installed_executable() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("libinstigator.so");
        assert_eq!(android_instigator(root.path()), None);

        let other = root.path().join("local-helper");
        fs::write(&other, b"helper").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&other, &helper).unwrap();
        assert_eq!(android_instigator(root.path()), None);

        fs::remove_file(&helper).unwrap();
        fs::write(&helper, b"helper").unwrap();
        assert_eq!(android_instigator(root.path()), None);
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(android_instigator(root.path()), Some(helper));
    }
}
