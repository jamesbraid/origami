import hashlib
import io
import json
import os
import re
from pathlib import Path
import runpy
from shutil import copyfile
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile


VERIFY = runpy.run_path(
    str(Path(__file__).resolve().parents[2] / "apps/android/verify-apk.py")
)
EXECUTABLE = "bin/qemu-system-mips64"


def android_elf(symbol_section=1, symbol_address=0x1000, segment_flags=5):
    header = VERIFY["ELF_HEADER"]
    program = VERIFY["ELF_PROGRAM_HEADER"]
    section = VERIFY["ELF_SECTION_HEADER"]
    symbol = VERIFY["ELF_SYMBOL"]
    sections = header.size + program.size
    code_offset = sections + 4 * section.size
    code = b"\xc0\x03\x5f\xd6"
    subtable = code_offset + len(code)
    names = b"\0coroutine_asm_switch\0"
    return b"".join((
        header.pack(b"\x7fELF\x02\x01\x01", 3, 183, 1, 0, header.size, sections,
                    0, header.size, program.size, 1, section.size, 4, 0),
        program.pack(1, segment_flags, code_offset, 0x1000, 0, len(code), len(code), 1),
        section.pack(0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
        section.pack(0, 1, 6, 0x1000, code_offset, len(code), 0, 0, 4, 0),
        section.pack(0, 2, 0, 0, subtable, symbol.size, 3, 0, 0, symbol.size),
        section.pack(0, 3, 0, 0, subtable + symbol.size, len(names), 0, 0, 0, 0),
        code,
        symbol.pack(1, 2, 0, symbol_section, symbol_address, len(code)),
        names,
    ))


FILES = {
    EXECUTABLE: android_elf(),
    "bin/qemu-img": b"image tool",
    "bin/qemu-sgi-machine-init": b"machine initializer",
    "lib/libc++_shared.so": b"shared C++ runtime",
    "licenses/qemu.COPYING": b"license",
}


class AndroidQemuArchiveTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.path = Path(scratch.name)
        self.archive = self.path / "qemu.tar.gz"
        self.inputs = self.path / "apps/android"
        self.inputs.mkdir(parents=True)
        root = patch.dict(VERIFY["stage_qemu_archive"].__globals__, {"ROOT": self.path})
        root.start()
        self.addCleanup(root.stop)

    def pin(self, files=FILES.items(), unstripped=None, receipt_changed=False):
        files = list(files)
        contents = dict(files)
        programs = {
            name: {"stripped_sha256": hashlib.sha256(contents[source]).hexdigest()}
            for source, name in (
                (EXECUTABLE, "qemu-system-mips64"),
                ("bin/qemu-img", "qemu-img"),
                ("bin/qemu-sgi-machine-init", "tools/sgi/qemu-sgi-machine-init"),
            )
            if source in contents
        }
        if unstripped is not None:
            programs["qemu-system-mips64"]["sha256"] = hashlib.sha256(unstripped).hexdigest()
        if receipt_changed:
            programs["qemu-system-mips64"]["stripped_sha256"] = "0" * 64
        files.append(("android-build-receipt.json", json.dumps({
            "qemu_commit": "c" * 40,
            "dirty": False,
            "triplet": "arm64-android",
            "configure": ["--with-coroutine=asm", "--enable-chd"],
            "programs": programs,
        }).encode()))
        with tarfile.open(self.archive, "w:gz") as archive:
            for name, content in files:
                member = tarfile.TarInfo(name)
                member.size = len(content)
                archive.addfile(member, io.BytesIO(content))
        archive = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        capabilities = self.inputs / "qemu-capabilities.json"
        capabilities.write_text(json.dumps({
            "archive_sha256": archive,
            "executable_sha256": hashlib.sha256(contents[EXECUTABLE]).hexdigest(),
            "direct_chd": True,
            "display_protocol": 4,
            "android_ahb": True,
        }))
        receipt = hashlib.sha256(capabilities.read_bytes()).hexdigest()
        (self.inputs / "release-inputs.lock").write_text(
            f'qemu_release_archive_sha256 = "{archive}"\nqemu_capabilities_sha256 = "{receipt}"\n')
        return archive

    def test_gradle_preserves_every_archived_native_library(self):
        project = Path(__file__).resolve().parents[2]
        build = (project / "apps/android/app/build.gradle.kts").read_text()
        preserved = re.search(r"keepDebugSymbols\.addAll\(listOf\((.*?)\)\)", build, re.S)
        self.assertIsNotNone(preserved)
        packaged = {f"**/{Path(name).name}" for name in VERIFY["QEMU_MEMBERS"].values()
                    if name.startswith("lib/")}
        self.assertLessEqual(packaged, set(re.findall(r'"([^"]+)"', preserved.group(1))))

    def test_stage_and_verify_use_same_archive_members(self):
        pin = self.pin()
        stage = self.path / "stage"
        stage.mkdir()
        VERIFY["stage_qemu_archive"](self.archive, pin, stage)
        apk = self.path / "app.apk"
        with ZipFile(apk, "w") as package:
            for path in stage.rglob("*"):
                if path.is_file():
                    package.write(path, path.relative_to(stage).as_posix().replace("jniLibs/", "lib/", 1))
        with ZipFile(apk) as package:
            VERIFY["verify_qemu_archive"](self.archive, pin, package)
        expected = stage / "jniLibs/arm64-v8a/libqemu-img.so"
        expected.write_bytes(b"different image tool")
        with ZipFile(apk, "w") as package:
            for path in stage.rglob("*"):
                if path.is_file():
                    package.write(path, path.relative_to(stage).as_posix().replace("jniLibs/", "lib/", 1))
        with ZipFile(apk) as package, self.assertRaisesRegex(ValueError, "libqemu-img.so"):
            VERIFY["verify_qemu_archive"](self.archive, pin, package)

    def test_rejects_bad_pin_missing_license_and_duplicate_binary(self):
        cases = (
            (FILES.items(), "0" * 64, "archive SHA-256"),
            ([(k, v) for k, v in FILES.items() if not k.endswith("qemu.COPYING")],
             None, "qemu.COPYING"),
            ([*FILES.items(), (EXECUTABLE, b"another binary")], None, "duplicate"),
        )
        for files, digest, error in cases:
            with self.subTest(error=error):
                pin = self.pin(files)
                with self.assertRaisesRegex(ValueError, error):
                    with VERIFY["qemu_archive_payload"](self.archive, digest or pin):
                        self.fail("accepted a bad archive")

    def test_rejects_an_archive_without_coroutine_proof(self):
        for executable in (b"not an ELF", android_elf(symbol_section=0),
                           android_elf(symbol_address=0x1004), android_elf(segment_flags=4)):
            with self.subTest(executable=executable[:16]):
                pin = self.pin((name, executable if name == EXECUTABLE else data)
                               for name, data in FILES.items())
                with self.assertRaisesRegex(ValueError, "coroutine_asm_switch"):
                    with VERIFY["qemu_archive_payload"](self.archive, pin):
                        self.fail("accepted a binary with no coroutine proof")


    def test_stripped_archive_requires_matching_unstripped_elf_with_text_symbol(self):
        unstripped = FILES[EXECUTABLE]
        stripped = android_elf(symbol_section=0)
        files = [(name, stripped if name == EXECUTABLE else data) for name, data in FILES.items()]
        digest = self.pin(files, unstripped)
        proof = self.path / "unstripped"
        proof.write_bytes(stripped)
        with patch.dict(os.environ, {"ORIGAMI_ANDROID_QEMU_UNSTRIPPED": str(proof)}):
            with self.assertRaisesRegex(ValueError, "unstripped QEMU SHA-256"):
                with VERIFY["qemu_archive_payload"](self.archive, digest):
                    self.fail("accepted the wrong unstripped ELF")
            proof.write_bytes(unstripped)
            with VERIFY["qemu_archive_payload"](self.archive, digest):
                pass

    def test_archive_rejects_build_receipt_for_different_program_bytes(self):
        pin = self.pin(receipt_changed=True)
        with self.assertRaisesRegex(ValueError, "build receipt differs from the archived"):
            with VERIFY["qemu_archive_payload"](self.archive, pin):
                self.fail("accepted a receipt for different program bytes")

    def test_apk_rejects_a_changed_archive_provenance(self):
        pin = self.pin()
        stage = self.path / "stage"
        stage.mkdir()
        VERIFY["stage_qemu_archive"](self.archive, pin, stage)
        record = stage / VERIFY["QEMU_PROVENANCE"]
        record.write_bytes(record.read_bytes().replace(pin.encode(), b"0" * 64))
        apk = self.path / "app.apk"
        with ZipFile(apk, "w") as package:
            for path in stage.rglob("*"):
                if path.is_file():
                    package.write(path, path.relative_to(stage).as_posix().replace("jniLibs/", "lib/", 1))
        with ZipFile(apk) as package, self.assertRaisesRegex(ValueError, "QEMU provenance"):
            VERIFY["verify_qemu_archive"](self.archive, pin, package)

    def test_fetch_only_keeps_a_verified_archive(self):
        digest = self.pin()
        lock = self.path / "runtime.lock"
        url = "https://example.com/qemu-android-arm64.tar.gz"
        lock.write_text(f'[qemu.platforms.android-arm64]\nurl = "{url}"\nsha256 = "{digest}"\n')
        target = self.path / "verified.tar.gz"

        def download(command, check):
            self.assertTrue(check)
            self.assertEqual(command[-1], url)
            copyfile(self.archive, command[command.index("--output") + 1])

        with patch("subprocess.run", side_effect=download):
            self.assertTrue(VERIFY["fetch_qemu_archive"](lock, target))
            self.assertEqual(target.read_bytes(), self.archive.read_bytes())
            target.unlink()
            lock.write_text(lock.read_text().replace(digest, "0" * 64))
            with self.assertRaisesRegex(ValueError, "archive SHA-256"):
                VERIFY["fetch_qemu_archive"](lock, target)
        self.assertFalse(target.exists())

    def test_diagnostic_stage_allows_missing_capabilities_but_release_rejects_it(self):
        pin = self.pin()
        (self.inputs / "release-inputs.lock").write_text("")
        (self.inputs / "qemu-capabilities.json").unlink()
        stage = self.path / "diagnostic"
        stage.mkdir()
        VERIFY["stage_qemu_archive"](self.archive, pin, stage)
        record = json.loads((stage / VERIFY["QEMU_PROVENANCE"]).read_bytes())
        self.assertIsNone(record["capabilities"])
        with self.assertRaisesRegex(ValueError, "source and notice pins"):
            with VERIFY["qemu_archive_payload"](self.archive, pin, require_capabilities=True):
                self.fail("accepted a release without capability evidence")

    def test_signer_rejects_missing_capabilities_before_signing(self):
        pin = self.pin()
        (self.inputs / "release-inputs.lock").write_text("")
        (self.path / "runtime.lock").write_text(f'[qemu.platforms.android-arm64]\nsha256 = "{pin}"\n')
        product = Path(__file__).resolve().parents[2]
        for name in ("sign-apk.sh", "verify-apk.py"):
            copyfile(product / "apps/android" / name, self.inputs / name)
        output = self.path / "out"
        result = subprocess.run(
            ["sh", str(self.inputs / "sign-apk.sh"), str(self.path / "unsigned.apk"),
             str(output), str(self.path / "tools"), str(self.path / "key"), "0" * 64],
            env={"PATH": os.environ.get("PATH", os.defpath), "ORIGAMI_VERSION": "0.8.0",
                 "ORIGAMI_ANDROID_QEMU_ARCHIVE": str(self.archive)},
            text=True, capture_output=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("source and notice pins", result.stderr)
        self.assertFalse(output.exists())

    def test_legacy_pin_does_not_fetch_an_archive(self):
        lock = self.path / "runtime.lock"
        lock.write_text("[qemu.platforms]\n")
        with patch("subprocess.run") as download:
            self.assertFalse(VERIFY["fetch_qemu_archive"](lock, self.archive))
        download.assert_not_called()


    def test_release_attestations_match_the_archive_and_executable(self):
        archive = self.pin()
        executable = hashlib.sha256(FILES[EXECUTABLE]).hexdigest()
        capabilities = {
            "archive_sha256": archive,
            "executable_sha256": executable,
            "direct_chd": True,
            "display_protocol": 4,
            "android_ahb": True,
        }
        receipt = self.path / "capabilities.json"
        verify = VERIFY["verify_qemu_capabilities"]

        def pin_receipt():
            receipt.write_text(json.dumps(capabilities))
            return {"qemu_release_archive_sha256": archive,
                    "qemu_capabilities_sha256": hashlib.sha256(receipt.read_bytes()).hexdigest()}

        pins = pin_receipt()
        verify(archive, executable, pins, receipt)
        with self.assertRaisesRegex(ValueError, "source and notice pins"):
            verify(archive, executable, pins | {"qemu_release_archive_sha256": "0" * 64}, receipt)
        with self.assertRaisesRegex(ValueError, "differs from release-inputs.lock"):
            verify(archive, executable, pins | {"qemu_capabilities_sha256": "0" * 64}, receipt)
        for field, invalid in (("archive_sha256", "0" * 64), ("executable_sha256", "0" * 64),
                               ("direct_chd", False), ("display_protocol", 3), ("display_protocol", 4.0),
                               ("android_ahb", False)):
            with self.subTest(field=field):
                valid = capabilities[field]
                capabilities[field] = invalid
                with self.assertRaisesRegex(ValueError, "must verify CHD"):
                    verify(archive, executable, pin_receipt(), receipt)
                capabilities[field] = valid
