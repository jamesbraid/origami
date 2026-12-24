#!/bin/sh
# The Forgejo job's steps, run directly as root in a Debian trixie (or newer)
# container: install packages and Rust, lint, build, unit-test, fetch the pinned
# QEMU runtime and run the scenarios on lavapipe under Xvfb, then the pointer
# scenario under sway. The job's runner has no podman, which is why this
# exists beside linux.sh.
#
# usage: native.sh SCRATCH [scenario...]     (default: first-light settings popout)
# The build needs zig 0.15 on PATH; the jobs install it first.
#
# SHOTS_ONLY=1 skips the lint, the unit tests and the pointer scenario: the
# screenshots workflow wants the build and the named scenario alone.
# SHARD=I/N runs every Nth session from the Ith (counting from 0), so N jobs split
# the sessions. BUILD_ONLY=1 stops before the sessions and leaves what they need in
# SCRATCH/built.tar; with that file in SCRATCH, PREBUILT=1 runs them and builds nothing.
set -eu
S=$(mkdir -p "$1" && cd "$1" && pwd); shift
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
SCEN=${*:-first-light settings engines modules layout upgrade popout sidebar diagnostics console headless hidpi forms remove shortcuts empty drops row-state cards captures-misc captures-alerts captures-saving captures-leftrunning restore stopped keys library-close install hinv versions stop-captured late-resize capture-refused supplied-prom crash-report}
mkdir -p "$S/cache" "$S/work" "$S/out"
CHECKS=1
[ -z "${SHOTS_ONLY:-}" ] || CHECKS=

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends $(grep -v '^#' "$HERE/packages.txt")
build() {
if ! command -v cargo >/dev/null 2>&1; then
  curl --fail --show-error --silent --proto '=https' --tlsv1.2 https://sh.rustup.rs -o "$S/rustup-init.sh"
  sh "$S/rustup-init.sh" -y --profile minimal --component clippy --default-toolchain stable
  PATH="$HOME/.cargo/bin:$PATH"
fi
export CARGO_TARGET_DIR="$S/target"
cd "$ROOT"
# The app embeds the machine pictures, which xtask makes from the pinned archive.
cargo xtask stills
[ -z "$CHECKS" ] || cargo clippy --locked -p origami-gtk --features iris --all-targets -- -D warnings
# iris is hosted by the origami runner, so both are built with it.
cargo build --locked --release -p origami-gtk -p origami --features origami-gtk/iris,origami-gtk/selftest,origami/iris
cargo build --locked --release -p origami-gtk --features test-tools --bin vptr
[ -z "$CHECKS" ] || cargo test --locked -p origami-gtk -p origami-terminal
# The renderer's GPU tests, on lavapipe; elsewhere they skip without an adapter.
[ -z "$CHECKS" ] || VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json ORIGAMI_REQUIRE_GPU=1 cargo test --locked -p origami-render
cargo xtask runtime --platform linux-x86_64
rm -rf "$S/rt" && mkdir -p "$S/rt"
cp -rL "$S/target/runtime/linux-x86_64/tree/libexec" "$S/target/runtime/linux-x86_64/tree/share" "$S/rt/"
}
if [ -n "${PREBUILT:-}" ]; then tar -xf "$S/built.tar" -C "$S"; else build; fi
if [ -n "${BUILD_ONLY:-}" ]; then
  tar -cf "$S/built.tar" -C "$S" rt target/release/origami-gtk target/release/origami target/release/vptr
  exit 0
fi

ALL="$SCEN hidpi-2x behaviour behaviour-2x hidpi-sway-1.25x sharp-sway-1.5x sharp-sway-1.25x hidpi-sway-2x pointer-sway"
. "$HERE/shard.sh"

run() { # NAME MODE SCENARIO
  mine "$1" || return 0
  rm -rf "$S/work/$1" "$S/out/$1"
  mkdir -p "$S/work/$1" "$S/out/$1"
  VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json GTK_A11Y=none RUST_BACKTRACE=1 \
  APP="$S/target/release/origami-gtk" VPTR="$S/target/release/vptr" WORK="$S/work/$1" \
  ORIGAMI_BIN="$S/target/release/origami" ORIGAMI_RUNTIME_DIR="$S/rt/libexec/origami" ORIGAMI_CACHE_DIR="$S/cache" \
    sh "$HERE/session.sh" "$S/out/$1" "$2" "$3"
}
for sc in $SCEN; do run "$sc" x11 "$sc"; done
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || GDK_SCALE=2 XVFB_SCREEN=3200x2600 run hidpi-2x x11 hidpi
# The behaviour table at 1x and 2x, on a screen big enough for its larger rows.
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || XVFB_SCREEN=3200x2400 run behaviour x11 behaviour
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || GDK_SCALE=2 XVFB_SCREEN=4200x3000 run behaviour-2x x11 behaviour
# Fractional display scales under sway: Fit resized once at device resolution, then Actual Size fullscreen on an output
# sized so the view is a device pixel or two over the picture (885x683 logical at 1.5, 1028x821 at 1.25).
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || (SWAY_OUTPUT="resolution 2400x1500 scale 1.25" run hidpi-sway-1.25x sway hidpi)
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || (SWAY_FULLSCREEN=1 SWAY_OUTPUT="resolution 1701x1125 scale 1.5" run sharp-sway-1.5x sway sharp)
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || (SWAY_FULLSCREEN=1 SWAY_OUTPUT="resolution 1635x1110 scale 1.25" run sharp-sway-1.25x sway sharp)
# Scale 2 under sway, sized so Fit comes out at exactly two device pixels per guest pixel.
[ -n "${SHOTS_ONLY:-}" ] || [ -n "${*:-}" ] || (SWAY_OUTPUT="resolution 3400x2242 scale 2" run hidpi-sway-2x sway hidpi)
[ -n "${SHOTS_ONLY:-}" ] || run pointer-sway sway pointer
