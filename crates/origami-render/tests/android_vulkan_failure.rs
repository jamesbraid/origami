// SPDX-License-Identifier: BSD-3-Clause
#![cfg(all(
    target_os = "android",
    debug_assertions,
    feature = "android-vulkan-diagnostic"
))]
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
}

#[test]
fn incomplete_fence_quarantines_the_slot_and_blocks_further_imports() {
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
        assert!(imported.sample_rgba_inject_fence_error().is_err());
        drop(imported);
        assert!(renderer.import(buffer, 64, 64).is_err());
        AHardwareBuffer_release(buffer);
    }
}
