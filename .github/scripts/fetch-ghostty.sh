#!/bin/sh
# Fetch the Ghostty commit that libghostty-vt-sys pins into $1 and point the crate's build at it.
set -eu
commit=a887df42c56f6de86c0fe6da9c4eeca37931e083
dir=$1
rm -rf "$dir"
git init -q "$dir"
tries=5
until git -C "$dir" fetch -q --depth 1 https://github.com/ghostty-org/ghostty.git "$commit"; do
    tries=$((tries - 1))
    [ "$tries" -gt 0 ] || { echo "could not fetch Ghostty $commit" >&2; exit 1; }
    sleep 10
done
git -C "$dir" checkout -q "$commit"
echo "GHOSTTY_SOURCE_DIR=$dir" >> "$GITHUB_ENV"
