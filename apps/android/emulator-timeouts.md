# Android timing on slow virtual hardware

## ADB availability in the Next Generation preview

SDK preview build 16969890 delays its ADB proxy until its guest status
reports boot completion. The host TCP port listens earlier, but the proxy
closes connections until the guest VSOCK port is reachable. Its connection
waiter attempts that port only after `GuestStatus.IsBootCompleted()` is
true. A running `adbd` process and a listening host port therefore do not
establish ADB readiness. See the pinned
[Goldfish proxy source](https://android.googlesource.com/platform/hardware/generic/goldfish/+/4fabbb7dd07f2049ec17fc510339bdf02ba32e96/emulator/plugin/vsock_goldfish/vsock_port_fwd.cc).

On 6 December 2026, the loaded `libgoldfish.so` matched the member of the verified
16969890 SDK archive. The Goldfish source snapshot names that same SDK
build, and the inspected source file was unmodified. The library SHA-256
was `945fc6abef40aaf90d7161d8445bc7e55bdfb1a610a460f4516de5585786ddc9`.
The archive, source and live mapping checks are recorded in:

```text
/storage/nvme/origami/evidence/android-final-fixes-20261205/arm64-fixed/native-controls-7243ae0/adb-boot-gate/
```

Use the SDK's kernel and logcat output to establish startup progress while
that proxy is unavailable. These checks changed no authentication, proxy
or Android deadline setting and do not establish a successful guest boot.

## What Android 17 confirms

In AOSP `android17-release` at [`frameworks/base` 94b4c163](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/core/java/android/os/Build.java), `Build.HW_TIMEOUT_MULTIPLIER` reads the read-only system property `ro.hw_timeout_multiplier`, defaulting to `1`. This pins the property name and consumer for Android 17 source; it does not establish that an Android 16 image or the current Android 37.2 guest uses the same source revision or value.

AOSP init at [`system/core` 545d2487](https://android.googlesource.com/platform/system/core/+/545d2487e38192a2ce25040897ced877cf6b4f53/init/property_service.cpp) imports kernel command-line and bootconfig keys with the `androidboot.` prefix as `ro.boot.*`. That bridge does not map `androidboot.hw_timeout_multiplier` to `ro.hw_timeout_multiplier`. Goldfish's Android 17 [`product/generic.mk`](https://android.googlesource.com/device/generic/goldfish/+/296e55aa0244e8929e393e00e34471fef2a5d662/product/generic.mk) does not set this property. These checks do not identify an emulator launch option that sets it on a stock image. The available `-append-userspace-opt` path therefore is not a verified way to set the multiplier; a `-prop` parser or help entry alone does not prove a working property handoff. A supported launch mechanism and a diagnostic profile for the existing stock image remain unverified.

## Observed DEV preview values

A read-only sample on the fully booted `DP21.261120.006` DEV preview
returned `ro.hw_timeout_multiplier=3`. The separate
`ro.boot.hw_timeout_multiplier` value was empty. Both SDK commands
exited zero on the same verified ARM64 16 KiB boot. No property changed.
This establishes the new image's reported value. It does not establish
the earlier `CP41.260831.015` image's value or identify either image's
exact framework source and configured deadlines.

```text
/storage/nvme/origami/evidence/android-preview-arm64-20261206/stock-boot/timeout-properties/
```

## Deadlines affected in Android 17

The multiplier is applied to these framework deadlines in the pinned Android 17 sources:

- Activity Manager: process attach `10 s`, application bind/startup `15 s`, foreground/background broadcast delivery `10 s`/`60 s`, and service execution `20 s` by default; background service execution is ten times that service timeout. See [`ActivityManagerService.java`](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/services/core/java/com/android/server/am/ActivityManagerService.java) and [`ActivityManagerConstants.java`](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/services/core/java/com/android/server/am/ActivityManagerConstants.java). Values described as defaults can also be changed by framework configuration.
- System-server watchdog handler checks: configured watchdog timeout multiplied by the property; the pinned source default is `60 s`; its separate compile-time `DB` switch would select `10 s`, and is false in that source. See [`Watchdog.java`](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/services/core/java/com/android/server/Watchdog.java).
- Default input dispatch: `5 s` multiplied by the property, via [`IInputConstants.aidl`](https://android.googlesource.com/platform/frameworks/native/+/ae266dcb706d083868578cfedce381ef44488a07/libs/input/android/os/IInputConstants.aidl) and [`InputConstants.java`](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/core/java/android/os/InputConstants.java).
- Window Manager's boot-time wait: `30 s` multiplied by the property. See [`WindowManagerService.java`](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/services/core/java/com/android/server/wm/WindowManagerService.java).

Not every foreground-service deadline uses this multiplier. Android 17's service-start-to-`startForeground()` default is `30 s`, configured separately through Activity Manager DeviceConfig. The short-service FGS timeout defaults to `3 min`; media-processing and data-sync FGS timeouts default to `6 h`. Those constants do not multiply by `HW_TIMEOUT_MULTIPLIER` in [`ActivityManagerConstants.java`](https://android.googlesource.com/platform/frameworks/base/+/94b4c163b7dfe5ce3607f7bb8456f9573f7de57d/services/core/java/com/android/server/am/ActivityManagerConstants.java). The reported 66-second TetheringService ANR must be classified from its actual trace and configuration. Elapsed time alone does not identify it as a foreground-service deadline.

## How to interpret a scaled run

A run with this property set would test whether the system and app can make progress under longer framework grace periods. It would not demonstrate stock Android deadline behavior: watchdog recovery, input responsiveness, app-start and service/broadcast timing outcomes would be measured against altered limits. It also would not relax app-owned timers or prove a Tethering/NetworkStack-specific deadline was scaled. Functional results remain useful only when recorded separately from timing acceptance. The property does not itself establish any Android security change, and this investigation found no evidence supporting a security workaround.

The cited code is the exact `android17-release` source revision listed per repository above. It is not proof of the property value, build configuration, or timeout implementation in the running Android 37.2 image.
