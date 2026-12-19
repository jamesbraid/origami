#!/bin/sh
# usage: instrumented-run.sh OUT_DIR [CLASS...]: each class alone, then all in one, on ANDROID_SERIAL's device.
# Fails on a failure, hang, dead process or class with no tests; CLASS_TIMEOUT (default 1500 s) bounds each run.
# A silent adb call is a STALLED phase and a run past DEADLINE_SECONDS a DEADLINE one; either saves evidence in OUT and fails.
set -eu
out=${1:?usage: instrumented-run.sh OUT_DIR [CLASS...]}
shift
: "${ANDROID_HOME:?set ANDROID_HOME}"
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
apks=$repo/apps/android/app/build/outputs/apk
adb=$ANDROID_HOME/platform-tools/adb
[ -z "${ANDROID_SERIAL:-}" ] || adb="$adb -s $ANDROID_SERIAL"
pkg=fans.irix.origami
runner=$pkg.test/androidx.test.runner.AndroidJUnitRunner
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
adb_out=$out
. "$(dirname -- "$0")/adb-bound.sh"

adbt 300 wait-for-device
boot_deadline=$(( $(date +%s) + 300 ))
until [ "$(adbt 30 shell getprop sys.boot_completed | tr -d '\r')" = 1 ]; do
  [ "$(date +%s)" -lt "$boot_deadline" ] || { echo "the device did not finish booting within 300 s" >&2; exit 1; }
  sleep 3
done
# Name the device the results come from, so a phone run and a tablet run cannot be mistaken for each other.
device="serial=$(adbt 30 get-serialno | tr -d '\r') model=$(adbt 30 shell getprop ro.product.model | tr -d '\r')"
device="$device sdk=$(adbt 30 shell getprop ro.build.version.sdk | tr -d '\r') abi=$(adbt 30 shell getprop ro.product.cpu.abi | tr -d '\r')"
device="$device $(adbt 30 shell wm size | tr -d '\r' | tail -n 1 | sed 's/: /=/; s/ //g') $(adbt 30 shell wm density | tr -d '\r' | tail -n 1 | sed 's/: /=/; s/ //g')"
echo "# device $device" | tee "$out/device.txt"
adbt 300 install --user current -r -t "$apks/debug/app-debug.apk" > /dev/null
adbt 300 install --user current -r -t "$apks/androidTest/debug/app-debug-androidTest.apk" > /dev/null
# Animations stay on: the predictive-back test needs them, and Compose tests wait for them anyway.
adbt 30 shell settings put global hide_error_dialogs 1
adbt 30 shell settings put system screen_off_timeout 2147483647
# The predictive-back tests need the gesture bar's back inset, and the stock fullscreen prompt would cover the guest.
adbt 30 shell cmd overlay enable com.android.internal.systemui.navbar.gestural > /dev/null
adbt 30 shell settings put secure immersive_mode_confirmations confirmed
adbt 30 shell input keyevent KEYCODE_WAKEUP
adbt 30 shell wm dismiss-keyguard

# The classes that own @Test methods: a file can hold several, named apart from it.
[ $# -gt 0 ] || set -- $(awk '/^(open |abstract |internal )?class [A-Za-z0-9_]+/ { match($0, /class [A-Za-z0-9_]+/); c = substr($0, RSTART + 6, RLENGTH - 6) } /^ *@Test/ { print c }' \
  $(grep -rl '^ *@Test' "$repo"/apps/android/app/src/androidTest) | sort -u)

# One "STATUS class#test" line per test from `am instrument -r`; a test that never finished is CRASH.
tally() {
  awk '
    /^INSTRUMENTATION_STATUS: class=/ { cls = $0; sub(/^[^=]*=/, "", cls) }
    /^INSTRUMENTATION_STATUS: test=/ { test = $0; sub(/^[^=]*=/, "", test) }
    /^INSTRUMENTATION_STATUS_CODE:/ {
      code = $2
      if (code == 1) { open = cls "#" test; next }
      open = ""
      name = (code == 0 ? "PASS" : code == -3 ? "IGNORED" : code == -4 ? "SKIP" : "FAIL")
      print name " " cls "#" test
    }
    END { if (open != "") print "CRASH " open }
  '
}

