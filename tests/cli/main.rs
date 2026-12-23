//! Component tests: the `origami` binary against the fake runtime in
//! `tests/bin/fake.rs`, which stands in for QEMU, its tools and Instigator.
//! They run on every platform the product does. `tests/runtime` runs some
//! of the same commands against the real QEMU.

#[path = "../support/mod.rs"]
mod support;

mod audio;
#[cfg(unix)]
mod broken_pipe;
mod config_errors;
mod drive_attach_chd;
mod drive_create;
mod emu_id;
mod engines;
mod first_boot;
mod install_apply;
mod install_logging;
mod lifecycle;
mod machine_set;
mod networks;
mod pipes;
mod processor;
mod product;
mod runner;
mod serial_wait;
mod shares;
// `info` has a line for each engine linked in; the record is without iris.
#[cfg(not(feature = "iris"))]
mod snapshot;
mod stop;
mod subnet;
mod target_and_json;
mod upgrade;
