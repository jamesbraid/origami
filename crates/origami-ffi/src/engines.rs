//! The engines a build links: FakeEngine alone under `fake`, else QEMU.

// `fake` replaces the real engines, but `qemu` and `iris` still link their crates.
#[cfg(all(feature = "iris", feature = "fake"))]
use origami_iris as _;
#[cfg(all(feature = "qemu", feature = "fake"))]
use origami_qemu as _;

use origami_core::facade::{CoreError, HostLayout, HostProfile};
use origami_engine::Engine;
use std::sync::Arc;

pub(crate) struct Engines {
    pub list: Vec<Arc<dyn Engine>>,
    /// The install media server's program, when the build has one.
    pub instigator: Option<std::path::PathBuf>,
    #[cfg(feature = "fake")]
    pub fake: Arc<origami_engine::fake::FakeEngine>,
}

#[cfg(feature = "fake")]
pub(crate) fn build(_: &HostLayout, _: &HostProfile) -> Result<Engines, CoreError> {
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

/// The engines of a host: the desktop's, found beside this library and started
/// detached, or an app package's, from its installed files.
#[cfg(all(feature = "qemu", not(feature = "fake")))]
pub(crate) fn build(layout: &HostLayout, profile: &HostProfile) -> Result<Engines, CoreError> {
    let options = match &layout.installed {
        None => origami_engine::RunnerOptions::desktop(),
        Some(installed) => origami_engine::RunnerOptions::android(&installed.socket_root),
    };
    assemble(layout, options, profile.memory_admission)
}

/// The private folder the runners' sockets live in, made if it is not there.
#[cfg(all(feature = "qemu", not(feature = "fake"), unix))]
fn prepare_socket_root(root: &std::path::Path) -> Result<(), CoreError> {
    use std::os::unix::fs::DirBuilderExt;
    match std::fs::DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(CoreError::new(
            origami_core::facade::ErrorKind::Io,
            "Could not prepare the socket directory.",
        )
        .with_detail(error.to_string())),
    }
}

