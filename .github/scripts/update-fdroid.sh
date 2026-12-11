#!/bin/bash
# Build the F-Droid repository from the newest releases' APKs and sign its index into SITE_DIR/fdroid/repo.
# usage: update-fdroid.sh TAG FDROID_DIR SITE_DIR, with the keystore at FDROID_DIR/keystore.p12.
set -euo pipefail
: "${GITHUB_REPOSITORY:?}" "${FDROID_INDEX_CERT_SHA256:?}" "${ANDROID_CERT_SHA256:?}" "${FDROID_KEYSTORE_PASSWORD:?}"
tag=$1 dir=$2
# Absolute, since the script changes directory before it writes the site.
site=$(realpath -m -- "$3")
keep=${FDROID_KEEP:-3}

# Lower-case hex without colons, so a fingerprint compares however it was written.
norm() { tr -d ':' | tr 'A-F' 'a-f'; }
index_cert=$(printf %s "$FDROID_INDEX_CERT_SHA256" | norm)
apk_cert=$(printf %s "$ANDROID_CERT_SHA256" | norm)

if [ -e "$dir/repo" ]; then
    echo "$dir/repo exists: the repository is built from the releases alone" >&2
    exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$dir/repo"

# Newest first. A release with no APK (before Android) is skipped; any gh error fails.
tags=$(gh release list --repo "$GITHUB_REPOSITORY" --exclude-pre-releases --exclude-drafts --limit 50 \
    --json tagName --jq '.[].tagName')
versions=()
for t in $tags; do
    [ "${#versions[@]}" -lt "$keep" ] || break
    version=${t#v}
    name=origami-$version-android-arm64.apk
    listed=$(gh release view "$t" --repo "$GITHUB_REPOSITORY" --json assets \
        --jq '[.assets[].name] | index("'"$name"'") != null')
    if [ "$listed" != true ]; then
        echo "$t lists no $name, skipped"
        continue
    fi
    mkdir "$work/$t"
    gh release download "$t" --repo "$GITHUB_REPOSITORY" --dir "$work/$t" --pattern SHA256SUMS --pattern "$name"
    want=$(awk -v f="$name" '$2 == f {print $1}' "$work/$t/SHA256SUMS")
    case $want in
        *[!0-9a-f]* | '') want= ;;
    esac
    if [ "${#want}" != 64 ]; then
        echo "$t's SHA256SUMS has no valid checksum for $name" >&2
        exit 1
    fi
    have=$(sha256sum "$work/$t/$name" | awk '{print $1}')
    if [ "$have" != "$want" ]; then
        echo "checksum of $name from $t is $have, not the $want its SHA256SUMS lists" >&2
        exit 1
    fi
    cp -- "$work/$t/$name" "$dir/repo/$name"
    versions+=("$version")
done
if [ "${#versions[@]}" = 0 ]; then
    echo "no release carries an APK" >&2
    exit 1
fi
case " ${versions[*]} " in
    *" ${tag#v} "*) ;;
    *)
        echo "$tag is not among the newest $keep releases with an APK: ${versions[*]}" >&2
        exit 1
        ;;
esac

cd "$dir"
# fdroid warns about a config.yml that others can read; it holds no secret.
chmod 600 config.yml
FDROID_KEY_STORE_PASS=$FDROID_KEYSTORE_PASSWORD FDROID_KEY_PASS=$FDROID_KEYSTORE_PASSWORD fdroid update

# Both index generations must be signed by the pinned key, or clients would reject or trust the wrong one.
for jar in repo/index-v1.jar repo/entry.jar; do
    signer=$(keytool -printcert -jarfile "$jar" | awk '/SHA256:/ && !s {s = $2} END {print s}' | norm)
    if [ "$signer" != "$index_cert" ]; then
        echo "$jar is signed by '$signer', not by $index_cert" >&2
        exit 1
    fi
done

# The index must list exactly these releases, each signed by the app's own key.
listed=$(jq -r '[.packages[].versions[].manifest | .versionName + " " + (.signer.sha256 | join(","))] | sort | .[]' \
    repo/index-v2.json)
expected=$(for v in "${versions[@]}"; do echo "$v $apk_cert"; done | sort)
if [ "$listed" != "$expected" ]; then
    printf 'repo/index-v2.json lists these versions and signers:\n%s\nbut the releases added, with ANDROID_CERT_SHA256, are:\n%s\n' \
        "$listed" "$expected" >&2
    exit 1
fi

mkdir -p "$site/fdroid"
cp -r repo "$site/fdroid/repo"
