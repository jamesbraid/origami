#!/bin/sh
# Generate Kotlin bindings from the Android library that will be packaged.
# Usage: gen.sh OUT_DIR LIBRARY
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../../../.." && pwd)
out=${1:?usage: gen.sh OUT_DIR LIBRARY}
lib=${2:?usage: gen.sh OUT_DIR LIBRARY}
lib=$(CDPATH= cd -- "$(dirname -- "$lib")" && pwd)/$(basename -- "$lib")
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
cd "$repo"
exec cargo run --quiet --locked -p origami-ffi --no-default-features --features fake \
    --bin uniffi-bindgen -- generate --library "$lib" --language kotlin --no-format --out-dir "$out"
