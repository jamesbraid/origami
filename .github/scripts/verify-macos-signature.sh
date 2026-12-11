#!/bin/bash
# Check every Mach-O under PATH: a strict signature, a Developer ID Application authority from
# TEAM_ID with the hardened runtime, and notarization. Prints each file; exits 1 if any fails.
# usage: verify-macos-signature.sh TEAM_ID PATH
set -u
team=$1 root=$2
bad=0
while IFS= read -r f; do
  case $(file -b "$f") in *Mach-O*) ;; *) continue ;; esac
  info=$(codesign -dvv "$f" 2>&1)
  why=
  codesign --verify --strict "$f" 2>/dev/null || why="$why not validly signed;"
  grep -q '^Authority=Developer ID Application' <<<"$info" || why="$why not a Developer ID Application authority;"
  grep -qx "TeamIdentifier=$team" <<<"$info" || why="$why team is not $team;"
  grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$info" || why="$why no hardened runtime;"
  # The assessment looks the ticket up online, which the requirement check alone does not.
  spctl -a -vv -t install "$f" 2>&1 | grep -q 'source=Notarized Developer ID' || why="$why not assessed as notarized;"
  codesign --verify --strict -R=notarized "$f" 2>/dev/null || why="$why requirement notarized fails;"
  if [ -n "$why" ]; then echo "REJECTED $f:$why"; bad=$((bad + 1)); else echo "accepted $f: $(grep -m1 '^Authority=' <<<"$info")"; fi
done < <(find "$root" -type f)
echo "$bad Mach-O files rejected"
[ "$bad" = 0 ]
