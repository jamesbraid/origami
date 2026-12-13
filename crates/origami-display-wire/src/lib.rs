//! The display protocol's version 4 wire layer, shared by the viewer
//! (`origami-display`) and the producer (`origami-display-producer`): message
//! layouts, framing, socket and handle passing, shared-memory regions and the
//! `qemu.test` extension. Nothing here depends on an engine or a window system.

pub mod gpu_buffers;
pub mod hardware;
pub mod regions;
pub mod sys;
pub mod testext;
pub mod transport;
pub mod wire;
