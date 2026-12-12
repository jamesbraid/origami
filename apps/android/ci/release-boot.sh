#!/bin/sh
# Boot a published APK on an x86_64 emulator that translates arm64 code and run an Octane2 to the IRIX login, then power Octane2s off through the session service. Needs KVM, ANDROID_HOME and Rust.
# usage: release-boot.sh APK OUT_DIR; ANDROID_RELEASE=1 also requires the APK to be validly signed with the ANDROID_CERT_SHA256 certificate.
set -eu
apk=$1 out=$2
: "${ANDROID_HOME:?set ANDROID_HOME}"
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
here=$repo/apps/android/ci
image=${ANDROID_IMAGE:-system-images;android-34;google_apis;x86_64}
serial_seconds=${SERIAL_SECONDS:-1800}
display_seconds=${DISPLAY_SECONDS:-1800}
pkg=fans.irix.origami
export ANDROID_SDK_ROOT=$ANDROID_HOME
export ANDROID_AVD_HOME=${ANDROID_AVD_HOME:-$out/avd}
adb=$ANDROID_HOME/platform-tools/adb
buildtools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)
mkdir -p "$out" "$ANDROID_AVD_HOME"
out=$(CDPATH= cd -- "$out" && pwd)
apk=$(CDPATH= cd -- "$(dirname -- "$apk")" && pwd)/$(basename -- "$apk")
say() { echo "== $*"; }

say "the APK's signature"
if [ -n "${ANDROID_RELEASE:-}" ] && [ -z "${ANDROID_CERT_SHA256:-}" ]; then
  echo "a release boot needs ANDROID_CERT_SHA256, the certificate the APK must carry" >&2
  exit 1
fi
if "$buildtools"/apksigner verify --verbose --print-certs "$apk" > "$out/apksigner.txt" 2>&1; then
  cat "$out/apksigner.txt"
  # Every signer apksigner lists (v2 "Signer #N certificate", v3 "V3.0 Signer: certificate") must be the pinned one.
  certs=$(sed -n -E 's/^(Signer #[0-9]+ certificate|V[0-9.]+ Signer: certificate) SHA-256 digest: //p' "$out/apksigner.txt")
  norm() { printf %s "$1" | tr -d ': ' | tr 'A-F' 'a-f'; }
  if [ -n "${ANDROID_CERT_SHA256:-}" ]; then
    [ -n "$certs" ] || { echo "apksigner named no signer certificate" >&2; exit 1; }
    for cert in $certs; do
      if [ "$(norm "$cert")" != "$(norm "$ANDROID_CERT_SHA256")" ]; then
        echo "signed by $cert, expected $ANDROID_CERT_SHA256" >&2
        exit 1
      fi
    done
    echo "signed by the pinned certificate"
  fi
elif [ -n "${ANDROID_RELEASE:-}" ] || [ -n "${ANDROID_CERT_SHA256:-}" ]; then
  cat "$out/apksigner.txt"
  echo "the APK is not validly signed" >&2
  exit 1
else
  echo "the APK is unsigned (a CI build); no certificate was required"
  unsigned=1
fi
key=$out/test.jks
rm -f "$key"
keytool -genkeypair -keystore "$key" -storepass android -keypass android -alias test -dname CN=test \
  -keyalg RSA -keysize 2048 -validity 30 > /dev/null 2>&1
installable=$apk
if [ -n "${unsigned:-}" ]; then
  installable=$out/signed.apk
  "$buildtools"/apksigner sign --ks "$key" --ks-pass pass:android --out "$installable" "$apk"
fi
"$buildtools"/aapt2 dump badging "$apk" | grep -E "^package:|^sdkVersion|^native-code|vulkan" | tee "$out/badging.txt"

say "the emulator"
sdkmanager=$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager
if [ ! -d "$ANDROID_HOME/emulator" ] || [ ! -d "$ANDROID_HOME/system-images" ]; then
  "$here"/sdk.sh emulator platform-tools "$image"
fi
dir=$ANDROID_AVD_HOME/origami.avd
if [ ! -d "$dir" ]; then
  mkdir -p "$dir"
  printf 'path=%s\ntarget=android-34\n' "$dir" > "$ANDROID_AVD_HOME/origami.ini"
  cat > "$dir/config.ini" <<EOF
