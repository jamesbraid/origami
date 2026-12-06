// SPDX-License-Identifier: BSD-3-Clause
#![cfg(all(target_os = "android", feature = "android-vulkan-diagnostic"))]

use origami_render::android_vulkan::Renderer;
use std::ffi::c_void;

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
    fn AHardwareBuffer_allocate(desc: *const Description, buffer: *mut *mut c_void) -> i32;
    fn AHardwareBuffer_release(buffer: *mut c_void);
    fn AHardwareBuffer_describe(buffer: *const c_void, desc: *mut Description);
    fn AHardwareBuffer_lock(
        buffer: *mut c_void,
        usage: u64,
        fence: i32,
        rect: *const c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn AHardwareBuffer_unlock(buffer: *mut c_void, fence: *mut i32) -> i32;
}

#[test]
fn an_expired_import_budget_can_resume_before_the_first_cpu_write() {
    let desc = Description {
        width: 64,
        height: 64,
        layers: 1,
        format: 1,
        usage: 0x130,
        ..Default::default()
    };
    let mut buffer = std::ptr::null_mut();
    unsafe {
        assert_eq!(AHardwareBuffer_allocate(&desc, &mut buffer), 0);
        assert!(!buffer.is_null());
        let renderer = Renderer::new().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut imported = renderer
            .prepare_import_until(buffer, 64, 64, deadline)
            .unwrap();
        let expired = std::time::Instant::now();
        assert_eq!(
            imported.release_initial_until(expired).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        imported.release_initial_until(deadline).unwrap();
        let mut pixels = std::ptr::null_mut();
        assert_eq!(
            AHardwareBuffer_lock(buffer, 0x30, -1, std::ptr::null(), &mut pixels),
            0
        );
        assert!(!pixels.is_null());
        pixels.cast::<u8>().write(17);
        assert_eq!(AHardwareBuffer_unlock(buffer, std::ptr::null_mut()), 0);
        drop(imported);
        drop(renderer);
        AHardwareBuffer_release(buffer);
    }
}

#[test]
fn imports_multiple_slots_on_one_device() {
    let desc = Description {
        width: 64,
        height: 64,
        layers: 1,
        format: 1,
        usage: 0x130,
        ..Default::default()
    };
    let mut first = std::ptr::null_mut();
    let mut second = std::ptr::null_mut();
    unsafe {
        assert_eq!(AHardwareBuffer_allocate(&desc, &mut first), 0);
        assert_eq!(AHardwareBuffer_allocate(&desc, &mut second), 0);
        let renderer = Renderer::new().unwrap();
        let first_image = renderer.import(first, 64, 64).unwrap();
        let second_image = renderer.import(second, 64, 64).unwrap();
        drop(first_image);
        drop(second_image);
        AHardwareBuffer_release(first);
        AHardwareBuffer_release(second);
    }
}

#[test]
fn foreign_import_preserves_pixels_written_before_binding() {
    let requested = Description {
        width: 64,
        height: 64,
        layers: 1,
        format: 1,
        usage: 0x130,
        ..Default::default()
    };
    let mut buffer = std::ptr::null_mut();
    unsafe {
        assert_eq!(AHardwareBuffer_allocate(&requested, &mut buffer), 0);
        let mut desc = Description::default();
        AHardwareBuffer_describe(buffer, &mut desc);
        let renderer = Renderer::new().unwrap();
        let mut imported = None;
        for color in [[17, 34, 51, 255], [68, 34, 51, 255]] {
            let mut pixels = std::ptr::null_mut();
            assert_eq!(
                AHardwareBuffer_lock(buffer, 0x30, -1, std::ptr::null(), &mut pixels),
                0
            );
            for y in 0..desc.height as usize {
                for x in 0..desc.width as usize {
                    std::ptr::copy_nonoverlapping(
                        color.as_ptr(),
                        pixels.cast::<u8>().add((y * desc.stride as usize + x) * 4),
                        4,
                    );
                }
            }
            assert_eq!(AHardwareBuffer_unlock(buffer, std::ptr::null_mut()), 0);
            let imported = imported.get_or_insert_with(|| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                renderer
                    .prepare_import_until(buffer, 64, 64, deadline)
                    .unwrap()
            });
            assert_eq!(imported.sample_rgba().unwrap(), color);
        }
        drop(imported);
        AHardwareBuffer_release(buffer);
    }
}

