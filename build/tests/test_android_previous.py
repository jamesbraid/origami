"""build/sign/android-previous.sh fetches the APKs the signed one is checked against, and fails when it cannot."""
import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "sign" / "android-previous.sh"

# Stands in for gh: `release view` answers FAKE_VIEW through the real --jq filter, `release download`
# writes the --pattern file, and either fails when its FAKE_*_FAIL is set.
GH = """#!/bin/sh
echo "$*" >> "$FAKE_LOG"
case "$1 $2" in
"release view")
    [ -z "$FAKE_VIEW_FAIL" ] || { echo "HTTP 502" >&2; exit 1; }
    while [ $# -gt 0 ]; do [ "$1" = --jq ] && filter=$2; shift; done
    printf '%s' "$FAKE_VIEW" | jq -r "$filter" ;;
"release download")
    [ -z "$FAKE_DOWNLOAD_FAIL" ] || { echo "no assets match" >&2; exit 1; }
    while [ $# -gt 0 ]; do
        case $1 in --dir) dir=$2 ;; --pattern) pattern=$2 ;; esac
        shift
    done
    echo "$FAKE_LOG_TAG" > "$dir/$pattern" ;;
esac
"""


def release(tag, *assets):
    return json.dumps({"tagName": tag, "assets": [{"name": a} for a in assets]})


class AndroidPrevious(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.bin, self.temp, self.repo = root / "bin", root / "temp", root / "repo"
        for d in (self.bin, self.temp, self.repo):
            d.mkdir()
        gh = self.bin / "gh"
        gh.write_text(GH)
        gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
        self.log = root / "gh.log"
        self.git("init", "-q")
        self.git("commit", "-q", "--allow-empty", "-m", "first")
        self.env = {
            **os.environ,
            "PATH": f"{self.bin}:{os.environ['PATH']}",
            "RUNNER_TEMP": str(self.temp),
            "GITHUB_REPOSITORY": "o/r",
            "FAKE_LOG": str(self.log),
            "FAKE_VIEW": release("v0.7.0", "origami-0.7.0-android-arm64.apk", "SHA256SUMS"),
            "FAKE_VIEW_FAIL": "",
            "FAKE_DOWNLOAD_FAIL": "",
        }

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *args, date=None):
        env = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null",
               "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
               "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com"}
        if date:
            env["GIT_COMMITTER_DATE"] = date
        subprocess.run(["git", "-C", str(self.repo), *args], check=True, env=env)

    def tag(self, name, day):
        self.git("tag", "-a", "-m", name, name, date=f"2026-12-{day:02d}T12:00:00Z")

    def run_script(self, tag):
        return subprocess.run([str(SCRIPT), tag], cwd=self.repo, env=self.env, capture_output=True, text=True)

    def files(self, kind):
        return sorted(p.name for p in (self.temp / kind).iterdir())

    def test_a_release_takes_the_last_apk_and_its_candidate(self):
        self.tag("v0.8.0-rc1", 1)
        self.tag("v0.8.0-rc2", 2)
        self.tag("v0.8.0", 3)
        done = self.run_script("v0.8.0")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files("previous"), ["origami-0.7.0-android-arm64.apk"])
        self.assertEqual(self.files("qualified"), ["origami-0.8.0-rc2-android-arm64.apk"])

    def test_a_candidate_needs_no_candidate_of_its_own(self):
        self.tag("v0.8.0-rc1", 1)
        done = self.run_script("v0.8.0-rc1")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files("qualified"), [])

    def test_a_release_without_a_candidate_at_the_commit_fails(self):
        self.tag("v0.8.0", 1)
        done = self.run_script("v0.8.0")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("rcN", done.stderr)

    def test_a_release_tag_that_checkout_made_lightweight_is_accepted(self):
        # actions/checkout refetches a tag ref by commit, so the release tag loses its tag object
        # and git describe then prefers the annotated candidate at the same commit.
        self.tag("v0.8.0-rc1", 1)
        self.git("tag", "v0.8.0")
        done = self.run_script("v0.8.0")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files("qualified"), ["origami-0.8.0-rc1-android-arm64.apk"])

    def test_a_tag_that_is_not_at_the_commit_fails(self):
        self.tag("v0.8.0-rc1", 1)
        self.git("commit", "-q", "--allow-empty", "-m", "second")
        done = self.run_script("v0.8.0-rc1")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("not at this commit", done.stderr)

    def test_a_listing_without_an_apk_is_no_previous_apk(self):
        self.tag("v0.8.0-rc1", 1)
        self.env["FAKE_VIEW"] = release("v0.7.0", "SHA256SUMS")
        done = self.run_script("v0.8.0-rc1")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files("previous"), [])

    def test_a_gh_error_is_not_no_previous_apk(self):
        self.tag("v0.8.0-rc1", 1)
        self.env["FAKE_VIEW_FAIL"] = "1"
        done = self.run_script("v0.8.0-rc1")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.files("previous"), [])

    def test_a_failed_download_fails(self):
        self.tag("v0.8.0-rc1", 1)
        self.env["FAKE_DOWNLOAD_FAIL"] = "1"
        self.assertNotEqual(self.run_script("v0.8.0-rc1").returncode, 0)


if __name__ == "__main__":
    unittest.main()
