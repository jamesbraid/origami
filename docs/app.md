# The Origami app

[Back to the README](../README.md)

Origami has a desktop app for Linux, macOS (Apple silicon and Intel) and Windows,
and an [Android app](#android) for phones and tablets. It
keeps a library of machines, starts them, shows their screens and serial
consoles, and edits their settings. It runs the same machines as the
[`origami` command](usage.md) and uses the same machine directories, so you can
create a machine in one and run it from the other.

| Linux | macOS | Windows |
|---|---|---|
| ![Linux](images/app/linux-running.png) | ![macOS](images/app/macos-library.png) | ![Windows](images/app/windows-running.png) |

The walkthrough below shows the Linux app. macOS and Windows have the same
windows with their own look and shortcuts. Android has its own section at the end.

This guide follows one session: create a machine, pick an engine, start it,
use the console, pause it, take a screenshot, and look at Diagnostics, the CPU
panel, Settings, the Install IRIX assistant and About.

## Get the app

On Windows, run `origami-<version>-windows-x86_64-setup.exe` or
`origami-<version>-windows-arm64-setup.exe` from the
[release page](https://github.com/jamesbraid/origami/releases). It installs
for you alone under `%LocalAppData%\Programs\Origami` without asking for
administrator rights (the first page offers all users), adds Origami to the
Start menu and the `origami` command to PATH (untick the box to skip that),
and replaces an older install in place. Open a new terminal to use `origami`.
Uninstall it from Settings, Apps. Your machine library is never touched.

On Linux and macOS, or on Windows if you would rather not install, pick the
app archive for your computer from the same page:
`origami-<version>-linux-x86_64.tar.gz`, `origami-<version>-linux-arm64.tar.gz`,
`origami-<version>-macos-universal.zip` (one download for Apple silicon and
Intel Macs), `origami-<version>-windows-x86_64.zip` or
`origami-<version>-windows-arm64.zip`. The app archive includes
the `origami` command, so you do not need the `origami-cli-` archive beside
it. Extract it, keep the extracted files together, and start `bin/origami-gtk`
(Linux), `Origami.app` (macOS) or the executable in the `app` folder (Windows).
The first time a machine needs
firmware, the app downloads and checks it, as `origami create` does.
On Android, install `origami-<version>-android-arm64.apk` from the same page.
See [Android](#android).

Releases are signed: the Mac app is signed and notarized, and the Windows
installer, app and command are signed. The Android APK is signed with the release
key, SHA-256 `2C:35:B7:F6:C8:20:7B:B9:E7:C8:01:58:66:7D:64:9F:CE:54:85:19:23:D1:B4:64:C2:27:71:36:A8:CA:F6:73`.
`apksigner verify --print-certs` shows it in lowercase without colons, and an APK
signed by another key cannot update the installed app. A build from a fork or a
development build is not, and macOS Gatekeeper blocks it and Windows SmartScreen flags it.
On macOS, run `xattr -dr com.apple.quarantine Origami.app` once after
extracting. On Windows, choose More info, then Run anyway.

The library is a folder of machine directories. The app starts with:

| Platform | Library folder |
|---|---|
| Linux | `~/.local/share/origami/machines` |
| macOS | `~/Library/Application Support/Origami/Machines` |
| Windows | `%LocalAppData%\Origami\Machines` |

Machines you made with `origami create` appear once their directory is in that
folder. On Linux, `origami-gtk --library DIR` opens another folder. On macOS
and Windows use `--machines DIR` and `--library DIR` respectively.

## The window

![The Origami window with one stopped machine](images/app/linux-library.png)

The Machines list is on the left, one row per machine: its name over its model,
or over its state as a dot and a word when it is not stopped. Selecting a row
shows the machine on the right: its picture and a Start button, with cards
below for its Memory, its Model, the System on its disk when Origami recognises
one (such as IRIX 6.5.30), and its Nodes on a machine that has several. The
machine's name and state head the window, and the state is shown there and in
its row, and nowhere else. A click or an arrow key on a row selects it and
shows the machine at once. The machine you leave keeps running, with its
console and scrollback. Ctrl+Shift+1 to 9 (Cmd+1 to 9 on macOS) show the first
nine machines, and Ctrl+Shift+Page Down and Page Up (Ctrl+Tab and
Ctrl+Shift+Tab on macOS) step through the running ones. To see two machines at
once, use Open in new window in a row's right-click menu: the machine moves to
a window of its own with no library, the row keeps a window mark, and selecting
it in the library says so, with Show window and Bring back. Closing a machine
window with the machine running asks whether to keep it running, power it off
or cancel. There is one library window, and closing it quits. The app
remembers the selection and reopens the windows of machines still running.
The toolbar has Start or Power off, Pause, the pointer mode, the
Console, Settings and the main menu. The CPU button shows the
[CPU panel](#the-cpu-panel). A machine with no graphics opens straight to its
console, and every machine starts on it. See [The console](#the-console).

On macOS a row is the machine's name over its model, or over its state as a dot
and a word when it is not stopped. The title bar names the open machine with
its state under it, and its first toolbar button shows or hides the library
whether it is open or not. The toolbar's Start button becomes the Power off
menu once the machine is up (Pause or Resume, Reset and Force quit are in the
menu), the pointer is one Capture mouse toggle, and Close (Cmd+W) closes a machine or
Console window and is dimmed in the library window. A status bar under a
running machine shows the picture's size and the pointer. The library window
keeps its height while the machine is stopped, so the picture never changes
size when a machine starts. Help > Keyboard shortcuts lists every shortcut,
the keys that release the mouse first.

On Windows the title bar holds only the icon and name. The pane at the left
has a toggle at its top and New machine at its foot, and Delete… in a row's
menu (or the Delete key) sends a stopped machine to the Recycle Bin after
asking. The machine's name and state head the page, with a command bar:
Start, which becomes a Power off button with Pause, Reset and Force quit
beside it, then Console, Capture mouse and Settings. More has CPU load,
Diagnostics, Screenshot, Install IRIX, Keyboard shortcuts, Preferences and
About. A toast takes the place of the status bar for a few seconds, so the picture never changes size. Settings has nine pages for a machine built from modules, and eight for any other. While an install runs the pane shows its
steps instead of the machines. Drop a CD image on the page to change the CD,
or a disk image on the pane to start a new machine from it.

## Machines from an older Origami

A machine made by an older release says **Needs upgrade** in the library and
cannot start. Open it and choose Upgrade (on Linux, its card in the window
offers Upgrade, and a toast says when it is done). This is [`origami config upgrade`](usage.md#upgrading-a-machine):
flash, NVRAM, drives, network settings and the Ethernet address are kept, and
what the guest will notice at its next boot is listed when it is done. A
machine that needs firmware to be rebuilt downloads it. If that fails, the
message gives the `origami config upgrade` command that takes local firmware files.
If an upgrade fails, the reason is shown. The machine file stays as it was unless the upgrade had already rewritten it.
On macOS a failed upgrade that needs firmware offers Choose firmware files…, and a
successful one shows a brief toast naming the machine.

## Create a machine

Choose New machine (the `+` above the library, or Ctrl+N, Cmd+N on macOS).
The dialog asks for an engine, a model, a name and a disk. **Boot PROM** is there
for a model that needs a PROM file of yours, and **Advanced** has what most
machines leave alone.

![The Engine list open in the New machine dialog, offering QEMU (Origami) and Iris](images/app/linux-engine.png)

Engine is the emulator that runs the machine. QEMU runs every machine
Origami knows but the Indy, the Indigo2 and the Indigo2 with an R10000 (IP28),
which run only on Iris. Iris is a second, experimental engine. It also runs the
O2, Octane, Octane2, Origin, Onyx, Fuel and Tezro, though most of them
have been tried less there than on QEMU. When a model is offered by one engine
only, the list has one entry.
On macOS the list is left out when there is only one engine.

![New machine with Iris chosen, the Indy model and a name typed](images/app/linux-new-machine.png)

Model is the machine to build: an Octane2, an Origin 200 and so on, with
its CPU count, such as "Fuel, 1 CPU". The list follows the engine you picked. **Name** is the
machine's name and its directory name. Press Create. Creating a machine for
the first time downloads its PROM and checks it. This is
[`origami create NAME --preset PRESET`](usage.md#create-a-machine), and
`origami presets` lists the same models.

Disk is the machine's system disk. The choices are a ready-made IRIX disk
(first, and marked Recommended, when one is offered for the model), install
IRIX from discs, which starts with an empty disk of the size you give (4 GB to
start with) and opens the install assistant, a disk image you already have
(CHD, qcow2 or raw), or no disk.
Use a disk made for the same kind of machine. An image is copied into the
machine's folder, which keeps your original safe and the machine in one
place, or used where it is. A CHD keeps its changes apart from your file
unless you choose to save into the image. A copy shows its progress and can be
cancelled. A cancelled copy leaves the machine without a disk. The sheet
warns when another machine already uses the file. Origami reads what is on the
disk, such as "IRIX 6.5.30" or "OpenBSD 6.9", or "Unknown", and shows it as the
System card on the machine's page. This is
[`origami drive create` and `origami drive attach`](usage.md#add-a-disk).

When the disk server lists a ready-made, boot-checked IRIX disk for the model
you picked, **Ready-made IRIX disk** is offered, with a list of IRIX
releases and their sizes. A disk whose index entry lists games reads "with
games".

![New machine with the Ready-made IRIX disk chosen](images/app/linux-ready-disk.png)

Create downloads the disk once, checks its SHA-256
and copies it into the machine's folder with its changes kept apart. The
download shows its progress and can be cancelled, and a stopped download
resumes. One that gets no data for a minute stops with a message to try
again. Cancelling the download makes no machine and keeps the part already
fetched. Cancelling the copy that follows leaves the machine without a disk.
The disk must fit the model and both the download folder and the library need
room before it starts. Downloads are kept in one shared folder in the cache directory, with
no size limit and no automatic cleanup, so a second machine starts from the
same file without downloading again. Preferences, Storage lists them with a
Remove button, which asks first and is refused while a disk is being downloaded or copied.
The machine gets its own copy because the CHD driver keeps its
changes beside the image file and offers no way to put them elsewhere.

Advanced holds the machine ID and the Ethernet address. The ID is the
lowest free number from 1 to 2999 and makes the serial number, host id and
Ethernet address, so two machines in one folder never share them. Choose
another number, or give an address of your own for a machine that will sit on
your network. The sheet says why a number or address cannot be used. It is
`origami create --emu-id` and `--mac`.

## Start it

Select the machine and press Start (Ctrl+Shift+R, Cmd+R on macOS). The
machine's page shows what the start is doing while the emulator launches: the
emulator, then the screen, and the newest line from the console. Until the
machine is up, the button reads Cancel start rather than Power off.

![The starting screen](images/app/linux-starting.png)

When the guest draws, its screen replaces the page. This is an Octane2 that has
booted IRIX from its ready-made disk, at the login screen.

![An Octane2 at the IRIX login screen](images/app/linux-running.png)

The picture goes from the emulator to your GPU without the CPU copying it
where the platform allows. If it cannot, the app copies it instead, and
[Diagnostics](#diagnostics) says why.

The picture fills the window at any size, keeping its shape. macOS and Windows
draw in-between sizes sharp: each guest pixel stays flat and blends only at its
edge. Linux still smooths sizes between whole steps above 1x. Whole steps, Actual
Size on a 1.5x display among them, stay unsmoothed.

Click the screen to type and use the mouse in the guest. The pointer button in
the toolbar picks how the mouse works. *Follow my mouse* makes the guest's
pointer track yours while it is over the screen. *Capture on click* takes the
mouse and keyboard when you click and hands them back on Ctrl+Alt (Linux).

Power off, Reset and Force quit ask first, and the safe answer, Cancel, is the
default. Power off asks the guest to stop. If the guest has not stopped after 30
seconds, the app offers Force quit, which ends the emulator at once. The guest
does not get to write its disks. When you quit the app with machines running,
Keep running leaves them going without it.

## The console

![The Console window showing IRIX booted to its login prompt](images/app/linux-console.png)

A machine shows its screen or its serial console, and the Console
button (Ctrl+Shift+O, Alt+Cmd+C on macOS) switches between them. It is a real
terminal, so IRIX's tools see colours, function keys and wide characters, and
it keeps at least 5000 lines of history. Each run starts with a clean console. On
Linux, select with the mouse and copy with Ctrl+Shift+C, paste with
Ctrl+Shift+V or Shift+Insert, and scroll back with the mouse wheel or
Shift+Page Up. Each machine keeps its own choice and its own terminal, with its
scrollback and selection, while the machine runs. A machine with no screen
has the console only, and the button says so.

Show console panel (Show Console Panel on macOS) puts the console below the
screen instead: it is in the View menu on macOS, in More on Windows and in
the main menu on Linux. Both are then in view and the Console button is off.
Console in new window (the Window menu on macOS, More on Windows, the main
menu on Linux) opens the same terminal in a window of its own, for a second
monitor. It stays where it is when the machine shows the screen, and while it is
open the Console button brings it forward. Whether the panel is open, and
its height, are remembered for each machine.

A machine that has a screen starts on the console, so the PROM's and
IRIX's startup messages are in front of you, and moves to the screen by
itself once the screen has shown a picture with some content (more than one
colour) for two seconds. It never moves while you are using the console: it
has the keyboard focus, you typed in the last five seconds, text is selected,
it is scrolled back, or it waits for you at the firmware's menu or command
monitor prompt or at an install step. Instead the app says "The screen is
ready", with a Show screen button, and does not switch later by itself. A
machine whose PROM console is graphics starts on its screen. Starting or
resetting the machine starts over on the console, and so does a reboot inside
IRIX where QEMU reports one. Showing the console releases a captured mouse.
The switch is announced to screen readers, and the console fades in unless
the system asks for reduced motion.

The runner keeps a second QMP monitor open on every QEMU machine and counts
the `RESET` events QEMU sends into the run record (`resets`), which is how
the app knows of a reset it did not ask for. A reset from the app or
`origami reset` is counted. On an Origin 200 with sgi-origami-11.1.90-3 a
`reboot` typed inside IRIX was not: QEMU sent no `RESET`, so the machine stays
where it is. Other boards are not checked.

An iris machine counts the resets its guest makes through the hardware. A
`reboot` typed inside IRIX on an Indy makes none: the PROM restarts without
one, so the machine stays on the screen, while the app's own Reset and Start
return to the console. The Indigo2 and Octane2 are not checked.

A machine whose console is set to a serial line prints its PROM and system
messages here. One whose console is graphics prints little. Choose the line in
Settings, on the Startup & firmware page, or with
`origami config nvram -m MACHINE set console=d`. See
[Which serial line is the console](usage.md#which-serial-line-is-the-console).
On a new machine's first boot the PROM warns about the NVRAM checksum, which
is normal. A machine with no disk also reports failed disk diagnostics until an
operating system is installed.

## Pause and resume

![A paused machine, with the Resume button in the toolbar](images/app/linux-paused.png)

Pause (Ctrl+P on Linux and Windows, or the Machine menu on macOS) freezes
the machine in place. Its state reads Paused and the toolbar button becomes
Resume (on Linux the picture is dimmed with a Resume button over it). Resume carries on where it left off.

## Screenshots

Choose Screenshot from the Machine menu while a machine runs (Save screenshot,
Cmd+Shift+S, on macOS). The app saves the guest's screen as a PNG in your
Pictures folder, named like `octane2 2026-11-18 at 14.30.05.png`. It is the
guest's own picture, not a capture of your window. Linux shows a toast with a
Show in Files button. Windows shows a toast with a Show in Explorer button, and macOS announces the file and can reveal it in
Finder.

## Diagnostics

![The Diagnostics window for a running machine](images/app/linux-diagnostics.png)

Diagnostics (Ctrl+Shift+L, Alt+Cmd+L on macOS, the row's right-click menu, the
main menu or, on Windows with nothing selected, the empty page) is the app's
window and opens with no machine selected. It has a Versions
group (Origami, QEMU, iris and Instigator), a This computer group (operating
system, processor, architecture, memory, graphics and the renderer), and,
when a machine is selected, a group for it, worded by the core so all three
apps show the same lines: its model, engine, status, details, the last
error, each display with its size and whether it has a picture, the
console's connection and how many frame updates the screen has received and
shown. A running machine adds the engine's own version (the one that is
running, which for a machine left running may not be the one bundled), when
it started and how long ago, how many times it has reset (the guest's own
resets and the ones you asked for) and the CPU use, how many of the host's
cores the whole engine process is keeping busy, such as `1.1 cores` (it reads
Reading... until it has two samples). Every machine adds its folder and its log
files with their sizes, and a running one has its command line under a
closed Command line heading, to open and select. Home folders show as `~`.
The report does not look up your login name, this computer's name or its
addresses, but the command line carries the machine's own network settings.
Times are in UTC. Copy report puts all of it on the clipboard, and
Show logs reveals the machine's logs folder. Attach the report to a bug
report.

About lists the same versions under its version line. Clicking them, Ctrl+C
in About (Cmd+C on macOS) or, on macOS, Help > Copy Version Information
copies them with the operating system and says Copied. A machine that cannot
start ends its Show details with the versions.

When a machine stops unexpectedly, the report's Details and Last error say why.

## The CPU panel

![The CPU panel under a running machine's picture](images/app/linux-cpu-panel.png)

CPU load (in the main menu on Linux) shows a bar for each emulated CPU under the picture, drawn in
the style of IRIX's `gr_osview`: a title and a coloured legend over a framed
bar cut into user (blue), sys (red) and spare (green), with a ruler marked in
tenths. The numbers are measured on your computer, not inside the guest, so
they show how hard the emulation works, not what IRIX reports. Spare is the
share of a host core the CPU's thread did not use. `gr_osview`'s interrupt,
wait, memory and graphics bars need a view inside the guest and are not shown.
The panel updates twice a second while it is shown and does no work when
hidden.

## Settings

![A machine's Settings window](images/app/linux-settings.png)

Settings (Ctrl+Shift+I, Cmd+I on macOS) edits the selected machine's file:
its name, processor and memory, graphics, drives, network, shared folders, startup and firmware, and input.
The Network page picks how the machine connects: Shared (NAT), Private,
Bridged or Off. Bridged gives the machine its own address on your network
through a tap device on Linux and Windows, or socket_vmnet on macOS. Its two
fields are named in plain words, Network adapter (Network connection on macOS)
and Address for shared folders, each with a line saying what it takes. How to set
this up gives the steps and the commands to copy. It also shows the
machine's Ethernet address, which you can copy but not change, and the private
subnet under Advanced. After a change that moves the machine to a different
network, the page shows the command that makes the guest forget its old
address. This is [`origami net set`](usage.md#join-a-real-network).

The General page also lists the engines. Pick one to move a stopped
machine to it. An engine that cannot run the machine is greyed out with the
reason, and one that would build it differently says how. If the machine's file
records a part number or revision, **Start with stand-ins…** asks before it
starts the machine with the engine's own part instead, for that run. Where what
the guest wrote is kept apart from a disk image, **Copy the disks and move…** puts
both in a new image first. This is
[`origami config set --engine`](usage.md#choosing-the-engine).

The Modules page is there for a machine built from modules, such as an Origin
3400. It lists each module with the processors on its node boards, and each
cable. You can add, move and remove both, or go back to the standard cables. A
change the engine refuses is not made, and the reason is on the module or cable
it is about. This is [`origami config modules`](usage.md#modules).

![Settings at Network, with Bridged chosen and its fields open](images/app/linux-network.png)

The page also holds port forwards from the host to the guest. Shared folders
shares a folder of this computer with the guest over NFS: pick the folder, give it a
name, and the page shows the two commands to run as root in IRIX to mount it,
with Copy. This is [`origami share add`](usage.md#share-a-host-folder). Startup
and firmware picks the console serial line, the same choice as
[`origami config set --console`](usage.md#which-serial-line-is-the-console). A running
machine refuses edits. Stop it first, except for the CD-ROM. The Drives page
adds a disk image and inserts a CD-ROM image. Change CD and Eject work while
the machine runs.
Detach asks first. The drive's disk image is not deleted.

## Remove a machine

Move to Trash… (Delete… on Windows) removes a stopped machine from the library
by moving its folder, with its disks and settings, to the platform's trash. It is in the
row's right-click menu and the Machine menu (Cmd+Backspace on macOS). A disk
image the machine used in place, outside its folder, stays where it is and the
alert says so.

## Drag and drop

On macOS, drop a CD image on a running machine to change its CD, or a disk image
on the library to open New machine with that disk chosen.

## Install IRIX

Machine > Install IRIX… opens the install assistant for a stopped machine.

![The Install IRIX assistant at the Software step](images/app/linux-install-assistant.png)

On macOS the set-up steps (release, discs, software, method, disk and check) are
a sheet. Once the install starts the sheet closes and the guide takes the sidebar,
beside the machine's screen or, on a serial console, its console. A toolbar button
switches the sidebar between the guide and the library. Each step names what to watch
for and what to type, and a serial console marks it done when the prompt shows.
A graphics console has a Done button. Continue is always at the foot, as in the other apps, with the reason beside it when it is off. Pressing it counts the page's steps as done.
On Linux the set-up steps are a window. Once the install starts the guide
opens beside the machine's screen, with finished steps folded to one line and
the current step showing what to watch for and what to type.
New machine can open it for you: choose Install IRIX from discs. It is the app's version of
[Install IRIX](usage.md#install-irix) from the command line. The assistant
gets everything ready, serves the discs and lists each step with the
machine's own release and addresses in it.

Choose the release and profile (IRIX 6.5.30 Standard or Minimal, or 6.5.22).
An Indy or Indigo2 offers 6.5.22, its last release, then 6.2 and 5.3. An Indigo
offers 6.2 and 5.3, or 5.3 alone with an R3000. Those two have the Standard profile
only and take no extra software, so their Software step is skipped.

Then choose where the discs come from: downloaded from the Origami server while the
install runs, or a folder of disc images you already have, which the
assistant checks as soon as you choose it. Tick the software to add after
IRIX, such as MIPSpro, or add a package from a file or an HTTPS address. The
Disk step creates a system disk when the machine has none and asks before it
erases one it has. Check switches the machine to the private installation
network and checks every disc. Check thoroughly also reads the downloaded
ones.

On a machine whose PROM prints on a serial line, a Method step asks how the
install should run. Automatic, the default, types the package commands for
you: at `Inst>` press Install and Origami loads the install script, restarts
the machine, logs in as root and runs `halt -p`, while the Console shows the
guest and is read-only. It types nothing unless the console ends at `Inst>`.
If a conflict or a failed command stops it, the message says so and the guest
waits at `Inst>`: fix it in the Console and press "I fixed it at Inst>" to
finish by hand. If the packages went in but the login or `halt -p` failed,
use the Console to halt IRIX. Continue turns on once the machine has stopped.
Guided shows the commands for you to type. A machine with graphics keeps its
screen as the console, so it is always Guided, and the assistant never
switches a machine's console.

The next three steps start the media server and the machine, then list what
to do: label the disk, start the installer and install the packages. Copy
puts a command on the clipboard. On a machine whose console is a serial line,
Type it sends it to the console for you. A machine with graphics keeps its
screen as the console and is never switched to serial. Show machine brings
the machine forward. The guide uses the machine's own console, and
the machine stays on it while a step waits. The footer shows what the
media server is serving, and says how far the machine has loaded the installer
or the disk tool while it does. It turns red with a Restart button if the
server stops, and with Instigator 0.6.0 or newer says why in the server's own
words. Cancel stops the media server, and in the middle of the
install asks whether to stop the machine too. Quitting the app while the
server runs asks first, because the server stops with the app.

When the machine has stopped after `halt -p`, Finish puts the network back as
it was before the install, stops the media server and closes the assistant.
Closing earlier offers the same on a stopped machine, and a machine left on
the installation network offers it the next time you open the assistant.
Reopening on a machine that is already set up starts at the Disk step, with
Start over to begin again. Install IRIX is for machines that run IRIX.

## About

![The About window](images/app/linux-about.png)

About shows the version, who made Origami and the project link. Its
Acknowledgements button lists what Origami is built on (QEMU (Origami) with the link to
the source of the bundled build, Iris, Ghostty's terminal library and
Instigator), the thanks, and each photograph and the artwork with its licence.
Its Licences button opens the full text of every licence bundled, grouped by
licence with the components under each, and a search box.

![The Acknowledgements window](images/app/linux-acknowledgements.png)

![The Licences window](images/app/linux-licences.png)

## Android

The Android app runs Iris's Indy and QEMU's Octane2 from an existing IRIX disk
on an Android 11 or later phone or tablet with a 64-bit ARM processor. It is built on
the same core as the desktop apps, with a layout for phones and one for tablets.
The other models, the
`origami` command and the Install IRIX assistant are not part of it.

To install it, download `origami-<version>-android-arm64.apk` from the
[release page](https://github.com/jamesbraid/origami/releases) and open it in
Files. Android asks you to allow installing from that app the first time.
Releases are signed with one key, so a newer APK installs over an older one and
keeps your machines. Android may show a warning for an app that is not from a
store.

Or add Origami's F-Droid repository to F-Droid (Settings, Repositories):
`https://jamesbraid.github.io/origami/fdroid/repo`, with the index fingerprint
`2EE4D65E43A8D2E5A0A0A67AD55EC603CB8A7FD705ECFE9A439A110B8A6191D8`. It carries the
newest three full releases (not release candidates), the same APKs as the release
page, so either source updates the other. The fingerprint is of the
key that signs the repository's index, not of the APK's key.

Machines live in the app's private storage, so other apps cannot read them.
New machine offers the Indy and the Octane2, with the memory sizes the
device can spare. A model that does not fit stays in the list, dimmed, with the
reason. For the disk, choose a ready-made IRIX disk, which the app downloads
and checks (it asks first on mobile data), or a disk image from Files. A
ready-made Octane2 disk brings its firmware, which the app downloads and checks.
The Indy carries its own PROM, so the app does not ask for one. Anything you
pick is copied into the app first, with a progress bar you can cancel, and the
original is never changed. Leave room for both copies. Settings can add a disk or change the CD later. **Import** and
Export in the library move a whole machine through Files.

A running machine fills the screen, with a toolbar over the picture. Touch
works as a trackpad, where dragging moves the pointer and a tap clicks, or as
direct touch, where the pointer goes where you touch. Choose in Preferences or
the toolbar. Extra keys, Type text and a hardware keyboard and mouse cover the
keys a touchscreen lacks, and the picture zooms and pans. The Console button
switches to the serial console, which has its own scrollback, Copy and Paste.

A machine keeps running when you leave the app, and its notification, with
Pause or Resume, opens it again. Preferences can pause machines in the
background instead. Several machines can run at once while they fit in memory.
A phone that gets hot pauses its machines and offers Resume. If Android stops
the app, the library says the machine was interrupted.

Network in Settings is Shared (NAT), where the guest reaches the internet through
the device, Private, or Off. Bridged is not offered on Android. Settings list a machine's port forwards and can remove them, but Android cannot add one. Shares attach a
folder that shows in Files and gives the IRIX commands to mount it. The CPU
load strip, Diagnostics and About work as on the desktop, and the Copy versions
button in About copies the versions for a bug report. About's Licences lists
what the app bundles, including the console font, which only the Android app
ships.

## The same from the command line

The same machines work from the CLI, on the same directories:

![origami presets, listing the presets](images/app/cli-machines.png)

![origami create and config validate](images/app/cli-create.png)

![origami run detached, then info and stop](images/app/cli-run.png)

`origami presets` lists the presets, `create` makes a machine, `run` starts
it and `ps`, `info`, and `stop` follow it. [Using Origami](usage.md) covers the
rest.
