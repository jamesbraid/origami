#!/bin/bash
# Visual Studio 2026's C++ headers refuse Zig 0.15's Clang. Build with the 14.44 toolset installed beside them.
set -euo pipefail
paths=$RUNNER_TEMP/zig-libc.txt
zig libc | tr -d '\r' > "$paths"
include=$(sed -n 's/^sys_include_dir=//p' "$paths")
tools=$(cygpath -u "${include%%\\MSVC\\*}\\MSVC")
wanted=$(cd "$tools" && ls -d 14.44.* | tail -1)
sed -i "s/\\\\MSVC\\\\14\.[0-9.]*\\\\/\\\\MSVC\\\\$wanted\\\\/" "$paths"
cat "$paths"
echo "ZIG_LIBC=$(cygpath -w "$paths")" >> "$GITHUB_ENV"
