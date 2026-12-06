# Private disk validation fixtures

`private-disk.qcow2` is an empty 16 MiB virtual disk made with `qemu-img create -f qcow2`.
`private-disk.chd` is an empty 64 KiB virtual hard disk made with
`libchdman-rs` 0.289.6 `hd::create_from_reader` and its default options.
Both contain only zero-filled guest data.

`qemu-sgi-machines-release-6.json.gz` is the complete QEMU release 6 machine
catalogue at `b9b1c260796fed3beec69144ccdad5d3e34205e3`. Its source is
`hw/mips/sgi/sgi-machines.json` (blob `80d9111ec7531e6f377c00aa8dddf4ff077728a7`,
SHA-256 `9be18cf49005f31f6ff4efd18c115cd91e3d1277c6eb44ba38e6d12fea55d80b`).
The gzip uses a zero timestamp.
The core test decompresses it with a 12 MiB bound and uses the existing machine
catalogue parser. The allowlist regression also checks Iris Indy `indy.1` and
all accepted values from `crates/origami-iris/src/catalogue.rs`.
