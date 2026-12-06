#!/bin/sh
# Usage: stage-native.sh OUT FFI RUNNER --qemu-archive ARCHIVE NDK [INSTIGATOR SHA256]
# Legacy input: QEMU_BUILD QEMU_DATA in place of --qemu-archive ARCHIVE.
set -eu
case "$#" in
    6|8) ;;
    *)
        printf 'Usage: %s OUT FFI RUNNER QEMU_BUILD QEMU_DATA NDK [INSTIGATOR SHA256]\n' "$0" >&2
        exit 2 ;;
esac

out=$1
ffi=$2
runner=$3
qemu=$4
qemu_data=$5
ndk=$6/toolchains/llvm/prebuilt/linux-x86_64
ndk_lib=$ndk/sysroot/usr/lib/aarch64-linux-android
cpp=$ndk_lib/libc++_shared.so
instigator=${7-}
instigator_sha=${8-}
if [ "$#" -eq 8 ] && { [ -z "$instigator" ] || [ -z "$instigator_sha" ]; }; then
    printf 'Specify the Instigator executable and its SHA-256 together.\n' >&2
    exit 2
fi
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../.." && pwd)
test ! -e "$out" && test ! -L "$out" || { printf 'Destination exists: %s\n' "$out" >&2; exit 1; }
parent=$(dirname -- "$out")
mkdir -p "$parent"
stage=$(mktemp -d "$parent/.origami-native.XXXXXX")
trap '[ -z "$stage" ] || rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM
libs=$stage/jniLibs/arm64-v8a
mkdir -p "$libs" "$stage/assets/qemu"

if [ "$qemu" = --qemu-archive ]; then
    catalogue=
    cpp=$libs/libc++_shared.so
    emulator=$libs/libqemu-system-mips64.so
    img=$libs/libqemu-img.so
    init=$libs/libqemu-sgi-machine-init.so
else
    catalogue=$qemu_data/../hw/mips/sgi/sgi-machines.json
    emulator=$qemu/qemu-system-mips64
    img=$qemu/qemu-img
    init=$qemu/tools/sgi/qemu-sgi-machine-init
fi

python3 - "$ndk/bin/llvm-readelf" "$ndk_lib/30" "$ffi" "$cpp" \
    "$repo/runtime.lock" "$here/verify-apk.py" "$qemu" "$qemu_data" "$stage" \
    "$catalogue" "$instigator" "$instigator_sha" "$runner" "$emulator" "$img" "$init" <<'PY'
import hashlib
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tarfile
import tomllib

(readelf, sdk, ffi, cpp, lock, verifier, source, data, stage,
 catalogue, instigator, expected_digest, runner, qemu, *helpers) = sys.argv[1:]
programs = [runner, qemu, *helpers]
with open(lock, 'rb') as file:
    pins = tomllib.load(file)['qemu']
release = pins['platforms'].get('android-arm64')
if release is not None:
    if source != '--qemu-archive':
        sys.exit('Use --qemu-archive for the pinned Android QEMU release archive.')
    stage_qemu = runpy.run_path(verifier)['stage_qemu_archive']
    try:
        stage_qemu(Path(data), release['sha256'], Path(stage))
    except (KeyError, OSError, ValueError, tarfile.TarError) as error:
        sys.exit(str(error))
else:
    if source == '--qemu-archive':
        sys.exit('runtime.lock has no android-arm64 QEMU release archive.')
    keymap = Path(data) / 'keymaps/en-us'
    if not keymap.is_file() or keymap.stat().st_size == 0:
        sys.exit('Missing QEMU en-us keymap.')
    for path, field, name in ((catalogue, 'catalogue_sha256', 'catalogue'),
                              (qemu, 'executable_sha256', 'executable')):
        with open(path, 'rb') as file:
            if hashlib.file_digest(file, 'sha256').hexdigest() != pins['android'][field]:
                sys.exit(f'The QEMU {name} SHA-256 differs from runtime.lock.')
if instigator:
    source = Path(instigator)
    if not re.fullmatch(r'[0-9a-f]{64}', expected_digest):
        sys.exit('Instigator requires its lowercase SHA-256')
    if not source.is_file() or not os.access(source, os.X_OK):
        sys.exit(f'{source}: Instigator must be an executable file')
    with source.open('rb') as binary:
        if hashlib.file_digest(binary, 'sha256').hexdigest() != expected_digest:
            sys.exit(f'{source}: Instigator SHA-256 does not match')
    programs.append(instigator)
