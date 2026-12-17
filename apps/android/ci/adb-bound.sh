# Sourced after setting $adb and $adb_out: adbt SECONDS ARGS... runs $adb ARGS; a stall, or the end of DEADLINE_SECONDS,
# saves evidence and ends the script with status 1. ADB_BOUND_CAP lowers each bound, for the tests.
adb_ci=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
# The stall can be seen from a $(...) subshell, so it ends the main script by signal.
trap 'exit 1' TERM
# A stall inside `adbt ... 2>&1 | ...` or a redirect to /dev/null must still reach the log.
exec 9>&2
adb_end=
[ -z "${DEADLINE_SECONDS:-}" ] || adb_end=$(( $(date +%s) + DEADLINE_SECONDS ))

adb_bound() {
  if [ -n "${ADB_BOUND_CAP:-}" ] && [ "$1" -gt "$ADB_BOUND_CAP" ]; then echo "$ADB_BOUND_CAP"; else echo "$1"; fi
}

# adb_clamp SECONDS WHAT: set adb_secs to SECONDS or the time left, adb_capped=1 if cut; no time left ends the script,
# since timeout 0 would mean no bound at all.
adb_clamp() {
  adb_secs=$1 adb_capped=
  [ -n "$adb_end" ] || return 0
  _left=$(( adb_end - $(date +%s) ))
  [ "$_left" -gt 0 ] || adb_fail DEADLINE "the deadline passed before $2"
  if [ "$_left" -lt "$adb_secs" ]; then adb_secs=$_left adb_capped=1; fi
}

adbt() {
  _bound=$(adb_bound "$1"); shift
  adb_clamp "$_bound" "adb $*"
  _secs=$adb_secs _capped=$adb_capped _start=$(date +%s)
  _rc=0
  timeout -k 5 "$_secs" $adb "$@" || _rc=$?
  # 137 is the KILL that follows a TERM the client ignored.
  if [ "$_rc" = 124 ] || { [ "$_rc" = 137 ] && [ $(( $(date +%s) - _start )) -ge "$_secs" ]; }; then
    if [ -n "$_capped" ]; then adb_fail DEADLINE "adb $* was still running at the deadline"
    else adb_fail STALLED "adb $* gave no answer in $_secs s"; fi
  fi
  return "$_rc"
}

# adb_fail STALLED|DEADLINE WHAT: mark the phase, save evidence and end the script.
adb_fail() {
  _why="${adb_phase:-setup} $1: $2 at $(date -u +%FT%TZ)"
  echo "$_why" >&9
  mkdir -p "$adb_out"
  echo "${adb_phase:-setup} $1" >> "$adb_out/results.txt"
  "$adb_ci/instrumented-evidence.sh" "$adb_out" "$_why" >&9 || true
  { cat "$adb_out/device.txt" 2>/dev/null || true; cat "$adb_out/results.txt"; } > "$adb_out/final.txt"
  kill -TERM $$
  exit 1
}
