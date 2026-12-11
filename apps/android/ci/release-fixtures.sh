#!/bin/sh
# Download the published IP30 PROM and Octane2 IRIX 6.5.30 disk into DIR as ip30prom.bin and octane.chd, hash-checked.
# usage: release-fixtures.sh DIR
set -eu
dir=$1
repo=$(CDPATH= cd -- "$(dirname -- "$0")/../../.." && pwd)
base=$(sed -n 's/^base_url = "\(.*\)"/\1/p' "$repo"/resources/proms.toml)
disk=${OCTANE_DISK:-irix/6.5.30/ip30-uber-961102a8.chd}

fetch() { # fetch URL FILE SHA256
  if [ -f "$2" ] && [ "$(sha256sum "$2" | cut -d' ' -f1)" = "$3" ]; then return; fi
  curl --fail --silent --show-error --location --proto '=https' --retry 4 --output "$2" "$1"
  printf '%s  %s\n' "$3" "$2" | sha256sum --check --quiet -
}

prom=$(awk '/^kind = "ip30-prom"/ {f=1} f && /^path/ {gsub(/.*= "|"/, ""); print; exit}' "$repo"/resources/proms.toml)
prom_sha=$(awk '/^kind = "ip30-prom"/ {f=1} f && /^sha256/ {gsub(/.*= "|"/, ""); print; exit}' "$repo"/resources/proms.toml)
fetch "$base$prom" "$dir/ip30prom.bin" "$prom_sha"
disk_sha=$(curl --fail --silent --show-error --proto '=https' "${base}disks/index.json" \
  | jq -r --arg n "$disk" '.disks[] | select(.name == $n) | .sha256')
test -n "$disk_sha"
fetch "$base$disk" "$dir/octane.chd" "$disk_sha"
ls -l "$dir"
