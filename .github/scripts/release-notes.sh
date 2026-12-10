#!/bin/sh
# Print the CHANGELOG.md section of VERSION; a suffixed 0.8.0-rc1 takes its release's, 0.8.0.
# usage: release-notes.sh VERSION [CHANGELOG]
set -eu
version=${1%%-*} changelog=${2:-CHANGELOG.md}
notes=$(awk -v v="$version" '$0 == "## " v || index($0, "## " v " - ") == 1 {on=1; next} /^## / {on=0} on' "$changelog")
if ! printf %s "$notes" | grep -q '[^[:space:]]'; then
  echo "$changelog has no ## $version section" >&2
  exit 1
fi
printf '%s\n' "$notes"
