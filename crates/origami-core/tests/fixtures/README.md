# Private disk validation fixtures

`private-disk.qcow2` is an empty 16 MiB virtual disk made with `qemu-img create -f qcow2`.
`private-disk.chd` is an empty 64 KiB virtual hard disk made with
`libchdman-rs` 0.289.6 `hd::create_from_reader` and its default options.
Both contain only zero-filled guest data.
