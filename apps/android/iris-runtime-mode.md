# Iris execution mode on Android

## Selected CPU backend

The ARM64 Android runner built from Origami
`94228da05806828f4199fe95b2f1e1d7992356b9` uses Iris's MIPS interpreter with
instruction fusion. Its [Android
dependency](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/crates/origami-iris/Cargo.toml#L29-L36)
disables Iris default features and selects `lightning`, `tlbvmap` and
`rexdiag`. The documented [runner
build](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/apps/android/README.md#L215-L237)
enables Origami's `iris` feature. No other Iris dependency or `jitv2` feature
selection appeared in the frontend source search. The desktop dependency
selects the same three features plus `embedded-proms`. It also omits `jitv2`.

At Iris `21bd20688757662ad14ac2b155a8c23fb0f755bf`, [`lightning` implies
`opcodefusion`](https://github.com/jamesbraid/iris/blob/21bd20688757662ad14ac2b155a8c23fb0f755bf/Cargo.toml#L77-L88).
[`jitv2` is a separate
feature](https://github.com/jamesbraid/iris/blob/21bd20688757662ad14ac2b155a8c23fb0f755bf/Cargo.toml#L207-L210).
The [CPU
loop](https://github.com/jamesbraid/iris/blob/21bd20688757662ad14ac2b155a8c23fb0f755bf/src/cpu/mips_exec.rs#L11383-L11414)
sets `jit_on` false without `jitv2` and executes `step_int`. Calling
[`settle_jitv2_threads`](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/crates/origami-iris/src/runner.rs#L242-L254)
adjusts configuration and does not enable the feature.

Iris has a native-code JIT implementation that selects the host ISA via
[Cranelift](https://github.com/jamesbraid/iris/blob/21bd20688757662ad14ac2b155a8c23fb0f755bf/src/cpu/jitv2/codegen.rs#L752-L757),
with explicit [AArch64
handling](https://github.com/jamesbraid/iris/blob/21bd20688757662ad14ac2b155a8c23fb0f755bf/src/cpu/jitv2/codegen.rs#L489-L494).
That establishes source support for AArch64, not successful JIT operation on
Android. It is not enabled by the specified build. An earlier [split-W^X
probe](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/apps/android/plan.md#L984-L992)
passed under translated Android userspace. It is not a test of this JIT on the
present Android device.

The private console configuration [omits the TCP monitor
port](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/crates/origami-iris/src/config.rs#L245-L258).
Iris has a [CPU debug interface and register
reads](https://github.com/jamesbraid/iris/blob/21bd20688757662ad14ac2b155a8c23fb0f755bf/src/gdb_stub.rs#L190-L200),
but the frontend does not configure a GDB port, and `lightning` disables
breakpoint checks and traceback updates. The existing frontend reports [named
CPU thread
time](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/crates/origami-iris/src/session.rs#L608-L619)
and display frames. These can show host activity, not guest PC progress. No
exposed read-only PC or instruction-progress interface was established for
this private runner.

## Observations and limits

The current signed 1148 run is reported to have a live Iris process, changing
IRIX graphics and GPU imports with zero viewer CPU copies, but no greeter or
serial response after about 90 minutes. These are observations supplied for
this investigation, not independently measured here. Graphics changing proves
some guest and display activity occurred, not continued CPU progress. A blank
serial console does not prove failure: [new machines default to graphics
unless first boot selects
serial](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/crates/origami-iris/src/config.rs#L98-L104).

Earlier Android runs reported Indy serial login, including a [4 KiB ARM64
diagnostic in 498.448
seconds](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/apps/android/plan.md#L1849-L1861),
and a [Preview 9 login and Enter
response](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/apps/android/plan.md#L914-L926).
The plan names the [Indy disk and PROM
family](https://git.octanix.dev/jamesb/sgi-emulator/src/commit/94228da05806828f4199fe95b2f1e1d7992356b9/apps/android/plan.md#L1055-L1060),
but the cited passages do not establish the exact full PROM and CHD hashes,
memory, NVRAM, build and other settings for those login runs. They are not a
demonstrated equivalent baseline for PROM
`333a0b2e39bb828a28a758b6f633ae7290030129dc747297a1be68dc317b86ae`, CHD
`ad5c07c61c6e4f64eb3c864e3af501a3ffe13f5dead40102fd4322ca31dd02b5`
(221,920,096 bytes), and 128 MiB.

The runner build fingerprint confirms the effective features are `lightning`,
`opcodefusion`, `rexdiag` and `tlbvmap`. Its SHA-256 is
`7563d5f8aaa2d55d368207c23685d474e20a260daa0ff2c4a5add16654287216`. Selected
metadata and the matching runner hash are preserved under
`android-integrated-1148-20261205/iris-runtime-mode`. The source-selected
interpreter makes throughput a relevant hypothesis, not a diagnosis of the
current lack of progress. The next discriminating evidence is a read-only
guest PC or instruction-progress sample, if an existing reachable interface
can be established, or a carefully matched prior run with recorded input
hashes and configuration. Neither slow execution nor a hang is established by
elapsed time alone.

## Native Linux comparison

A rootless Podman run of Iris `6d11fc625fa3913c566f16e969c953ec5aafab23`
reached both the IRIX 5.3 graphical login and serial `indy-53 login:` prompt
within 72 seconds. It used the same PROM and CHD hashes listed above, 128 MiB,
the interpreter with instruction fusion and a fresh graphics-console NVRAM.
The inputs remained unchanged after the run. Screenshots, console output,
execution samples, configuration and checksums are preserved in
`android-iris-native-baseline-20261205/podman` in the evidence store.

Linux Iris refused Indy offline mode, so the guest used NAT inside a container
with no external network. Its MAC and NVRAM identity differed from Android,
as did the host audio and display paths. This establishes a bootable native
comparison for the media, not an equivalent Android machine or a cause for
the Android run's missing login. A producer screenshot from the Android
runner can distinguish stale viewer content from the guest's actual picture.
