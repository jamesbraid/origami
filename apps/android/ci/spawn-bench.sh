#!/bin/sh
# usage: spawn-bench.sh OUT_DIR: start /system/bin/true 30 times under cold arm64 code on ANDROID_SERIAL's emulator; each must exec in 15 s.
# Builds its own arm64 fake-engine debug app; needs ANDROID_HOME, the Android Rust targets and a booted x86_64 emulator.
set -eu
out=${1:?usage: spawn-bench.sh OUT_DIR}
: "${ANDROID_HOME:?set ANDROID_HOME}"
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
adb=$ANDROID_HOME/platform-tools/adb
[ -z "${ANDROID_SERIAL:-}" ] || adb="$adb -s $ANDROID_SERIAL"
pkg=fans.irix.origami.debug
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
adb_out=$out
adb_phase=setup
. "$(dirname -- "$0")/adb-bound.sh"
work=$out/stage
rm -rf "$work"
mkdir -p "$work"

# The service and the benchmark are all the app has to run, so the engine is the fake one.
target=${CARGO_TARGET_DIR:-$repo/target}/aarch64-linux-android/debug
(cd "$repo" && cargo xtask ndk-cargo build --locked -p origami-spawn-bench --lib)
mkdir -p "$work/natives/arm64-v8a" "$work/jniLibs/arm64-v8a" "$work/assets/qemu"
cp "$target/libspawnbench.so" "$work/natives/arm64-v8a/"
(cd "$repo" && cargo xtask ndk-cargo build --locked -p origami-ffi --lib --no-default-features --features fake,render)
cp "$target/liborigami_ffi.so" "$work/jniLibs/arm64-v8a/"
(cd "$repo" && cargo xtask bindings kotlin --out "$work/kotlin" --library "$target/liborigami_ffi.so")
echo '{}' > "$work/assets/qemu/release.json"
(cd "$repo"/apps/android && ./gradlew --no-daemon -Pkotlin.compiler.execution.strategy=in-process \
  -PorigamiDebugApp=true -PorigamiArtifacts="$work" -PorigamiTestNatives="$work/natives" \
  :app:assembleDebug :app:assembleDebugAndroidTest)
apk=$(ls "$repo"/apps/android/app/build/outputs/apk/debug/*.apk)
tests=$(ls "$repo"/apps/android/app/build/outputs/apk/androidTest/debug/*.apk)

# Both APKs carry the checked-in debug key, so they share a signer.
adbt 300 install --user current -r "$apk" > /dev/null
adbt 300 install --user current -r -t "$tests" > /dev/null
adbt 30 logcat -c
adb_phase=bench
# A start that hangs ends with the instrumentation, so keep what the processes were doing while it ran.
(while sleep 5; do { date +%T; $adb shell ps -A -o PID,PPID,STAT,WCHAN:20,ETIME,NAME | grep -i origami; } >> "$out/ps.txt" 2>&1; done) &
sampler=$!
adb_clamp "${SPAWN_BENCH_TIMEOUT:-1800}" bench
status=0
timeout -k 30 "$adb_secs" $adb shell am instrument -w -r \
  -e spawnBench true -e spawnBenchStarts "${SPAWN_BENCH_STARTS:-30}" -e spawnBenchSeconds "${SPAWN_BENCH_SECONDS:-15}" \
  -e class fans.irix.origami.SpawnBenchTest "$pkg".test/androidx.test.runner.AndroidJUnitRunner > "$out/instrument.txt" 2>&1 || status=$?
adbt 60 logcat -d > "$out/logcat.txt" || true
kill "$sampler" 2>/dev/null || true
cat "$out/instrument.txt"
grep -q "^OK (1 test)" "$out/instrument.txt" || status=1
adbt 60 shell am force-stop "$pkg" || true
exit "$status"
