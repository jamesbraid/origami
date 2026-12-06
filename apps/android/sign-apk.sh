#!/bin/sh
set -eu
if [ "$#" -lt 5 ] || [ "$#" -gt 6 ]; then
    printf 'Usage: %s UNSIGNED_APK OUT_DIR BUILD_TOOLS KEYSTORE CERT_SHA256 [PREVIOUS_APK]\n' "$0" >&2
    exit 2
fi

input=$1
out=$2
build_tools=$3
keystore=$4
certificate=$5
shift 5
if [ "$#" -eq 1 ]; then
    set -- --previous-apk "$1"
fi
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
version=$(printf '%s' "${ORIGAMI_VERSION:-}" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')
if [ -z "$version" ]; then
    version=$(git --no-optional-locks -C "$here" describe --tags --match 'v[0-9]*' --always --dirty 2>/dev/null) || {
        printf '%s\n' 'Set ORIGAMI_VERSION when signing outside the Git checkout.' >&2
        exit 1
    }
    version=${version#v}
fi
digests=$(python3 - "$here/../../runtime.lock" <<'PYTHON'
import sys
import tomllib

with open(sys.argv[1], "rb") as file:
    qemu = tomllib.load(file)["qemu"]
    if "android-arm64" in qemu["platforms"]:
        print("archive")
    else:
        pin = qemu["android"]
        print(pin["catalogue_sha256"], pin["executable_sha256"])
PYTHON
)
set -- "$@" --version-name "$version"
if [ "$digests" = archive ]; then
    : "${ORIGAMI_ANDROID_QEMU_ARCHIVE:?supply the pinned Android QEMU release archive}"
    python3 "$here/verify-apk.py" --check-qemu-archive "$ORIGAMI_ANDROID_QEMU_ARCHIVE" \
        --require-qemu-capabilities
    set -- "$@" --qemu-archive "$ORIGAMI_ANDROID_QEMU_ARCHIVE" --require-qemu-capabilities
else
    set -- "$@" --catalogue-sha256 "${digests% *}" --qemu-sha256 "${digests##* }"
fi
: "${ORIGAMI_ANDROID_KEYSTORE_PASSWORD:?set the APK signing keystore password}"
if [ -e "$out" ] || [ -L "$out" ]; then
    printf 'Destination exists: %s\n' "$out" >&2
    exit 1
fi

parent=$(dirname -- "$out")
mkdir -p "$parent"
stage=$(mktemp -d "$parent/.origami-signed.XXXXXX")
trap '[ -z "$stage" ] || rm -rf -- "$stage"' EXIT
trap 'exit 1' HUP INT TERM
cp -- "$input" "$stage/unsigned.apk"
reproduced=${ORIGAMI_ANDROID_REPRODUCED_APK:-}
if [ -n "$reproduced" ]; then
    if [ "$input" -ef "$reproduced" ]; then
        printf '%s\n' "Use a second build's APK for the reproducibility check." >&2
        exit 1
    fi
    if ! cmp -s -- "$stage/unsigned.apk" "$reproduced"; then
        printf '%s\n' 'The unsigned APKs differ or the second APK could not be read.' >&2
        exit 1
    fi
fi
unsigned_sha=$(sha256sum < "$stage/unsigned.apk")
unsigned_sha=${unsigned_sha%% *}
"$build_tools/zipalign" -f -P 16 4 "$stage/unsigned.apk" "$stage/aligned.apk"
rm -- "$stage/unsigned.apk"
"$build_tools/apksigner" sign --ks "$keystore" \
    --ks-pass env:ORIGAMI_ANDROID_KEYSTORE_PASSWORD --v4-signing-enabled false \
    --out "$stage/origami-android-arm64.apk" "$stage/aligned.apk"
"$here/verify-apk.py" "$stage/origami-android-arm64.apk" "$build_tools" "$certificate" "$@" \
    > "$stage/receipt.json"
python3 - "$stage/receipt.json" "$unsigned_sha" "$reproduced" <<'PYTHON'
import json
import sys
from pathlib import Path

path, unsigned_sha, reproduced = sys.argv[1:]
receipt = Path(path)
data = json.loads(receipt.read_text())
data["unsigned_apk_sha256"] = unsigned_sha
if reproduced:
    data["reproduced_unsigned_apk_sha256"] = unsigned_sha
receipt.write_text(json.dumps(data, indent=2) + "\n")
PYTHON
rm -- "$stage/aligned.apk"
mv -nT -- "$stage" "$out"
if [ -d "$stage" ]; then
    printf 'Destination exists: %s\n' "$out" >&2
    exit 1
fi
stage=
