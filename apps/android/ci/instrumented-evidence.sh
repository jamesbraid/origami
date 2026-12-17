#!/bin/sh
# usage: instrumented-evidence.sh OUT WHY: save what a stalled emulator run can still say into OUT/evidence*.txt (device processes in evidence-ps.txt).
# Every call is bounded, and a second call for the same OUT does nothing.
set -u
out=${1:?usage: instrumented-evidence.sh OUT WHY}
why=${2:?usage: instrumented-evidence.sh OUT WHY}
: "${ANDROID_HOME:?set ANDROID_HOME}"
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
adb=$ANDROID_HOME/platform-tools/adb
[ -z "${ANDROID_SERIAL:-}" ] || adb="$adb -s $ANDROID_SERIAL"
. "$here/adb-bound.sh"
mkdir -p "$out"
[ ! -e "$out/evidence.txt" ] || exit 0

b=$(adb_bound 30)
timeout -k 2 "$b" $adb devices -l > "$out/evidence-devices.txt" 2>&1 &
timeout -k 2 "$b" $adb logcat -d -t 5000 > "$out/evidence-logcat.txt" 2>&1 &
timeout -k 2 "$b" $adb shell 'cat /data/anr/*' > "$out/evidence-anr.txt" 2>&1 &
# What runs on the device and what each process waits in (a child stuck before exec shows WCHAN).
timeout -k 2 "$b" $adb shell 'ps -A -o PID,PPID,STAT,WCHAN:20,ETIME,NAME' > "$out/evidence-ps.txt" 2>&1 &
{
  echo "== $why"
  echo "== load"; cat /proc/loadavg; free -m
  echo "== busiest processes"; ps -eo pid,ppid,stat,etime,pcpu,pmem,args --sort=-pcpu | head -40
  echo "== adb and emulator processes"; ps -eo pid,ppid,stat,etime,args | grep -E 'adb|emulator|qemu' | grep -v grep
  for f in "${ANDROID_AVD_HOME:-/nonexistent}"/*.log; do
    [ -f "$f" ] || continue
    echo "== tail of $f"; tail -n 100 "$f"
  done
} > "$out/evidence.txt" 2>&1
wait
