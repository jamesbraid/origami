"""A prerelease tag publishes the notes of the release it leads to."""
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / ".github" / "scripts" / "release-notes.sh"
CHANGELOG = """# Changelog

## 0.8.1 - 2026-12-20

Hotfix.

## 0.8.0 - 2026-12-10

Android.

- One thing.

## 0.7.0

Older.
"""


class ReleaseNotes(unittest.TestCase):
    def notes(self, version, text=CHANGELOG):
        with tempfile.TemporaryDirectory() as t:
            path = Path(t) / "CHANGELOG.md"
            path.write_text(text)
            return subprocess.run([str(SCRIPT), version, str(path)], capture_output=True, text=True)

    def test_a_release_takes_its_own_section(self):
        done = self.notes("0.8.0")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("- One thing.", done.stdout)
        self.assertNotIn("Hotfix", done.stdout)
        self.assertNotIn("Older", done.stdout)

    def test_an_undated_section_is_found(self):
        self.assertIn("Older", self.notes("0.7.0").stdout)

    def test_a_release_candidate_takes_the_release_section(self):
        self.assertEqual(self.notes("0.8.0-rc1").stdout, self.notes("0.8.0").stdout)

    def test_a_version_without_a_section_fails(self):
        for version in ("0.9.0", "0.9.0-rc1", "0.8"):
            done = self.notes(version)
            self.assertNotEqual(done.returncode, 0, version)
            self.assertIn("has no ## ", done.stderr)

    def test_an_empty_section_fails(self):
        self.assertNotEqual(self.notes("0.8.0", "## 0.8.0\n\n## 0.7.0\nx\n").returncode, 0)


if __name__ == "__main__":
    unittest.main()
