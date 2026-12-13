//! The JNI entry points of the Android app. Each forwards one call of the C frame plane
//! (`include/origami_frame.h`), turning a Java `Surface` into an `ANativeWindow` where one is
//! taken. The views and cubes hold their own window, so it is released before returning.
//! A test checks that every function here calls exactly one function the header declares.

use crate::cube::*;
use crate::frame::*;
use std::ffi::c_void;
use std::ptr;

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

fn surface_of(window: *mut c_void) -> origami_surface {
    origami_surface {
        size: std::mem::size_of::<origami_surface>() as u32,
        kind: ORIGAMI_SURFACE_ANDROID_NATIVE_WINDOW,
        window,
        display: ptr::null_mut(),
        window_id: 0,
        screen: 0,
    }
}

// --- NativeDisplay -----------------------------------------------------------------------

/// The view handle, or a negative status; no handle is negative.
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_attachView(
    env: *mut c_void,
    _: *mut c_void,
    machine: i64,
    head: i32,
    surface: *mut c_void,
    width: i32,
    height: i32,
    scale: f64,
) -> i64 {
    let mut view = ptr::null_mut();
    if surface.is_null() {
        return i64::from(ORIGAMI_ERR_NULL_ARGUMENT);
    }
    // A zero size is refused as the cube refuses it.
    if head < 0 || width <= 0 || height <= 0 {
        return i64::from(ORIGAMI_ERR_INVALID_ARGUMENT);
    }
    // SAFETY: JNI gives this thread's environment and a live Surface for the call.
    let window = unsafe { ANativeWindow_fromSurface(env, surface) };
    if window.is_null() {
        return i64::from(ORIGAMI_ERR_INVALID_ARGUMENT);
    }
    let target = surface_of(window);
    // SAFETY: the app holds the machine; the view takes its own reference to the window.
    let status = unsafe {
        let status = origami_view_attach(
            machine as *const origami_machine,
            head as u32,
            &target,
            width as u32,
            height as u32,
            scale,
            &mut view,
        );
        ANativeWindow_release(window);
        status
    };
    if status == ORIGAMI_OK {
        view as i64
    } else {
        i64::from(status)
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_setScaleMode(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
    mode: i32,
) -> i32 {
    // SAFETY: the app serializes display calls and releases each handle once.
    unsafe { origami_view_set_scale_mode(view as *mut origami_view, mode as u32) }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_resizeView(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
    width: i32,
    height: i32,
) -> i32 {
    // SAFETY: as above.
    unsafe { origami_view_resize(view as *mut origami_view, width as u32, height as u32) }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_setViewport(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
    scale: f32,
    x: f32,
    y: f32,
) -> i32 {
    // SAFETY: as above.
    unsafe {
        origami_view_set_viewport(
            view as *mut origami_view,
            f64::from(scale),
            f64::from(x),
            f64::from(y),
        )
    }
}

/// The `ORIGAMI_DRAWN_*` value, or a negative status.
#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_presentView(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
) -> i32 {
    let mut drawn = ORIGAMI_DRAWN_SKIPPED;
    // SAFETY: as above.
    let status = unsafe { origami_view_present(view as *mut origami_view, &mut drawn) };
    if status == ORIGAMI_OK {
        drawn as i32
    } else {
        status
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeDisplay_detachView(
    _: *mut c_void,
    _: *mut c_void,
    view: i64,
) {
    // SAFETY: this display thread owns the handle returned by attach.
    unsafe { origami_view_detach(view as *mut origami_view) };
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

/// The wake descriptor, or a negative status.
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

// --- NativeCube --------------------------------------------------------------------------

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_attachSurface(
    env: *mut c_void,
    _: *mut c_void,
    surface: *mut c_void,
    width: i32,
    height: i32,
    density: f64,
) -> i64 {
    let mut cube = ptr::null_mut();
    if surface.is_null() || width <= 0 || height <= 0 {
        return 0;
    }
    // SAFETY: JNI gives this thread's environment and a live Surface for the call.
    let window = unsafe { ANativeWindow_fromSurface(env, surface) };
    if window.is_null() {
        return 0;
    }
    let target = surface_of(window);
    // SAFETY: the cube takes its own reference to the window.
    unsafe {
        origami_cube_attach(&target, width as u32, height as u32, density, &mut cube);
        ANativeWindow_release(window);
    }
    cube as i64
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_useStudio(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    chassis: i32,
) -> i32 {
    // SAFETY: the app serializes calls on one handle.
    unsafe { origami_cube_use_studio(handle as *mut origami_cube, chassis as u32) }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_useScene(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    scene: i32,
) -> i32 {
    // SAFETY: as above.
    unsafe { origami_cube_use_scene(handle as *mut origami_cube, scene as u32) }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_resize(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    width: i32,
    height: i32,
    density: f64,
) -> i32 {
    // SAFETY: as above.
    unsafe {
        origami_cube_resize(
            handle as *mut origami_cube,
            width as u32,
            height as u32,
            density,
        )
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_present(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
) -> i32 {
    // SAFETY: as above.
    unsafe { origami_cube_present_code(handle as *mut origami_cube) }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_detach(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
) {
    // SAFETY: the app detaches each handle once, on the thread that draws it.
    unsafe { origami_cube_detach(handle as *mut origami_cube) };
}

#[no_mangle]
extern "system" fn Java_fans_irix_origami_NativeCube_sceneForTime(
    _: *mut c_void,
    _: *mut c_void,
    hour: i32,
    minute: i32,
) -> i32 {
    origami_cube_scene_for_time(hour as u32, minute as u32) as i32
}
