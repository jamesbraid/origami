"""apps/android/ci/release-boot.sh refuses a release boot that pins no certificate."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "apps" / "android" / "ci" / "release-boot.sh"


# What apksigner 37 printed for the v0.8.0-rc3 APK, signed with APK Signature Scheme v3 only.
V3_SIGNED = """Verifies
Verified using v3 scheme (APK Signature Scheme v3): true
V3.0 Signer: certificate DN: CN=Origami
V3.0 Signer: certificate SHA-256 digest: 2c35b7f6c8207bb9e7c80158667d649fce54851923d1b464c2277136a8caf673
"""
V2_SIGNED = """Verifies
Verified using v2 scheme (APK Signature Scheme v2): true
Signer #1 certificate DN: CN=Origami
Signer #1 certificate SHA-256 digest: 2c35b7f6c8207bb9e7c80158667d649fce54851923d1b464c2277136a8caf673
"""
PIN = "2C:35:B7:F6:C8:20:7B:B9:E7:C8:01:58:66:7D:64:9F:CE:54:85:19:23:D1:B4:64:C2:27:71:36:A8:CA:F6:73"


class ReleaseBoot(unittest.TestCase):
    def run_script(self, apksigner=None, **env):
        with tempfile.TemporaryDirectory() as tmp:
            sdk = Path(tmp) / "sdk"
            (sdk / "build-tools" / "1").mkdir(parents=True)
            if apksigner is not None:
                fake = sdk / "build-tools" / "1" / "apksigner"
                fake.write_text("#!/bin/sh\ncat <<'EOF'\n" + apksigner + "EOF\n")
                fake.chmod(0o755)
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

    def test_a_v3_signature_with_the_pinned_certificate_passes_the_signature_check(self):
        r = self.run_script(apksigner=V3_SIGNED, ANDROID_RELEASE="1", ANDROID_CERT_SHA256=PIN)
        self.assertIn("signed by the pinned certificate", r.stdout)

    def test_a_v2_signature_with_the_pinned_certificate_passes_the_signature_check(self):
        r = self.run_script(apksigner=V2_SIGNED, ANDROID_RELEASE="1", ANDROID_CERT_SHA256=PIN)
        self.assertIn("signed by the pinned certificate", r.stdout)

    def test_a_second_signer_with_another_certificate_fails(self):
        other = V2_SIGNED + "V3.0 Signer: certificate SHA-256 digest: " + "ab" * 32 + "\n"
        r = self.run_script(apksigner=other, ANDROID_RELEASE="1", ANDROID_CERT_SHA256=PIN)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("signed by " + "ab" * 32, r.stderr)

    def test_a_v3_signature_with_another_certificate_fails(self):
        r = self.run_script(apksigner=V3_SIGNED, ANDROID_RELEASE="1", ANDROID_CERT_SHA256="AB:" * 31 + "AB")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("signed by 2c35b7f6", r.stderr)


if __name__ == "__main__":
    unittest.main()
