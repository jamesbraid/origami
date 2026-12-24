#!/bin/zsh
# Build Origami for macOS: the core's FFI library, its Swift bindings from
# UniFFI, then the Swift app compiled against both and wrapped in Origami.app.
# Needs only the command-line tools (swiftc); there is no Xcode project. It
# builds for the host's architecture, arm64 or x86_64, unless ORIGAMI_TARGET is set.
#
#   apps/macos/build.sh
#   APP_OUT=/path/Origami.app          where to put the bundle (default: apps/macos/build)
#   CARGO_TARGET_DIR=...               the Rust build directory (default: <repo>/target)
#   ORIGAMI_TARGET=aarch64-apple-darwin   build for this Rust target instead of the host's
#   ORIGAMI_PRODUCT=/path/to/product   an extracted product archive; its runner, QEMU
#                                      and instigator are copied in so machines can run
#   ORIGAMI_DEFAULT_LIBRARY=DIR        the library folder the app opens unless told otherwise
#   ORIGAMI_FFI_LIBRARY=/path/liborigami_ffi.dylib   use this library instead of building one
#   ORIGAMI_FFI_FEATURES=fake          build the fake engine instead of QEMU (the
#                                      self-test the nightly job runs)
set -eu
here=${0:A:h}
root=${here:h:h}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}
features=${ORIGAMI_FFI_FEATURES:-}
target=${ORIGAMI_TARGET:-}
arch=${${target%%-*}:-$(uname -m)}
arch=${arch/aarch64/arm64}
out=$here/build
mkdir -p $out
cd $root

cargo_features=()
swift_defines=()
if [[ -n $features ]]; then
    cargo_features=(--features $features)
    # The header carries the fake engine's functions (and the self-test's hooks) only under ORIGAMI_FAKE.
    [[ $features == *fake* ]] && swift_defines=(-D FAKE -Xcc -DORIGAMI_FAKE)
fi
dylib=${ORIGAMI_FFI_LIBRARY:-}
if [[ -z $dylib ]]; then
    cargo build --release -p origami-ffi $cargo_features --lib ${target:+--target=$target}
    dylib=$CARGO_TARGET_DIR/${target:+$target/}release/liborigami_ffi.dylib
fi
gen=$out/gen; rm -rf $gen; mkdir -p $gen
bindgen=(--release $cargo_features)
# It only reads the library. Where the build above left no generator to reuse, make a small unoptimised one.
[[ -n $target || -n ${ORIGAMI_FFI_LIBRARY:-} ]] && bindgen=(--no-default-features --features fake)
cargo run -q -p origami-ffi $bindgen --bin uniffi-bindgen -- \
    generate --library $dylib --language swift --out-dir $gen

app=${APP_OUT:-$out/Origami.app}
rm -rf $app; mkdir -p $app/Contents/MacOS $app/Contents/Resources $app/Contents/Frameworks
# Link against a copy whose install name is relative to the bundle.
cp $dylib $app/Contents/Frameworks/liborigami_ffi.dylib
install_name_tool -id @rpath/liborigami_ffi.dylib $app/Contents/Frameworks/liborigami_ffi.dylib
include=$root/crates/origami-ffi/include
swiftc -O -swift-version 5 -target $arch-apple-macos14.0 $swift_defines \
    -o $app/Contents/MacOS/OrigamiApp \
    -Xcc -fmodule-map-file=$gen/origami_ffiFFI.modulemap \
    -Xcc -fmodule-map-file=$include/module.modulemap -I $include \
    $gen/origami_ffi.swift ${(f)"$(find $here/Sources -name '*.swift' | sort)"} \
    -L $app/Contents/Frameworks -lorigami_ffi \
    -Xlinker -rpath -Xlinker @executable_path/../Frameworks \
    -framework SwiftUI -framework AppKit -framework QuartzCore -framework Metal -framework Foundation

cp $root/resources/identity/granite-tile.png $app/Contents/Resources/granite-tile.png
cp $here/Origami.icns $app/Contents/Resources/Origami.icns
# Machine art: the stills at 2x, made from the pinned archive, and the manifest.
(cd $root && cargo xtask stills)
rsync -a --include='*/' --include='*@2x.png' --include='manifest.json' --exclude='*' \
    $root/resources/identity/stills/ $app/Contents/Resources/stills/

# The QEMU engine looks for its programs relative to the executable.
if [[ -n ${ORIGAMI_PRODUCT:-} ]]; then
    cp -R $ORIGAMI_PRODUCT/libexec $app/Contents/libexec
    [[ -d $ORIGAMI_PRODUCT/share ]] && cp -R $ORIGAMI_PRODUCT/share $app/Contents/share
    # The runner (origami) and instigator are looked up beside the executable;
    # the app is not called Origami because macOS file names ignore case.
    cp $ORIGAMI_PRODUCT/bin/* $app/Contents/MacOS/
fi

library_xml=$(print -rn -- "${ORIGAMI_DEFAULT_LIBRARY:-}" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g')
cat > $app/Contents/Info.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Origami</string>
<key>CFBundleDisplayName</key><string>Origami</string>
<key>CFBundleIdentifier</key><string>fans.irix.Origami</string>
<key>CFBundleExecutable</key><string>OrigamiApp</string>
<key>CFBundleIconFile</key><string>Origami</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>0</string>
<key>CFBundleShortVersionString</key><string>${ORIGAMI_VERSION:-0.6.0-dev}</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>NSApplication</string>
${library_xml:+<key>OrigamiDefaultLibrary</key><string>$library_xml</string>}
<key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict></plist>
PLIST
# Apple silicon refuses unsigned code; ad hoc is enough to run. --deep signs the
# Rust binaries beside the app, which an Intel linker leaves unsigned.
codesign --force --sign - $app/Contents/Frameworks/liborigami_ffi.dylib
codesign --force --deep --sign - $app
echo $app
