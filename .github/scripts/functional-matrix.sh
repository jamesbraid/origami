#!/bin/sh
# Print the functional boot jobs as a JSON matrix: the commit built archives, or with a release tag every published package.
# usage: functional-matrix.sh [RELEASE_TAG]
set -eu
if [ -z "${1:-}" ]; then
  jq -c -n '[
    {name: "linux", os: "linux", runner: "ubuntu-24.04"},
    {name: "macos", os: "macos", runner: "macos-15"},
    {name: "windows", os: "windows", runner: "windows-latest"}
  ] | map(. + {platform: "", package: "cli"})'
else
  jq -c -n '[
    {os: "linux", platform: "linux-x86_64", runner: "ubuntu-24.04", package: "cli"},
    {os: "linux", platform: "linux-x86_64", runner: "ubuntu-24.04", package: "app"},
    {os: "linux", platform: "linux-arm64", runner: "ubuntu-24.04-arm", package: "cli"},
    {os: "linux", platform: "linux-arm64", runner: "ubuntu-24.04-arm", package: "app"},
    {os: "windows", platform: "windows-x86_64", runner: "windows-latest", package: "cli"},
    {os: "windows", platform: "windows-x86_64", runner: "windows-latest", package: "setup"},
    {os: "windows", platform: "windows-arm64", runner: "windows-11-arm", package: "cli"},
    {os: "windows", platform: "windows-arm64", runner: "windows-11-arm", package: "setup"},
    {os: "macos", platform: "macos-universal", runner: "macos-15", package: "cli", suffix: "arm64"},
    {os: "macos", platform: "macos-universal", runner: "macos-15-intel", package: "cli", suffix: "x86_64"}
  ] | map(. + {name: ([.platform, .suffix, .package] | map(select(. != null)) | join("-"))})'
fi