#[cfg(all(feature = "qemu", not(feature = "fake"), unix))]
fn installed_instigator(native_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = native_dir.join("libinstigator.so");
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    (path.is_absolute() && metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .then_some(path)
}

/// QEMU and, with `iris`, Iris, both run by the `origami` runner. A machine
/// started through them is shown by this process as a viewer.
#[cfg(all(feature = "qemu", not(feature = "fake")))]
fn assemble(
    layout: &HostLayout,
    options: origami_engine::RunnerOptions,
    check_admission: bool,
) -> Result<Engines, CoreError> {
    use origami_core::facade::ErrorKind;
    let (runtime, runner, instigator) = match &layout.installed {
        None => {
            let runtime = origami_qemu::Runtime::locate().map_err(CoreError::machine)?;
            let instigator = runtime.instigator().ok().map(std::path::Path::to_path_buf);
            let runner = origami_qemu::RunnerEngine::locate_runner().map_err(CoreError::machine)?;
            (runtime, runner, instigator)
        }
        Some(installed) => {
            let (native_dir, qemu_data) = (&installed.native_dir, &installed.qemu_data);
            let (release_digest, media_cache) = (&installed.release_digest, &installed.media_cache);
            #[cfg(unix)]
            prepare_socket_root(&installed.socket_root)?;
            // Every child, the runner's too, is started by the app's service in this folder.
            origami_machine::spawn_backend::set_service(installed.socket_root.join("spawn"));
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
                || (!qemu_data.join("release.json").is_file()
                    && !qemu_data.join("keymaps/en-us").is_file())
            {
                return Err(CoreError::new(
                    ErrorKind::NotFound,
                    "The QEMU runtime data is missing.",
                )
                .with_detail(qemu_data.display().to_string()));
            }
            #[cfg(unix)]
            let instigator = installed_instigator(native_dir);
            #[cfg(not(unix))]
            let instigator = None;
            let runtime = origami_qemu::Runtime::with_executables(
                qemu,
                qemu_img,
                machine_init,
                qemu_data.clone(),
                instigator.clone(),
            )
            .with_cache_dir(media_cache.as_path())
            .with_release_digest(release_digest.as_str());
            (runtime, runner, instigator)
        }
    };
    let mut qemu =
        origami_qemu::RunnerEngine::with_options(runtime, runner.clone(), options.clone());
    if check_admission {
        qemu = qemu.checking_admission();
    }
    #[cfg(feature = "render")]
    qemu.set_importer(Arc::new(lazy::LazyImporter::default()));
    let qemu = Arc::new(qemu);
    #[allow(unused_mut)]
    let mut list: Vec<Arc<dyn Engine>> = vec![qemu.clone()];
    #[cfg(feature = "iris")]
    {
        // Only QEMU's drives take a cache choice.
        let options = origami_engine::RunnerOptions {
            drive_cache: Default::default(),
            ..options
        };
        let iris = Arc::new(origami_iris::IrisEngine::with_options(runner, options));
        #[cfg(feature = "render")]
        iris.attach_display(Some(
            Arc::new(lazy::LazyImporter::default()) as Arc<dyn origami_display::Importer>
        ));
        #[cfg(not(feature = "render"))]
        iris.attach_display(None);
        list.push(iris);
    }
    Ok(Engines { list, instigator })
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
    use std::sync::{Mutex, MutexGuard};

    /// The device and which one it is: a lost device is replaced, and what
    /// measured the old one measures again when the number changes.
    static GPU: Mutex<Option<(u64, Result<Gpu, String>)>> = Mutex::new(None);

    fn open() -> Result<Gpu, String> {
        let gpu = Gpu::new()?;
        eprintln!("origami: GPU {}; {}", gpu.describe(), gpu.import.describe());
        Ok(gpu)
    }

    fn slot() -> MutexGuard<'static, Option<(u64, Result<Gpu, String>)>> {
        GPU.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Held across every call that configures a surface or submits: wgpu fails a
    /// `configure` while another thread submits, and Android draws from several.
    static CALLS: Mutex<()> = Mutex::new(());

    pub(crate) fn serialize() -> MutexGuard<'static, ()> {
        CALLS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The device and its number, together.
    pub(crate) fn current() -> (u64, Result<Gpu, String>) {
        slot().get_or_insert_with(|| (0, open())).clone()
    }

    pub(crate) fn shared() -> Result<Gpu, String> {
        current().1
    }

    /// A new device, unless another view already replaced the one numbered
    /// `seen`. A failed open leaves the current device in place for the next try.
    pub(crate) fn rebuild(seen: u64) -> Result<Gpu, String> {
        let mut g = slot();
        replace(g.get_or_insert_with(|| (0, open())), seen, open)
    }

    fn replace<T: Clone>(
        (generation, current): &mut (u64, Result<T, String>),
        seen: u64,
        open: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if *generation == seen {
            *current = Ok(open()?);
            *generation += 1;
        }
        current.clone()
    }

    #[cfg(test)]
    mod tests {
        use super::replace;

        #[test]
        fn a_failed_open_keeps_the_device_and_its_number_for_the_next_try() {
            let mut slot = (3, Ok(1u32));
            assert!(replace(&mut slot, 3, || Err("no adapter".into())).is_err());
            assert_eq!(slot, (3, Ok(1)));
            assert_eq!(replace(&mut slot, 3, || Ok(2)), Ok(2));
            assert_eq!(slot, (4, Ok(2)));
            // Another view already replaced it: nothing is opened again.
            assert_eq!(replace(&mut slot, 3, || Ok(9)), Ok(2));
        }
    }
}

/// Imports into [`gpu::shared`], opened at the first machine start. With no
/// GPU that imports, pictures take the copying path.
#[cfg(all(feature = "qemu", feature = "render", not(feature = "fake")))]
mod lazy {
    use super::gpu::current;
    use origami_display::v4::regions::GpuSlot;
    use origami_display::v4::wire::import_reason;
    use origami_display::{GpuImportError, Handle, Importer, Memory};
    use origami_engine::GpuMemory;
    use origami_render::GpuImporter;
    use std::sync::{Arc, Mutex};

    /// The importer of the device that was current when it last measured.
    type Measured = Option<(u64, Option<Arc<GpuImporter>>)>;

    #[derive(Default)]
    pub(crate) struct LazyImporter(Mutex<Measured>);

    impl LazyImporter {
        /// The importer of the current device, measured again after a rebuild.
        fn get(&self) -> Option<Arc<GpuImporter>> {
            let (now, gpu) = current();
            let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match &*slot {
                Some((seen, importer)) if *seen == now => importer.clone(),
                _ => {
                    let importer = gpu.ok().and_then(|gpu| GpuImporter::new(&gpu));
                    *slot = Some((now, importer.clone()));
                    importer
                }
            }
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
        fn gpu_kinds(&self) -> Vec<origami_display::v4::gpu_buffers::KindOffer> {
            self.get().map(|i| i.gpu_kinds()).unwrap_or_default()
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

#[cfg(all(test, unix, feature = "qemu", not(feature = "fake")))]
mod installed_instigator_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn installed_instigator_requires_an_installed_executable() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("libinstigator.so");
        assert_eq!(installed_instigator(root.path()), None);

        let other = root.path().join("local-helper");
        fs::write(&other, b"helper").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&other, &helper).unwrap();
        assert_eq!(installed_instigator(root.path()), None);

        fs::remove_file(&helper).unwrap();
        fs::write(&helper, b"helper").unwrap();
        assert_eq!(installed_instigator(root.path()), None);
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(installed_instigator(root.path()), Some(helper));
    }
}

#[cfg(all(test, unix, feature = "qemu", not(feature = "fake")))]
mod assembly_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn an_installed_layout_assembles_its_engines_on_any_host() {
        let root = tempfile::tempdir().unwrap();
        let native = root.path().join("lib");
        let data = root.path().join("data");
        std::fs::create_dir_all(data.join("keymaps")).unwrap();
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(data.join("keymaps/en-us"), "").unwrap();
        for name in [
            "liborigami.so",
            "libqemu-system-mips64.so",
            "libqemu-img.so",
            "libqemu-sgi-machine-init.so",
            "libinstigator.so",
        ] {
            let path = native.join(name);
            std::fs::write(&path, "").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let layout = |native: &std::path::Path| HostLayout {
            library_root: root.path().join("library"),
            installed: Some(origami_core::facade::InstalledLayout {
                native_dir: native.into(),
                qemu_data: data.clone(),
                release_digest: "00".into(),
                media_cache: root.path().join("media"),
                socket_root: root.path().join("s"),
            }),
        };
        let profile = HostProfile::android();
        let engines = build(&layout(&native), &profile).unwrap();
        let ids: Vec<_> = engines.list.iter().map(|e| e.info().id).collect();
        assert_eq!(ids[0], "qemu");
        #[cfg(feature = "iris")]
        assert_eq!(ids.len(), 2);
        assert_eq!(engines.instigator, Some(native.join("libinstigator.so")));
        let missing = build(&layout(&root.path().join("none")), &profile);
        assert!(missing.is_err());
    }
}
