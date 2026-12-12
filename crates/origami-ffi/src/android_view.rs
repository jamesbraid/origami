//! JNI entry points used on the Android display thread.

use crate::frame::*;
use std::ffi::c_void;
use std::ptr::{self, NonNull};

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

#[cfg(feature = "android-hardware-buffer")]
#[link(name = "log")]
extern "C" {
    fn __android_log_write(
        priority: libc::c_int,
        tag: *const libc::c_char,
        text: *const libc::c_char,
    ) -> libc::c_int;
}

struct Window(NonNull<c_void>);

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: this reference came from ANativeWindow_fromSurface.
        unsafe { ANativeWindow_release(self.0.as_ptr()) };
    }
}

#[cfg(feature = "android-hardware-buffer")]
#[path = "android_present.rs"]
mod android_present;
#[cfg(feature = "android-hardware-buffer")]
use origami_render::android_vulkan::PresentOutcome;

/// The display has nothing to draw until the GPU's capabilities are known.
#[cfg(feature = "android-hardware-buffer")]
const ANDROID_WAITING_FOR_CAPABILITIES: i32 = 4;
#[cfg(feature = "android-hardware-buffer")]
const ANDROID_SURFACE_INVALIDATED: i32 = 5;
#[cfg(feature = "android-hardware-buffer")]
const ANDROID_SURFACE_SUBOPTIMAL: i32 = 6;

struct CopiedView(NonNull<origami_view>);

impl Drop for CopiedView {
    fn drop(&mut self) {
        // SAFETY: detach stops use of the window before the native reference drops.
        unsafe { origami_view_detach(self.0.as_ptr()) };
    }
}

enum Backend {
    Copied(CopiedView),
    #[cfg(feature = "android-hardware-buffer")]
    Hardware(Box<android_present::HardwareView>),
}

struct AndroidView {
    backend: Backend,
    #[allow(dead_code)]
    window: Option<Window>,
}

impl AndroidView {
    fn close_hardware_window(&mut self) {
        #[cfg(feature = "android-hardware-buffer")]
        if let Backend::Hardware(view) = &mut self.backend {
            let quarantined = view.close_window();
            let window = self.window.take();
            if quarantined {
                std::mem::forget(window);
            }
        }
    }
}

impl Drop for AndroidView {
    fn drop(&mut self) {
        self.close_hardware_window();
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_attach(
    env: *mut c_void,
    _: *mut c_void,
    machine: i64,
    head: i32,
    surface: *mut c_void,
    width: i32,
    height: i32,
    scale: f64,
) -> i64 {
    if machine == 0
        || surface.is_null()
        || head < 0
        || width < 0
        || height < 0
        || !scale.is_finite()
        || scale <= 0.0
    {
        return 0;
    }
    // SAFETY: JNI gives this thread's environment and a live Surface for the call.
    let Some(window) = NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }) else {
        return 0;
    };
    let window = Window(window);
    let target = origami_surface {
        size: std::mem::size_of::<origami_surface>() as u32,
        kind: ANDROID_NATIVE_WINDOW,
        window: window.0.as_ptr(),
        display: ptr::null_mut(),
        window_id: 0,
        screen: 0,
    };
    let mut view = ptr::null_mut();
    // SAFETY: the app holds the machine and Window retains the surface through detach.
    unsafe {
        origami_view_attach(
            machine as *const origami_machine,
            head as u32,
            &target,
            width as u32,
            height as u32,
            scale,
            &mut view,
        )
    };
    let Some(view) = NonNull::new(view) else {
        return 0;
    };
    unsafe { origami_view_set_scale_mode(view.as_ptr(), ORIGAMI_SCALE_FIT) };
    Box::into_raw(Box::new(AndroidView {
        backend: Backend::Copied(CopiedView(view)),
        window: Some(window),
    })) as i64
}

#[no_mangle]
extern "system" fn Java_fans_irix_origami_NativeDisplay_hardwareRendererBuilt(
    _: *mut c_void,
    _: *mut c_void,
) -> u8 {
    u8::from(cfg!(feature = "android-hardware-buffer"))
}

