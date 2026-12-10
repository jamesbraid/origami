#!/bin/bash
# Sign the APK in place: build/sign/android-sign.sh APK. It holds the keystore secrets and runs no
# cargo, so no dependency's build script sees them; android-verify.sh checks the result.
set -euo pipefail
: "${RUNNER_TEMP:?}" "${ANDROID_HOME:?}" "${ANDROID_KEYSTORE_BASE64:?}" "${ANDROID_KEYSTORE_PASSWORD:?}"
apk=$1
tools=$ANDROID_HOME/build-tools/37.0.0
keystore=$RUNNER_TEMP/origami-android.keystore
( umask 077; printf %s "$ANDROID_KEYSTORE_BASE64" | base64 -d > "$keystore" )
unsigned=$RUNNER_TEMP/origami-unsigned.apk
aligned=$RUNNER_TEMP/origami-aligned.apk
mv -- "$apk" "$unsigned"
# Legacy packaging stores the libraries compressed and Android extracts them, so -P 16 aligns only stored ones.
"$tools/zipalign" -f -P 16 4 "$unsigned" "$aligned"
"$tools/apksigner" sign --ks "$keystore" --ks-pass env:ANDROID_KEYSTORE_PASSWORD \
    --v4-signing-enabled false --out "$apk" "$aligned"
rm -f -- "$keystore" "$aligned"
