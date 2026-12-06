#!/bin/sh
# Verify release assets in DIR and write SHA256SUMS for the files to publish.
# usage: release-assets.sh VERSION DIR [--verify-android]
set -eu
version=$1 dir=$2
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
cd "$dir"
# The thin macOS packages feed the universal ones; they are not releases.
rm -f -- *-macos-arm64.* *-macos-x86_64.*
ls
for file in \
  "origami-cli-$version-linux-arm64.tar.gz" \
  "origami-cli-$version-linux-x86_64.tar.gz" \
  "origami-cli-$version-macos-universal.tar.gz" \
  "origami-cli-$version-windows-arm64.zip" \
  "origami-cli-$version-windows-x86_64.zip" \
  "origami-$version-linux-arm64.tar.gz" \
  "origami-$version-linux-x86_64.tar.gz" \
  "origami-$version-macos-universal.zip" \
  "origami-$version-windows-arm64.zip" \
  "origami-$version-windows-x86_64.zip" \
  "origami-$version-windows-arm64-setup.exe" \
  "origami-$version-windows-x86_64-setup.exe"
do
  if [ ! -f "$file" ]; then
    printf 'Missing release asset: %s\n' "$file" >&2
    exit 1
  fi
done
# A dirty or untagged build would be named for the commit instead.
for f in origami-*; do
  case $f in
    origami-cli-"$version"-* | origami-"$version"-*) ;;
    *) echo "$f is not named for $version" >&2; exit 1 ;;
  esac
done
if [ "${3:-}" = --verify-android ]; then
  python3 "$here/verify-android-release.py" "$version" "$PWD"
fi
sha256sum -- origami-* > SHA256SUMS
sha256sum --check SHA256SUMS
