# Android 0.8.0 screen state coverage

Android 0.8.0 targets two machines for existing IRIX disks:
Iris Indy and QEMU Octane2. Sound, outbound networking and shared folders
are in scope. Concurrent guests share the core's memory budget. Machines
keep running in the background by default, and thermal pause offers
Resume. Install IRIX with Instigator is planned for 0.9.0, with 0.10.0 as
its fallback.

The canonical design and test matrix are in `jamesb/origami-design`
under `ux/design/android` at `908862d` on `main`.
[Design](https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#5-screens-and-their-states) ·
[Test matrix](https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/IMPLEMENTATION.md#6-test-plan) ·
[Release checks](plan.md#android-release-checks)

| Screen | Implemented | Recorded checks | Open |
|---|---|---|---|
| Library | Loading, empty and populated states, machine rows, row actions, notification and low-storage banners. Manage storage opens Preferences. The library offers whole-machine Import and Export through Android Files and confirms deletion for eligible machines. A library open failure shows the error and offers Retry. Show details and Copy are available when the core supplies detail text. | The x86 matrix captured the library and the row-menu fixture captured Show, Settings and Diagnostics in both widths and themes. Test 18 opened the library on 4 KiB and 16 KiB ARM64 Android. x86 fixtures passed import and export actions, the storage warning, library error and retry. Delete passed in actual compact and expanded windows in light and dark. | Recheck the library against the released catalogue. Verify notification and storage transitions and a whole-machine round trip through Android Files. |
| Machine page and cards | Start, Screen, Console and power controls. The shared summary supplies Memory, Nodes, Model and System when available. Cards cover startup failure, unexpected exit, interruption, failed stop, Needs upgrade, Can't open and Left running. Upgrade and Reconnect dispatch through the app. The missing system disk card opens Android Files and starts a foreground repair transfer. The library disables Start when memory or storage is insufficient. Stopped cards can show Android process-exit evidence when it matches a stored interruption. | The x86 fixtures covered stopped, running, paused, interruption and power-off failure. A separate run covered startup failure, unexpected exit and clean exit, with failure captures in both widths and themes. The feature fixture passed startup and exit captures and the Needs upgrade, Can't open and Left running card checks. The later x86 run passed the expanded summary and per-machine Start checks. | Verify service startup errors, upgrade, reconnect and storage exhaustion. Check repaired disks and guest writes after restart. The firmware repair pickers and foreground transfer are implemented. Verify the repaired machine on the candidate. |
| Starting | The native cube animates with a still fallback for reduced motion or renderer failure. The overlay fades over 200 ms at handoff or cuts with animations off. It shows the shared caption, latest bounded console line and Cancel start when available. | Earlier x86 fixtures captured the startup console at both widths and themes. Fixtures passed startup polling, fake-renderer lifecycle, a controlled fade, reduced motion and touch Cancel. | Capture the native cube on a device and verify first-picture handoff and renderer fallback. Exercise cancellation and background startup with a guest. |
| Screen and input | Trackpad, Direct touch, relative mouse capture, fullscreen, native picture zoom and pan, extra keys, Type text, Release keys and screenshot actions. The Screen presents No picture, Paused, Saving, thermal and disk-write failure states. | The x86 fixtures covered both touch modes, fullscreen controls, Show console and Power off on No picture, paused dimming and Resume, Saving over a retained placeholder surface, and the thermal Pause action. Test 18 restored the live Octane X root picture after a Console round trip and moved the pointer. | Live native-surface layering and screen-saver wake, Octane graphical login, mouse capture and release on a device, tablet resizing and rotation, and rendering during thermal and save transitions. |
| Console | Shared terminal and Screen switching, an in-view Console panel, and a console-only task on supported large screens. Scrollback, Copy and Paste, selection handles, IME and console keys. | The serial selection receipt records 17 passing JVM cases and one x86 instrumentation case for selection, native clipboard actions, ordered input, scrollback, announcement text and the disconnect reason. Test 18 sent commands to the Octane guest. The later diagnostic passed the panel and serial input checks and captured the serial console in both themes at compact width. | Rerun against the release build and capture connected, empty and disconnected states. The x86 Activity check passed panel restoration after recreation and subpage return. Verify automatic switching, reconnect and spoken TalkBack on a device. |
| New machine | Local PROM and disk pickers, ready-made disks, No disk, progress and cancellation, metered-data confirmation and core name and identity checks. Share, Open with and split-screen drop stage the source privately before it is used. Iris takes a local PROM for a ready disk. QEMU uses core-resolved firmware for a ready disk. Advanced fields support a manual ID and a derived or Custom MAC. The core supplies the two approved models and memory choices, with reasons for disabled choices. | Test 18 imported local media for both engines. The x86 matrix covered setup, progress and catalogue recovery. Foreground import tests exercised Android Files and notification intents with fake JNI. Two focused core cases passed for Custom MAC validation and the derived address. | Verify the approved models and memory choices against the released QEMU archive on Android. Qualify disk and PROM downloads, the metered-data prompt and corrupt-cache recovery on Android. Verify field errors, external disk and CD intake, and creation on the installed release candidate. |
| Machine Settings and Preferences | Settings panes cover General, Processor, Graphics, Drives, Network, Shares, Startup and Input. Drives offers Add disk when the core reports an available target. It uses Android Files and a foreground transfer. Network exposes Offline, Outbound NAT and Private. It offers Android's local-network permission when applicable. Preferences include background policy, touch and mouse modes, extra keys, copy display, notifications and Storage. | The x86 matrix covered initial and locked settings, Preferences and notifications off. Signed ARM64 UX Test 15 captured Preferences in both widths and themes. The x86 diagnostic passed the processor-memory and local-network permission row checks. Network offers no new inbound forwarding rules. Existing desktop rules remain removable while stopped. | Verify Private networking on Android and the first Outbound NAT start explanation on API 37. Check Add disk and preferences on the installed candidate. |
| Shared folders | Settings attaches a named folder and provides copyable IRIX mount commands. The same folder is exposed through Android Files. Removing the attachment preserves its files. | Host tests passed for NFS writes, bounded directory paging, Unix-socket reconnection and Iris NAT packets. Android provider checks passed for file access and delete safety, including the injected hardlink report. The platform hardlink case skipped. `android-share-switch-20261204` | From IRIX, mount and write a share on ARM64 Android. Verify that the written bytes appear in Android Files and persist after removing the attachment. |
| Removable media | Stopped-machine insert and detach, pending-slot recovery, and change or eject for a running machine when the core permits it. Screen controls use the same media operations. | Test 18 exposed stopped CD controls. The x86 matrix covered empty, inserted and busy states. | Run the live-media fixtures against the combined app. Verify attachment, live change and eject, cancellation and failure with real media and guest state. |
| Diagnostics | Live report with clipboard copy or tablet dismissal. | x86 fixtures covered live polling, cancellation, build and display-counter labels, clipboard and dismissal. They captured loading and populated states at both widths and themes. The ARM64 Octane run opened the live report. | Copy feedback below API 33 and repeated refresh on a device. |
| CPU load | Compact overlay and expanded strip. | JVM geometry and sampling checks passed. The x86 screen test used fixture osview data and both themes. | Sample an active guest on ARM64. |
| About | About shows the shared core's app version and its QEMU, Iris and Instigator entries. Copy versions uses the core's report. Licences, credits and acknowledgements remain available. | ARM64 Preview 12 opened About at compact width in both themes and at expanded width in dark. ARM64 UX Test 16 opened and scrolled Licences. The x86 fixture checked both ends of an oversized notice. The combined x86 diagnostic passed the About version and clipboard check. | Verify the release QEMU label and clipboard on the installed app. Check acknowledgements, keyboard shortcuts, both themes and a physical tablet. |
| Dialogs, snackbars and menus | Force quit, notification permission, metered data and discard prompts. Each session has a notification which opens the machine or the power menu and offers Pause or Resume. Multiple sessions use a group summary. | The x86 matrix captured force quit at both widths and themes. A later live Force quit check stopped only the confirmed run and rejected its token after a restart. A keyboard fixture covered F11 and Ctrl+Alt+Enter. Test 26 used notification Pause and Resume on a running Indy. | Remaining alert actions, fullscreen keys with dialog focus and notification-drawer and denied-permission behavior on a physical device. |

The current policy fixture contains all 178 offerings from QEMU release 6.
Its focused test passed with exactly QEMU Octane2 and a supplied Iris Indy
summary visible, preserving every memory choice and the disabled reasons
under low memory. The older 25 policy checks covered budget boundaries and
unsupported Create and Start requests. The published binary also returned
178 offerings on 16 KiB ARM64 Android. Octane2 retains 79 memory choices.
Recheck the final APK's list and memory controls after switching its pin.
`android-machine-policy-release6-20261205` ·
`android-qemu-6-integration-20261205/lab-arm64-16k-release-smoke` ·
`android-machine-policy-20261204`

Host core tests for archives and missing-disk repair preserved
synthetic guest writes. The QEMU cases used a fake machine engine
and real QEMU image tools. Android Files round trips and repaired
guest boots remain open. `android-archive-core-20261204` ·
`android-disk-repair-core-20261204`

The focused Core suite for `56722b2f` passed 15 tests. The deletion
cases covered concurrent Start, stale handles, and preserving external
images and symlink targets. The NFS suite for `a63377a0` passed 41
tests, including bounded directory paging and oversized requests.
These host checks leave Android deletion and the IRIX share round
trip open. `android-machine-delete-20261204` · `nfs-readdir-paging-20261204`

## Current screenshot coverage

The component matrix of 34 states passed one invocation on stock API 36
x86_64 Android with KVM, producing all 136 compact/expanded and light/dark
images. Every capture's modification time falls inside that invocation, and
all PNG data and checksums verified. The UI and test sources match `c5ebfc44`.
The reused diagnostic APK and JNI retain their recorded `06611470` build.
These are synthetic component layouts at density 0.5, with 206×458 compact
and 640×400 expanded captures. They do not establish actual window dimensions,
current native runtime qualification or coverage of every design state.
`android-current-screen-matrix-x86-20261206`

A later actual-window capture experiment is excluded from the integration
branch. Although its semantic assertions and PNG checks passed, visual review
found prior-state frames in some images. Its 136-image output does not qualify
the actual-window matrix. The patch and examples are retained in
`android-integration-closeout-20261206` and `android-actual-window-matrix-20261206`.
Complete that check against the final candidate with compositor synchronization.

Separate actual-window tests passed at 720 × 1280 and 1600 × 1280 for the
library menu, Force quit and startup/exit states, producing 16 images.
Four guest-panel captures include the completed expanded-light persistent
run, retaining ready, displayed, panel and fullscreen assertions.
`android-ux-matrix-20261205`

The serial and Diagnostics fixtures add 20 actual-window images: connected,
empty and disconnected terminals, plus loading and populated Diagnostics,
each at both widths and themes. The rerun corrected the standalone console
host's safe-drawing insets. Both selectors passed at each width. The corrected
serial-only runs passed again. These fixtures use a fake engine and synthetic
report values. Live guest polling and clipboard acceptance remain separate.
`android-serial-diagnostics-captures-20261205`

The design's remaining states have the following focused evidence. The
older receipts use their recorded source snapshots; none establishes current
release-candidate behavior by itself.

| Design state | Existing evidence | Still needed |
|---|---|---|
| Console: connected, empty, disconnected | The current x86 fixture captured all three states in both themes at actual 720 × 1280 and 1600 × 1280 windows. Empty means the connected fake terminal was cleared through echoed ANSI input. Disconnected includes the stop reason. Older fixtures check scrollback, Copy and Paste, ordered input and announcement semantics. Test 18 sent commands to a real Octane guest. `android-serial-diagnostics-captures-20261205` · `android-console-selection-20261204` · `android-test18-20261203` | Verify reconnect, automatic switching and spoken announcements with a real guest on the candidate. |
| Diagnostics: loading and populated | The current x86 fixture captured loading and a synthetic populated report in both themes at actual 720 × 1280 and 1600 × 1280 windows. The Activity check exercises return from Diagnostics. An earlier ARM64 Octane run opened the live report. `android-serial-diagnostics-captures-20261205` · `android-guest-return-fixed-20261204` · `android-test18-20261203` | Check live polling, copy and dismissal on the candidate, including copy feedback below API 33. |
| Starting: console, cube and handoff | The older synthetic console-reader fixture passed and captured both themes at actual 720 × 1280 and 1600 × 1200 windows. The x86 cube and transition tests used an injected renderer for detach, failed attach, fade, reduced motion and Cancel. `android-starting-console-20261203` · `android-startup-cube-20261204` | Verify native GPU cube and still fallback, first-picture handoff and background startup on the current candidate with a real guest. |
| Disk and storage failures | The matched fake-JNI x86 card test passed its disk-write message and per-machine Power off assertions. An older x86 fixture passed the low-storage warning and Start-admission checks. Host repair tests used synthetic disks and a fake engine with real `qemu-img`. `android-ux-matched-20261204` · `android-ux-feature-20261204` · `android-disk-repair-core-20261204` | Exercise real media and storage exhaustion, repair and guest writes after restart on Android. |
| Local-network permission | An older x86 fixture passed the Settings row check for when local access is off; its native fixture predates the approved Private backend. `android-ux-latest3-20261204` | Exercise the actual API 37 permission explanation, denial, grant and resumption with the current app and backend. |
| Accessibility, text scale, RTL and resize | The summary-card regression failed on the old layout and passed after cards wrapped to the available width. Fourteen LTR controls passed at actual compact and expanded widths, including font scales 1.3 and 2.0. A matched Arabic pane-order test failed before the RTL manifest flag, then passed in both themes; the English control also passed. These use an API 36 x86 fixture. `android-summary-adaptive-20261206` | Verify spoken TalkBack, focus and touch exploration, large text and RTL across the remaining screens, and physical resize and rotation on the candidate. |

These checks do not cover the whole design. The native display `-7` failure
remains unresolved.

## Current implementation and checks

The later six source-review fixes are committed through `6b581a87`.
Their integrated build passed 33 JVM tests. All seven focused device checks
now pass on API 36 x86 with a fake engine, including Direct tap, drag,
long-press and focus-loss, three-finger input, notification switching and
surface recreation. The Direct fixture first acknowledges Android's stock
fullscreen prompt, which previously took focus and correctly cancelled the
hold. The app's focus-loss handling is unchanged. The original notification
grant and owned fixture were restored afterward.
The ARM64 16 KiB fence regression passed, but the graphics probe never
started because framework services were unavailable. The normal production
JNI link and interface checks subsequently passed at `28e27fc3`, completing
the source implementation handoff. The additional GPU controls and complete
device qualification remain release checks. The lab data and artifacts
are retained for these reruns.
`android-final-fixes-20261205/x86-candidate` ·
`android-final-fixes-20261205/arm64-fixed`

The notification-history check passed against the candidate after
reproducing the missing warning with an active fake session on the
baseline. It covers Activity recreation and permission enablement on
resume, with the original runtime grant restored outside instrumentation.
The startup batch passed four selectors at each actual window size,
720 × 1280 and 1920 × 1200, and saved 24 light/dark images. Renderer
failure, reduced motion and handoff keep their state assertions. Handoff
captures also wait for the compositor to show the expected pixels.
These checks use API 36 x86 and a fake engine.
`android-notification-history-20261205` · `android-startup-states-20261205`

Linux desktop GUI, renderer, CLI and Iris component checks passed 72 tests
at `c3b41a30`, with seven intentionally ignored. The normal QEMU build at
`baf41c3e` passed all 78 native unit cases on stock 16 KiB ARM64 Android.
It remains a dispatched build with an emulator RUNPATH packaging defect,
so it does not qualify the release APK. Real guest, Pixel and native
Windows/macOS acceptance remain separate.
`android-desktop-gui-cli-c3b41a30-20261205` ·
`android-qemu-build-baf41c3e-20261205/device-16k`

The branch includes main `aef841bd` and the normal QEMU archive consumer.
The combined host checks passed 735 Rust tests with 19 ignored, 12 archive
tests and formatting. The matching x86 app and AndroidTest sources compiled
after adapting four settings fixtures to main's host-GPU field. It passed
208 JVM tests and seven runtime-data and shortcut checks.
`android-qemu-6-integration-20261205/final-combined` ·
`android-diagnostics-groups-20261205`

The real JNI and Iris runner at `3a2532a3` also linked for ARM64/API 30
with 16 KiB alignment. A later Windows GNU check found and fixed the
snapshot export platform guards, then passed for the shared Rust
components. These results do not establish native Windows/macOS UI or
the next signed Android APK.
`android-arm64-native-3a2532a3-20261205` ·
`android-qemu-6-integration-20261205/windows-cross-check`

Diagnostics now has a no-machine destination with the shared Core groups.
Its copy, restore, error and fake guest-return checks passed. Four actual
window captures cover its no-machine state at compact and expanded widths
in light and dark. The disconnected-service test uses a saved-state seam
and simulated callback. The pointer test verifies relative movement,
absolute center mapping, mouse buttons and keys through SurfaceView and
Activity recreation and a Console round trip. It uses direct synthetic
view events, a fake engine and opt-in copy rendering. Actual ARM64 OS input
and repaired hardware-display recovery remain release checks.
`android-diagnostics-groups-20261205` · `android-pointer-resume-20261205`

The final Library controls passed three focused cases and actual compact and
expanded light/dark captures, including safe content bounds and the long last
row above the floating action. The collapsed guest handle failed its baseline
centering check, then passed 48 dp bounds, centering and painted contrast in
both themes. About passed seven cases and its native surface passed seven,
including an actual native first frame, fallback, successive keyboard/mouse
scene selection and blocked-worker recreation. These API 36 x86 checks use a
fake machine engine. The combined ARM64 candidate, build 1155 from `c5cfb3e5`,
passed release lint and 207 JVM tests, and AndroidTest compiled. The stage
contains the canonical machine artwork and About scenes. On 16 KiB ARM64
Android, the exact signed APK reached the IRIX 5.3 graphical login and moved
the guest cursor. Diagnostics recorded 136 frames, 15,860 imported lines
and zero viewer CPU pixel copies with copy mode off. Audible playback,
guest networking, shared-folder writes and the complete release matrix
remain open. A subsequent Home/return preserved the guest but lost the
display after a Vulkan import timeout. Normal Screen reopening recovered
it. Pause and Resume preserved the guest, and keyboard input reached the
greeter. One root login with no password supplied reached the IRIX desktop.
The repaired APK's automatic display recovery still needs qualification.
`android-combined-1155-20261205` ·
`android-candidate-1155-20261205/lab-arm64-16k`
`android-library-chrome-20261205` · `android-guest-toolbar-collapsed-20261205` ·
`android-about-native-cube-20261205`

The earlier reviewed Android app compiled with matching fake JNI and
passed 199 JVM tests. The app and instrumentation APKs assembled. These x86
checks establish app behavior with controlled fixtures. They do not
qualify the ARM64 runtime or real guest I/O.

The latest affected device checks passed for concurrent sessions and
audio focus, denied notifications, Pause and Stop during service startup,
and console switching between two machines. Compact and narrow tablet
picture actions, the Power menu, live Force quit, About report copying,
the CHD choices, foreground media staging and Delete also passed.
The display positive control required an explicit copy preference before
presenting a CPU-backed fixture frame.

The rebuilt app passed the Activity restoration sequence. Returning from
both Settings and Diagnostics restored the displayed, ready guest,
console panel and fullscreen. Show console and terminal recreation also
passed. Compact light and dark panel captures passed, as did expanded
dark after the fixture used Android's routed Back input for the dialog.
CPU panel geometry passed in both widths and themes, and the saving
overlay and console panel checks passed.
`android-guest-return-fixed-20261204` · `android-toolbar-dialog-20261204` ·
`android-cpu-panel-20261204`

The separate backend-disabled native build passed the hardware-unavailable
case with copying off and serial access intact. A different expanded-light
run stopped with native status `-7`, meaning the Rust C boundary caught
a panic. Its operation and panic text are not yet captured. That native
failure remains open and the full screen matrix is not qualified.
`android-hardware-unavailable-ui-20261204` ·
`android-toolbar-dialog-20261204`

Earlier source-pinned Core and FFI checks passed 342 tests with eight ignored.
CLI and bindings Clippy,
Rust formatting, generated tokens and the C consumer smoke check passed.
The full default workspace command had 1,096 passes, 38 ignored and one
failure: rewriting the runtime lock drops the Android CHD capability.
The QEMU release developer owns that fix. The required workspace check
remains open until the fix lands.
`android-core-regression-20261204`

The Stage API rebase at `94228da0`, with the shortcut-test expectations
committed in `2b6b0188`, passed 298 Core tests with one platform-trash case
ignored, four app-string tests and seven operation tests. The default FFI
library suite passed 16 tests, and its fake-engine Stage API check passed one
focused case. Core, default FFI and CLI compile checks passed. These host
checks leave Android runtime and the later desktop GPU-slot integration open.
`android-rebased-core-regression-20261205`

The real ARM64 JNI library and Iris runner built at API 30 with 16 KiB
LOAD alignment. The corrected private acceptance APK includes the Activity
return fix and passed package verification. Its 56 staged native files
matched their inputs byte for byte. Its installed bytes were verified on
the ARM64/16 KiB lab. The production UI created an Indy from the supplied
PROM and CHD through Android Files. Guest boot and a user test handoff
remain open. The current QEMU pin remains until the normal Android
release archive is published.
`android-arm64-real-native-20261204` ·
`android-arm64-iris-return-fixed-apk-20261204`

Native display component checks passed for retained buffers, lease drain,
Fit and cropped 2× presentation on the same buffer. These used the x86
4 KiB emulator and synthetic frames. Qualify the released QEMU producer
and both real guests separately.
`android-ahb-regression-20261204`

## Remaining app behavior and device checks

Firmware repair and Add disk now use foreground transfers. Add disk
includes the CHD write-policy choice. Verify both on the installed
candidate. Shares use the app's switch and NFS service at `10.98.0.4`.
Mount and write a share from IRIX and check the same bytes in Android
Files. The published Iris write observer is pinned, but its Android
storage-failure notice still needs a real device check.
[Firmware design][firmware-design] · [Settings design][settings-design] ·
[Shared-folder design][screenshot-design]

Ready-disk creation uses a user-initiated download job on API 34 and later.
Other transfers retain the foreground service and its data-sync timeout.
Five focused API 36 x86 tests passed for job registration, URI grant and job
configuration, stale run IDs, queued cancellation and scheduler acceptance.
A real download, system stop, process restart and firmware access after
Activity destruction remain acceptance checks.
`android-ready-download-job-20261205`

Predictive pane transitions have dispatcher and destination checks, with
system edge-gesture delivery still open. Toolbar actions now
reset the four-second hide deadline, while open menus, the keyboard and
accessibility retain their existing holds. The running screen requests narrow
Back exclusions over at most the bottom 200 dp of the device edges it touches,
then restores earlier rectangles when it leaves. The candidate passed two
geometry checks and four API 36 x86 component checks against an identical
baseline test APK. Mounted two-pane and real guest gesture checks remain open.
`android-guest-toolbar-verification-20261205`

Phone Screen and Console Back return to Library in one action, including phone
fullscreen. Tablet fullscreen exits first. Restored setup identity, memory and
disk choices ask for confirmation even before the selected offering reloads.
The predictive handler and cached preview passed 31 JVM checks and four API 36
x86 component checks. A separate real fake-guest view check passed movement,
cancellation, guest input and keep-running assertions through the AndroidX
dispatcher. The system gesture positive control also failed in Settings, so
actual edge-gesture delivery remains open.
`android-predictive-back-jvm-20261205` · `android-predictive-back-routes-20261205`
`android-predictive-surface-dispatcher-20261205`

Network and screenshot messages now use Core copy at the UI boundary. Screenshots
use the desktop filename template with the current locale. Focused naming and
network state tests passed 12 cases before the final locale API selection;
the integrated build still needs to cover that exact source. MediaStore
same-second duplicate-name handling remains a device check.
`android-core-copy-20261205` · `android-screenshot-locale-20261205`

The console bundles JetBrains Mono and measures its cell width and baseline.
Its cursor blinks at 530 ms while active and stays steady when animations are
disabled. The lifecycle and metrics fixture passed two checks on API 36 x86.
A separate real terminal-canvas check reproduced a half-width underline on a
wide character and passed after the fix. The credits suite passed 14 tests.
Styled glyph alignment, the actual system motion setting and real guest
rendering remain device checks.
`android-console-typography-20261204` · `android-wide-underline-20261204`

Android's system keyboard shortcuts helper is implemented through
`onProvideKeyboardShortcuts`, using the Core's shortcut groups. Its remaining
work is device verification. The native startup cube, static fallback and
reduced-motion transition are implemented. Core now supplies a 90-second
No picture deadline through the existing shown field. Its clock and FFI
checks pass. The integrated Activity passed the actual quiet deadline, Pause
before a picture and counter-invalidation checks with the predictive Back
code. A separate generation regression also passed after protecting a newer
Console choice from an older refresh. The Library now uses a collapsing Material app bar and floating New machine
action, with a trailing Start control on tablets. About uses the shared native
cube and scene renderer with a photo/still fallback.
`android-no-picture-core-20261205` · `android-quiet-screen-deadline-20261205` · `android-stale-tab-refresh-20261205`
[Foreground service design][foreground-design] · [Back design][back-design] ·
[Keyboard design][keyboard-design] · [Library design][library-design] ·
[About design][about-design] · [Console design][console-design]

Finish the complete light and dark screenshot matrix in actual compact
and expanded windows. Earlier fake-engine runs captured 25 states in
both widths and themes, but the latest controls and Activity restoration
need matched captures. Large text and RTL across the remaining screens,
fallback colours, physical resizing, TalkBack, pointer capture, first-picture handoff and the native
cube remain device checks.
`android-no-picture-20261203` · `android-library-row-menu-20261203` ·
`android-machine-failure-screens-20261203` ·
`android-starting-console-20261203`

Verify concurrent Indy and Octane2, per-machine notifications, memory
release, process-death recovery and first-NAT permission continuation on
API 37. CPU copy display stays opt-in. Background, thermal, sound,
networking and guest display acceptance require the exact ARM64 candidate.
[Lifecycle design][lifecycle-design] · [Device-state design][device-design] ·
[Android release checks](plan.md#android-release-checks)

## ARM64 Android emulators

The fresh Android 37.2 lab reached boot completion on an `aarch64` kernel,
`arm64-v8a` and 16,384-byte pages with the verified Next Generation backend.
Its four startup watchdog restarts remain recorded. A later system-server
restart left package and activity services unavailable despite the persisted
boot-completion property. An ordinary restart using the initialized
userdata reached mounted user storage and allowed the verified APK to
install and import an Indy. The
guest remains stopped while the host emulator networking is corrected.
`android-test26-20261203/lab-readiness-20261204/fresh-avd-boot`

- On 4 KiB Android, Preview 14 reached Indy graphical and serial login,
  moved the guest pointer and returned to Stopped after Power off.
  Diagnostics counted 13,363 imported lines and zero viewer CPU-copied
  pixel bytes. Test 17 restored the Octane firmware display after a
  Console round trip. [Preview test evidence](plan.md#test-evidence)
- On 4 KiB Android, Test 18 accepted Octane serial commands and restored
  the X root image after returning from Console. Diagnostics counted
  25,976 imported lines and zero viewer CPU-copied pixel bytes.
  `android-test18-20261203`
- On 4 KiB Android, Test 25 reached Octane IRIX 6.5.30 serial login.
  Returning from Android Home kept the same QEMU process. Power off
  stopped the runner and QEMU, preserved the CHD hash and retained a
  guest write across restart. `android-test25-20261203`
- Test 26 displayed IRIX graphics on 4 KiB Indy and reached the safe
  power-off screen. The lab ran with host audio disabled. On 16 KiB
  Android, Test 26 imported the Octane media and displayed firmware.
  QEMU crashed during a disk read before IRIX login. The standalone
  coroutine test and synthetic AAudio checks have their own receipts.
  A complete 16 KiB Octane boot and audible guest output remain open.
  `android-test26-20261203` · `android-coroutine-probe-20261203` ·
  `android-platform-audio-20261204`

On 16 KiB ARM64 Android, the release check calls for the five QEMU
test binaries covering coroutines, the thread pool, asynchronous I/O,
multithreaded asynchronous I/O and block I/O threads. Octane2 must
then reach IRIX login from a direct CHD and over NBD, with background
running and resume verified. Iris Indy must reach IRIX login and
mount and write a shared folder on the ARM64 candidate. Confirm
changing guest frames with zero viewer CPU-copied pixel bytes on
both engines. The published archive and its 178-offering catalogue have
been inspected. The runtime pin transition and exact APK qualification
remain open. [Android release checks](plan.md#android-release-checks)

Earlier ARM64 previews reached outbound DNS and TCP from both guests.
The candidate still needs both network paths checked across network
changes, Private DNS and VPN, plus offline operation. Verify default
background running, optional background pause, thermal pause and
Resume, and audible guest sound on the candidate.
[Guest test evidence](plan.md#test-evidence) ·
[Release checks](plan.md#verification-and-release)

## Current native graphics and Diagnostics checks

The foreign-pixel and incomplete-fence native controls passed on stock
ARM64 Android 37.2 with 16 KiB pages. Their renderer source matches
`42e9d405`. PixelPattern remains unqualified: the first client lost its
result after timing out, and the longer retry ended with an Android
startup ANR before the test case started. Current Diagnostics
also ended with startup ANRs before any compact or expanded
case ran. A plain AndroidX empty activity reached the foreground.
The current x86 KVM fixture later passed all eight Diagnostics cases:
four at 360 dp and four at 640 dp, including report copy, the fold,
no-machine groups, error handling and tablet dismissal. All twelve
light/dark captures verified and were visually inspected. This tests
synthetic component data. ARM64 deployment and the final APK remain
separate acceptance checks. The diagnostic-only APKs contain no machine runtime.

```text
/storage/nvme/origami/evidence/android-final-fixes-20261205/arm64-fixed/native-controls-7243ae0/retained-four-vcpu/
/storage/nvme/origami/evidence/android-current-diagnostics-20261206/
/storage/nvme/origami/evidence/android-current-diagnostics-x86-device-20261206/
```

## Physical devices

James reported that a preview opened on Pixel Tablet and that an Octane
run produced the boot chime and a picture rotated 90 degrees. The
rotation fix needs a tablet retest. Qualify the exact 0.8.0 APK and
its update path with the maintained signer on the Pixel phone and
tablet. Cover both guests, physical input, audible output, networking
and shared files, background and thermal controls, zero-copy display,
clean stop and persistent guest writes.
The release candidate also requires a Google Play pre-launch report.
[Pixel test handoff](plan.md#pixel-test-handoff) ·
[Android release checks](plan.md#android-release-checks)

[lifecycle-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#96-several-machines-and-memory
[process-death-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#93-process-death-and-what-the-user-sees-on-return
[files-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#102-getting-files-in
[firmware-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#104-firmware
[storage-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#106-space-warnings
[backup-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#101-where-the-library-lives
[foreground-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#91-the-foreground-service
[picture-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#7-picture-orientation-full-screen-and-windows
[input-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#62-hardware-mouse-and-touchpad
[keyboard-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#64-keyboard
[talkback-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#121-talkback-and-accessibility-services
[back-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#43-back
[screen-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#54-running-machine-the-screen
[screenshot-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#105-shared-folders-and-screenshots
[audio-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#8-audio
[setup-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#57-new-machine
[device-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#11-device-wide-states
[settings-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#59-machine-settings
[library-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#51-library
[about-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#513-about-origami
[console-design]: https://git.octanix.dev/jamesb/origami-design/src/commit/908862d21d09f2ecef6a7a267105dcd1ca79dca7/ux/design/android/DESIGN-android.md#55-console
