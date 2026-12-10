# Origami for Android

Kotlin and Jetpack Compose for the library, settings and screens, over the
same core as the other apps. It binds `origami-ffi` through UniFFI for
machines, operations and events, and draws the machine's picture by importing
Android hardware buffers into Vulkan (see
`crates/origami-display/android-hardware-buffer.md`). It runs Iris Indy and
QEMU Octane2 machines from existing IRIX disks.

How to build, sign and test it is in
[Developing Origami](../../dev/development.md#android). What it does for a
user, and how to install it, is in [the app guide](../../docs/app.md#android).

## Layout

- `app/src/main`: the app. `MachineLibrary.kt`, `GuestScreen.kt`,
  `SerialConsole.kt` and `AndroidSettings.kt` are the screens, `SessionService.kt`
  is the foreground service that owns running machines, and `NativeDisplay.kt`
  and `FrameSurface.kt` present the guest's picture. Text and states come from
  the core, so a new word is a core change, not a string here.
- `app/src/test` and `app/src/androidTest`: JVM and instrumented tests.
- `stage-native.sh`: checks and lays out the native libraries and QEMU
  archive for Gradle, and generates the Kotlin bindings.
- `sign-apk.sh` and `verify-apk.py`: sign a release APK and check it, on disk
  or on a device.
- `notices/`: licence texts the generated notices do not cover.

## Try it with a disk

Open **Machines → New machine**, choose Indy or Octane2, then pick a
ready-made IRIX disk or a local image and supply the matching PROM when asked.
To use local files, copy them where the picker can see them:

```sh
adb -s "$DEVICE_SERIAL" push "$ROM_FILE" /sdcard/Download/
adb -s "$DEVICE_SERIAL" push "$DISK_FILE" /sdcard/Download/
```

If they are missing from the picker's **Downloads** view, open its location
menu and choose internal storage's **Download** folder. Leave room for the
source, a staging copy and the imported copy.

Pairs that boot: an Indy on Iris needs the IP24 PROM 5.3 Rev B10 and an IRIX
5.3 disk. An Octane2 on QEMU needs the IP30 PROM 4.17 and an IRIX 6.5.30 disk.
Check input upright and rotated with copy mode off. Diagnostics, **Copy
report**, should then show imported lines and no CPU-copied pixel bytes.
