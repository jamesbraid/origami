#!/bin/sh
# usage: instrumented-emulator.sh NAME WIDTH HEIGHT DENSITY PORT: boot an x86_64 Android 14 AVD, print its serial.
# Stop it with `adb -s emulator-PORT emu kill`; killing the launcher in NAME.pid leaves the emulator running.
set -eu
name=$1 width=$2 height=$3 density=$4 port=$5
: "${ANDROID_HOME:?set ANDROID_HOME}" "${ANDROID_AVD_HOME:?set ANDROID_AVD_HOME}"
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
image='system-images;android-34;google_apis;x86_64'
[ -d "$ANDROID_HOME/emulator" ] && [ -d "$ANDROID_HOME/system-images" ] || "$here"/sdk.sh emulator platform-tools "$image"
test -w /dev/kvm || { echo "no usable /dev/kvm" >&2; exit 1; }
dir=$ANDROID_AVD_HOME/$name.avd
rm -rf "$dir"
mkdir -p "$dir"
printf 'path=%s\ntarget=android-34\n' "$dir" > "$ANDROID_AVD_HOME/$name.ini"
cat > "$dir/config.ini" <<CFG
AvdId=$name
abi.type=x86_64
disk.dataPartition.size=8G
hw.cpu.arch=x86_64
hw.cpu.ncore=${EMULATOR_CORES:-4}
hw.gpu.enabled=yes
hw.gpu.mode=swiftshader_indirect
hw.keyboard=yes
hw.lcd.density=$density
hw.lcd.height=$height
hw.lcd.width=$width
hw.ramSize=${EMULATOR_MEMORY:-4096}
hw.sdCard=no
image.sysdir.1=system-images/android-34/google_apis/x86_64/
tag.id=google_apis
target=android-34
CFG
adb=$ANDROID_HOME/platform-tools/adb
$adb start-server > /dev/null
"$ANDROID_HOME"/emulator/emulator -avd "$name" -port "$port" -no-window -no-audio -no-boot-anim -no-snapshot -no-metrics \
  -gpu swiftshader_indirect -accel on > "$ANDROID_AVD_HOME/$name.log" 2>&1 &
echo $! > "$ANDROID_AVD_HOME/$name.pid"
serial=emulator-$port
pid=$(cat "$ANDROID_AVD_HOME/$name.pid")
timeout 300 $adb -s "$serial" wait-for-device || { echo "$name did not appear within 300 s" >&2; exit 1; }
deadline=$(( $(date +%s) + ${BOOT_SECONDS:-600} ))
until [ "$($adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ]; do
  kill -0 "$pid" 2>/dev/null || { echo "the $name emulator exited; see $ANDROID_AVD_HOME/$name.log" >&2; exit 1; }
  [ "$(date +%s)" -lt "$deadline" ] || { echo "$name did not boot in time" >&2; exit 1; }
  sleep 3
done
echo "$serial"
