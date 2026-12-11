""".github/scripts/update-fdroid.sh builds the F-Droid repository from the newest releases and signs its index."""
import hashlib
import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / ".github" / "scripts" / "update-fdroid.sh"

INDEX_CERT = "2E:E4:D6:5E:43:A8:D2:E5:A0:A0:A6:7A:D5:5E:C6:03:CB:8A:7F:D7:05:EC:FE:9A:43:9A:11:0B:8A:61:91:D8"
APK_CERT = "ab" * 32

# Stands in for gh, honouring the release list filters so they are tested by behaviour.
# Releases and their files come from FAKE_RELEASES and FAKE_REL; FAKE_*_FAIL makes a call fail.
GH = """#!/bin/sh
echo "gh $*" >> "$FAKE_LOG"
cmd="$1 $2" tag=$3 filter=. pre=0 drafts=0 limit=30 patterns=
while [ $# -gt 0 ]; do
    case $1 in
        --jq) filter=$2 ;;
        --dir) dir=$2 ;;
        --pattern) patterns="$patterns $2" ;;
        --exclude-pre-releases) pre=1 ;;
        --exclude-drafts) drafts=1 ;;
        --limit) limit=$2 ;;
    esac
    shift
done
case "$cmd" in
"release list")
    [ -z "$FAKE_LIST_FAIL" ] || { echo "HTTP 502" >&2; exit 1; }
    printf '%s' "$FAKE_RELEASES" | jq -r --argjson pre "$pre" --argjson drafts "$drafts" --argjson limit "$limit" \\
        "[.[:\\$limit][] | select((\\$pre == 0 or (.isPrerelease | not)) and (\\$drafts == 0 or (.isDraft | not)))] | $filter" ;;
"release view")
    ls "$FAKE_REL/$tag" | jq -R . | jq -s '{assets: map({name: .})}' | jq -r "$filter" ;;
"release download")
    [ -z "$FAKE_DOWNLOAD_FAIL" ] || { echo "no assets match" >&2; exit 1; }
    for p in $patterns; do cp "$FAKE_REL/$tag/$p" "$dir/$p"; done ;;
esac
"""

# Stands in for fdroid: `update` writes the signed index files, and an index-v2.json that lists each
# APK in repo/ with FAKE_SIGNER (less FAKE_DROP_VERSION), or fails when FAKE_UPDATE_FAIL is set.
FDROID = """#!/bin/sh
echo "fdroid $*" >> "$FAKE_LOG"
echo "pass=${FDROID_KEY_STORE_PASS:+set} key=${FDROID_KEY_PASS:+set}" >> "$FAKE_LOG"
[ -z "$FAKE_UPDATE_FAIL" ] || { echo "fdroid failed" >&2; exit 1; }
: > repo/index-v1.jar
: > repo/entry.jar
for apk in repo/*.apk; do
    v=${apk#repo/origami-}
    echo "${v%-android-arm64.apk}"
done | jq -R --arg s "$FAKE_SIGNER" '{key: ., value: {manifest: {versionName: ., signer: {sha256: [$s]}}}}' \\
    | jq -s --arg drop "$FAKE_DROP_VERSION" \\
        '{packages: {"fans.irix.origami": {versions: (from_entries | with_entries(select(.key != $drop)))}}}' \\
    > repo/index-v2.json
"""

# Stands in for keytool: prints the signer of the jar it is given, FAKE_V1_CERT for index-v1.jar and
# FAKE_ENTRY_CERT for entry.jar, or nothing for an unsigned one.
KEYTOOL = """#!/bin/sh
echo "keytool $*" >> "$FAKE_LOG"
case "$*" in
*index-v1.jar*) cert=$FAKE_V1_CERT ;;
*entry.jar*) cert=$FAKE_ENTRY_CERT ;;
esac
[ -z "$cert" ] || printf 'Certificate fingerprints:\\n\\t SHA1: 11:22\\n\\t SHA256: %s\\n' "$cert"
"""


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def apk_name(version):
    return f"origami-{version}-android-arm64.apk"


def releases(*entries, draft=()):
    return json.dumps([{"tagName": f"v{v}", "isPrerelease": pre, "isDraft": v in draft} for v, pre in entries])


