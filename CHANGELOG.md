# Changelog

## 0.9.0 - 2026-12-DD

A machine is defined by its hardware, and runs on whichever engine can build it.

New:
- **Move a machine between QEMU and iris.** `origami run --engine` and
  `config set --engine` run a machine on the other engine with its disks, flash
  and NVRAM. `origami info` says why an engine cannot run it. In the app the
  choice is in the machine's settings, under General.
- **Create a machine by its product.** `origami create DIR --product origin200`
  takes the processors, memory and graphics you name, where a preset fixed
  them. A wrong choice lists the right ones.
- **Build an Origin or Onyx from its modules.** `origami create --product origin3400
  --module 001c10=c-brick:4 ...` takes the bricks, node boards and cables, and
  `origami config modules` changes those of a stopped machine. In the app they are
  under Modules in the machine's settings. This needs a newer QEMU than
  sgi-origami 11.1.90-19.
- `origami info` says whether SGI sold the machine as it is.
- **The Indigo and the MIPS Magnum.** `origami create DIR --product indigo --prom
  FILE` makes an R4000 or R3000 Indigo with Entry graphics, and `--product magnum`
  a Magnum for Windows NT. You supply the PROM. The Magnum needs a QEMU that comes with
  `qemu-system-mips64el`, which sgi-origami 11.1.90-19 does not.
- `origami drive fold` puts what a guest wrote to an `--overlay` disk in a new
  image that both engines read, so that machine can change engine too. In the app,
  Copy the disks and move… does both, and Copy the disks… brings what an iris of
  your own wrote to the engine the machine is on.
- **An O2 moves between QEMU and iris too**, with its flash, NVRAM and clock. The
  processor they both build is `r12000-400mhz-2mb`, and a new O2 has an R10000.
  `origami config set --processor` now changes an O2's processor.
- O2: guest time follows your computer's clock. It ran two to four times
  fast. It can still fall behind while your computer is too busy to keep up.
  A machine made with an earlier version keeps its old clock setting, so set
  the date once as root and it stays right.
- `origami net set --mac` changes the station address of a stopped machine, and a start
  that fails because the NVRAM holds another address names the command.
- `machine.toml` can record a tablet, a dongle or a tape deck on a serial line. Neither
  engine runs them yet, so such a machine opens but does not start.
- Each partition of a partitioned Origin has a console of its own.
- `input move --relative` moves the mouse by an amount, and `input button`
  presses and releases a button as separate steps. Both work from the
  `origami_input` MCP tool.
- `serial wait` takes several patterns and reports which appeared first. It
  exits 3 on a timeout and 4 when the machine ends, saying how, where both
  used to exit 1.
- `origami stop --halt` halts IRIX, waits for the machine to power off and
  exits 0. Plain `stop` does not halt the guest and can lose recent writes.
  On an `--ephemeral` machine a clean halt is reported as one.
- Debugging: `origami debug gdb` works on a running machine started without
  `--gdb`, so a hang can be debugged without a restart.
- `debug status`, `pause`, `resume`, `regs`, `mem` and `hang` work on machines
  that run on the built-in iris. `debug tlb` works on an external iris.
- `run --icount off` runs a machine without instruction counting. On an O2 it
  also turns on `timer-cpu-time`, which could not be used before.
  `info --command` takes `--icount` too.
- `--icount N` is refused when the machine does not list that shift.

Changed:
- A new O2 starts with QEMU's own board inputs. Origami used to set
  `password-clear-input` to 1, where QEMU has 0. Existing machines keep theirs.
- A machine is now two files. `machine.toml` says what it is, and the new
  `host.toml` holds its disk paths, network, engine and engine options. Older
  machines still open, and are split at the first change or by
  `origami config upgrade`, which keeps the old file. An older Origami cannot
  read the new files.
- A machine that is not its product's usual arrangement, such as an Origin 200 with
  GIGAchannel, lists its modules, and names its serial lines and the files in
  `state/` by them: `0/ioc3_b`. An upgrade renames both.
- The node boards of an Origin 3900 with 12 or more Cx-bricks are numbered in brick
  order. sgi-origami 11.1.90-19 and older count brick 10 before brick 2. An upgrade
  renames the flash files and `l1_nodeN` lines so that each brick keeps its own.
