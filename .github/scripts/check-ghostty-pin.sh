#!/bin/sh
# Fail when CI fetches another Ghostty commit than the locked libghostty-vt-sys pins. Run it after cargo has fetched.
set -eu
version=$(sed -n '/^name = "libghostty-vt-sys"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)
commit=$(sed -n 's/^commit=//p' .github/scripts/fetch-ghostty.sh)
for build in "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"libghostty-vt-sys-$version"/build.rs; do
    grep -q "GHOSTTY_COMMIT: &str = \"$commit\"" "$build" || {
        echo "libghostty-vt-sys $version does not pin $commit: update .github/scripts/fetch-ghostty.sh" >&2
        exit 1
    }
done