AvdId=origami
abi.type=x86_64
disk.dataPartition.size=12G
hw.cpu.arch=x86_64
hw.cpu.ncore=${EMULATOR_CORES:-4}
hw.gpu.enabled=yes
hw.gpu.mode=swiftshader_indirect
hw.keyboard=yes
hw.lcd.density=420
hw.lcd.height=2400
hw.lcd.width=1080
hw.ramSize=${EMULATOR_MEMORY:-6144}
hw.sdCard=no
image.sysdir.1=system-images/android-34/google_apis/x86_64/
tag.id=google_apis
target=android-34
EOF
fi
"$adb" start-server
"$ANDROID_HOME"/emulator/emulator -avd origami -no-window -no-audio -no-boot-anim -no-snapshot -no-metrics \
  -gpu swiftshader_indirect -accel on > "$out/emulator.log" 2>&1 &
emulator=$!
trap 'kill "$emulator" 2>/dev/null || true' EXIT
"$adb" wait-for-device
until [ "$("$adb" shell getprop sys.boot_completed | tr -d '\r')" = 1 ]; do sleep 5; done
"$adb" shell getprop ro.product.cpu.abilist | tee "$out/abilist.txt"
grep -q arm64-v8a "$out/abilist.txt" || { echo "this image does not run arm64-v8a code" >&2; exit 1; }

say "the published APK installs and starts"
"$adb" install --user current -r "$installable"
"$adb" logcat -c
"$adb" shell am start -W -n "$pkg/.MainActivity"
sleep 15
"$adb" shell dumpsys activity activities | grep -E "topResumedActivity" | tee "$out/resumed.txt"
grep -q "$pkg/.MainActivity" "$out/resumed.txt"
"$adb" exec-out screencap -p > "$out/library.png"
"$adb" logcat -d -b crash > "$out/crash.log"
test ! -s "$out/crash.log" || { cat "$out/crash.log"; exit 1; }
"$adb" shell pidof "$pkg" > /dev/null
"$adb" uninstall --user current "$pkg" > /dev/null

say "the guest fixtures"
fixture=$out/fixture
mkdir -p "$fixture"
"$here"/release-fixtures.sh "$fixture"

say "the instrumented tests, with Kotlin bindings built from this checkout"
# The APK's own library is stripped of the metadata the generator reads, so the bindings come
# from the same source built unstripped; the library checks their checksums when it loads.
work=$out/stage
rm -rf "$work"
# Built with the test hooks, which leave the bindings alone, for the broken-display test below.
(cd "$repo" && cargo xtask ndk-cargo build --locked -p origami-ffi --lib --no-default-features \
  --features qemu,iris,render,android-hardware-buffer,android-test-hooks)
"$repo"/crates/origami-ffi/bindings/kotlin/gen.sh "$work/kotlin" \
  "${CARGO_TARGET_DIR:-$repo/target}"/aarch64-linux-android/debug/liborigami_ffi.so
(cd "$repo"/apps/android && ./gradlew --no-daemon -Pkotlin.compiler.execution.strategy=in-process \
  -PorigamiArtifacts="$work" :app:assembleDebugAndroidTest)
