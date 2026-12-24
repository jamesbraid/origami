# Developer experience

Someone working on an emulator, an IRIX program or a disk image can get a real
guest running, look inside it and throw it away, without touching the source
disk. They can do each step by hand or hand it to an AI agent.

This page is for developers. It says who the developer tools serve, what each
person needs, and how to tell whether they have it. A status of "covered" means
a test in this repository runs the check, "partly" means a test or document
covers some of it, and "not tested" means nothing does. It does not mean the
test passed on your commit. CI does not run `tests/workflows`, which needs an
IRIX disk. See [Developing Origami](development.md#live-guest-workflow-tests).
"Workflow trial N" below is the numbered test there.

## Emulator engineer (QEMU or iris)

- As an engine developer, I can run my own engine build against a real guest.
  - Check: a raw QEMU build directory given to `--qemu`, and an iris binary
    given to `--iris`, each boot IRIX to a shell.
  - Status: partly. Workflow trial 8 boots `--iris`. A unit test in
    `crates/origami-qemu/src/runtime.rs` resolves a build directory's files,
    and [development.md](development.md) documents `--qemu`. No test boots a
    guest on a raw QEMU build.
- As an engine developer, I can debug a live or hung guest.
  - Check: with GDB attached to a booted guest, registers, memory and the TLB
    read back, `debug crash` decodes the kernel's message buffer, `debug sym`
    resolves a kernel symbol, and a spinning process is reported as hung.
  - Status: partly. Workflow trial 5 covers all but `debug sym`, and
    [debugging.md](../docs/debugging.md) describes it. A guest whose kernel is
    hung is not tested.
- As an engine developer, I can compare both engines on one disk.
  - Check: both boot the same read-only disk and their answers are set side by
    side.
  - Status: partly. Workflow trial 8 boots both and runs `hinv` on each. It
    does not compare the output.

## IRIX application engineer

- I can boot to a desktop.
  - Check: `guest boot --to desktop`, an X client runs, a screenshot is not
    black.
  - Status: covered, workflow trial 7 (needs an Octane disk).
- I can run commands and get their output and exit status.
  - Check: a command over the console's line limit and a script that exits 42.
  - Status: covered, workflow trial 2.
- I can copy files in and out, with or without a guest network.
  - Check: checksums match after NFS, serial and `guest cp` round trips.
  - Status: covered, workflow trial 3.
- I can attach a serial peripheral.
  - Check: a program on the host sees the line settings and bytes the guest
    sends on a bound port.
  - Status: covered for RFC 2217, workflow trial 4. A raw socket is not tested
    against a guest.
- I can work offline on a disk image.
  - Check: list, read and extract files from a stopped image.
  - Status: covered for reading, workflow trial 3 and the tests in
    `src/disk.rs`. Origami cannot write files into an image.
- I can halt cleanly.
  - Check: `halt -p` in the guest ends the engine, and `info` says the guest
    powered off.
  - Status: covered from the serial console, `tests/functional`. `origami stop`
    ends the engine without halting IRIX.

## Disk image builder

- I can boot a copy of an image on a machine and graphics board I choose.
  - Check: `create` with `--preset` and `--graphics`, then boot to a login.
  - Status: partly. `tests/runtime` starts every preset paused, on its default
    graphics. A non-default board booting IRIX is not tested. An image
    installed on another machine type may also boot without a working keyboard
    and mouse, and nothing here fixes that.
- I can check the copy.
  - Check: `disk info` names the login screen, and the booted guest answers
    commands and screenshots.
  - Status: covered, `src/disk.rs` tests and workflow trials 2 and 7.
- The source image stays untouched.
  - Check: the source's checksum is the same after a run with `--overlay` or
    `--ephemeral`.
  - Status: partly. Workflow trial 1 runs two disposable guests from a
    read-only machine directory. No test compares the checksum.

## AI agent

- I can do all of the above through MCP or the command line.
  - Check: a real `origami mcp` session boots, runs, copies, debugs and reads
    a disk.
  - Status: partly. Workflow trial 6 and `tests/mcp.rs`.
    [automation.md](../docs/automation.md) lists the tools. MCP cannot attach a
    drive, bind a port, change networking, install IRIX or give a GDB session,
    so an agent uses the command line for those.
- An error tells me what to do next.
  - Check: each failure an agent commonly meets names the command or option
    that fixes it.
  - Status: partly. `tests/cli/config_errors.rs` covers a missing machine, and
    workflow trial 2 a console someone else holds. There is no list of the
    other failures.

## Out of scope

Cluster scheduling, timing and benchmark runs, and lab orchestration are not
part of Origami. Tools that do them call Origami: the command line, `--json`,
MCP, the control plane in [automation.md](../docs/automation.md) and
`ORIGAMI_RUNNER`.

## Done

Every story above is covered: its check is a test in this repository, the test
has passed on the release being shipped, and the user documentation says how to
do it. Where a check needs an IRIX disk that CI does not have, someone runs it
before the release.