#[test]
fn imports_buffer_with_rare_cpu_write_usage() {
    let desc = Description {
        width: 64,
        height: 64,
        layers: 1,
        format: 1,
        usage: 0x120,
        ..Default::default()
    };
    let mut buffer = std::ptr::null_mut();
    unsafe {
        assert_eq!(AHardwareBuffer_allocate(&desc, &mut buffer), 0);
        let renderer = Renderer::new().unwrap();
        let imported = renderer.import(buffer, 64, 64).unwrap();
        drop(imported);
        AHardwareBuffer_release(buffer);
    }
}

#[test]
fn fragment_shader_swaps_asymmetric_red_and_blue() {
    let desc = Description {
        width: 64,
        height: 64,
        layers: 1,
        format: 1,
        usage: 0x130,
        ..Default::default()
    };
    let mut buffer = std::ptr::null_mut();
    unsafe {
        assert_eq!(AHardwareBuffer_allocate(&desc, &mut buffer), 0);
        let renderer = Renderer::new().unwrap();
        let imported = renderer.import(buffer, 64, 64).unwrap();
        let mut actual = Description::default();
        AHardwareBuffer_describe(buffer, &mut actual);
        let mut pixels = std::ptr::null_mut();
        assert_eq!(
            AHardwareBuffer_lock(buffer, 0x30, -1, std::ptr::null(), &mut pixels),
            0
        );
        for y in 0..actual.height as usize {
            for x in 0..actual.width as usize {
                std::ptr::copy_nonoverlapping(
                    [17u8, 34, 51, 255].as_ptr(),
                    pixels
                        .cast::<u8>()
                        .add((y * actual.stride as usize + x) * 4),
                    4,
                );
            }
        }
        assert_eq!(AHardwareBuffer_unlock(buffer, std::ptr::null_mut()), 0);
        assert_eq!(imported.sample_rgba_swapped().unwrap(), [51, 34, 17, 255]);
        drop(imported);
        AHardwareBuffer_release(buffer);
    }
}

#[test]
fn sharp_fit_blends_across_an_edge_while_integer_uses_nearest() {
    let desc = Description {
        width: 2,
        height: 1,
        layers: 1,
        format: 1,
        usage: 0x130,
        ..Default::default()
    };
    let mut buffer = std::ptr::null_mut();
    unsafe {
        assert_eq!(AHardwareBuffer_allocate(&desc, &mut buffer), 0);
        let renderer = Renderer::new().unwrap();
        let imported = renderer.import(buffer, 2, 1).unwrap();
        let mut pixels = std::ptr::null_mut();
        assert_eq!(
            AHardwareBuffer_lock(buffer, 0x30, -1, std::ptr::null(), &mut pixels),
            0
        );
        std::ptr::copy_nonoverlapping(
            [0u8, 0, 0, 255, 255, 255, 255, 255].as_ptr(),
            pixels.cast::<u8>(),
            8,
        );
        assert_eq!(AHardwareBuffer_unlock(buffer, std::ptr::null_mut()), 0);
        let fit = imported
            .sample_first_row(3, 2, origami_render::ScaleMode::Fit)
            .unwrap();
        assert_eq!(fit[0], [0, 0, 0, 255]);
        assert_eq!(fit[2], [255, 255, 255, 255]);
        assert!((127..=128).contains(&fit[1][0]));
        assert_eq!(fit[1], [fit[1][0], fit[1][0], fit[1][0], 255]);
        assert_eq!(
            imported
                .sample_first_row(4, 2, origami_render::ScaleMode::Integer)
                .unwrap(),
            vec![
                [0, 0, 0, 255],
                [0, 0, 0, 255],
                [255, 255, 255, 255],
                [255, 255, 255, 255]
            ]
        );
        drop(imported);
        AHardwareBuffer_release(buffer);
    }
}
