# Using Origami

[Back to the README](../README.md)

This guide follows a first session: install the archive, pick a machine,
create it, start it, install IRIX, then set up networking and graphics.
Put the version you downloaded in place of `VERSION` in the examples.

## Install the archive

Download the command-line archive for your host from the
[release page](https://github.com/jamesbraid/origami/releases): the one named
`origami-cli-<version>-<platform>`, with `<platform>` one of `linux-x86_64`,
`linux-arm64`, `macos-universal` (Apple silicon and Intel), `windows-x86_64`
or `windows-arm64`.
The `origami-<version>-<platform>` archives hold the desktop app, which
includes this command, so pick one or the other. On Windows the app's
`-setup.exe` installer also puts `origami` on your PATH, so with it there is
nothing to extract. Extract the archive:

```sh
tar -xzf origami-cli-VERSION-linux-x86_64.tar.gz      # Linux
tar -xzf origami-cli-VERSION-macos-universal.tar.gz   # macOS
```

```powershell
Expand-Archive .\origami-cli-VERSION-windows-x86_64.zip -DestinationPath .\origami
```

Keep the extracted directory whole. The CLI needs the QEMU, Instigator and
data files packed beside it. Add its `bin` directory to your PATH, or use the
full path wherever this guide says `origami`. To try a newer version, extract
it into a separate directory and keep machine directories, firmware and disk
images outside the package.

`origami --help` lists every command. `origami COMMAND --help` shows a
command's options and an example. Every command accepts `--json` for
structured output and `-m DIR_OR_ID` to pick a machine. Commands that act on
an existing machine resolve it from `-m`, then `machine.toml` in the current
directory (or an ancestor), then `ORIGAMI_MACHINE`.

## List machines

```sh
origami presets
```

This lists the starter presets with each one's machine, CPU count and
graphics. `origami presets PRESET` shows one preset in detail: its memory,
every board it takes and the slots, what it refuses and why, and the
processor modules and settings. `origami presets --all` shows them all.

| Preset | Machine | Graphics |
|---|---|---|
| `indy` | Indy, on iris | XL |
| `indigo2` | Indigo2, on iris | XL |
| `octane2-iris` | Octane2, on iris | VPro V12 |
| `origin200-1`, `origin200-2` | Origin 200, 1 or 2 CPUs | none |
| `origin200-dual` | Origin 200, two chassis, 4 CPUs | none |
| `origin200-rad4` | Origin 200, 2 CPUs | PsiTech RAD4 |
| `origin200-impact` | Origin 200 GIGAchannel | SI |
| `origin2000-8` | Origin 2000 rack, 8 CPUs | none |
| `origin2000-impact` | Origin 2000 deskside, 2 CPUs | SI |
| `origin300-2` | Origin 300, 2 CPUs | none |
| `origin3200` | Origin 3200, two C-bricks, 8 CPUs | none |
| `origin3400` | Origin 3400, four C-bricks, 16 CPUs | none |
| `origin3900` | Origin 3900, one Cx-brick, 16 CPUs | none |
| `onyx3000-vpro` | Onyx 3000, two C-bricks, 8 CPUs | VPro V12 |
| `onyx3400-infinite-reality` | Onyx 3400, four C-bricks, 16 CPUs | InfiniteReality3 |
| `octane-impact` | Octane | SI |
| `octane2-impact` | Octane2 | SI |
| `octane2-vpro` | Octane2 | VPro V12 |
| `onyx2-infinite-reality` | Onyx2 deskside, 4 CPUs | InfiniteReality2 |
| `onyx2-rack-infinite-reality` | Onyx2 rack, 1 CPU | InfiniteReality3 |
| `fuel-1` | Fuel | VPro V12 |
| `o2` | O2 | onboard |
| `onyx350` | Onyx 350, 4 CPUs | VPro V12 |
| `tezro` | Tezro tower, 4 CPUs | VPro V12 |

## Create a machine

```sh
origami create my-octane --preset octane2-vpro
```

This makes a directory called `my-octane` holding the machine's
[two files](#a-machines-two-files), `machine.toml` and `host.toml`, and its
flash and NVRAM. The first `create` for a preset downloads its
PROM over HTTPS and checks its size and SHA-256. Verified PROMs are cached
in your user cache directory, so later creates work offline. To use your
own PROM file instead:

```sh
origami create my-octane --preset octane2-vpro --prom prom.img
```

Presets with a BaseIO or GIGAchannel board, such as the Origin 2000 and
Onyx2, also need an IO PROM. `--io-prom FILE` supplies a local one.

A preset is a starting point. To choose the machine yourself, name the SGI
product instead:

```sh
origami create my-o200 --product origin200
origami create my-dual --product origin200 --processors 2,2 --memory 512
origami create my-big --product origin3800 --nodes 32 --processors 4
origami create my-fuel --product fuel --graphics v10
```

`--processors` gives the processors on each node board, or on every one of
`--nodes` boards, which have the usual number without it. To choose the enclosures and cables too, see
[Modules](#modules). What you leave out is the usual one for the product. A choice that does not exist is
refused with the list of those that do, so `--product list` or any other wrong
name shows the products and what each needs. QEMU makes the machine if it can, and iris if not.
`--engine` picks one.

Common options:

- `--memory-per-node MiB`, or `--memory`, sets memory per node. A size the machine does not
  take is refused with the list of sizes it does. Origin 200 presets start
  with 256 MiB.
- `--processor ID` picks a processor module where the machine has a choice,
  such as `r12000-270mhz-4mb` on an Origin 200 or `r14000-600mhz-8mb` on an
  Origin 3200. `origami presets PRESET` lists them.
- `--set NAME=VALUE` gives a machine input the preset takes, such as
  `--set prid=0xe24` or `--set chassis-eeprom.0=chassis.bin`. A list takes a
  slot after a dot, and a slot below the one named that is not given is left
  empty. `origami presets PRESET` lists each input with its kind of value, its
  slots and its default. QEMU checks the value itself. The machine's address
  and serial have their own options and are not inputs.
- `--graphics`, `--graphics-slot`, `--graphics-pipes` and
  `--graphics-setting` change the graphics. See [Graphics](#graphics).
- `--mac 08:00:69:12:34:56` sets the machine's Ethernet address. Without it,
  `create` derives one from the emu-id. `origami net set --mac` changes it on a
  stopped machine. If you put in an NVRAM image that holds another address, the
  start fails and names the command that sets that one.
- `--emu-id N` sets the machine's emu-id, 1 to 2999. Without it, `create` takes
  the lowest number that no machine beside the new one holds. 3000 to 4095 are
  reserved for harness and CI machines. QEMU builds the guest's system serial,
  host id and Ethernet address from it: emu-id 42 gives the address
  `08:00:69:e1:02:a0`, and a host id of `69e102a0` on an Octane, Octane2,
  Origin 200 or Fuel, which read it from the address. The emu-id is recorded in
  `machine.toml`, so a copied machine directory keeps it. `run` starts a
  machine whose emu-id a running machine beside it holds, but warns: the two
  guests have the same host id and Ethernet address, which clash on a network
  they share, so a copy wants its own `emu-id` in `[identity]`. `origami config upgrade` gives an older
  machine an emu-id and keeps its MAC.

```sh
origami create my-o200 --preset origin200-2 --processor r12000-270mhz-4mb
origami create my-onyx2 --preset onyx2-infinite-reality --graphics-setting rm-count=1
```

### Add a disk

The quickest way to IRIX is a ready-made disk. The list at
<https://origami-dist.irix.fans/disks/index.json> gives each disk's `url`,
`sha256` and the `machines` it boots:

```sh
curl -O https://origami-dist.irix.fans/irix/6.5.30/ip30-uber-961102a8.chd
origami drive attach -m my-octane ip30-uber-961102a8.chd --type disk --target 1
```

To [install IRIX](#install-irix) yourself, give the machine an empty system
disk instead, size in MiB:

```sh
origami drive create -m my-octane 4096
```

Or attach a copy of an existing IRIX disk as the system disk. Use a disk
prepared for the same kind of machine. The guest writes to it, so keep the
original safe.

An Origin 3000 disk installed on one Origin 3000 preset boots on the others.
A new machine stops at the PROM menu. Choose Start System there, or let
`origami guest boot -m DIR --to shell` answer it. After that first run, stop the
machine and run `origami config nvram -m DIR set AutoLoad=Yes` to start the disk
without a keypress.

```sh
origami drive attach -m my-octane /path/to/copied-guest-disk.qcow2 --type disk --target 1
```

On a machine with a second SCSI bus, `--target 1:4` is target 4 on `scsi.1`.

CD-ROM and tape images attach the same way. A tape image is a SIMH `.tap` file
(an empty file is a blank tape); a plain `.tar` is refused. `drive detach`
removes the attachment and leaves the image file in place.

```sh
origami drive attach -m my-octane /path/to/irix-install.iso --type cdrom --target 4
origami drive attach -m my-octane /path/to/tape.image --type tape --target 5
origami drive detach -m my-octane cdrom4
```

A disk can also be a MAME CHD image (`.chd`, as `chdman` writes for a hard
disk), compressed or not. Attach it as a disk only. CD-ROM and tape CHDs are
refused:

```sh
origami drive attach -m my-octane /path/to/irix.chd --type disk --target 1
```

A compressed CHD is never written. The guest's writes go to `irix.chd.diff.chd`
beside it, and a diff that is already there is attached again at the next
start. When the machine stops cleanly the diff is folded back into the image,
recompressed, and the diff is deleted. An uncompressed CHD is written in place.

`--overlay` leaves the image as it is (it works on `.chd`, `.qcow2`, and raw
disk images). The guest's writes go to a qcow2 file in `state/overlays/` in the
machine directory and are never folded back, so the image may be read-only and
several machines may share it. The first start reads the whole image to record
its checksum, which takes a while for a large one. Afterwards the machine
refuses to start if the image's contents have changed; if only its timestamps or
device number have, it reads it all again to check. On Windows, `--overlay` on a CHD
instead keeps the `.diff.chd`.

A machine on iris never folds the diff back, because that recompresses the whole
image. It keeps the guest's writes in `.diff.chd` and attaches it again at the
next start, so copy both files together.

The built-in iris engine keeps `--overlay` writes in the machine directory too,
with the same check: for a CHD in `state/iris-overlays/`, and for a raw image in
`state/disks/`. It also refuses to start when the writes in `state/disks/` belong
to another image, or have no record of their image. The writes stay where they
are. On Windows it still writes beside the image, in a `.diff.chd` or
`.overlay` file.

A separate iris program (`--iris`) records the image too, so either engine
continues from the other's raw-image writes. CHD writes are not shared: each
refuses a start that would leave out the other's. An iris whose `--help`
does not list `--ci-keep-overlays` discards raw-image writes in its `--ci` mode,
so a run that keeps or reads them goes without it, and has no screenshot or media
change.

Older versions kept the `--overlay` writes of a CHD in `irix.chd.diff.chd`. A
machine that finds that file beside the image keeps using it, and iris does the
same with a raw image's `.overlay`. Such a file needs write access to the image's
folder and serves one machine at a time.

The fold recompresses the whole image and needs room for a second copy of it,
so it takes minutes for a multi-gigabyte disk. `origami stop` waits for it and
prints a note while it does. Let it finish: killing QEMU, or pulling the
power, during the fold leaves the diff for the next start to attach, and a
fold that was cut short is finished at the next start. Do not stop the machine
a different way when you want the changes in the image.

> **Never use one CHD with iris and origami at the same time.** Each folds the
> diff into the image when it exits and then deletes it, and neither sees the
> other's locks. Stop one before starting the other, and keep the image and its
> `.diff.chd` together. They share file names and the same MAME code, but
> running one against the other's diff has not been tested.

Each engine keeps the writes of an `--overlay` disk in a form the other does not
read, so a machine with one cannot change engine. `drive fold` writes the image
and those writes to a new raw image in the machine's `drives` folder, which both
read, and the machine uses that from then on:

```sh
origami drive fold -m my-origin disk1
```

Windows cannot do this for an `--overlay` disk that QEMU wrote to, and refuses.

It does not change the image the disk had, so a shared one stays as it was. A
copy takes minutes for a large disk and needs room for all the disk holds. If it
is cut short, run it again. In the app, the button is beside the engine in the
machine's settings, and a copy you cancel changes no disk.

Stop the machine before changing its drives.

## Run it

```sh
origami run -m my-octane
```

A foreground run uses your terminal as the serial console and opens a
window for any graphics. On a host with no desktop, pick one of the other
display choices:

```sh
origami run -m my-octane --display vnc --vnc-port 5991
origami run -m my-octane --display none
```

A machine with several heads, such as an Onyx 3400 with more than one pipe,
shows each head on its own: a window for each head, or with `--display vnc` a
VNC server for each, on consecutive ports from `--vnc-port`. `run` prints which
head is on which port. A head's window opens once the guest starts its video,
on top of the first one under some window managers: drag it aside.

A detached run returns to the shell and keeps the machine going (it defaults
to `--display shm` when the machine has graphics):

```sh
origami run -m my-octane -d --display none
origami ps
origami info -m my-octane
origami console -m my-octane
origami logs -m my-octane -s serial -n 50
origami pause -m my-octane
origami resume -m my-octane
origami stop -m my-octane
```

`stop` does not halt the guest system, so files IRIX has written but not yet
synced can be lost. `origami stop --halt -m my-octane` halts it first: it logs
in as root on the serial console, runs `halt -p` and returns 0 once the guest
has powered the machine off. It works on QEMU and iris machines whose IRIX
offers a login on the serial console, with or without graphics. If it cannot
(no IRIX shell there, root needs a password, or no power-off within
`--timeout-ms`, 300000 by default), it exits non-zero and
leaves the machine running; halt the guest on its console, or run plain `stop`.

`console` attaches to the detached run's serial console, and `stop` asks
QEMU to quit and returns once it has exited, which can take minutes while a
CHD disk folds its changes back into the image. Both need a detached run.
`origami reset -m my-octane` resets the running guest as its reset button would.
`origami stop -f -m my-octane` kills QEMU instead, for one that does not
answer a quit: the guest gets no chance to sync its disks and a CHD disk's
changes stay in its `.diff.chd` unfolded. A machine accepts one serial console
connection at a time, so `console` fails while the desktop app has it open.
On Linux `info` reports `saving disks, QEMU pid N has not exited` during a
fold, and running `stop` again keeps waiting for the same exit. Every run
appends the serial output to `my-octane/logs/serial.log`. A machine runs only
once at a time unless you pass `--ephemeral`, which runs against disposable overlays outside the machine
directory (on Linux in `~/.cache/origami/ephemeral/`; see
[automation](automation.md)).

The next `origami` command clears what a crashed `--ephemeral` run left behind, but only
on the computer it ran on. If computers share your home folder, give each its own host
name, and give a container a fixed one. When one of them is gone for good, delete its folders in
`~/.cache/origami/ephemeral/` yourself; the `ephemeral.lock` in each names its computer.

A disposable run starts from the disks as the machine would boot them now,
with the changes kept in `state/overlays/` or a `.diff.chd`, and discards what
it writes. It reads those files, so it is refused while the machine is running,
and the machine cannot start until the disposable run has stopped. Several
disposable runs can run at once.

With the built-in iris engine a disposable run copies the saved changes when it
starts, and nothing stops you from starting the machine meanwhile: do not, if it
writes to an image in place. Windows refuses a disposable run with this engine.

On a cold start an installed guest boots straight to IRIX. Press Esc while
the PROM prints "Starting up the system" to stop at its System Maintenance
Menu instead.

`origami config validate -m my-octane` checks the configuration without
starting it. `origami config show -m my-octane` prints it.
`origami info --command -m my-octane` prints the QEMU command a run would use.
`origami clone SRC DST` makes a standalone copy.

## The O2

```sh
origami create my-o2 --preset o2
```

The O2 is an IP32 machine: one R10000 at 195 MHz, 1 GiB of memory and CRIME
graphics, which every O2 has, so there is no `--graphics`. `create` downloads
its PROM, strips the update header from the published image and pads it with
0xFF to the board's 512 KiB flash. `origami presets o2` lists the processors for
`--processor`, and the board inputs `--set` changes.

QEMU and iris both build an O2 with the `r12000-400mhz-2mb` processor, and no
other. For an O2 that can move between them, name it when you create the machine,
or fit it later:

```sh
origami config set -m my-o2 --processor r12000-400mhz-2mb
```

The drives sit on the first onboard SCSI controller, which QEMU calls
`aic0.0`, so `drive attach --type disk --target 1` works as on the other
machines. A run counts instructions (`-icount shift=3`, with the virtual-time
clock). With a QEMU whose machine list asks for it, the count is paced to the host
clock (`align=on,sleep=on`), so IRIX keeps the right time; an older QEMU runs it
unpaced and the guest clock runs fast. The O2 takes one to two minutes to reach
the IRIX login.
`run --icount off` does not count and turns on `timer-cpu-time`, unless you set it;
`info --command` takes `--icount` too.

A new O2's PROM talks on the graphics head, not the serial line, and
`origami config nvram` does not know the O2's NVRAM yet. Run with `--display vnc` or
`--display local` to see the PROM menu and the console, and set the PROM's
`console` variable to `d` at its Command Monitor to move the console to
serial line A.

## The Indigo and the Magnum

```sh
origami create my-indigo --product indigo --prom ip20prom.bin
origami create my-r3000 --product indigo --processor r3000a-33-0m --prom ip12prom.bin
origami create my-magnum --product magnum --prom ntprom.raw
```

Origami does not download these PROMs, so `create` needs `--prom`.
QEMU reads it at every start. Origami keeps a copy in the machine's `state`
directory, records its SHA-256 in `machine.toml`, and `origami config validate`
refuses a copy that has changed. `origami config upgrade --prom FILE` puts back
one that is lost.

An Indigo gets Entry graphics (LG1), the only board known to work as far as the IRIX
login. `--graphics` takes others: with XS24 the picture in Origami's window freezes
once X starts, and a disk installed for Entry shows a black screen.

Its NVRAM keeps the Ethernet address it first started with, and QEMU refuses to start it
with another. The MIPS Magnum R4000 runs Windows NT, and its display is on the
board. It needs `qemu-system-mips64el` beside `qemu-system-mips64`. QEMU
sgi-origami 11.1.90-19 comes without it, and `create` then says so.

## Install IRIX

Origami installs IRIX 6.5.30 over a private network from Instigator, a
server bundled in the archive. The media download from a public archive as
needed. You drive the PROM, disk formatter and installer yourself, on the
machine's console.

The Origin 3000 presets install the same way over their serial console.
`onyx3000-vpro` and `onyx3400-infinite-reality` start their PROM on serial.
To install on the graphics console, run `origami config nvram -m DIR set console=g`
first. The steps use an Octane2 with VPro graphics, whose PROM and installer
run in the machine's window. `origin200-rad4` has no PROM console on its RAD4
card, so it installs over the serial console and uses RAD4 once X starts.
Type the same commands in this terminal instead of the window. On a serial
console, PROM menu numbers need Enter.

### 1. Prepare

Start from a stopped machine with an empty system disk:

```sh
origami create my-octane --preset octane2-vpro
origami drive create -m my-octane 4096
origami install init -m my-octane
origami install check -m my-octane
```

`install init` writes the media list to `my-octane/install/media.toml` and
switches the machine to the private installation network. `install check`
opens no network ports. It assembles local media in full and sends each
remote URL one HEAD request, reporting every URL that does not answer.
`install check --full` also reads the remote media, as `install serve` does
at start.

- `--profile standard`, the default, installs all ten IRIX 6.5.30 discs.
  `--profile minimal` installs the six overlay, foundation and NFS discs.
- `--release 6.5.22` installs IRIX 6.5.22 instead, standard profile only. Use
  `6.5.22` where this guide says `6.5.30`, in paths and `--media-root`.
- `--release 6.2` and `--release 5.3` install on the Indy, Indigo and Indigo2,
  standard profile only, with no add-ons. An Indigo with an R3000 takes 5.3 alone.
  They differ from 6.5 at the steps below.
- `--media-root DIR` reads local discs from `DIR/6.5.30/` and
  `DIR/6.5-base/`, named `.image`.

### 2. Add optional packages

Add-ons install after IRIX. Stop the machine before changing them.

```sh
origami install addon -m my-octane --name mipspro
origami install addon -m my-octane --name tablet --source /path/to/tablet.tardist --install PRODUCT.SUBSYSTEM
```

`mipspro` is the MIPSpro 7.4.4 compiler update from the public archive,
for the standard profile. `--source` takes a local SGI image, extracted
tree, `.tar`, `.tar.gz`, `.tgz`, `.tardist` or `.tardist.gz`, or an HTTPS
URL. Repeat `--install` for each package selection.

### 3. Serve and boot

```sh
origami install serve -m my-octane   # leave running in its own terminal
origami run -m my-octane             # second terminal
```

`install serve` logs to `server.log` in `my-octane/install/instigator-*/`.
The server is `10.98.0.2`. It gives the machine `10.98.0.65` by bootp.

A new Octane2 tries to boot the blank disk and stops at `Unable to boot.
press any key to continue:`. Press a key for the System Maintenance Menu.
The graphical menu shows no numbers, but the number keys work.

![The graphical System Maintenance Menu](images/install-prom-menu.png)

### 4. Label the disk

Press `5` for the Command Monitor, then start the disk formatter:

```text
boot -f bootp():/6.5.30/stand/fx.64
```

Press Enter at each of `fx`'s four prompts: extended mode, device name,
controller and drive. It builds a default label. Then type
`exit` and press Enter at `write out changes? (yes)`. This erases the disk.

### 5. Start the installer

At the menu, press `2` for **Install System Software**, then `1` for
**Remote Directory**. Enter the host `10.98.0.2` and the directory
`/6.5.30/dist`, then press Enter to activate **Install**.

![The Remote Directory install dialog](images/install-remote-directory.png)

The miniroot loads and asks:

- make a new file system: `yes`, then `y`
- block size: `4096`
- hostname and address `10.98.0.65`, then netmask `255.255.255.0` if it asks

These apply to the miniroot only. The installed system takes its address
from DHCP. The miniroot stops at `Inst>`.

### 6. Install the packages

```text
Inst> admin source 10.98.0.2:/irix.cmds
```

![The Inst prompt after admin source](images/install-inst-admin-source.png)

The release notes scroll for a while. At the numbered menu ending in
`Install software from:`, type `done`. The script then selects the
packages, including every configured add-on, and runs `go`. Wait for:

```text
instigator: post-install commands finished
```

Then type `quit`. Relinking the kernel takes a few minutes. At
`Restart? { (y)es, (n)o, (sh)ell, (h)elp }:` answer `y`.

If `inst` reports a conflict or a failed command, the line above never
appears. Read the output and resolve it at `Inst>`.

The first boot reaches the graphical login. `root` has no password. The 4Dwm
window manager gives keyboard focus to the window under the pointer.

![The first desktop after login](images/install-first-desktop.png)

> **Automated install (serial console only).** `install apply` types step
> 6 for you. Start the machine with a detached run, do steps 4 and 5
> through `origami console`, disconnect at `Inst>`, then run
> `origami install apply -m my-octane` from another terminal. It stops and
> leaves the guest running on a conflict or failed command.
>
> ```sh
> origami run -m my-octane --display none -d
> origami console -m my-octane
> ```

### IRIX 5.3 and 6.2

On an Indy, Indigo or Indigo2 the steps differ from the ones above:

- The formatter is `boot -f bootp():/5.3/stand/fx.ARCS` (`/6.2/` for 6.2), and
  Remote Directory is menu entry `2`.
- On an Indigo with an R3000 the formatter is
  `boot -f bootp():/5.3/stand/fx.IP12 --x`, which does not ask for extended mode, and
  menu entry `2` asks for a CD. Type `n` for a remote tape, then
  `10.98.0.2:/5.3/dist`.
- For IRIX 5.3, type `/r/ro` at `fx>`, answer `y`, then `/l/sy`, then `/exi`. That
  makes one partition. The default label cuts a separate `/usr`, and the miniroot then
  asks about two file systems. For IRIX 6.2, type `/l/sy`, then `/exi`.
- At the miniroot's file system question answer `yes` and `y`. IRIX 6.2 then
  asks `efs/xfs` (answer `xfs`) and the block size (`4096`), and asks for the
  hostname and address. It pages a startup-script notice: press the space bar
  to the question and answer `2` to skip it.
- `Inst>` has no `admin source`. Type `from 10.98.0.2:/5.3/dist` (`/6.2/dist`),
  `install default` and `go`. IRIX 5.3 asks for a hostname at `from`. IRIX 6.2
  asks the startup-script question again. Wait for `Installations and removals
  were successful.`, then `quit` and `y`. `install apply` types all of this.
- The first boot reaches a serial or graphics login as `root`, with no password.

These steps have installed both releases on an Indy. On an Indigo, IRIX 5.3 over the
network has been followed as far as the list of packages, and IRIX 6.2 not at all.

### 7. After installation

Shut IRIX down as root with `halt -p`, then stop the machine: close
its window, press Ctrl-C in a foreground run, or run `origami stop -m
my-octane`. Switch it back to QEMU's user networking and start it again:

```sh
origami net set -m my-octane --mode user
origami run -m my-octane
```

The guest gets its address, route and DNS server from QEMU by DHCP and
takes its hostname from the machine directory's name when that is valid.
It boots straight to IRIX on every start. To make the PROM wait at its
menu, run `nvram AutoLoad No` as root, or use `origami config nvram` below.

A RAD4 guest boots to PsiTech's unbuffered X server. As root,
`chkconfig rad4X_buffered_server on` selects the buffered server, and
`chkconfig rad4X_usekm_devs on` selects a RAD4-KM keyboard and mouse.

## Networking

A machine starts with QEMU's user networking: the guest can reach out, and
nothing reaches in unless you forward a port. Stop the machine before
changing its network or forwards.

Every network Origami gives a guest is `10.98.0.0/24`. The host and DHCP
server are `10.98.0.2` and the guest is `10.98.0.65`. User networking adds
a DNS server at `10.98.0.3`. A guest moved between modes keeps its address.

iris without shared folders uses the same network with other addresses: its host
is `.1`, and it offers the guest `.2`. So a machine that changes engine keeps its
network but can get a different address. If its guest has a fixed gateway, change
that in the guest too. A guest with `.2` as its fixed address needs another one
under QEMU, where the host has `.2`.

To use another private /24, such as when `10.98.0.0/24` clashes with a VPN,
run `origami net set -m my-octane --mode user --subnet 10.42.0.0/24`. The
host, DNS server, share stack and guest take `.2`, `.3`, `.4` and `.65` of
it, in user and private modes and in installs, and a later `net set`
keeps it. A guest that booted on the old subnet keeps its old address until
you run `rm /var/adm/proclaim.lease_info* /etc/resolv.conf` as root in IRIX,
once, and restart it. Leave `resolv.conf` behind and the old DNS server in it
can stop IRIX's name service starting, so lookups fail until the next restart.

### Forward a port

```sh
origami net forward add -m my-octane ssh 2222:22/tcp
origami net forward rm -m my-octane ssh
```

Forwards listen on the host's loopback address only and reach the guest at
`10.98.0.65`. They work in user mode, and are kept but inactive in the
other modes.

### Share a host folder

```sh
origami share add -m my-octane src ~/code
origami run -m my-octane
```

`share add` prints the commands to run as root in IRIX, once the guest is up
with `nfs.sw.nfs` installed:

```sh
mkdir -p /mnt/src
mount 10.98.0.4:/src /mnt/src
```

Guest files are owned by root and land on the host as you. Remove a share
with `origami share rm -m my-octane src`. Shares work in user, private,
tap and vmnet modes. On tap and vmnet, add `--share-address ADDRESS/PREFIX`
to `net set`: a free address on that network. User and private networks
serve shares at `10.98.0.4`, and a private network at `10.98.0.2` as well.

A private network with no `--endpoint`, or none listening, is hosted by
`run` itself: the guest gets `10.98.0.65` by DHCP, and the network has no
route out.

To put two machines on one network, give both the same endpoint, an absolute
Unix socket path or `tcp:127.0.0.1:PORT`, and start one after the other:

```sh
origami net set -m first --mode private --endpoint /home/me/lab.sock
origami net set -m second --mode private --endpoint /home/me/lab.sock
```

The machine started first hosts the network. It gets `10.98.0.65` by DHCP and
later ones `.66`, `.67` and so on, up to eight machines, and any shares are the
first machine's. Each machine needs its own MAC. A guest configured with a
fixed address keeps it, so two copies of one installed disk may need their
addresses changed in IRIX. The network lives as long as the machine hosting
it: if that one stops, the others keep running without a network until it is
started again. It then forgets which addresses it gave out, so restart the
others too before adding another machine.

### Join a real network

To put the guest on your LAN, connect it to a host network device. The
guest then gets its own address from that network's DHCP server or by
hand.
Origami needs no administrator rights, but the host device must be created
once, as an administrator, beforehand.

```sh
origami net set -m my-octane --mode tap --interface tap0                    # Linux
origami net set -m my-octane --mode tap --interface "OpenVPN TAP-Windows6"  # Windows
origami net set -m my-octane --mode vmnet --endpoint /opt/homebrew/var/run/socket_vmnet  # macOS
```

- **Linux:** create a tap device owned by your user and add it to a bridge
  that holds the host's Ethernet interface:
  `sudo ip tuntap add dev tap0 mode tap user $USER` then
  `sudo ip link set tap0 master br0 up`. How to set up `br0` depends on
  your distribution's network manager. See the
  [QEMU networking documentation](https://wiki.qemu.org/Documentation/Networking#Tap).
  Each running machine needs its own tap device.
- **Windows:** install a TAP-Windows6 adapter, from OpenVPN or
  [tap-windows6](https://github.com/OpenVPN/tap-windows6), as an
  administrator. `--interface` is the adapter's name in Network
  Connections. Use Bridge Connections there to join it to the LAN. To run
  without administrator rights, set the adapter's Non-Admin Access property
  to Allowed.
- **macOS:** install and start
  [socket_vmnet](https://github.com/lima-vm/socket_vmnet):
  `brew install socket_vmnet && sudo brew services start socket_vmnet`.
  `--endpoint` is its socket. The default socket gives a shared NAT subnet.
  socket_vmnet's bridged mode gives a socket such as
  `socket_vmnet.bridged.en0` that joins the LAN. `run` refuses to start if
  nothing answers on the socket.

Tap mode is not available on macOS, and vmnet mode is macOS only. If QEMU
cannot open the device, `run` shows QEMU's message and a hint.

A guest that has already run on another network, including the installation
network, keeps that network's address and DHCP lease. On a new network its
DHCP client loops on the server's offers and the guest stays at the old
address. As root in IRIX, run `rm /var/adm/proclaim.lease_info* /etc/resolv.conf`
once, shut down and start it again. It then takes an address from the new
network's DHCP server.

### Use an NFS server on your network

On a tap or vmnet network the guest mounts a LAN server directly:
`mount server:/export /mnt/x`. In user mode the guest reaches LAN hosts
through NAT. Ping, portmap and NFS version 3 work, but NAT sends from an
unprivileged source port, and a server that insists on a reserved one
refuses the mount with `Permission denied`. unfs3 does by default, and
Linux's kernel server does for exports without `insecure`. Allow
unprivileged ports on the export or use tap mode.

`--mode none` disconnects the machine.

## Graphics

Each preset comes with its graphics, and `create` can choose others.
`origami presets PRESET` lists what each machine takes, which settings a board
leaves open, and what QEMU only approximates.

- `--graphics PRODUCT` picks a board, such as `si`, `esi`, `v12`, `ir2`,
  `ir3` or `rad4`, or `none` for no graphics.
- `--graphics-slot SLOT` puts it in another slot, such as `io5` on an
  Origin 2000 or `widget-9` on an Octane.
- `--graphics-pipes N` fits N pipes of that board, one per slot, such as 4 on
  `onyx3400-infinite-reality` (1 to 4) or 2 on `onyx2-rack-infinite-reality`
  (1 to 2). The Onyx2's second pipe needs a second node, which `create` adds.
- `--graphics-setting NAME=VALUE`, repeatable, changes one board setting,
  such as `rm-count=1` or `display=dg5-2` for InfiniteReality.

```sh
origami create my-octane --preset octane-impact --graphics esi --graphics-slot widget-9
origami create my-onyx2 --preset onyx2-infinite-reality --graphics ir2 \
  --graphics-setting geometry=ge14-2 --graphics-setting display=dg5-2
```

### Pipes and heads

Every pipe is its own X screen (`:0.0`, `:0.1` and so on) with its own
console, and a pipe with a DG5-2 display generator has two heads. The Onyx 3400
starts with one head per pipe at 1280x1024. To join the two heads of pipe 0
into one 2560x1024 desktop, log in to X, not just the greeter, and run as
root with that session's X display:

```sh
DISPLAY=:0 /usr/gfx/ircombine -destination eeprom -source file \
  /usr/gfx/ucode/KONA/dg4/cmb/2@1280x1024_60.cmb
```

The combination is stored in the pipe's flash, and the next start comes up
2560 wide across heads 0 and 1 of that pipe. Each pipe's flash is the state
file `SLOT-kona-flash.raw` of the machine.

A refused choice prints the reason, such as four raster managers on an
Onyx2 deskside or a V12 in an Octane. Onyx2 and Fuel always have graphics.
The Origin 200 and Origin 2000 are headless unless you choose a board. The
Origin 300, 3200, 3400, 3800 and 3900 offer no graphics unless you give them a
V-brick ([Modules](#modules)).

Graphics are fixed once the machine exists. To try other graphics, create a
new machine and attach the old machine's disk.

### Which serial line is the console

`origami console` and a foreground run use the machine's console serial
line. That is the system controller, called `l1`, on a Fuel, Tezro,
Onyx4, Altix and every Origin or Onyx 300, 350 and 3000, and the first serial port
on the others. On a machine with graphics, the PROM and IRIX may use the
graphics head as the console instead, and the serial line stays quiet.

An Altix 3000's `l1` starts in the controller's command mode and prints nothing until
it gets Ctrl-D. Origami sends that at each start and guest reset, unless `[[port]]`
connects `l1` to a socket of yours: then you have to send it.

A Fuel whose PROM has `console=d` set talks on IOC3 port A. Choose the line
while the machine is stopped:

```sh
origami config set -m my-fuel --console ioc3_a
origami config set -m my-fuel --console default
```

The second form returns to the default. An unknown name lists the lines the
machine has.

Fuel, Origin 300, Origin 3000 and Onyx 3000 also have IOC3 ports A and B
(`ioc3_a`, `ioc3_b`) beside the L1. In a detached run, read one with
`origami serial read -m DIR --line ioc3_a`, or give it a socket with
`origami port bind -m DIR ioc3_a PATH` while the machine is stopped.

## A machine's two files

`machine.toml` says what the machine is: its product, processors, memory,
graphics, drives, addresses and serial numbers. It names nothing on your
computer and no engine, so you can give it to someone else. `host.toml` says how
the machine runs here: where its disk images are, its network, shared folders and
ports, the engine it runs on and each engine's own options. A `machine.toml` that
arrives without a `host.toml` opens with the default network. Attach its disks
with `origami drive attach`. A copied `machine.toml` keeps the MAC address,
emu-id and serial number of the original, so give the copy its own before you
run the two side by side.

`[[board]]` entries in `machine.toml` put an option board in a slot. In a machine
that lists its modules, or has several, a slot has its module's location first:
`2/io5`. The board stays with that module when others come and go. Boards need a
QEMU that describes its slots. sgi-origami 11.1.90-19 does not, so Origami
refuses the board with it.

`[[peripheral]]` entries in `machine.toml` say what is plugged into a serial line:

```toml
[[peripheral]]
line = "ioc3_b"
devices = ["wacom", "discreet-dongle"]

[peripheral.wacom]
margin_percent = 5
```

The devices are `wacom`, `discreet-dongle` and `sony-deck`. Only the tablet and the
dongle share a line. The line cannot be the console or one that `[[port]]` connects.

Each device has its options in a table of its own. `margin_percent`, 0 to 49, is how
much of the tablet is left out along each edge. `[peripheral.sony-deck]` takes `model`,
`standard` (`ntsc` or `pal`), `drop_frame`, `start_timecode`, `tape_minutes` and
`preroll_seconds`.

The dongle's number stays in a file outside the machine's folder, and `host.toml`
names it. `origami clone` keeps the path and an export leaves it out. Neither copies
the file.

```toml
[[peripheral]]
line = "ioc3_b"
number_file = "/home/me/dongle-number"
```

Neither engine runs these devices yet. The machine opens and can be changed, but
`origami config validate` and `origami run` refuse it and name the line.

## Choosing the engine

A machine runs on QEMU or on iris, a second, experimental emulator. `origami
info` says which engine the machine is on, what each one would leave out or
replace, and why one cannot run it. Its `shipped` line says whether SGI sold the
machine as it is.

Stop the machine to move it:

```sh
origami config set -m my-fuel --engine iris
origami run -m my-fuel --engine qemu
```

`run --engine` also remembers the engine once the machine has started. The
machine keeps its disks, flash and NVRAM. An input that only one engine takes
stays with that engine, and is back when the machine is. A processor or board the
engine cannot build stops the move, and the message names the processors both have.

`machine.toml` can record a part's number or revision, for a machine copied from
real hardware. No engine can promise that exact part, so the machine does not
start until you accept the engine's own in its place:

```sh
origami run -m my-fuel --stand-in processor/0
```

Each start asks again. If that engine is not the one the machine is on, the machine
moves to it once it has started, and stays there.

## Modules

An Origin or Onyx is made of modules: bricks in a rack, or enclosures joined by
cables. A preset or a product with `--processors` gives the machine SGI sold at
that size. You can also say which modules it has, each at its location, with the
processors on each of its node boards:

```sh
origami create my-o3400 --product origin3400 \
  --module 001c10=c-brick:4 --module 001c04=c-brick:2 \
  --module 001i14=i-brick --module 001r19=r-brick
```

A location is what IRIX prints: the rack, a letter for the kind of brick, and
the height in the rack. An Origin 2000 module has a number instead.
`--module 001c07=c-brick:4,partition=2` puts a brick in partition 2. Each partition
starts by itself, and the system controller of its first brick is a serial line of
the machine: `origami console -m my-o3400 -l 001c07/l1`. The modules are cabled
the way SGI did unless you give every cable with `--cable`, such as
`--cable 001c04/link,001r19/2`. QEMU says which module, port or cable is wrong.

`origami config modules -m my-o3400` lists the modules and cables in the words
the options take. It also changes them while the machine is stopped:

```sh
origami config modules -m my-o3400 --module 001i11=i-brick
origami config modules -m my-o3400 --move 001i11=001i17
origami config modules -m my-o3400 --remove 001i17
```

`--no-cable` takes out one cable, `--standard-cables` puts back the usual ones.
Once you change a machine's modules, `machine.toml` lists them, and the files in
`state/` have each module's location in their names. Each module's flash and NVRAM
go with it. Those of a module you take out stay in `state/` and are used again when
it comes back. To swap two modules, move one to a free location first. A change
that would leave a drive, a graphics pipe or a board in another module is refused.
In the app the same is under Modules in the machine's settings.

QEMU sgi-origami 11.1.90-19 and older build only the machines SGI sold, so they
refuse a change of modules.

## Upgrading a machine

A machine from Origami 0.3 or older must be upgraded once before other
commands accept it, and so must a newer one whose files in `state/` have other
names now, or which recorded a node board. The rest open as they are. Stop
the machine, then run the new release's CLI:

```sh
origami config upgrade -m my-octane
```

The upgrade keeps flash, NVRAM, drives, network settings and the MAC. A
machine that needs its PROMs to build a new state file downloads them as
`create` does, or takes local copies with `--prom FILE` and `--io-prom FILE`.
It also adds the pipe flash file (`SLOT-kona-flash.raw`) that machines made
before 0.5.1 lack, and says which. A machine that named a topology, such as
`tezro-ip53`, names its product and processor instead, and one put together in
a way SGI did not usually sell, such as an Origin 300 with a PCI expansion
module, lists its modules. Its files under `state/` are then named by module. An
Origin 3900 with 12 or more Cx-bricks has some node files renumbered: earlier
releases counted brick 10 before brick 2. A `machine.toml` from before `host.toml`
is split into the two, and the old file is kept beside them, as
`machine.toml.format5` or the number it had. After a renaming, an older release
cannot use that file. A
machine that has everything is left unchanged. A machine that
cannot be upgraded, such as an Onyx 4 host made by 0.5.1, whose IP53 board no
longer exists, is left untouched with the reason. Create a new machine and attach
the old disk.

## Working around a problem

`origami info --command -m DIR` prints the full QEMU command on one line, ready to
copy, edit and run. To append options instead, add them to `host.toml`:

```toml
[engines.qemu]
extra-args = ["-d", "guest_errors", "-D", "qemu.log"]
```

or pass them for one run with `--engine-arg`, also accepted by `info --command`:

```sh
origami run -m my-onyx --engine-arg=-d --engine-arg=guest_errors
```

They go after Origami's own options. `-name`, `-qmp`, `-serial` and the
console `-chardev` are refused.

## PROM environment

`origami config nvram` reads and changes the PROM's environment while the machine is
stopped. Boot the machine once first so the PROM writes its defaults.

```sh
origami config nvram -m my-octane          # list
origami config nvram -m my-octane get console
origami config nvram -m my-octane set console=d AutoLoad=Yes
```

`console` is `d` for serial or `g` for graphics. Octane and Octane2 keep their
boot settings (`OSLoader` and friends) in flash: set those at the Command
Monitor.

## Troubleshooting

Include the output of `origami --version` with any bug report.

### Black graphics console and a silent serial line

The PROM uses the graphics head as its console. To see where
it stops, create a machine from the same preset with `--graphics none`. Its
PROM talks on the serial console. Onyx2 and Fuel cannot run without
graphics.

To keep the graphics and use a serial console, set the PROM variable
`console` to `d`: `setenv console d` in the command monitor, or
`nvram console d` as root in IRIX. On a Fuel, then also run
`origami config set -m DIR --console ioc3_a`.

### QEMU cannot find `libpulse.so.0` on Linux

The archive uses the host's PulseAudio client library. Install it:
`libpulse0` on Debian and Ubuntu, `pulseaudio-libs` on Fedora, `libpulse`
on Arch.

### A state file is missing

Origami never rebuilds a missing flash or NVRAM file, because that would
discard what the guest saved. The one exception is a pipe flash
(`SLOT-kona-flash.raw`) from before 0.5.1: `origami config upgrade` adds it. Restore it from a backup, or create a new
machine and attach the old disk.

### Silent console after editing `processor`

The processor module is written into the boot flash at `create` and cannot
change afterwards, except on an O2. Create a new machine with `--processor` and attach the
disk.