- `[qemu] extra-args` moves to `[engines.qemu] extra-args` in `host.toml`, and
  each engine's options in `[engine.private]` move to `[engines.ID]` there.

Fixed:
- `--ephemeral` runs are safe in a home folder that several computers share. Any
  `origami` command on one computer could delete the files of a run on another.
- New Machine on Linux, macOS and Windows asks for the boot PROM of a model that
  needs one of yours, such as the Indigo.
- `origami input move` and `click X Y` say so when the machine's pointer cannot be
  put at a position. They reported the move as sent.
- An Origami killed while it asked QEMU what it can build left that QEMU running.
- A start is refused when the machine was changed while it was starting. It went on with
  the old settings.
- `origami console` always says when another client holds the console. It could
  miss that right after it connected.
- A disk or CD goes on the next SCSI bus when the first is full, and a CD changed on
  another bus stays there. On iris, a CD change on the second bus went to the first.
- iris refuses a drive with a vendor, product or serial of its own. It ignored them.
- `origami ps` lists a machine that is too busy to answer.
- A new Indigo, Tezro or Onyx 350 made by its product has graphics, and `create` says
  when a machine has none.
- The console of an Altix 3000 starts by itself. Its L1 controller waited for Ctrl-D.
- An input that a machine takes per board, such as Prism's `l1-type-code`, reaches QEMU.
- `run --iris BIN` on a QEMU machine is refused without `--engine iris`. It
  used to start QEMU without saying so.
- `origami logs --stream serial` works on machines that run on iris. No serial
  log was written for them.
- An O2 on an external iris keeps its PROM settings, and port forwards on an
  external iris use the machine's subnet.
- The built-in iris uses the machine's subnet too, `10.98.0.0/24` unless it names
  another. It used `192.168.0.0/24` on a machine without shared folders. Such a
  machine keeps that network, unless its file names one, which it now gets.
- On an external iris, `debug mem --physical` no longer returns zeros,
  `debug regs` prints the registers and refuses a processor it cannot reach,
  and `debug raw` fails for a command iris does not know.
- Installing IRIX on a busy computer no longer fails with "no reply from
  the runner in time" when the machine takes more than two seconds to
  answer.
- `reset`, `pause`, `status`, `console` and other commands on one machine
  wait 30 seconds for a busy runner instead of 2, and no longer treat a
  slow one as absent.
- iris: `stop` and the console no longer give up on a busy runner after 2
  seconds.
- Importing an exported machine works when a raw or qcow2 disk inside it has
  `overlay` on. It was refused, and the message blamed the disk's format.
- Screenshots and CD changes work on an external iris whose raw `--overlay`
  disk keeps its writes, if that iris has `--ci-keep-overlays`.
- `guest boot --to desktop` logs in on a very busy computer. When the login
  window took over a second to show a key, it tried again until it timed out.
- An external iris puts a drive of the second SCSI bus on that bus. It attached
  the drive to bus 0 without saying so.
- `config upgrade` removes `timer-cpu-time` from a machine when QEMU no longer
  takes it, and refusals over that setting say to run it.
- O2: a new machine starts with the right date.
- O2: `origami run` opens a window, as it does for other machines with
  graphics. `presets`, `show` and the apps said an O2 has no graphics.
- O2: rebooting from IRIX reaches the PROM again. It stalled as IRIX went
  down, and the machine had to be reset.
- O2: a machine no longer stops with a QEMU crash when the guest changes the
  display timing while the screen is being redrawn.
- O2: Windows NT Setup no longer stops with STOP 0x2E, and PROM settings
  changed with `setenv` are all saved. Writes to the flash could fail when
  your computer was busy.
- O2: Flint 5.5 no longer stops the machine when it first draws.
- DM8 board: sound no longer loses pieces when your computer is briefly busy.
  After a stall it can play up to a second late.
- Tezro: a machine with a DM3 board starts. It hung at "Discovering local IO".
- Origin 200 and Origin 300: a large paste or upload to the serial console no
  longer leaves IRIX deaf until a reset.
- Debugging: gdb and the monitor read kernel addresses while a program is
  running. They reported unmapped memory.