tests=$(ls "$repo"/apps/android/app/build/outputs/apk/androidTest/debug/*.apk)
# The test APK and the APK under test must share a signer for instrumentation. Both are re-signed
# with a throwaway key: same dex, resources and native files, only the signature differs.
"$buildtools"/apksigner sign --ks "$key" --ks-pass pass:android --out "$out/resigned.apk" "$apk"
"$buildtools"/apksigner sign --ks "$key" --ks-pass pass:android --out "$out/tests.apk" "$tests"
"$adb" install --user current -r "$out/resigned.apk"
"$adb" install --user current -r -t "$out/tests.apk"

say "Octane2 on the published natives"
"$adb" root > /dev/null || true
"$adb" wait-for-device
"$adb" shell mkdir -p /data/data/$pkg/files/fixture
"$adb" push "$fixture/ip30prom.bin" "$fixture/octane.chd" /data/data/$pkg/files/fixture/
uid=$("$adb" shell stat -c %u /data/data/$pkg | tr -d '\r')
"$adb" shell chown -R "$uid:$uid" /data/data/$pkg/files
"$adb" logcat -c
# The tests give no screenshot of the guest, so take one every 15 seconds while they run.
(n=0; while sleep 15; do n=$((n + 1)); "$adb" exec-out screencap -p > "$out/shot-$(printf %03d $n).png"; done) &
shots=$!
set +e
"$adb" shell am instrument -w -r \
  -e privateGuestDisplay octane2 -e privateGuestDisplayCopy "${COPY_MODE:-false}" \
  -e privateGuestStartSeconds 1800 -e privateGuestDisplaySeconds "$display_seconds" -e privateGuestSerialSeconds "$serial_seconds" \
  -e class fans.irix.origami.HardwareGuestTest#qemuOctane2PresentsGuestPixels \
  "$pkg".test/androidx.test.runner.AndroidJUnitRunner > "$out/instrument.txt" 2>&1
status=$?
set -e
grep -q "^OK (1 test)" "$out/instrument.txt" || status=1
kill "$shots" 2>/dev/null || true
"$adb" logcat -d -s OrigamiGuestDisplay OrigamiLaunch AndroidRuntime TestRunner > "$out/logcat.txt"
"$adb" shell 'cat /data/data/'$pkg'/files/display-octane2-*/*/logs/serial.log' > "$out/serial.log" || true
"$adb" exec-out screencap -p > "$out/octane2.png"

say "Octane2 powers off through the session service"
for case in power-off power-off-busy power-off-broken; do : > "$out/$case.txt"; done
trap 'cat "$out/instrument.txt" "$out/power-off.txt" "$out/power-off-busy.txt" "$out/power-off-broken.txt"
kill "$emulator" 2>/dev/null || true' EXIT
# Each test creates, starts and powers off a machine; a power off must end within STOP_SECONDS.
# A skipped test also prints OK, so each case must log its own stop time.
power_off() { # power_off NAME METHOD BROKEN
  "$adb" logcat -c
  timeout "${POWER_OFF_TIMEOUT:-3600}" "$adb" shell am instrument -w -r \
    -e privateGuestDisplay octane2 -e privateGuestStopSeconds "${STOP_SECONDS:-120}" \
    -e class "fans.irix.origami.HardwarePowerOffTest#$2" \
    "$pkg".test/androidx.test.runner.AndroidJUnitRunner > "$out/$1.txt" 2>&1 || {
    [ $? -ne 124 ] || echo "$1 timed out; one known cause is the x86_64 emulator's arm64 translator wedging a fork, see dev/development.md#booting-a-published-apk" >&2
    "$adb" shell am force-stop "$pkg"
  }
  "$adb" logcat -d -s OrigamiPowerOff Origami OrigamiDisplay AndroidRuntime TestRunner > "$out/$1-logcat.txt"
  grep -q "^OK (1 test)" "$out/$1.txt" && ! grep -q "INSTRUMENTATION_STATUS_CODE: -4" "$out/$1.txt" &&
    grep -q "OrigamiPowerOff.*breakDisplay=$3 stopped in" "$out/$1-logcat.txt" || status=1
}
power_off power-off qemuOctane2PowersOff false
power_off power-off-busy qemuOctane2PowersOffWhileTheServiceIsBusy false
# The broken-display test needs the hook library in place of the published one: it runs the
# debug JNI library built above, not the published natives.
python3 -I - "$out/resigned.apk" "${CARGO_TARGET_DIR:-$repo/target}"/aarch64-linux-android/debug/liborigami_ffi.so \
  "$out/hooked-unaligned.apk" <<'PY'
import sys, zipfile
src, lib, dst = sys.argv[1:]
target = "lib/arm64-v8a/liborigami_ffi.so"
replaced = False
with zipfile.ZipFile(src) as zin, zipfile.ZipFile(dst, "w") as zout:
    for info in zin.infolist():
        if info.filename.startswith("META-INF/") and info.filename.endswith((".SF", ".RSA", ".EC", ".MF")):
            continue
        replaced |= info.filename == target
        data = open(lib, "rb").read() if info.filename == target else zin.read(info)
        entry = zipfile.ZipInfo(info.filename, info.date_time)
        entry.compress_type, entry.external_attr = info.compress_type, info.external_attr
        zout.writestr(entry, data)
sys.exit(0 if replaced else f"{src} has no {target}")
PY
if "$buildtools"/zipalign -f -P 16 4 "$out/hooked-unaligned.apk" "$out/hooked-aligned.apk" &&
  "$buildtools"/apksigner sign --ks "$key" --ks-pass pass:android --out "$out/hooked.apk" "$out/hooked-aligned.apk" &&
  "$adb" install --user current -r "$out/hooked.apk"; then
  power_off power-off-broken qemuOctane2PowersOffAfterTheDisplayFails true
else
  status=1
fi
"$adb" exec-out "cd /data/data/$pkg/files/machines && tar -cf - */logs" > "$out/power-off-machine-logs.tar" || true
exit "$status"
