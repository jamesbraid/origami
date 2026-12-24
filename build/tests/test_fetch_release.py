""".github/scripts/fetch-release.sh and functional-matrix.sh: boot a release's published assets."""
import hashlib
import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[2] / ".github" / "scripts"

# Stands in for gh: `release download` copies the wanted patterns from FAKE_REL/TAG.
GH = """#!/bin/sh
echo "gh $*" >> "$FAKE_LOG"
tag=$3
while [ $# -gt 0 ]; do
    case $1 in
        --pattern) patterns="$patterns $2" ;;
        --dir) dir=$2 ;;
    esac
    shift
done
[ -d "$FAKE_REL/$tag" ] || { echo "release not found" >&2; exit 1; }
for p in $patterns; do [ ! -f "$FAKE_REL/$tag/$p" ] || cp "$FAKE_REL/$tag/$p" "$dir/$p"; done
"""


# macOS's wc pads its counts with spaces, so a script must not compare them as text.
WC = """#!/bin/sh
/usr/bin/wc "$@" | sed 's/^/       /'
"""


def sha256(data):
    return hashlib.sha256(data).hexdigest()


class FetchRelease(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.root, self.rel, self.out = root, root / "rel", root / "out"
        bin = root / "bin"
        for d in (self.rel, bin):
            d.mkdir()
        for name, body in (("gh", GH), ("wc", WC)):
            tool = bin / name
            tool.write_text(body)
            tool.chmod(tool.stat().st_mode | stat.S_IEXEC)
        self.log = root / "fake.log"
        self.env = {**os.environ, "PATH": f"{bin}:{os.environ['PATH']}", "GITHUB_REPOSITORY": "o/r",
                    "FAKE_LOG": str(self.log), "FAKE_REL": str(self.rel)}
        self.release("v0.8.0-rc1")

    def tearDown(self):
        self.tmp.cleanup()

    def release(self, tag, listed=True):
        v = tag[1:]
        d = self.rel / tag
        d.mkdir()
        sums = ""
        for name in (f"origami-cli-{v}-linux-arm64.tar.gz", f"origami-{v}-windows-x86_64.zip",
                     f"origami-{v}-windows-arm64-setup.exe", f"origami-cli-{v}-macos-universal.tar.gz", f"origami-{v}-android-arm64.apk"):
            data = name.encode()
            (d / name).write_bytes(data)
            sums += f"{sha256(data)}  {name}\n"
        (d / "SHA256SUMS").write_text(sums if listed else "")

    def fetch(self, kind, platform, tag="v0.8.0-rc1"):
        return subprocess.run([str(SCRIPTS / "fetch-release.sh"), tag, kind, platform, str(self.out)],
                              env=self.env, capture_output=True, text=True)

    def test_names_follow_the_release_assets(self):
        for kind, platform, name in (
            ("cli", "linux-arm64", "origami-cli-0.8.0-rc1-linux-arm64.tar.gz"),
            ("app", "windows-x86_64", "origami-0.8.0-rc1-windows-x86_64.zip"),
            ("setup", "windows-arm64", "origami-0.8.0-rc1-windows-arm64-setup.exe"),
            ("cli", "macos-universal", "origami-cli-0.8.0-rc1-macos-universal.tar.gz"),
            ("apk", "android-arm64", "origami-0.8.0-rc1-android-arm64.apk"),
        ):
            r = self.fetch(kind, platform)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), str(self.out / name))
        self.assertIn("gh release download v0.8.0-rc1 --repo o/r --pattern SHA256SUMS", self.log.read_text())

    def test_a_changed_asset_is_refused(self):
        (self.rel / "v0.8.0-rc1" / "origami-cli-0.8.0-rc1-linux-arm64.tar.gz").write_bytes(b"tampered")
        r = self.fetch("cli", "linux-arm64")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("SHA256SUMS of v0.8.0-rc1 says", r.stderr)

    def test_an_asset_that_sums_do_not_list_is_refused(self):
        self.release("v0.8.0-rc2", listed=False)
        r = self.fetch("cli", "linux-arm64", "v0.8.0-rc2")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("does not list", r.stderr)

    def test_an_asset_listed_twice_is_refused(self):
        sums = self.rel / "v0.8.0-rc1" / "SHA256SUMS"
        sums.write_text(sums.read_text() * 2)
        r = self.fetch("cli", "linux-arm64")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("does not list", r.stderr)

    def test_a_missing_asset_or_release_is_refused(self):
        self.assertNotEqual(self.fetch("cli", "linux-x86_64").returncode, 0)
        self.assertNotEqual(self.fetch("cli", "linux-arm64", "v9.9.9").returncode, 0)

    def test_unknown_kinds_and_platforms_are_refused(self):
        for kind, platform in (("setup", "linux-arm64"), ("deb", "linux-arm64"), ("cli", "freebsd-x86_64"), ("apk", "linux-arm64"), ("app", "android-arm64")):
            self.assertNotEqual(self.fetch(kind, platform).returncode, 0, (kind, platform))


class FunctionalMatrix(unittest.TestCase):
    def matrix(self, *args):
        out = subprocess.run([str(SCRIPTS / "functional-matrix.sh"), *args], capture_output=True, text=True, check=True)
        return json.loads(out.stdout)

    def test_the_commit_build_keeps_its_three_jobs(self):
        self.assertEqual([(j["name"], j["runner"]) for j in self.matrix("")],
                         [("linux", "ubuntu-24.04"), ("macos", "macos-15-intel"), ("windows", "windows-latest")])

    def test_a_release_boots_every_architecture_and_package(self):
        jobs = self.matrix("v0.8.0-rc1")
        names = [j["name"] for j in jobs]
        self.assertEqual(len(names), len(set(names)))
        platforms = {j["platform"] for j in jobs}
        self.assertEqual(platforms, {"linux-x86_64", "linux-arm64", "windows-x86_64", "windows-arm64", "macos-universal"})
        self.assertEqual({j["package"] for j in jobs if j["os"] == "windows"}, {"cli", "setup"})
        self.assertEqual({j["package"] for j in jobs if j["os"] == "linux"}, {"cli", "app"})


if __name__ == "__main__":
    unittest.main()
