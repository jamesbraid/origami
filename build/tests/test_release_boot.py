"""apps/android/ci/release-boot.sh refuses a release boot that pins no certificate."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "apps" / "android" / "ci" / "release-boot.sh"


class ReleaseBoot(unittest.TestCase):
    def run_script(self, **env):
        with tempfile.TemporaryDirectory() as tmp:
            sdk = Path(tmp) / "sdk"
            (sdk / "build-tools" / "1").mkdir(parents=True)
            apk = Path(tmp) / "origami.apk"
            apk.write_bytes(b"")
            environ = {k: v for k, v in os.environ.items() if k not in ("ANDROID_RELEASE", "ANDROID_CERT_SHA256")}
            return subprocess.run([str(SCRIPT), str(apk), str(Path(tmp) / "out")],
                                  env={**environ, "ANDROID_HOME": str(sdk), **env}, capture_output=True, text=True)

    def test_a_release_boot_without_a_pinned_certificate_fails(self):
        r = self.run_script(ANDROID_RELEASE="1")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("needs ANDROID_CERT_SHA256", r.stderr)

    def test_an_unreadable_apk_with_a_pinned_certificate_fails_as_unsigned(self):
        r = self.run_script(ANDROID_RELEASE="1", ANDROID_CERT_SHA256="ab" * 32)
        self.assertNotEqual(r.returncode, 0)
        self.assertNotIn("needs ANDROID_CERT_SHA256", r.stderr)


if __name__ == "__main__":
    unittest.main()
