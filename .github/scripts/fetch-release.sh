#!/bin/sh
# Download a release asset (cli, app, setup or apk for a platform) into DIR and check it against its SHA256SUMS, which guards against corruption, not tampering.
# usage: fetch-release.sh TAG KIND PLATFORM DIR; prints the path. Needs GH_TOKEN and GITHUB_REPOSITORY (or REPO).
set -eu
tag=$1 kind=$2 platform=$3 dir=$4
version=${tag#v}
repo=${REPO:-${GITHUB_REPOSITORY:?}}
case $platform in
  linux-*) ext=tar.gz ;;
  windows-*) ext=zip ;;
  macos-*) ext=zip ;;
  android-arm64) ext=apk ;;
  *) echo "unknown platform $platform" >&2; exit 1 ;;
esac
case $kind in
  cli)
    case $platform in macos-*) ext=tar.gz ;; esac
    name=origami-cli-$version-$platform.$ext ;;
  app)
    test "$platform" != android-arm64 || { echo "the Android app is kind apk" >&2; exit 1; }
    name=origami-$version-$platform.$ext ;;
  setup)
    case $platform in windows-*) ;; *) echo "no setup for $platform" >&2; exit 1 ;; esac
    name=origami-$version-$platform-setup.exe ;;
  apk)
    test "$platform" = android-arm64 || { echo "no apk for $platform" >&2; exit 1; }
    name=origami-$version-android-arm64.apk ;;
  *) echo "unknown kind $kind" >&2; exit 1 ;;
esac

mkdir -p "$dir"
gh release download "$tag" --repo "$repo" --pattern SHA256SUMS --pattern "$name" --dir "$dir" --clobber
cd "$dir"
test -f "$name" || { echo "release $tag has no $name" >&2; exit 1; }
# A name that is listed twice or not at all is not checked against anything.
test "$(awk -v f="$name" '$2 == f {n++} END {print n + 0}' SHA256SUMS)" = 1 || { echo "SHA256SUMS of $tag does not list $name once" >&2; exit 1; }
want=$(awk -v f="$name" '$2 == f {print $1}' SHA256SUMS)
if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum -- "$name" | awk '{print $1}'); else got=$(shasum -a 256 -- "$name" | awk '{print $1}'); fi
if [ "$got" != "$want" ]; then
  echo "$name is $got, SHA256SUMS of $tag says $want" >&2
  exit 1
fi
echo "$name $got" >&2
echo "$PWD/$name"
