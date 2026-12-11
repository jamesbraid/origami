#!/bin/sh
# Install the Android SDK packages the app builds with into ANDROID_HOME, fetching the
# command-line tools first when it has none. With arguments, install only those packages.
set -eu
: "${ANDROID_HOME:?set ANDROID_HOME}"
tools=commandlinetools-linux-17093898_latest.zip
sha256=c71a5ad028f8cd0ed744b0876beb0007f93d082a7ba3e215685bb2b6420da9d3
sdkmanager=$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager
if [ ! -x "$sdkmanager" ]; then
    work=$(mktemp -d)
    curl --fail --silent --show-error --location --proto '=https' --retry 6 --retry-all-errors \
        --output "$work/$tools" "https://dl.google.com/android/repository/$tools"
    printf '%s  %s\n' "$sha256" "$work/$tools" | sha256sum -c -
    mkdir -p "$ANDROID_HOME/cmdline-tools"
    unzip -q "$work/$tools" -d "$work"
    rm -rf "$ANDROID_HOME/cmdline-tools/latest"
    mv "$work/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest"
    rm -rf "$work"
fi
yes | "$sdkmanager" --sdk_root="$ANDROID_HOME" --licenses > /dev/null || true
[ $# -gt 0 ] || set -- 'platforms;android-37.0' 'build-tools;37.0.0' 'ndk;28.2.13676358'
"$sdkmanager" --sdk_root="$ANDROID_HOME" "$@" > /dev/null