# Opt-ins this build can satisfy (guest-booting ones need QEMU and a disk). WGPU_DEBUG=0 because the
# emulator's SwiftShader segfaults on the shader debug information wgpu adds in debug builds.
# timeout_msec fails a test stuck past 5 minutes (the slowest whole class takes under 2) with its stack, not the whole run's bound.
opts="-e listener fans.irix.origami.WgpuEnvListener -e fakeRenderer true -e nativeAhbProtocol true -e foregroundImport true -e timeout_msec 300000"

: > "$out/results.txt"
run() { # run LABEL EXTRA_ARGS...: one instrumentation process
  label=$1; shift
  adb_phase=$label
  log=$out/$label${alone:+.$alone}.instrument.txt
  status=0
  adb_clamp "${CLASS_TIMEOUT:-1500}" "$label"
  secs=$adb_secs capped=$adb_capped start=$(date +%s)
  # -k: a wedged adb client that ignores the TERM must not outlast the bound.
  timeout -k 30 "$secs" $adb shell am instrument -w -r $opts "$@" $runner > "$log" 2>&1 || status=$?
  # 137 after the bound is that KILL; sooner, something else (the OOM killer) ended it and it is DIED, not TIMEOUT.
  [ "$status" != 137 ] || [ $(( $(date +%s) - start )) -lt "$secs" ] || status=124
  [ "$status" != 124 ] || [ -z "$capped" ] || adb_fail DEADLINE "$label was still running at the deadline"
  if [ "$status" = 124 ]; then
    # A hung process holds the device; stop it so the next class starts clean.
    adbt 60 shell am force-stop $pkg > /dev/null 2>&1 || true
    adbt 60 shell am force-stop $pkg.test > /dev/null 2>&1 || true
  fi
  adbt 60 logcat -d -b crash > "$out/$label${alone:+.$alone}.crash.txt" 2>&1 || true
  tally < "$log" | sed "s|$pkg\.||; s|^|$label |" | tee -a "$out/results.txt" "$out/tally.tmp"
  if [ "$status" = 124 ]; then echo "$label TIMEOUT" | tee -a "$out/results.txt"
  # A process that died before the first test leaves no status lines at all.
  elif ! grep -q '^INSTRUMENTATION_CODE:' "$log"; then echo "$label DIED" | tee -a "$out/results.txt"
  # A class name that matches nothing runs zero tests and would otherwise pass.
  elif [ ! -s "$out/tally.tmp" ]; then echo "$label NOTESTS" | tee -a "$out/results.txt"
  fi
  rm -f "$out/tally.tmp"
  adbt 30 logcat -c
}

for class in "$@"; do
  adb_phase=$class
  adbt 60 shell pm clear $pkg > /dev/null
  run "$class" -e class "$pkg.$class"
  # Some tests only run when selected alone, so a skipped one gets a process of its own.
  for test in $(awk -v c="$class" '$1 == c && $2 == "SKIP" { sub(/^[^#]*#/, "", $3); print $3 }' "$out/results.txt"); do
    alone=$test
    run "$class" -e class "$pkg.$class#$test"
    alone=
  done
done
adb_phase=together
adbt 60 shell pm clear $pkg > /dev/null
classes=$(for class in "$@"; do printf '%s,' "$pkg.$class"; done)
run together -e class "${classes%,}"

# The last result for a test stands: a rerun of a skipped test replaces its skip.
awk '{ key = $1 " " $3; if ($2 == "DIED" || $2 == "TIMEOUT" || $2 == "NOTESTS") key = $0; if (!(key in seen)) order[++n] = key; seen[key] = $0 } END { for (i = 1; i <= n; i++) print seen[order[i]] }' \
  "$out/results.txt" > "$out/final.txt.body"
{ cat "$out/device.txt"; cat "$out/final.txt.body"; } > "$out/final.txt"
rm -f "$out/final.txt.body"
echo "== $device"
echo "== per class"
for what in PASS SKIP IGNORED FAIL CRASH DIED TIMEOUT NOTESTS; do
  echo "$what $(awk -v w=$what '$1 != "together" && $2 == w' "$out/final.txt" | wc -l)"
done
echo "== together"
for what in PASS SKIP IGNORED FAIL CRASH DIED TIMEOUT NOTESTS; do
  echo "$what $(awk -v w=$what '$1 == "together" && $2 == w' "$out/final.txt" | wc -l)"
done
! awk '$2 == "FAIL" || $2 == "CRASH" || $2 == "DIED" || $2 == "TIMEOUT" || $2 == "NOTESTS" { bad = 1 } END { exit !bad }' "$out/final.txt"
