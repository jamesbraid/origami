"""Test the staged native input used by hosted Android candidate builds."""

from hashlib import sha256
import importlib.util
import io
from pathlib import Path
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / ".github/scripts/prepare-android-native-inputs.py"
SPEC = importlib.util.spec_from_file_location("prepare_android_native_inputs", SCRIPT)
INPUTS = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INPUTS)


class AndroidNativeInputs(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Path(self.temp.name)
        self.archive = self.work / "native.tar.gz"
        self.output = self.work / "verified"
        self.revision = "a" * 40
        self.version = "0.8.0"
        self.source = b"qemu source"
        self.notices = b"notices"
        self.pins = {
            "qemu_source_sha256": sha256(self.source).hexdigest(),
            "notices_sha256": sha256(self.notices).hexdigest(),
        }

    def create(self, extra=None, native=b"verified native bytes"):
        digest = sha256(b"verified native bytes").hexdigest()
        files = {
            "product-revision": (self.revision + "\n").encode(),
            "product-version": (self.version + "\n").encode(),
            "qemu-source.tar.gz": self.source,
            "notices.txt": self.notices,
            "native/native.sha256": (f"{digest}  assets/fixture\n").encode(),
            "native/assets/fixture": native,
        }
        if extra:
            files.update(extra)
        with tarfile.open(self.archive, "w:gz") as bundle:
            for name, data in files.items():
                item = tarfile.TarInfo(name)
                item.size = len(data)
                bundle.addfile(item, io.BytesIO(data))
        return sha256(self.archive.read_bytes()).hexdigest()

    def test_extracts_the_verified_revision_and_staging(self):
        INPUTS.prepare(self.archive, self.output, self.create(), self.revision, self.version, self.pins)
        self.assertEqual((self.output / "native/assets/fixture").read_bytes(), b"verified native bytes")

    def test_preserves_the_top_level_unstripped_qemu_proof(self):
        proof = b"unstripped QEMU proof bytes"
        member = "qemu-system-mips64-unstripped"
        digest = self.create({member: proof})
        original = self.archive.read_bytes()
        self.create({member: b"changed proof bytes"})
        with self.assertRaisesRegex(ValueError, "archive SHA-256"):
            INPUTS.prepare(self.archive, self.output, digest, self.revision, self.version, self.pins)
        self.assertFalse(self.output.exists())
        self.archive.write_bytes(original)
        INPUTS.prepare(self.archive, self.output, digest, self.revision, self.version, self.pins)
        self.assertEqual((self.output / member).read_bytes(), proof)

    def test_rejects_archive_and_revision_mismatches_without_publishing_output(self):
        digest = self.create()
        with self.assertRaisesRegex(ValueError, "archive SHA-256"):
            INPUTS.prepare(self.archive, self.output, "0" * 64, self.revision, self.version, self.pins)
        with self.assertRaisesRegex(ValueError, "checkout revision"):
            INPUTS.prepare(self.archive, self.output, digest, "b" * 40, self.version, self.pins)
        with self.assertRaisesRegex(ValueError, "release version"):
            INPUTS.prepare(self.archive, self.output, digest, self.revision, "0.8.1", self.pins)
        self.assertFalse(self.output.exists())

    def test_rejects_changed_or_unlisted_native_files(self):
        digest = self.create(native=b"changed")
        with self.assertRaisesRegex(ValueError, "native input SHA-256"):
            INPUTS.prepare(self.archive, self.output, digest, self.revision, self.version, self.pins)
        digest = self.create({"native/assets/extra": b"unlisted"})
        with self.assertRaisesRegex(ValueError, "native input manifest"):
            INPUTS.prepare(self.archive, self.output, digest, self.revision, self.version, self.pins)
        self.assertFalse(self.output.exists())

    def test_rejects_paths_outside_the_staging_directory(self):
        digest = self.create({"../escaped": b"outside the archive"})
        with self.assertRaisesRegex(ValueError, "native input archive member"):
            INPUTS.prepare(self.archive, self.output, digest, self.revision, self.version, self.pins)
        self.assertFalse(self.output.exists())
        self.assertFalse((self.work / "escaped").exists())
