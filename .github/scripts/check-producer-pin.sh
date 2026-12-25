#!/bin/sh
# Fail when the QEMU in runtime.lock builds its display producer from a tree other than this commit's.
# QEMU pins the app commit it builds the producer from, so a producer fix reaches users only through a repin.
set -eu
tag=$(sed -n '/^\[qemu\]/,/^\[/s/^tag = "\(.*\)"/\1/p' runtime.lock)
wrap=$(curl -fsSL --retry 3 "https://raw.githubusercontent.com/jamesbraid/qemu-sgi-origami/$tag/subprojects/origami-display.wrap")
rev=$(printf '%s\n' "$wrap" | sed -n 's/^revision = //p')
[ -n "$rev" ] || { echo "no producer revision in $tag's origami-display.wrap" >&2; exit 1; }
git cat-file -e "$rev^{commit}" 2>/dev/null || git fetch -q origin "$rev"
paths="crates/origami-display-producer crates/origami-display-wire :!crates/origami-display-producer/tests"
if ! git diff --quiet "$rev" HEAD -- $paths; then
    echo "QEMU $tag builds the display producer from $rev, which differs from this commit's:" >&2
    git diff --stat "$rev" HEAD -- $paths >&2
    echo "Repin it in the QEMU repository (scripts/rust/display-pin.sh), release QEMU and bump runtime.lock." >&2
    exit 1
fi
echo "QEMU $tag builds the display producer from $rev, the same tree as this commit."
