//! The GPU side: one device for every window, a texture for each display
//! head that rows are uploaded into, and our own pass that scales a head into
//! the area of the view that shows it. Toolkit-free: it speaks wgpu, and a
//! window toolkit or a native host supplies the surfaces.

#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod android;
mod blit;
mod compose;
mod cube;
#[cfg(windows)]
mod d3d12;
mod device;
mod head;
mod import;
#[cfg(target_os = "macos")]
mod metal;
mod motion;
mod reflect;
mod view;
#[cfg(any(target_os = "linux", windows))]
mod vulkan;

#[cfg(any(target_os = "linux", target_os = "android", windows))]
pub use android::{Handoff, ImportedHardware};
/// Metal has no hardware buffers: nothing to hand off.
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
pub struct Handoff;
#[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
impl Handoff {
    pub fn new(_: &wgpu::Device, _: &dyn origami_engine::GpuMemory) -> Option<Handoff> {
        None
    }
    pub fn before(&mut self, _: &wgpu::Queue) {}
    pub fn after(&mut self, _: &wgpu::Queue) {}
}
pub use blit::{
    cursor_texture, layout, viewport_layout, Blit, CursorDraw, Layout, Presenter, ScaleMode,
};
pub use compose::Compose;
pub use cube::{
    render_image as render_cube, scenes, Backdrop, CubeRenderer, CubeView, Env, Pointer, Style,
};
pub use device::Gpu;
pub use head::HeadTexture;
pub use import::{GpuImporter, ImportedBuffer, ImportedTexture};
pub use motion::Motion;
pub use raw_window_handle;
pub use reflect::Reflection;
pub use view::{render_image, Composition, Drawn, Host, HostSurface, View};
