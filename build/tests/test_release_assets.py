"""Exercise the release checksum step with desktop and Android assets."""

from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
VERSION = "0.8.0"
DESKTOP_CLI = (
    "linux-arm64.tar.gz", "linux-x86_64.tar.gz", "macos-universal.tar.gz",
    "windows-arm64.zip", "windows-x86_64.zip",
)
DESKTOP_APPS = (
    "linux-arm64.tar.gz", "linux-x86_64.tar.gz", "macos-universal.zip",
    "windows-arm64.zip", "windows-x86_64.zip",
    "windows-arm64-setup.exe", "windows-x86_64-setup.exe",
)


class ReleaseAssets(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.assets = Path(self.temp.name)

    def verify(self, version=VERSION):
        for prefix, platforms in (("origami-cli", DESKTOP_CLI), ("origami", DESKTOP_APPS)):
            for platform in platforms:
                (self.assets / f"{prefix}-{version}-{platform}").touch()
        return subprocess.run(
            ["sh", str(ROOT / ".github/scripts/release-assets.sh"),
             version, str(self.assets), "--verify-android"],
            text=True, capture_output=True,
        )

    def test_desktop_payload_still_checks_all_assets(self):
        result = self.verify("0.7.1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len((self.assets / "SHA256SUMS").read_text().splitlines()), 12)

    def test_0_8_release_requires_the_android_apk(self):
        result = self.verify()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing Android release asset: origami-0.8.0-android-arm64.apk", result.stderr)
        self.assertFalse((self.assets / "SHA256SUMS").exists())

    def test_android_apk_requires_its_release_companions(self):
        (self.assets / f"origami-{VERSION}-android-arm64.apk").write_bytes(b"unverified APK")
        result = self.verify()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Missing Android release asset:", result.stderr)
        self.assertFalse((self.assets / "SHA256SUMS").exists())

    def test_unverified_apk_names_are_rejected(self):
        for suffix in ("android.apk", "android-unsigned.apk", "linux.apk"):
            with self.subTest(suffix=suffix):
                path = self.assets / f"origami-{VERSION}-{suffix}"
                path.touch()
                result = self.verify()
                path.unlink()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Unexpected Android release asset:", result.stderr)
