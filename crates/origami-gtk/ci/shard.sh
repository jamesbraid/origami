# Sourced by native.sh. `mine NAME` succeeds when this job's SHARD=I/N takes session NAME,
# the ALL list being dealt out round robin; with no SHARD every session is mine.
mine() {
  [ -n "${SHARD:-}" ] || return 0
  i=0
  for x in $ALL; do [ "$x" = "$1" ] && break; i=$((i + 1)); done
  [ $((i % ${SHARD#*/})) -eq "${SHARD%/*}" ]
}
