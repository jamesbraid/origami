//! JNI bridge for the Android starting cube.

use crate::cube::*;
use crate::frame::{
    origami_surface, ANDROID_NATIVE_WINDOW, ORIGAMI_DRAWN_AGAIN, ORIGAMI_DRAWN_PRESENTED,
    ORIGAMI_OK,
};
use std::ffi::c_void;
use std::ptr::{self, NonNull};

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

struct AndroidCube {
    cube: NonNull<origami_cube>,
    window: NonNull<c_void>,
    style: CubeStyle,
}

#[derive(Clone, Copy)]
enum CubeStyle {
    Studio { chassis: u32 },
    Scene { index: u32 },
}

impl Drop for AndroidCube {
    fn drop(&mut self) {
        // The cube must stop using the surface before its window reference is released.
        unsafe {
            origami_cube_detach(self.cube.as_ptr());
            ANativeWindow_release(self.window.as_ptr());
        }
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_attach(
    env: *mut c_void,
    _: *mut c_void,
    surface: *mut c_void,
    width: i32,
    height: i32,
    density: f64,
    chassis: i32,
) -> i64 {
    attach_surface(
        env,
        surface,
        width,
        height,
        density,
        CubeStyle::Studio {
            chassis: chassis as u32,
        },
    )
}

fn attach_surface(
    env: *mut c_void,
    surface: *mut c_void,
    width: i32,
    height: i32,
    density: f64,
    style: CubeStyle,
) -> i64 {
    if surface.is_null() || width <= 0 || height <= 0 || !density.is_finite() || density <= 0.0 {
        return 0;
    }
    let Some(window) = NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }) else {
        return 0;
    };
    let target = origami_surface {
        size: std::mem::size_of::<origami_surface>() as u32,
        kind: ANDROID_NATIVE_WINDOW,
        window: window.as_ptr(),
        display: ptr::null_mut(),
        window_id: 0,
        screen: 0,
    };
    let mut cube = ptr::null_mut();
    let status =
        unsafe { origami_cube_attach(&target, width as u32, height as u32, density, &mut cube) };
    let Some(cube) = NonNull::new(cube).filter(|_| status == ORIGAMI_OK) else {
        unsafe { ANativeWindow_release(window.as_ptr()) };
        return 0;
    };
    let view = Box::new(AndroidCube {
        cube,
        window,
        style,
    });
    if set_style(&view, width, height, density) != ORIGAMI_OK {
        return 0;
    }
    Box::into_raw(view) as i64
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_attachAbout(
    env: *mut c_void,
    _: *mut c_void,
    surface: *mut c_void,
    width: i32,
    height: i32,
    density: f64,
    scene: i32,
) -> i64 {
    if scene < 0 {
        return 0;
    }
    attach_surface(
        env,
        surface,
        width,
        height,
        density,
        CubeStyle::Scene {
            index: scene as u32,
        },
    )
}

fn set_style(view: &AndroidCube, width: i32, height: i32, density: f64) -> i32 {
    let (env, scene, horizon_rgb, spin, fill) = match view.style {
        CubeStyle::Studio { chassis } => (
            ORIGAMI_CUBE_ENV_STUDIO,
            0,
            chassis,
            1,
            ((96.0 * density / f64::from(width.min(height))) * 100.0)
                .round()
                .clamp(1.0, 100.0) as u32,
        ),
        CubeStyle::Scene { index } => (ORIGAMI_CUBE_ENV_SCENE, index, 0, 0, 90),
    };
    let style = origami_cube_style {
        size: std::mem::size_of::<origami_cube_style>() as u32,
        env,
        scene,
        horizon_rgb,
        granite_light_rgb: 0x282a30,
        granite_dark_rgb: 0x1f2126,
        light_look: 0,
        spin,
        reduce_motion: 0,
        backdrop: ORIGAMI_CUBE_BACKDROP_BAND,
        surround_rgb: 0x282a30,
        settle: 0,
        fill_percent: fill,
    };
    unsafe { origami_cube_set_style(view.cube.as_ptr(), &style) }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_selectScene(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
    scene: i32,
) -> i32 {
    let Some(view) = (unsafe { (handle as *mut AndroidCube).as_mut() }) else {
        return -1;
    };
    if scene < 0 || scene as u32 >= origami_cube_scene_count() {
        return -2;
    }
    let current = unsafe { origami_cube_current_scene(view.cube.as_ptr()) };
    if current != scene {
        let mut found = false;
        for _ in 0..origami_cube_scene_count() {
            let status = unsafe { origami_cube_next_scene(view.cube.as_ptr()) };
            if status != ORIGAMI_OK {
                return status;
            }
            if unsafe { origami_cube_current_scene(view.cube.as_ptr()) } == scene {
                found = true;
                break;
            }
        }
        if !found {
            return -2;
        }
    }
    view.style = CubeStyle::Scene {
        index: scene as u32,
    };
    ORIGAMI_OK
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
    let Some(view) = (unsafe { (handle as *mut AndroidCube).as_mut() }) else {
        return -1;
    };
    if width <= 0 || height <= 0 || !density.is_finite() || density <= 0.0 {
        return -2;
    }
    let status =
        unsafe { origami_cube_resize(view.cube.as_ptr(), width as u32, height as u32, density) };
    if status == ORIGAMI_OK {
        set_style(view, width, height, density)
    } else {
        status
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_present(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
) -> i32 {
    let Some(view) = (unsafe { (handle as *mut AndroidCube).as_mut() }) else {
        return -1;
    };
    let mut drawn = 0;
    let mut moving = 0;
    let status = unsafe { origami_cube_present(view.cube.as_ptr(), &mut drawn, &mut moving) };
    if status != ORIGAMI_OK {
        return status;
    }
    match drawn {
        ORIGAMI_DRAWN_PRESENTED if moving == 0 => 1,
        ORIGAMI_DRAWN_PRESENTED => 2,
        _ if moving != 0 || drawn == ORIGAMI_DRAWN_AGAIN => 3,
        _ => 0,
    }
}

#[no_mangle]
unsafe extern "system" fn Java_fans_irix_origami_NativeCube_detach(
    _: *mut c_void,
    _: *mut c_void,
    handle: i64,
) {
    if handle != 0 {
        drop(unsafe { Box::from_raw(handle as *mut AndroidCube) });
    }
}