- Onyx2: live video preview from a DIVO board shows a picture instead of
  staying black.
- Audio input: recordings on machines with RAD1 audio no longer have runs of
  silence when your computer is busy. A recording now starts with 50 ms of
  silence.
- Windows: QEMU no longer hangs when a machine is stopped within a second or
  two of starting.
- Origin 300, Origin 3000 and Onyx 3000: IOC3 serial ports A and B can be
  read, bound to a socket or chosen as the console. Only the L1 line was
  offered, so anything IRIX wrote to them was lost.
  If you connected one yourself with `--engine-arg`, remove it: Origami's
  connection wins and yours receives nothing.
- `guest interact` scenarios and the MCP console no longer skip the output
  right after a match.
- Commands run at the same moment no longer say a running `--ephemeral`
  machine is not running.
- Starting or changing a stopped machine no longer fails with "stop the
  machine before" because another command was looking at it.
- iris: `run --ephemeral` discards the guest's writes. It wrote to the
  machine's own disks and settings, and with `-d` it never returned. On Windows
  it is now refused.
- iris: a foreground `run` returns to the shell when the machine stops. It hung.
- iris: a disk attached with `--overlay` no longer gets files beside its image,
  except on Windows. The changes go in the machine directory; a machine that
  already has them beside the image keeps using them there.
- `guest boot --to desktop` and `input` on a machine started without a
  shared display say to restart it with `run --display shm`.
- A `guest boot` timeout says which step it was waiting for and what the
  console last showed.
- A `guest exec` timeout with no prompt on the console says so, and that an
  earlier command may still be running.
- `guest cp` names the local file it cannot read or write.
- `run -d` says that a signal cancelled the start. A slow start under a
  caller's time limit looked as if Origami had given up.
- `disk info` gives a login screen line for every IRIX disk, saying so
  when there is none or it cannot tell.
- Origin 200 with a RAD4 board: `guest boot --to desktop` logs in. It timed
  out although the login screen was up.
- `guest boot --to desktop` no longer types a stray "x" before the user name
  when the login screen is slow to take keys.
- `guest boot` no longer stalls when a kernel message is printed over the
  prompt.
- `guest boot --to desktop` says that windowsystem is off, and how to turn
  it on, instead of failing to start a display manager.
- External iris: a machine runs again after `origami reset`. The CPU stayed
  halted while `info` said running.
- External iris: a disk whose changes QEMU keeps in an overlay is refused
  with the file's name. It started from the older base image without saying so.
- External iris, Origin 200, Origin 2000 and Onyx2: PROM settings saved under
  iris are kept, and QEMU sees them. Each start overwrote them with QEMU's.
- `origami run` on iris refuses `--icount` and `--rtc`. They are QEMU's clock
  settings and iris did not act on them.
- External iris: port forwards are connected. They were dropped while `ps`
  listed them. A machine with shares cannot have both, and is refused.
- External iris: a start that fails shows iris's exit status and last lines.
  It could say only that the process exited.
- External iris: `--overlay` writes stay with their image, and a disposable run
  starts from them. For a raw image, `screen shot` and changing a CD do not
  work on those runs.

This release comes with QEMU sgi-origami 11.1.90-19.

## 0.8.1 - 2026-12-23

GPU-accelerated graphics now has a switch in every app.

New:
- **GPU-accelerated graphics.** IMPACT, VPro and InfiniteReality boards can
  draw their 3D on your computer's GPU. Turn it on under Graphics in a
  machine's settings, on macOS, Linux, Windows and Android; it takes effect
  at the machine's next start. If the GPU cannot be used, the machine stops
  at start instead of drawing in software. The engine had this in 0.8.0,
  with no control in the apps.

Fixed:
- The mouse set to follow now works on every machine. On the Onyx2 the guest
  showed no pointer and the mouse did not reach it (QEMU sgi-origami
  11.1.90-16).

## 0.8.0 - 2026-12-20

Origami on Android, a single-window desktop app, and machines that sit
idle without burning your CPU.