class UpdateFdroid(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.root = root
        self.bin, self.fdroid, self.site, self.rel = root / "bin", root / "fdroid-work", root / "site", root / "rel"
        for d in (self.bin, self.fdroid, self.rel):
            d.mkdir()
        (self.fdroid / "config.yml").write_text("repo_name: Origami\n")
        for name, body in (("gh", GH), ("fdroid", FDROID), ("keytool", KEYTOOL)):
            tool = self.bin / name
            tool.write_text(body)
            tool.chmod(tool.stat().st_mode | stat.S_IEXEC)
        self.log = root / "fake.log"
        for v in ("0.8.2", "0.8.1", "0.8.0", "0.7.9"):
            self.release(v)
        self.env = {
            **os.environ,
            "PATH": f"{self.bin}:{os.environ['PATH']}",
            "GITHUB_REPOSITORY": "o/r",
            "FDROID_INDEX_CERT_SHA256": INDEX_CERT.replace(":", ""),
            "ANDROID_CERT_SHA256": APK_CERT,
            "FDROID_KEYSTORE_PASSWORD": "pw",
            "FAKE_LOG": str(self.log),
            "FAKE_REL": str(self.rel),
            "FAKE_RELEASES": releases(("0.8.2", False), ("0.8.1", False), ("0.8.0", False), ("0.7.9", False)),
            "FAKE_SIGNER": APK_CERT,
            "FAKE_V1_CERT": INDEX_CERT,
            "FAKE_ENTRY_CERT": INDEX_CERT,
            "FAKE_LIST_FAIL": "",
            "FAKE_DOWNLOAD_FAIL": "",
            "FAKE_UPDATE_FAIL": "",
            "FAKE_DROP_VERSION": "",
        }

    def tearDown(self):
        self.tmp.cleanup()

    def release(self, version, apk=True):
        """A release's assets: its APK, when it has one, and a SHA256SUMS that lists it."""
        d = self.rel / f"v{version}"
        d.mkdir()
        data = f"apk {version}".encode()
        if apk:
            (d / apk_name(version)).write_bytes(data)
        (d / "SHA256SUMS").write_text(f"{sha256(data)}  {apk_name(version)}\n{'0' * 64}  other\n")

    def run_script(self, tag="v0.8.2", **env):
        # Relative paths from the checkout's root, as the workflow passes them.
        return subprocess.run([str(SCRIPT), tag, "fdroid-work", "site"], cwd=self.root,
                              env={**self.env, **env}, capture_output=True, text=True)

    def calls(self):
        return self.log.read_text() if self.log.exists() else ""

    def apks(self):
        return sorted(p.name for p in (self.fdroid / "repo").glob("*.apk"))

    def served(self):
        return sorted(p.name for p in (self.site / "fdroid" / "repo").glob("*.apk"))

    def test_the_newest_three_releases_are_signed_into_the_site(self):
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        newest = [apk_name(v) for v in ("0.8.0", "0.8.1", "0.8.2")]
        self.assertEqual(self.apks(), newest)
        self.assertEqual(self.served(), newest)
        self.assertTrue((self.site / "fdroid" / "repo" / "entry.jar").is_file())
        self.assertIn("fdroid update", self.calls())

    def test_the_index_is_signed_with_the_passwords_from_the_environment(self):
        self.assertEqual(self.run_script().returncode, 0)
        self.assertIn("pass=set key=set", self.calls())

    def test_the_site_holds_nothing_but_the_repository(self):
        (self.fdroid / "keystore.p12").write_bytes(b"key")
        self.assertEqual(self.run_script().returncode, 0)
        self.assertEqual([p.name for p in self.site.iterdir()], ["fdroid"])
        self.assertEqual([p.name for p in (self.site / "fdroid").iterdir()], ["repo"])

    def test_the_count_can_be_changed(self):
        done = self.run_script(FDROID_KEEP="1")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.apks(), [apk_name("0.8.2")])

    def test_prereleases_are_left_out(self):
        self.release("0.9.0-rc1")
        self.env["FAKE_RELEASES"] = releases(("0.9.0-rc1", True), ("0.8.2", False), ("0.8.1", False), ("0.8.0", False))
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.apks(), [apk_name(v) for v in ("0.8.0", "0.8.1", "0.8.2")])

    def test_a_draft_is_left_out(self):
        self.release("0.8.3")
        self.env["FAKE_RELEASES"] = releases(("0.8.3", False), ("0.8.2", False), ("0.8.1", False), ("0.8.0", False),
                                             draft=("0.8.3",))
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.apks(), [apk_name(v) for v in ("0.8.0", "0.8.1", "0.8.2")])

    def test_a_release_far_down_the_listing_is_found(self):
        # Past gh's default of 30, so the script must ask for more.
        for i in range(40):
            self.release(f"0.5.{i}", apk=False)
        self.env["FAKE_RELEASES"] = releases(*[(f"0.5.{i}", False) for i in range(40)], ("0.8.2", False),
                                             ("0.8.1", False), ("0.8.0", False))
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.apks(), [apk_name(v) for v in ("0.8.0", "0.8.1", "0.8.2")])

    def test_the_listing_is_bounded_and_a_release_beyond_it_is_not_found(self):
        for i in range(50):
            self.release(f"0.5.{i}", apk=False)
        self.env["FAKE_RELEASES"] = releases(*[(f"0.5.{i}", False) for i in range(50)], ("0.8.2", False))
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no release carries an APK", done.stderr)

    def test_the_app_pin_may_have_colons_and_upper_case(self):
        pin = ":".join(APK_CERT[i:i + 2] for i in range(0, 64, 2)).upper()
        done = self.run_script(ANDROID_CERT_SHA256=pin)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_the_index_pin_may_have_colons_and_upper_case(self):
        done = self.run_script(FDROID_INDEX_CERT_SHA256=INDEX_CERT)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_release_without_an_apk_is_skipped_and_an_older_one_takes_its_place(self):
        self.release("0.8.3", apk=False)
        self.env["FAKE_RELEASES"] = releases(("0.8.3", False), ("0.8.2", False), ("0.8.1", False), ("0.8.0", False),
                                             ("0.7.9", False))
        done = self.run_script(tag="v0.8.2")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.apks(), [apk_name(v) for v in ("0.8.0", "0.8.1", "0.8.2")])

    def test_a_release_that_is_not_among_the_newest_with_an_apk_fails(self):
        done = self.run_script(tag="v0.7.9")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("v0.7.9", done.stderr)
        self.assertFalse(self.site.exists())

    def test_no_release_with_an_apk_fails(self):
        for v in ("0.8.2", "0.8.1", "0.8.0", "0.7.9"):
            (self.rel / f"v{v}" / apk_name(v)).unlink()
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertNotIn("fdroid update", self.calls())

    def test_an_apk_that_is_not_in_its_sums_fails_before_fdroid_runs(self):
        (self.rel / "v0.8.1" / apk_name("0.8.1")).write_bytes(b"tampered")
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("checksum", done.stderr)
        self.assertNotIn("fdroid update", self.calls())
        self.assertFalse(self.site.exists())

    def test_a_release_the_sums_do_not_list_fails(self):
        (self.rel / "v0.8.0" / "SHA256SUMS").write_text(f"{'0' * 64}  other\n")
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no valid checksum", done.stderr)

    def test_a_checksum_that_is_not_hex_fails(self):
        (self.rel / "v0.8.0" / "SHA256SUMS").write_text(f"{'z' * 64}  {apk_name('0.8.0')}\n")
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no valid checksum", done.stderr)
        self.assertNotIn("fdroid update", self.calls())

    def test_a_checksum_of_the_wrong_length_fails(self):
        (self.rel / "v0.8.0" / "SHA256SUMS").write_text(f"{sha256(b'apk 0.8.0')[:63]}  {apk_name('0.8.0')}\n")
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("no valid checksum", done.stderr)
        self.assertNotIn("fdroid update", self.calls())

    def test_index_v1_signed_by_another_key_is_not_served(self):
        done = self.run_script(FAKE_V1_CERT="AA:" * 31 + "AA")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("index-v1.jar is signed by", done.stderr)
        self.assertFalse(self.site.exists())

    def test_entry_jar_signed_by_another_key_is_not_served(self):
        done = self.run_script(FAKE_ENTRY_CERT="AA:" * 31 + "AA")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("entry.jar is signed by", done.stderr)
        self.assertFalse(self.site.exists())

    def test_an_unsigned_index_v1_is_not_served(self):
        self.assertNotEqual(self.run_script(FAKE_V1_CERT="").returncode, 0)
        self.assertFalse(self.site.exists())

    def test_an_unsigned_entry_jar_is_not_served(self):
        self.assertNotEqual(self.run_script(FAKE_ENTRY_CERT="").returncode, 0)
        self.assertFalse(self.site.exists())

    def test_an_index_without_a_release_is_not_served(self):
        done = self.run_script(FAKE_DROP_VERSION="0.8.1")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("ANDROID_CERT_SHA256", done.stderr)
        self.assertFalse(self.site.exists())

    def test_an_apk_signed_by_another_key_is_not_served(self):
        done = self.run_script(FAKE_SIGNER="cd" * 32)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("ANDROID_CERT_SHA256", done.stderr)
        self.assertFalse(self.site.exists())

    def test_a_failed_fdroid_update_is_not_served(self):
        self.assertNotEqual(self.run_script(FAKE_UPDATE_FAIL="1").returncode, 0)
        self.assertFalse(self.site.exists())

    def test_a_gh_listing_error_fails(self):
        self.assertNotEqual(self.run_script(FAKE_LIST_FAIL="1").returncode, 0)
        self.assertNotIn("fdroid update", self.calls())

    def test_a_failed_download_fails(self):
        self.assertNotEqual(self.run_script(FAKE_DOWNLOAD_FAIL="1").returncode, 0)
        self.assertNotIn("fdroid update", self.calls())

    def test_config_yml_is_made_private_for_fdroid(self):
        config = self.fdroid / "config.yml"
        config.chmod(0o644)
        self.assertEqual(self.run_script().returncode, 0)
        self.assertEqual(stat.S_IMODE(config.stat().st_mode), 0o600)

    def test_a_repository_that_already_has_files_fails(self):
        (self.fdroid / "repo").mkdir()
        done = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("built from the releases alone", done.stderr)
        self.assertNotIn("gh release", self.calls())


if __name__ == "__main__":
    unittest.main()