jni_symbols = subprocess.check_output([readelf, '--dyn-syms', '-W', ffi], text=True)
if re.search(r'\bUND\s+android_main(?:\s|$)', jni_symbols):
    sys.exit(f'{ffi}: build the JNI library separately from the Iris runner')
for path in (ffi, cpp, *programs):
    report = subprocess.check_output([readelf, '-h', '-lW', '-d', path], text=True)
    if not re.search(r'^\s*Machine:\s*AArch64\s*$', report, re.M):
        sys.exit(f'{path}: expected AArch64 ELF')
    loads = [line.split() for line in report.splitlines() if line.lstrip().startswith('LOAD ')]
    if not loads:
        sys.exit(f'{path}: no LOAD segments')
    size = Path(path).stat().st_size
    for fields in loads:
        offset, address, _, file_size, memory_size = (int(field, 16) for field in fields[1:6])
        align = int(fields[-1], 16)
        if align < 16384 or align & (align - 1) or (address - offset) % align:
            sys.exit(f'{path}: LOAD segments must support 16 KiB pages')
        if file_size > memory_size or offset + file_size > size:
            sys.exit(f'{path}: invalid LOAD segment size')
    if path in programs and '[Requesting program interpreter: /system/bin/linker64]' not in report:
        sys.exit(f'{path}: expected the Android interpreter')
    for search in re.findall(r'\((?:RPATH|RUNPATH)\).*?\[(.*?)\]', report):
        if any(directory.startswith('/') for directory in search.split(':')):
            sys.exit(f'{path}: absolute dynamic library search path: {search}')
    for dependency in re.findall(r'\(NEEDED\).*?\[(.*?)\]', report):
        if dependency != 'libc++_shared.so' and not (Path(sdk) / dependency).is_file():
            sys.exit(f'{path}: {dependency} is neither bundled nor in the API 30 NDK')
PY

cp "$ffi" "$libs/liborigami_ffi.so"
cp "$runner" "$libs/liborigami.so"
if [ "$qemu" != --qemu-archive ]; then
    cp "$emulator" "$libs/libqemu-system-mips64.so"
    cp "$img" "$libs/libqemu-img.so"
    cp "$init" "$libs/libqemu-sgi-machine-init.so"
    cp -R "$qemu_data/keymaps" "$stage/assets/qemu/"
    cp "$catalogue" "$stage/assets/qemu/sgi-machines.json"
    cp "$cpp" "$libs/libc++_shared.so"
fi
if [ -n "$instigator" ]; then
    cp "$instigator" "$libs/libinstigator.so"
    digest=$(sha256sum < "$libs/libinstigator.so")
    if [ "${digest%% *}" != "$instigator_sha" ]; then
        printf 'The staged Instigator SHA-256 does not match.\n' >&2
        exit 1
    fi
fi
mkdir -p "$stage/assets/identity"
cp "$repo/resources/identity/cube-dark-256.webp" "$stage/assets/identity/"
cp "$repo/resources/identity/stills/manifest.json" "$stage/assets/identity/stills.json"
cp -R "$repo/resources/identity/scenes" "$stage/assets/identity/"
for id in indy octane2; do
    stills="$repo/resources/identity/stills/$id"
    if [ ! -d "$stills" ]; then
        printf 'No generated %s artwork; Android will use the generic fallback.\n' "$id" >&2
        continue
    fi
    for variant in 34-light 34-dark hero-light hero-dark; do
        source="$stills/$variant@2x.png"
        test -s "$source" || { printf 'Incomplete generated artwork: %s\n' "$source" >&2; exit 1; }
        mkdir -p "$stage/assets/identity/stills/$id"
        cp "$source" "$stage/assets/identity/stills/$id/"
    done
done
"$repo/crates/origami-ffi/bindings/kotlin/gen.sh" "$stage/kotlin" "$libs/liborigami_ffi.so"
(cd "$stage" && find assets jniLibs kotlin -type f -print0 | sort -z | xargs -0 sha256sum > native.sha256)
mv -nT -- "$stage" "$out"
if [ -d "$stage" ]; then
    printf 'Destination exists: %s\n' "$out" >&2
    exit 1
fi
stage=
