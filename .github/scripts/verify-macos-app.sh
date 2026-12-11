#!/bin/bash
# Check a macOS app: a strict deep signature, a Developer ID authority from TEAM_ID with the hardened runtime,
# a stapled ticket and Gatekeeper's "Notarized Developer ID". usage: verify-macos-app.sh TEAM_ID APP
set -u
team=$1 app=$2
bad=0
step() { # step DESCRIPTION COMMAND...
  local d=$1; shift
  if "$@"; then echo "ok: $d"; else echo "FAILED: $d"; bad=1; fi
}
identity() {
  local info; info=$(codesign -dvv "$app" 2>&1)
  grep -q '^Authority=Developer ID Application' <<<"$info" && grep -qx "TeamIdentifier=$team" <<<"$info" &&
    grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$info"
}
notarized() { spctl -a -vv -t exec "$app" 2>&1 | tee /dev/stderr | grep -q 'source=Notarized Developer ID'; }
step "codesign --verify --deep --strict" codesign --verify --deep --strict "$app"
step "Developer ID Application, team $team, hardened runtime" identity
step "stapler validate" xcrun stapler validate "$app"
step "spctl accepts it as Notarized Developer ID" notarized
[ "$bad" = 0 ]