New:
- **Origami on Android.** Run an Indy or an Octane2 on a 64-bit ARM phone or
  tablet (Android 11 or later). Get it from the release page or Origami's own
  F-Droid repository; see the
  [app guide](https://github.com/jamesbraid/origami/blob/main/docs/app.md#android).
  It is the same app as on the desktop: same core, same machines, same words.
  An Indy needs no PROM file.
- **One window.** Your machines live in a sidebar instead of tabs, and each
  machine has its own console.
- **Idle machines stay quiet.** An idle Origin, Onyx2, Octane, Fuel or Tezro
  parks its spare processors, using up to 92% less of your CPU.
- **Mute.** Silence a running machine without touching the guest. It is in
  the Machine menu on macOS and Linux, the Power menu on Windows and the
  guest menu on Android.
- **Better emulation** (QEMU sgi-origami 11.1.90-15). O2 3D is faster and
  more complete, Octane digital audio input works, the Onyx 350 has USB,
  the Fuel offers a VPro V10, and Origin 3000 and 3800 machines with
  hundreds of processors boot without stalling.

Changed:
- If the app's GPU device is lost, or the GPU cannot use a picture the
  emulator hands it, the machine keeps running: the app opens a new device or
  asks for another kind of picture. Both used to stop the machine. After
  three losses in a minute the app stops rebuilding and shows the cause.
- Android draws straight from the emulator's buffers with no copy, so the
  Copy display mode setting is gone. Reset, Power off and Detach drive ask
  first, in the desktop's words.

Also:
- Indy and Indigo2 install IRIX 6.2 and 5.3, and no longer offer 6.5.30.
- About copies component versions for bug reports; Diagnostics shows more.
- View menu: Linux's Fit, 1× and 2× are now Fit to window, Scale 1× and
  Scale 2×, and Windows's Scale 1x and Scale 2x use the × sign, as on macOS.
- macOS: Fit to window moves to Cmd+Option+9; Cmd+1 to 9 pick library rows.
- A machine that pauses because its disk is full says so in a notice, on
  every desktop.
- Notices stay up for 4 seconds on every platform, as on Windows. macOS
  kept them for 6 seconds, Linux for libadwaita's 5, and Android's error
  notices for about 10.
- Iris machines can have shared folders on the desktops. The runner refused
  them before.
- The bundled QEMU carries its complete licence texts in every build,
  Android included.

Fixed:
- New Machine defaulted to the Fuel instead of the Octane2.
- Install IRIX failed on the Indy and Indigo2.
- The Linux app could hang when stopping a machine that held the mouse.
- Linux Actual Size was blurred at 1.5 and 1.75 scaling.
- Octane SI: the Icon Catalog showed wrong colours after it moved.
- Linux and macOS: Cancel start did nothing while a slow start was running, and
  the machine came up anyway. It now cancels the start.
- A machine whose QEMU took more than two minutes to answer after starting,
  for example on a busy host, was killed as a failed start. A start now
  waits until QEMU answers or exits, or you cancel it, and Cancel stops a
  QEMU that is still starting.
- macOS and Windows: Start stayed enabled while the machine could not start, for
  example during a settings edit, and the start failed with a bare "busy"
  error. Start is now off, or the refusal gives the reason.
- Octane SI with host GPU drawing: after a guest reset that followed a
  resolution change, the picture kept the old size, and a viewer that joined
  before the first frame could wait for a picture that never came.
- Power off could wait forever, on Android and the desktops. The app sent
  QEMU's quit and hung up at once. QEMU drops a quit still queued when its
  client disconnects, and a quit sent while QEMU is busy, for example just
  after a start, is still queued. The machine's runner now sends the quit
  once, on its own connection to QEMU, and waits for the machine to stop.
- Indy and Indigo2: a running machine could end as if the guest had powered
  off when a guest reset, a monitor command or a debugger stopped its
  processor for a moment.
- Windows: messages that name a machine's folder, such as the share and
  install errors, showed a `\\?\C:\...` path, and a command copied from them
  carried it. They show `C:\...` now.

Known issues:
- GPU-accelerated graphics for IMPACT, VPro and InfiniteReality boards is in
  the engine but has no control in the apps yet. It comes in 0.8.1.
- Onyx2: with the mouse set to follow, the guest shows no pointer and the
  mouse does not reach it. Use Capture on click on the Onyx2 until 0.8.1.

## 0.7.1 - 2026-12-03

Fixes to the macOS sidebar, the empty library view, Linux window resizing and
Octane SI graphics. Bundles QEMU sgi-origami 11.1.90-5.

Fixes:
- macOS: the library sidebar opened 140 points wide in a new window, wrapping
  "New machine" onto two lines and cutting off longer machine names. It now
  opens at its normal width, at least 200 points.
- Linux: after a window resize that the window system was slow to start, the
  picture could stay short of the size the window asked for. The app now keeps
  watching the window until the resize has happened.
- macOS: the library's empty views show the Origami cube again, which 0.7.0
  dropped.
- Linux: the same for the empty library page.
- Onyx2: the machine could hang silently when IRIX rebooted while the host
  was busy.
- Octane with SI graphics: dragging an OpenGL window left stale pixels in
  its frame.
- Octane with SI graphics: an OpenGL window partly covered by another window
  drew over it. In IRIX's Icon Catalog, icons showed as black patches on top
  of a winterm above the catalog.

Known issue:
- Octane with SI graphics: after the Icon Catalog moves, its pane shows in
  the wrong colours until it redraws, for example on a tab switch. 0.7.0 had
  the same problem.

## 0.7.0 - 2026-11-27

Install IRIX from the app, ready-made disks, and a signed Windows
installer.

<img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.7.0/docs/images/app/macos-library.png" alt="Origami on macOS: a stopped Octane2 with its Memory, Model and System cards" width="400"> <img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.7.0/docs/images/app/windows-ready-disk.png" alt="New machine on Windows with the ready-made IRIX disk chosen" width="400"> <img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.7.0/docs/images/app/linux-running.png" alt="Origami on Linux with an Octane2 at the IRIX login screen" width="400">

- New:
  - Install IRIX assistant: guided on any machine, automatic on machines
    with a serial console.
  - Ready-made IRIX disks in New Machine, downloaded and checked.
  - Use your own disk images, copied or in place. The library shows the
    OS on each disk.
  - Bridged networking, and the machine ID and Ethernet address.
  - Shared folders show the commands to mount them in IRIX.
  - Choose the console's serial line, and upgrade older machines, from
    the app.
  - Signed Windows installer, app and CLI. The installer adds a Start
    menu entry and puts `origami` on PATH.
- Changed:
  - A redesigned window on every platform: plainer words, a calmer
    toolbar, clear state cards, and a guide that walks you through
    installing IRIX.
  - The install shows how far the machine has loaded the installer, and
    says why the media server stopped.
  - The picture fills the window and no longer jumps when you resize or
    bring a machine back to the main window.
- Fixed:
  - Stopping a machine, or `halt -p`, now reads as stopped, not as a
    crash or an error.
  - Windows machines losing their runner seconds after starting.

## 0.6.1 - 2026-11-19

More platforms, a signed Mac app and a smoother mouse. Bundles QEMU
11.1.90-3, which adds the O2.

- New:
  - Universal macOS app, signed and notarized:
    `brew install --cask jamesbraid/origami/origami`.
  - Windows on Arm and Linux on arm64 packages.
- Changed:
  - Follows mouse tracks the pointer closely, on QEMU and iris.
  - Sharper picture on HiDPI screens.
- Fixed:
  - The mouse stalling on the Octane2 and Origin.

## 0.6.0 - 2026-11-18

Origami is now a desktop app, with a native one for macOS, Windows and
Linux on the same core as the `origami` command. A second engine, iris,
runs the Indy, Indigo2 and Octane2 next to QEMU.

<img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.6.0/docs/images/app/macos-library.png" alt="Origami on macOS: the library and a stopped machine" width="400"> <img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.6.0/docs/images/app/windows-running.png" alt="Origami on Windows with a machine running" width="400"> <img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.6.0/docs/images/app/linux-running.png" alt="Origami on Linux with an Octane2 at its PROM menu" width="400">

- Breaking:
  - Run `origami upgrade` once on machines made by 0.5.1; 0.5.1 can't read
    the result. Origin 2000 and Onyx2 guests get a new host id, and
    `upgrade` says how to keep the old one.
  - Presets `tezro-vpro` and `onyx350-vpro` are now `tezro` and `onyx350`.
  - An Onyx 4 made by 0.5.1 has to be created again.
- New:
  - Native apps in GTK 4, SwiftUI (Apple Silicon) and WinUI 3: create,
    run, pause and configure machines, with a console and diagnostics.
  - Zero-copy display: the guest's screen reaches the GPU without a CPU
    copy, through Vulkan on Linux and Direct3D 12 on Windows.
  - A real terminal on Ghostty's library: colours, function keys, 5000
    lines of history, and Backspace that matches the guest.
  - iris (experimental): runs in its own process, so a crash stops only
    that machine. User networking only, no sound yet.
  - CPU load panel, measured on the host.
  - Sound through the host's audio.
  - QEMU reads CHD disk images, so one disk works on both engines.
  - Each machine gets its own serial number, host id and Ethernet address.
- Changed:
  - The apps say why a machine stopped: guest power-off, you, or a crash.
  - The library shows SGI product names. New Origin 200s get 256 MiB per
    node.
  - A second console on one machine no longer hangs.

## 0.5.1

Big iron graphics. The Onyx 3000 with its V-brick VPro V12 and the Onyx 3400
with G-brick InfiniteReality3 are presets, and the Onyx 3400 takes up to four
pipes, each with a two-head DG5-2 display. IRIX 6.5.30 reaches the 4Dwm
desktop on every pipe, and one pipe's two heads join into a 2560x1024 desktop.

    $ hinv -c graphics    # Onyx 3400, four pipes
    Graphics board: InfiniteReality3
    Graphics board: InfiniteReality3
    Graphics board: InfiniteReality3
    Graphics board: InfiniteReality3

<img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.5.1/docs/images/gallery/onyx3400-dual-head.png" alt="Onyx 3400 2560x1024 desktop across both DG5-2 heads" width="800">

<img src="https://raw.githubusercontent.com/jamesbraid/origami/main/docs/images/gallery/onyx3400-quad-pipe.png" alt="Onyx 3400 with four InfiniteReality3 pipes, one per quadrant" width="800">

<img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.5.1/docs/images/gallery/onyx3000-vpro-hinv.png" alt="Onyx 3000 VPro V12 desktop with hinv" width="400">

The [gallery](https://github.com/jamesbraid/origami/blob/v0.5.1/docs/gallery.md)
has a shot of each pipe and of the dual-head desktop.

- New:
  - Presets `onyx3000-vpro` and `onyx3400-infinite-reality`.
  - `create --graphics-pipes N` fits several pipes: 1 to 4 on the Onyx 3400
    and 1 to 2 on `onyx2-rack-infinite-reality`, whose second pipe gets the
    second node it needs.
  - A pipe's two heads join into one 2560x1024 desktop once `ircombine`
    stores the shipped `2@1280x1024_60` in the pipe's flash: the next start
    comes up that way. The usage guide has the command.
  - `run` shows every head of every pipe: a window for each head, or with
    `--display vnc` a VNC server for each on consecutive ports from
    `--vnc-port`.
- Changed:
  - Each InfiniteReality pipe keeps its flash in the machine's state as
    `SLOT-kona-flash.raw`. `origami upgrade` adds it to machines made
    before 0.5.1; without it QEMU refuses to start the machine.
- QEMU updated to 29ffcfb163. The Onyx 3000 boots without brick-type warnings from the PROM.

## 0.5.0

Big iron. The Origin 3200, 3400 and 3900 servers install and run IRIX
6.5.30, and any machine can now share a host folder with IRIX over NFS,
with no host NFS server or administrator rights.

    $ hinv            # Origin 3900
    16 700 MHZ IP35 Processors
    CPU: MIPS R16000 Processor Chip Revision: 3.0
    Main memory size: 8192 Mbytes
    ROUTER in Module 001c07/Slot 0: Revision 1: Active Ports [2,3,4,5,] (enabled)
    Integral SCSI controller 0: Version Fibre Channel QL2200, 33 MHz PCI
    Integral Fast Ethernet: ef0, version 1, module 001c07, pci 4

Every machine's `hinv` is in the [gallery](https://github.com/jamesbraid/origami/blob/v0.5.0/docs/gallery.md).

- New:
  - Presets `origin3200` (8 CPUs), `origin3400` (16 CPUs) and `origin3900`
    (16 R16000s). IRIX installs on the Origin 3200's Fibre Channel disk
    over its serial console, and the disk boots on the others.
  - `origami share DIR NAME HOSTDIR` serves a host folder to IRIX.
    Mount it with `mount 10.98.0.4:/NAME /mnt/NAME`.
  - `--mode private` with no install server running gives the guest its
    own network: `10.98.0.65` by DHCP, shares at `10.98.0.4`.
  - `network-set DIR --subnet 10.42.0.0/24` moves a machine's networks
    onto another private /24.
  - `install-init --release 6.5.22` installs IRIX 6.5.22, with MIPSpro
    and RAD4.
- Changed:
  - QEMU's user network is now `10.98.0.0/24`, the same as the private
    network: host `10.98.0.2`, DNS `10.98.0.3`, guest `10.98.0.65`. A
    machine that booted in user mode before may keep its old address
    once; run `rm /var/adm/proclaim.lease_info* /etc/resolv.conf` as root
    and restart it. Leave resolv.conf and IRIX's name service can start
    dead, failing every lookup until the next restart.
  - `/irix.cmds` installs every configured add-on, and
    `install-apply --addon` is gone.
  - Installs include the NFS client.
- Fixed:
  - An installed system is named after its machine directory, not IRIS.
  - After `network-set`, IRIX takes the new network's address.
  - Remote installs retry transient download errors instead of stopping.
- QEMU updated to cf2948f095. Instigator updated to 0.5.0.

## 0.4.1

Install IRIX on any graphics machine from its own console: the user guide
now walks through it with screenshots. This release also fixes what 0.4.0
left broken. Octane with SI shows its console, the Onyx 350 and Tezro
reach the network, and the VPro pointer is visible. VPro and
InfiniteReality are faster.

<img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.4.1/docs/images/gallery/onyx350-vpro-prom.png" alt="Onyx 350 PROM menu" width="400"> <img src="https://raw.githubusercontent.com/jamesbraid/origami/v0.4.1/docs/images/gallery/onyx2-infinite-reality-hinv.png" alt="Onyx2 InfiniteReality2 desktop with hinv" width="400">

Every machine is in the [gallery](https://github.com/jamesbraid/origami/blob/v0.4.1/docs/gallery.md).

- Fixed:
  - Octane and Octane2 with SI no longer start to a black screen.
  - An Origin 200 with IMPACT installs X and reaches the 4Dwm desktop.
  - The Onyx 350 and Tezro connect their onboard Ethernet.
  - A new Onyx 350 starts on its graphics console.
  - The VPro pointer shows in the PROM and in X.
  - VPro no longer draws lighter squares behind desktop icons.
  - `/irix.cmds` installs the machine's add-ons too, so an Origin 200
    with RAD4 gets its X server.
- Faster:
  - The VPro textport scrolls about 4x faster.
  - Fuel, Tezro and Onyx 350 keep normal guest speed under heavy GL.
  - InfiniteReality texture loads are about 11x faster.
- New:
  - `origami nvram DIR` reads and changes a stopped machine's PROM
    environment, such as `console` and `AutoLoad`.
  - `show-command` prints a QEMU command you can copy, edit and run, and
    `[qemu] extra-args` or `--qemu-arg` add your own options.
  - `origami machines` prints one table of the presets; `origami
    machines PRESET` shows the detail.
  - `install-check` probes remote media instead of downloading it.
  - `create` gives each machine a unique SGI MAC. Non-SGI MACs are
    refused.
- QEMU updated to 49b5ef3757.

## 0.4.0

SGI graphics arrive. Nine machines now boot IRIX to a working GL desktop
with their own graphics hardware: Octane with SI, Octane2, Fuel, Tezro and
Onyx 350 with VPro V12, Origin 2000 with SI, Onyx2 with InfiniteReality2 or
InfiniteReality3, and Origin 200 with RAD4. Pick one with a preset, or any
board QEMU models with `create --graphics`.

Machines created by 0.3.x must be upgraded once: `origami upgrade DIR`.
An Origin 2000 or Origin 200 with InfiniteReality is refused, because that
hardware is an Onyx2: create an Onyx2 instead.

- New presets: `octane2-vpro`, `origin2000-impact`,
  `onyx2-rack-infinite-reality`, `onyx350-vpro` and `tezro-vpro`.
  `fuel-1` now comes with its VPro V12.
- `origami machines` lists every graphics board each machine takes, and its
  known limits.
- New Origin 2000 and Onyx2 machines get 256 MiB per node, the smallest
  SGI shipped, instead of 64 MiB. Existing machines keep their size.
- QEMU updated to 4013f9f84f.

## 0.3.1

- An Origin 200 can take any of its processor modules:
  `create --processor ID` picks a 180 MHz R10000 with 1 MB (the default)
  or 2 MB cache, a 225 MHz R10000 or a 270 MHz R12000, and `origami
  machines` lists them. The two faster modules always hold two CPUs and
  allow up to 1792 MiB per node. The module is fixed when the machine is
  created. Existing machines keep the default module and need no upgrade.
- Piping output, as in `origami machines | head`, ends quietly instead of
  panicking.
- `origami --version` reports Instigator as v0.4.0. The 0.3.0 archives
  showed a pseudo-version for the same code.
- QEMU updated to 47542527ab.

## 0.3.0

Machines created by 0.2.x must be upgraded once: `origami upgrade DIR`.
Origin 200, Origin 2000 and Onyx2 machines gain a module controller NVRAM
file built from their PROMs, which the upgrade downloads or takes from
`--prom FILE` and `--io-prom FILE`. Flash, NVRAM, drives and network
settings are kept.

Install profiles are now `minimal` and `standard`; `base`, `desktop` and
`development` are gone. The MIPSpro compiler is an add-on:
`--profile standard` with `install-addon --name mipspro`.

Source checkouts: QEMU now comes from github.com/jamesbraid/qemu-sgi-origami.
Run `git submodule sync && git submodule update` once.

- Origin 200 presets are headless. The new `origin200-rad4` preset is the
  two-CPU Origin 200 with RAD4 graphics, and `install-init` adds the RAD4
  add-on for it.
- Add-ons install in a second `inst` pass after IRIX, and `install-apply`
  restarts the guest to its login prompt. `install-finish` is gone.
  Without `--addon`, `install-apply` installs every configured add-on.
- RAD4 keeps the driver's DMA on, which makes window drags and resizes
  several times faster. On an existing RAD4 install, set
  `rad4pci_no_dma = 0` in `/var/sysgen/master.d/rad4pci`, run `autoconfig`
  and reboot.
- Guided installs turn on DHCP and `AutoLoad`. A cold start boots straight
  to IRIX, which gets its address and its hostname (the machine directory's
  name) from user networking.
- `minimal` installs no longer stop at package conflicts.
- `network-set --mode tap` (Linux, Windows) and `--mode vmnet` (macOS, via
  socket_vmnet) put the guest on a host network.
- Origin 200 accepts more memory sizes, up to 1664 MiB per node.
- QEMU updated to 24b27ce. Instigator updated to v0.4.0.

## 0.2.1

- QEMU updated to fa81284.
- The CLI talks to QEMU through the qapi library instead of its own
  protocol code.

## 0.2.0

Machines created by 0.1.x must be upgraded once before use:
`origami upgrade DIR`. Origin 2000 and Onyx2 machines may need
`--io-prom FILE` if the IO PROM cannot be downloaded. PROM settings,
logs, drives and port forwards are kept, and the old files stay in place.

- The machine list now comes from the bundled QEMU, so the CLI and QEMU
  always agree on what each machine supports.
- QEMU now creates a new machine's flash, NVRAM and clock files.
- Each machine has one MAC address, used for its Ethernet.
- QEMU updated to 370fbb5.

## 0.1.2

- Fix PROM downloads, which failed for every machine in 0.1.1.

## 0.1.1

First public release.

- Portable archives for Linux, Windows and MacOS
- QEMU's libraries come from pinned vcpkg ports instead of the build host.

## 0.1.0

First preview, not published as a release.

- The `origami` CLI creates, runs and stops Origin 200, Origin 2000,
  Origin 300 and Onyx2 machines from presets. Fetches PROMs on demand.
- Tested with IRIX installing from scratch on an emulated Origin 200 with RAD4
  graphics.
