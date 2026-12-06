import runpy
import unittest
from pathlib import Path
from unittest.mock import patch

VERIFY_INSTALLED = runpy.run_path(
    str(Path(__file__).resolve().parents[2] / "apps/android/verify-apk.py")
)["verify_installed"]

APP = "fans.irix.origami.preview"
DEVICE = "pixel-9-pro"
SHA256 = "a" * 64
APK_PATH = "/data/app/test-install/base.apk"
DEVICE_INFO = "\n".join(
    ("Pixel 9 Pro", "google/fingerprint", "37", "aarch64", "arm64-v8a", "1", "", "", "16384")
)


class InstalledApkTest(unittest.TestCase):
    def test_measures_install_on_selected_device(self):
        with patch("subprocess.check_output", side_effect=[
            DEVICE_INFO, f"package:{APK_PATH}\n", f"{SHA256}  {APK_PATH}\n", f"package:{APK_PATH}\n",
        ]) as adb:
            receipt = VERIFY_INSTALLED(DEVICE, APP, SHA256)
        self.assertEqual(receipt["apk_sha256"], SHA256)
        self.assertEqual(receipt["adb_serial"], DEVICE)
        self.assertEqual(receipt["build_fingerprint"], "google/fingerprint")
        self.assertEqual(receipt["page_size"], 16384)
        self.assertEqual(receipt["api_level"], 37)
        self.assertFalse(receipt["emulator_reported"])
        self.assertTrue(all(call.args[0][:5] == ["adb", "-s", DEVICE, "shell", "-T"]
                            for call in adb.call_args_list))
        self.assertIn(f"pm path --user current {APP}", adb.call_args_list[1].args[0][-1])
        self.assertIn(f"sha256sum {APK_PATH}", adb.call_args_list[2].args[0][-1])

    def test_rejects_mismatched_or_changing_install(self):
        cases = [
            (f'{"b" * 64}  {APK_PATH}\n', f"package:{APK_PATH}\n", "installed APK SHA-256"),
            (f"{SHA256}  {APK_PATH}\n", "package:/data/app/replacement/base.apk\n", "install changed"),
        ]
        for digest, current, error in cases:
            with self.subTest(error=error), patch("subprocess.check_output", side_effect=[
                DEVICE_INFO, f"package:{APK_PATH}\n", digest, current,
            ]), self.assertRaisesRegex(ValueError, error):
                VERIFY_INSTALLED(DEVICE, APP, SHA256)