#[cfg(not(feature = "android-hardware-buffer"))]
#[no_mangle]
extern "system" fn Java_fans_irix_origami_NativeDisplay_attachHardware(
    _: *mut c_void,
    _: *mut c_void,
    _: i64,
    _: i32,
    _: *mut c_void,
) -> i64 {
    0
}

#[cfg(feature = "android-hardware-buffer")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_attachHardware(
    env: *mut c_void,
    _: *mut c_void,
    machine: i64,
    head: i32,
    surface: *mut c_void,
) -> i64 {
    let result = std::panic::catch_unwind(|| -> std::io::Result<i64> {
        if machine == 0 || surface.is_null() || head < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "missing machine or Surface, or invalid head",
            ));
        }
        // SAFETY: JNI supplies the environment and the caller holds the Surface.
        let window = Window(
            NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) })
                .ok_or_else(|| std::io::Error::other("ANativeWindow_fromSurface returned null"))?,
        );
        // SAFETY: the caller holds the machine throughout this call.
        let machine = unsafe { machine_ref(machine as *const origami_machine) }
            .map_err(|_| std::io::Error::other("invalid machine frame handle"))?
            .core_machine();
        // SAFETY: the JNI view keeps the window live on this display thread.
        let view =
            unsafe { android_present::HardwareView::attach(machine, head as usize, window.0) }?;
        Ok(Box::into_raw(Box::new(AndroidView {
            backend: Backend::Hardware(Box::new(view)),
            window: Some(window),
        })) as i64)
    });
    match result {
        Ok(Ok(view)) => view,
        Ok(Err(error)) => {
            hardware_error("attach", error);
            0
        }
        Err(_) => {
            hardware_error(
                "attach",
                "native panic while creating the hardware renderer",
            );
            0
        }
    }
}

/// Runs a hardware call so a panic is logged and returned as an error rather
/// than unwinding into the JVM.
#[cfg(feature = "android-hardware-buffer")]
fn guarded(operation: &str, call: impl FnOnce() -> i32) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(call))
        .unwrap_or_else(|_| hardware_error(operation, "native panic"))
}

