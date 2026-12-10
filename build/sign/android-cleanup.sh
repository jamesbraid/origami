#!/bin/bash
# Remove what android-sign.sh made. Safe to run when it did not run.
rm -f "$RUNNER_TEMP/origami-android.keystore" "$RUNNER_TEMP/origami-aligned.apk"
