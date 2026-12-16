#!/bin/bash
# Fetch the APKs the signed one is checked against: android-previous.sh TAG. The last release's goes
# to $RUNNER_TEMP/previous, a vX.Y.Z tag's rc at this commit to qualified; any gh error fails.
set -euo pipefail
: "${RUNNER_TEMP:?}" "${GITHUB_REPOSITORY:?}"
tag=$1
# Not git describe: checkout refetches a tag ref as a lightweight tag, which describe ranks below an rc.
if [ "$(git rev-parse "refs/tags/$tag^{commit}")" != "$(git rev-parse HEAD)" ]; then
    echo "::error::$tag is not at this commit: check out the tag being released" >&2
    exit 1
fi
mkdir -p "$RUNNER_TEMP/previous" "$RUNNER_TEMP/qualified"
latest=$(gh release view --repo "$GITHUB_REPOSITORY" --json tagName,assets \
    --jq '[.tagName, ([.assets[].name | select(test("^origami-.+-android-arm64[.]apk$"))] | first // "")] | @tsv')
IFS=$'\t' read -r name apk <<< "$latest"
if [ "$name" = "$tag" ] || [ -z "$apk" ]; then
    echo "no previous APK to update: ${name:-no release} lists none for another tag"
else
    gh release download "$name" --repo "$GITHUB_REPOSITORY" --dir "$RUNNER_TEMP/previous" --pattern "$apk"
    test -f "$RUNNER_TEMP/previous/$apk"
fi
case $tag in
    *-*) ;;
    *)
        rc=$(git tag --points-at HEAD --list "$tag-rc*" | sort -V | tail -n 1)
        if [ -z "$rc" ]; then
            echo "::error::No $tag-rcN tag at this commit: tag and qualify a release candidate first" >&2
            exit 1
        fi
        # Keep the rc's release page until the release built from it is published.
        apk=origami-${rc#v}-android-arm64.apk
        gh release download "$rc" --repo "$GITHUB_REPOSITORY" --dir "$RUNNER_TEMP/qualified" --pattern "$apk"
        test -f "$RUNNER_TEMP/qualified/$apk"
        ;;
esac