#[cfg(feature = "android-hardware-buffer")]
fn hardware_error(operation: &str, error: impl std::fmt::Display) -> i32 {
    let message = std::ffi::CString::new(format!("{operation}: {error}"));
    let message = message.as_deref().unwrap_or(c"invalid native error text");
    const ANDROID_LOG_WARN: libc::c_int = 5;
    // SAFETY: both arguments are live, NUL-terminated strings.
    unsafe {
        __android_log_write(
            ANDROID_LOG_WARN,
            c"OrigamiDisplay".as_ptr(),
            message.as_ptr(),
        )
    };
    ORIGAMI_ERR_IO
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_resize(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
    width: i32,
    height: i32,
) -> i32 {
    // SAFETY: the app serializes display calls and releases each handle once.
    let Some(view) = (unsafe { (view as *mut AndroidView).as_mut() }) else {
        return ORIGAMI_ERR_NULL_ARGUMENT;
    };
    if width < 0 || height < 0 {
        return ORIGAMI_ERR_INVALID_ARGUMENT;
    }
    match &mut view.backend {
        Backend::Copied(view) => unsafe {
            origami_view_resize(view.0.as_ptr(), width as u32, height as u32)
        },
        #[cfg(feature = "android-hardware-buffer")]
        Backend::Hardware(view) => guarded("resize", || {
            match view.resize(width as u32, height as u32) {
                Ok(()) => ORIGAMI_OK,
                Err(error) => hardware_error("resize", error),
            }
        }),
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_setPicture(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
    scale: f32,
    x: f32,
    y: f32,
) -> i32 {
    let Some(view) = (unsafe { (view as *mut AndroidView).as_mut() }) else {
        return ORIGAMI_ERR_NULL_ARGUMENT;
    };
    match &mut view.backend {
        Backend::Copied(view) => unsafe { android_view_set_picture(view.0.as_ptr(), scale, x, y) },
        #[cfg(feature = "android-hardware-buffer")]
        Backend::Hardware(view) => guarded("picture", || match view.set_picture(scale, x, y) {
            Ok(()) => ORIGAMI_OK,
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                ORIGAMI_ERR_UNSUPPORTED
            }
            Err(error) => hardware_error("picture", error),
        }),
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_present(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
) -> i32 {
    // SAFETY: the app serializes display calls and releases each handle once.
    let Some(view) = (unsafe { (view as *mut AndroidView).as_mut() }) else {
        return ORIGAMI_ERR_NULL_ARGUMENT;
    };
    let copied = match &mut view.backend {
        Backend::Copied(copied) => copied,
        #[cfg(feature = "android-hardware-buffer")]
        Backend::Hardware(view) => {
            return guarded("present", || match view.present() {
                Ok(Some(PresentOutcome::Presented)) => ORIGAMI_DRAWN_PRESENTED as i32,
                Ok(Some(PresentOutcome::SurfaceInvalidated)) => ANDROID_SURFACE_INVALIDATED,
                Ok(Some(PresentOutcome::Suboptimal)) => ANDROID_SURFACE_SUBOPTIMAL,
                Ok(None) if view.waiting_capabilities() => ANDROID_WAITING_FOR_CAPABILITIES,
                Ok(None) => ORIGAMI_DRAWN_SKIPPED as i32,
                Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                    ORIGAMI_ERR_UNSUPPORTED
                }
                Err(error) => hardware_error("present", error),
            })
        }
    };
    let mut drawn = ORIGAMI_DRAWN_SKIPPED;
    let status = unsafe { origami_view_present(copied.0.as_ptr(), &mut drawn) };
    if status == ORIGAMI_OK {
        drawn as i32
    } else {
        status
    }
}

#[cfg(feature = "android-test-hooks")]
#[no_mangle]
extern "system" fn Java_fans_irix_origami_DisplayTestHooks_nativeBreakAndroidSession(
    _: *mut c_void,
    _: *mut c_void,
    on: u8,
) {
    origami_display::test_hooks::BREAK_ANDROID_SESSION
        .store(on != 0, std::sync::atomic::Ordering::Release);
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_closeHardwareWindow(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
) {
    // SAFETY: the same worker owns view and makes all draw and teardown calls.
    if let Some(view) = unsafe { (view as *mut AndroidView).as_mut() } {
        view.close_hardware_window();
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_detach(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
) {
    if view != 0 {
        // SAFETY: this display thread owns the handle returned by attach.
        drop(unsafe { Box::from_raw(view as *mut AndroidView) });
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_releaseMachine(
    _: *mut c_void,
    _: *mut c_void,
    machine: i64,
) {
    // SAFETY: the app releases its owned frame_plane_handle once.
    unsafe { origami_machine_release(machine as *const origami_machine) };
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_wakeFd(
    _: *mut c_void,
    _: *mut c_void,
    machine: i64,
) -> i32 {
    let mut descriptor = -1;
    // SAFETY: the app keeps the machine handle alive while waiting on this descriptor.
    let status =
        unsafe { origami_frame_wake_handle(machine as *const origami_machine, &mut descriptor) };
    if status == ORIGAMI_OK {
        descriptor as i32
    } else {
        status
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_clearWake(
    _: *mut c_void,
    _: *mut c_void,
    machine: i64,
) -> i32 {
    // SAFETY: the caller still holds its owned machine handle.
    unsafe { origami_frame_wake_clear(machine as *const origami_machine) }
}

#[cfg(feature = "android-vulkan-diagnostic")]
struct VulkanPattern {
    pattern: origami_render::android_vulkan::TestPattern,
    _window: Window,
}

#[cfg(feature = "android-vulkan-diagnostic")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_DiagnosticDisplay_testVulkanPattern(
    env: *mut c_void,
    _: *mut c_void,
    surface: *mut c_void,
    rgba: i32,
) -> i64 {
    if surface.is_null() {
        return 0;
    }
    // SAFETY: JNI provides this thread's environment and a live Java Surface.
    let Some(window) = NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }) else {
        return 0;
    };
    let window = Window(window);
    let result = std::panic::catch_unwind(|| {
        // SAFETY: Window owns the reference through presentation and PixelCopy.
        unsafe {
            origami_render::android_vulkan::present_test_pattern(
                window.0.as_ptr(),
                rgba.to_be_bytes(),
            )
        }
    });
    match result {
        Ok(Ok(pattern)) => Box::into_raw(Box::new(VulkanPattern {
            pattern,
            _window: window,
        })) as i64,
        Ok(Err(error)) => {
            eprintln!("Origami Vulkan diagnostic: {error}");
            0
        }
        Err(_) => 0,
    }
}

#[cfg(feature = "android-vulkan-diagnostic")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_DiagnosticDisplay_testVulkanPatternColor(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    rgba: i32,
) -> u8 {
    // SAFETY: the diagnostic serializes uses of its live handle.
    unsafe {
        with_vulkan_pattern(handle, |pattern| {
            pattern.pattern.present_color(rgba.to_be_bytes())
        })
    }
}

#[cfg(feature = "android-vulkan-diagnostic")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_DiagnosticDisplay_testVulkanPatternGeometry(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    rgba: i32,
    fit: u8,
    swap_rb: u8,
) -> u8 {
    let mode = if fit != 0 {
        origami_render::ScaleMode::Fit
    } else {
        origami_render::ScaleMode::Integer
    };
    // SAFETY: the diagnostic serializes uses of its live handle.
    unsafe {
        with_vulkan_pattern(handle, |pattern| {
            pattern
                .pattern
                .present_geometry(rgba.to_be_bytes(), mode, swap_rb != 0)
                .map(|_| ())
        })
    }
}

#[cfg(feature = "android-vulkan-diagnostic")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_DiagnosticDisplay_testVulkanSpatial(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    crop: u8,
) -> u8 {
    unsafe { with_vulkan_pattern(handle, |pattern| pattern.pattern.present_spatial(crop != 0)) }
}

#[cfg(feature = "android-vulkan-diagnostic")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_DiagnosticDisplay_testVulkanSurfaceRecovery(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    lost: u8,
    rgba: i32,
) -> u8 {
    // SAFETY: the pattern owns the original window on its render thread.
    unsafe {
        with_vulkan_pattern(handle, |pattern| {
            pattern.pattern.test_surface_recovery(
                pattern._window.0.as_ptr(),
                lost != 0,
                rgba.to_be_bytes(),
            )
        })
    }
}

#[cfg(feature = "android-vulkan-diagnostic")]
unsafe fn with_vulkan_pattern(
    handle: i64,
    f: impl FnOnce(&mut VulkanPattern) -> std::io::Result<()>,
) -> u8 {
    // SAFETY: the caller owns the live handle on its presentation thread.
    let Some(pattern) = (unsafe { (handle as *mut VulkanPattern).as_mut() }) else {
        return 0;
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(pattern))) {
        Ok(Ok(())) => 1,
        Ok(Err(error)) => {
            eprintln!("Origami Vulkan diagnostic: {error}");
            0
        }
        Err(_) => 0,
    }
}

#[cfg(feature = "android-vulkan-diagnostic")]
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_DiagnosticDisplay_releaseVulkanPattern(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
) -> u8 {
    if handle == 0 {
        return 0;
    }
    match std::panic::catch_unwind(|| {
        // SAFETY: the diagnostic releases each guard once, on its creation thread.
        let VulkanPattern { pattern, _window } =
            *unsafe { Box::from_raw(handle as *mut VulkanPattern) };
        if pattern.window_quarantined() {
            std::mem::forget(_window);
        }
        pattern.close()
    }) {
        Ok(Ok(())) => 1,
        Ok(Err(error)) => {
            eprintln!("Origami Vulkan diagnostic: {error}");
            0
        }
        Err(_) => 0,
    }
}

#[cfg(all(test, not(feature = "android-hardware-buffer")))]
mod tests {
    use super::*;

    #[test]
    fn disabled_hardware_request_does_not_attach_a_copying_view() {
        let null = ptr::null_mut();
        let surface = ptr::dangling_mut::<u8>().cast();
        assert_eq!(
            Java_fans_irix_origami_NativeDisplay_hardwareRendererBuilt(null, null),
            0
        );
        assert_eq!(
            Java_fans_irix_origami_NativeDisplay_attachHardware(null, null, 1, 0, surface),
            0
        );
    }
}
