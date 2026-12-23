# Origami

[![functional tests](https://github.com/jamesbraid/origami/actions/workflows/functional.yml/badge.svg?branch=main)](https://github.com/jamesbraid/origami/actions/workflows/functional.yml)

Nightly, when main has moved: a built archive boots a published IRIX 6.5.30 Origin 200 on Linux, macOS and Windows and checks login, `hinv`, networking, NFS, a CD-ROM and a clean halt ([the systems](tests/data/systems.toml), [the checks](tests/functional/checks.rs)).

An experimental SGI emulator built on QEMU. Vibe coded paper silicon.

Inspired by [Iris](https://github.com/techomancer/iris), and nostalgia for the
SGI systems I cut my teeth on. This became an adventure in burning tokens.
Somehow, IRIX boots.

* [A website also stuck in the late ’90s](https://origami.irix.fans) ·
* [User guide](docs/usage.md) ·
* [The app](docs/app.md) ·
* [Gallery](docs/gallery.md) ·
* [Contributing](.github/CONTRIBUTING.md)

## Machines

My personal SGI era is the post-Indy, Origin/Octane/Onyx systems. So that's what I built.

- **SN0:** Origin 200, Origin 2000, Onyx2.
- **SN1:** Origin 300, Origin 3200, 3400 and 3900, Onyx 3000, Onyx 350, Fuel, Tezro.
- **Other:** Octane / Octane2, O2.

| Hardware | Emulated bits |
|---|---|
| Configurations | Deskside, rack and GIGAchannel; SMP, multiple nodes and NUMA |
| CPUs | R10000, R12000, R14000 and R16000 |
| Graphics | PsiTech RAD1 / RAD4, IMPACT / SI (MGRAS), InfiniteReality (Kona), VPro (Odyssey) |
| Interconnect | Hub, Bedrock, Crossbow, Bridge, XBridge, routers and CrayLink |
| I/O boards | BaseIO, BaseIO-G / MediaIO, IO-8, MENET, MSCSI, PCI carriers and shoehorns |
| Storage | QLogic ISP1040 / ISP12160 SCSI controllers, disks, CD-ROMs and tapes |
| Networking | IOC3 Ethernet, Tigon, BCM570x and Neterion Xframe adapters |
| Peripherals | Serial ports, PS/2 or USB keyboard and mouse, OHCI USB, RAD1 audio |
| Housekeeping | ELSC, module management, L1, flash, EEPROMs and clocks |

![IRIX desktop with hinv on an emulated two-node Origin 200](docs/images/origin200-hinv.png)

*Origin 200, two chassis, four CPUs. An expensive way to run `hinv`.*

![IRIX desktop running an Inventor 3D demo on emulated SI graphics](docs/images/si-desktop-3d.png)

*Origin 2000 with SI graphics. Some polygons escaped the serial console.*


## What's in here

The Rust `origami` CLI manages machines, disks, consoles and network installs.
QEMU does the emulation. [Instigator](https://github.com/jamesbraid/instigator)
serves the installation media.

The CLI has fewer presets than QEMU has configurations. The
[user guide](docs/usage.md) covers the built in options, and the
[QEMU machine reference](https://github.com/jamesbraid/qemu-sgi-origami/blob/sgi-origami/docs/specs/sgi-sn.rst) covers the rest.

Some combinations boot to a desktop.  Others are an opportunity to stare at a
serial console. This is a vibe coded experimental playground. Expect broken
things and frequent changes.

## Trying it

Preview builds target Linux, Windows and macOS on x86-64 and arm64, and Android
on arm64. Each release has the [desktop app](docs/app.md), which can also
install IRIX or download a ready-made IRIX disk, and the `origami` command. On
Windows the signed `-setup.exe` installer adds a Start menu entry and puts
`origami` on your PATH. PROMs and default IRIX installation media are pulled on-demand, or
you can use local copies. Start with `origami presets` and the
[user guide](docs/usage.md).

The Android app is an APK on the release page. It runs Indy and Octane2
machines from an existing IRIX disk ([the app guide](docs/app.md#android)).

On Android, add Origami's F-Droid repository to F-Droid: `https://jamesbraid.github.io/origami/fdroid/repo`, index fingerprint `2EE4D65E43A8D2E5A0A0A67AD55EC603CB8A7FD705ECFE9A439A110B8A6191D8`.

On macOS, install with [Homebrew](https://brew.sh): `brew install --cask jamesbraid/origami/origami` for the app, or `brew install jamesbraid/origami/origami-cli` for the command-line tool ([the tap](https://github.com/jamesbraid/homebrew-origami)).

## Developing

Have fun vibing away...

Build steps, prerequisites and packaging are in
[Developing Origami](dev/development.md). To drive a guest from scripts or an agent,
see [Automating Origami](docs/automation.md), and to look inside a running one,
[Debugging Guests and Emulators](docs/debugging.md).

Machine models pass IRIX online diags as well as offline field diags where they exist.

## License

[BSD 3-Clause](LICENSE) for the frontend and all my modifications. QEMU and
bundled dependencies retain their own licenses.

## Authors

James Braid (let's be real, it was Claude & Codex all the way down)

## Credits

Thanks to -

 * [jrra.zone](https://jrra.zone/sgi/) for the fantastic archive of SGI software
 * @suigintoulain for the [RAD4 software](https://mirror.rqsall.com/misc/sgi/psitech/) 
 * Miod Vallat for [porting OpenBSD](http://miod.online.fr/software/openbsd/stories/sgiall.html) to SGI systems, fantastic reference
 * SGI and the Linux-MIPS project
 * Many more... standing on the shoulders of giants.
