#!/bin/sh
# Runs the tool it is linked as (fdroid, keytool) in the fdroidserver image, in the current
# directory. Only the two index-key password variables cross into the container.
set -eu
exec "${CONTAINER_ENGINE:-docker}" run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp \
    -e FDROID_KEY_STORE_PASS -e FDROID_KEY_PASS \
    -v "$PWD:$PWD" -w "$PWD" "${FDROID_IMAGE:?}" "$(basename "$0")" "$@"
