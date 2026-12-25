# Debugging Guests and Emulators

Origami keeps live debugging separate from the guest GDB stub so you can inspect
registers, memory, TLB entries, translation health, and screenshots while `gdb`
is attached.

## Attaching gdb to a running machine

`debug gdb` works on any running QEMU machine, so a hang can be debugged where
it is. If the machine has no GDB stub, it opens one on a free loopback port and
leaves it open until the machine stops; `debug status` then shows the port.

```sh
origami debug gdb -m my-o200 --elf ./unix
origami debug gdb -m my-o200 --print
```

Opening the stub does not pause the guest. Attaching gdb does, and `detach` or
`quit` lets it run again, even if `debug pause` had stopped it before. If gdb is
killed or fails to connect properly, the guest stays paused: run
`origami debug resume`. Do not use gdb's `kill`, which ends the machine.

Pass `--elf` with the guest's kernel to get symbols. Without it, `debug gdb`
tells gdb the guest is big-endian 64-bit MIPS, so registers and memory still
work, and `--print` prints those `set` commands before the `target` line. Give
memory addresses in full: `0xffffffff81003150`, not `0x81003150`.

iris cannot open a stub on a running machine. An external iris always
starts with one; the built-in iris has none.

## Starting with a GDB stub

Pass `--gdb` to `origami run` or `origami serve` to enable QEMU's GDB stub on an
ephemeral loopback port with `wait=off` (the guest boots without stopping):

```sh
origami run -m my-o200 -d --gdb
origami debug status -m my-o200
```

`debug gdb` runs `gdb-multiarch`, or `gdb` if that one can debug MIPS. Many
distributions' plain `gdb` cannot; install `gdb-multiarch`, or use `--print`
and connect from another machine.

Pass `--gdb PORT` to request a specific loopback TCP port instead of letting
the kernel choose one. `GET /v1/debug/status` reports the bound `gdb_port`
discovered from QEMU's `query-chardev`; `GET /v1/status` reports only a stub
opened at start.

## Live inspection commands

All debug endpoints work over the runner's HTTP control plane without claiming
the GDB stub:

```sh
origami debug status -m my-o200
origami debug pause -m my-o200
origami debug resume -m my-o200
origami debug regs -m my-o200 --cpu 0
origami debug mem -m my-o200 0x88001000 --len 128
origami debug mem -m my-o200 0x08001000 --physical --len 4096 -o page.bin
origami debug tlb -m my-o200 --addr 0xc0000000
origami debug jit -m my-o200
origami debug raw -m my-o200 "info mtree" --hmp
origami debug raw -m my-o200 '{"execute":"query-status"}'
```

`GET /v1/debug/mem` returns raw `application/octet-stream` bytes by default, or
JSON with a hex payload when the caller sends `Accept: application/json`.

On an iris machine these commands stop the processor for a moment and reach
only processor 0. Memory that is not mapped reads as zeros. `debug jit` is not
available. The built-in iris has no `debug tlb` or `debug raw`. On an external
iris, `debug raw` sends a command to its monitor.

## Hang and livelock triage

Use `origami debug hang` to tell a stuck CPU apart from a translation storm or a
guest that is still making progress:

```sh
origami debug hang -m my-o200 --samples 3 --interval-ms 250 --json
```

The runner samples status, registers, and JIT metrics across the requested
window and reports:

- `hung`: the PC stayed at one address across samples
- `livelock`: the guest hit a 1-instruction block storm or cycled between two PCs.
  An idle IRIX kernel loops the same way, so first check that the guest does not
  answer
- `progressing`: the PC moved normally

When a run looks hung or livelocked, the report also includes a TLB query for
the last sampled PC.

## ELF symbols and crash decoding

Resolve addresses or symbol names offline from any ELF32 or ELF64 binary (big-
or little-endian):

```sh
origami debug sym ./unix 0xa800000000100418
origami debug sym ./unix panic
```

Decode IRIX `putbuf` (plus optional `eframe_s`) or Linux `__log_buf` directly
from live guest memory:

```sh
origami debug crash ./unix
origami debug crash ./unix --eframe 0xa800000000200000
origami debug crash ./vmlinux --json
```

## HTTP endpoints

| Method & Path | Purpose |
| --- | --- |
| `GET /v1/debug/status` | Per-vCPU state, PCs, architecture, and `gdb_port` |
| `POST /v1/debug/pause` | Halt execution |
| `POST /v1/debug/resume` | Continue execution |
| `GET /v1/debug/regs?cpu=N` | Grouped registers for vCPU `N` |
| `GET /v1/debug/mem?cpu=N&space=virtual\|physical&addr=0x...&len=L` | Raw bytes or JSON hex |
| `GET /v1/debug/translate?cpu=N&addr=0x...` | TLB dump or virtual address translation |
| `GET /v1/debug/jit` | Translation count, 1-instruction blocks, and storm flag |
| `POST /v1/debug/hang` | Multi-sample hang and livelock verdict |
| `POST /v1/debug/raw` | Raw QMP JSON, HMP line (`hmp: true`), or Iris monitor command |
