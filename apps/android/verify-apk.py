#!/usr/bin/env python3
"""Verify a signed Origami release APK and print its artifact receipt."""

import argparse
from collections import Counter
from contextlib import contextmanager
import hashlib
import json
import os
import re
import shlex
from shutil import copyfileobj
import struct
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
import tomllib
from urllib.parse import urlsplit
from pathlib import Path
from zipfile import BadZipFile, ZipFile

NATIVE_LIBS = {
    "libc++_shared.so",
    "libjnidispatch.so",
    "liborigami.so",
    "liborigami_ffi.so",
    "libqemu-img.so",
    "libqemu-sgi-machine-init.so",
    "libqemu-system-mips64.so",
}
EXECUTABLES = (NATIVE_LIBS - {"libc++_shared.so", "libjnidispatch.so", "liborigami_ffi.so"}) | {
    "libinstigator.so",
}
PAGE_SIZE = 16384
ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
ELF_PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")

ELF_SECTION_HEADER = struct.Struct("<IIQQQQIIQQ")
ELF_SYMBOL = struct.Struct("<IBBHQQ")
QEMU_EXECUTABLE = "bin/qemu-system-mips64"
QEMU_BUILD_RECEIPT = "assets/qemu/android-build-receipt.json"
QEMU_PROVENANCE = "assets/qemu/release.json"
QEMU_MEMBERS = {
    QEMU_EXECUTABLE: "lib/arm64-v8a/libqemu-system-mips64.so",
    "bin/qemu-img": "lib/arm64-v8a/libqemu-img.so",
    "bin/qemu-sgi-machine-init": "lib/arm64-v8a/libqemu-sgi-machine-init.so",
    "lib/libc++_shared.so": "lib/arm64-v8a/libc++_shared.so",
    "android-build-receipt.json": QEMU_BUILD_RECEIPT,
}
ROOT = Path(__file__).resolve().parents[2]


def qemu_release_pin(lock):
    with lock.open("rb") as stream:
        return tomllib.load(stream)["qemu"]["platforms"].get("android-arm64")


def check_coroutine_symbol(stream):
    error = ValueError("The Android QEMU executable has no defined coroutine_asm_switch text symbol")
    try:
        elf = ELF_HEADER.unpack(stream.read(ELF_HEADER.size))
        if (elf[0][:7] != b"\x7fELF\x02\x01\x01" or elf[2] != 183
                or elf[9] != ELF_PROGRAM_HEADER.size or elf[11] != ELF_SECTION_HEADER.size):
            raise error
        file_size = stream.seek(0, 2)
        stream.seek(elf[5])
        segments = [ELF_PROGRAM_HEADER.unpack(stream.read(ELF_PROGRAM_HEADER.size)) for _ in range(elf[10])]
        stream.seek(elf[6])
        sections = [ELF_SECTION_HEADER.unpack(stream.read(ELF_SECTION_HEADER.size)) for _ in range(elf[12])]
        for section in sections:
            if section[1] not in (2, 11) or section[9] != ELF_SYMBOL.size or section[6] >= len(sections):
                continue
            strings = sections[section[6]]
            if strings[1] != 3:
                continue
            stream.seek(strings[4])
            names = stream.read(strings[5])
            stream.seek(section[4])
            for _ in range(section[5] // ELF_SYMBOL.size):
                name, info, _, index, address, size = ELF_SYMBOL.unpack(stream.read(ELF_SYMBOL.size))
                if (info & 15 != 2 or not 0 < index < len(sections) or size == 0
                        or not names.startswith(b"coroutine_asm_switch\0", name)):
                    continue
                _, kind, flags, start, offset, extent, *_ = sections[index]
                if kind != 1 or flags & 6 != 6 or not start <= address < address + size <= start + extent:
                    continue
                begin = offset + address - start
                for seg_type, seg_flags, base, va, _, length, _, _ in segments:
                    if (seg_type == 1 and seg_flags & 1 and base <= begin
                            and begin + size <= min(base + length, file_size)
                            and address - va == begin - base):
                        return
    except (struct.error, OSError) as failure:
        raise error from failure
    raise error


def verify_qemu_capabilities(archive_sha256, executable_sha256, inputs, receipt_path):
    if inputs.get("qemu_release_archive_sha256") != archive_sha256:
        raise ValueError("The Android QEMU source and notice pins must identify the current binary archive")
    digest = inputs.get("qemu_capabilities_sha256")
    if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
        raise ValueError("Pin the Android QEMU capability receipt in release-inputs.lock")
    receipt = receipt_path.read_bytes()
    if hashlib.sha256(receipt).hexdigest() != digest:
        raise ValueError("The Android QEMU capability receipt differs from release-inputs.lock")
    capabilities = json.loads(receipt)
    if not isinstance(capabilities, dict):
        raise ValueError("Invalid Android QEMU capability receipt")
    if (capabilities.get("archive_sha256") != archive_sha256
            or capabilities.get("executable_sha256") != executable_sha256
            or capabilities.get("direct_chd") is not True
            or type(capabilities.get("display_protocol")) is not int
            or capabilities["display_protocol"] != 4
            or capabilities.get("android_ahb") is not True):
        raise ValueError("The Android QEMU capability receipt must verify CHD, display protocol 4, and Android hardware buffers")

    return {name: capabilities[name] for name in ("direct_chd", "display_protocol", "android_ahb")}


def check_qemu_build_receipt(bundle, members):
    with bundle.extractfile(members[QEMU_BUILD_RECEIPT]) as stream:
        receipt = json.load(stream)
    if (not isinstance(receipt, dict)
            or not re.fullmatch(r"[0-9a-f]{40}", receipt.get("qemu_commit", ""))
            or receipt.get("dirty") is not False
            or receipt.get("triplet") != "arm64-android"
            or not {"--with-coroutine=asm", "--enable-chd"} <= set(receipt["configure"])):
        raise ValueError("Invalid Android QEMU build receipt")

    for source, key in (
        (QEMU_EXECUTABLE, "qemu-system-mips64"),
        ("bin/qemu-img", "qemu-img"),
        ("bin/qemu-sgi-machine-init", "tools/sgi/qemu-sgi-machine-init"),
    ):
        with bundle.extractfile(members[QEMU_MEMBERS[source]]) as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        if digest != receipt["programs"][key]["stripped_sha256"]:
            raise ValueError(f"The Android QEMU build receipt differs from the archived {source}")
    return receipt["programs"]["qemu-system-mips64"]


def check_qemu_coroutines(executable, program_receipt):
    try:
        check_coroutine_symbol(executable)
    except ValueError as error:
        unstripped = os.environ.get("ORIGAMI_ANDROID_QEMU_UNSTRIPPED")
        if not unstripped:
            raise ValueError(
                "Supply the release's unstripped QEMU to verify its defined "
                "coroutine_asm_switch symbol with ORIGAMI_ANDROID_QEMU_UNSTRIPPED"
            ) from error
        with Path(unstripped).open("rb") as proof:
            if hashlib.file_digest(proof, "sha256").hexdigest() != program_receipt["sha256"]:
                raise ValueError("The unstripped QEMU SHA-256 differs from the Android build receipt")
            proof.seek(0)
            check_coroutine_symbol(proof)


@contextmanager
def qemu_archive_payload(archive, expected_sha256, require_capabilities=False):
    with archive.open("rb") as stream:
        if not re.fullmatch(r"[0-9a-f]{64}", expected_sha256) or hashlib.file_digest(stream, "sha256").hexdigest() != expected_sha256:
            raise ValueError("The Android QEMU release archive SHA-256 differs from runtime.lock")
        stream.seek(0)
        with tarfile.open(fileobj=stream, mode="r:gz") as bundle:
            members = {}
            required = set(QEMU_MEMBERS) | {"licenses/qemu.COPYING"}
            for member in bundle.getmembers():
                source = member.name.removeprefix("./")
                target = QEMU_MEMBERS.get(source)
                if target is None and source.startswith("licenses/") and not member.isdir():
                    filename = source.removeprefix("licenses/")
                    if not filename or filename in (".", "..") or "/" in filename:
                        raise ValueError(f"Invalid Android QEMU license member: {source}")
                    target = "assets/qemu/licenses/" + filename
                if target is None:
                    continue
                if target in members:
                    raise ValueError(f"The Android QEMU archive contains a duplicate member: {source}")
                if not member.isfile() or member.size == 0:
                    raise ValueError(f"Invalid Android QEMU archive member: {source}")
                members[target] = member
                required.discard(source)
            if required:
                raise ValueError(f"The Android QEMU archive is missing: {', '.join(sorted(required))}")
            program = check_qemu_build_receipt(bundle, members)
            with bundle.extractfile(members[QEMU_MEMBERS[QEMU_EXECUTABLE]]) as executable:
                check_qemu_coroutines(executable, program)
            executable_sha256 = program["stripped_sha256"]
            with (ROOT / "apps/android/release-inputs.lock").open("rb") as lock:
                inputs = tomllib.load(lock)
            capabilities = None
            if require_capabilities or (inputs.get("qemu_release_archive_sha256") == expected_sha256
                                        and "qemu_capabilities_sha256" in inputs):
                capabilities = verify_qemu_capabilities(
                    expected_sha256, executable_sha256, inputs, ROOT / "apps/android/qemu-capabilities.json")
            yield bundle, members, capabilities


def fetch_qemu_archive(lock, destination, require_capabilities=False):
    pin = qemu_release_pin(lock)
    if pin is None:
        return False
    url = pin["url"]
    parts = urlsplit(url)
    if parts.scheme != "https" or not parts.hostname or parts.username is not None or parts.query or parts.fragment:
        raise ValueError("The Android QEMU archive requires an HTTPS URL without credentials")
    if destination.exists() or destination.is_symlink():
        raise ValueError(f"Destination exists: {destination}")
    with TemporaryDirectory(dir=destination.parent, prefix=".android-qemu-") as temporary:
        download = Path(temporary) / "qemu.tar.gz"
        subprocess.run([
            "curl", "--disable", "--fail", "--silent", "--show-error", "--location",
            "--proto", "=https", "--proto-redir", "=https", "--disallow-username-in-url",
            "--max-time", "300", "--output", download, "--", url,
        ], check=True)
        with qemu_archive_payload(download, pin["sha256"], require_capabilities):
            download.rename(destination)
    return True


def qemu_provenance(archive_sha256, files, capabilities):
    source = {"archive_sha256": archive_sha256, "files": files, "capabilities": capabilities}
    return (json.dumps(source, sort_keys=True) + "\n").encode()


def stage_qemu_archive(archive, expected_sha256, stage):
    with qemu_archive_payload(archive, expected_sha256) as (bundle, members, capabilities):
        files = {}
        for name, member in members.items():
            target = stage / ("jniLibs/" + name[4:] if name.startswith("lib/") else name)
            target.parent.mkdir(parents=True, exist_ok=True)
            with bundle.extractfile(member) as source, target.open("xb") as output:
                copyfileobj(source, output)
            if name.startswith("lib/"):
                target.chmod(0o755)
            with target.open("rb") as installed:
                files[name] = hashlib.file_digest(installed, "sha256").hexdigest()
        with (stage / QEMU_PROVENANCE).open("xb") as record:
            record.write(qemu_provenance(expected_sha256, files, capabilities))


def verify_qemu_archive(archive, expected_sha256, package, require_capabilities=False):
    with qemu_archive_payload(archive, expected_sha256, require_capabilities) as (bundle, members, capabilities):
        names = Counter(package.namelist())
        packaged = {name for name in names if name.startswith("assets/qemu/") and not name.endswith("/")}
        expected = {name for name in members if name.startswith("assets/qemu/")} | {QEMU_PROVENANCE}
        if packaged != expected:
            raise ValueError("The packaged QEMU data files differ from the pinned release archive")
        files = {}
        for name, member in members.items():
            if names[name] != 1:
                raise ValueError(f"Missing or duplicated packaged QEMU file: {name}")
            with bundle.extractfile(member) as archived, package.open(name) as installed:
                digest = hashlib.file_digest(archived, "sha256").hexdigest()
                if digest != hashlib.file_digest(installed, "sha256").hexdigest():
                    raise ValueError(f"The packaged QEMU file differs from the pinned release archive: {name}")
                files[name] = digest
        if names[QEMU_PROVENANCE] != 1 or package.read(QEMU_PROVENANCE) != qemu_provenance(expected_sha256, files, capabilities):
            raise ValueError("The packaged Android QEMU provenance differs from the pinned release archive")


def check_elf(package, name):
    member_size = package.getinfo(name).file_size
    with package.open(name) as image:
        fields = ELF_HEADER.unpack(image.read(ELF_HEADER.size))
        identity, elf_type, machine = fields[:3]
        if identity[:7] != b"\x7fELF\x02\x01\x01" or elf_type != 3 or machine != 183:
            raise ValueError(f"{name}: expected AArch64 ELF64 ET_DYN")
        offset, entry_size, entries = fields[5], fields[9], fields[10]
        if entry_size != ELF_PROGRAM_HEADER.size or not entries:
            raise ValueError(f"{name}: unsupported ELF program header table")
        if offset < ELF_HEADER.size or offset + entries * entry_size > member_size:
            raise ValueError(f"{name}: invalid ELF program header offset")
        image.seek(offset)
        headers = list(ELF_PROGRAM_HEADER.iter_unpack(image.read(entries * entry_size)))
        if len(headers) != entries:
            raise ValueError(f"{name}: truncated ELF program header table")
        loads = [header for header in headers if header[0] == 1]
        if not loads or any(
            align < PAGE_SIZE or align & (align - 1) or (address - file_offset) % align
            for _, _, file_offset, address, _, _, _, align in loads
        ):
            raise ValueError(f"{name}: LOAD segments must support 16 KiB pages")
        if any(
            file_size > memory_size or file_offset + file_size > member_size
            for _, _, file_offset, _, _, file_size, memory_size, _ in loads
        ):
            raise ValueError(f"{name}: invalid LOAD segment size")
        if Path(name).name in EXECUTABLES:
            interp = next((header for header in headers if header[0] == 3), None)
            linker = b"/system/bin/linker64\0"
            if interp is None or interp[5] != len(linker) or interp[2] + interp[5] > member_size:
                raise ValueError(f"{name}: missing Android interpreter")
            image.seek(interp[2])
            if image.read(len(linker)) != linker:
                raise ValueError(f"{name}: expected the Android interpreter")
    with package.open(name) as image:
        return hashlib.file_digest(image, "sha256").hexdigest()


def apk_sha256(apk):
    with apk.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_installed(serial, app_id, expected_sha256):
    def shell(command):
        return subprocess.check_output(
            ["adb", "-s", serial, "shell", "-T", command], text=True, timeout=90,
        ).strip("\r\n")

    commands = {
        "model": "getprop ro.product.model",
        "build_fingerprint": "getprop ro.build.fingerprint",
        "api_level": "getprop ro.build.version.sdk",
        "kernel_architecture": "uname -m",
        "abi": "getprop ro.product.cpu.abi",
        "boot_completed": "getprop sys.boot_completed",
        "kernel_qemu": "getprop ro.kernel.qemu",
        "boot_qemu": "getprop ro.boot.qemu",
        "page_size": "getconf PAGE_SIZE",
    }
    values = shell("set -e\n" + "\n".join(commands.values())).splitlines()
    if len(values) != len(commands):
        raise ValueError("device returned an incomplete Android identity")
    device = dict(zip(commands, values))
    if device["boot_completed"] != "1":
        raise ValueError("Android has yet to report boot completion")
    if device["kernel_architecture"] != "aarch64" or device["abi"] != "arm64-v8a":
        raise ValueError("device must run an ARM64 kernel and report arm64-v8a as its primary ABI")
    api = int(device["api_level"])
    page_size = int(device["page_size"])
    if not device["model"] or not device["build_fingerprint"] or api < 30 or page_size <= 0:
        raise ValueError("device returned an unsupported or incomplete Android identity")

    lookup = f"pm path --user current {shlex.quote(app_id)}"
    paths = shell(lookup)
    base = re.fullmatch(r"package:(/[^\r\n]*/base\.apk)", paths)
    if not base:
        raise ValueError(f"{app_id}: expected a single installed base APK for the current user")
    apk_path = base[1]
    output = shell(f"sha256sum {shlex.quote(apk_path)}")
    if output.split(maxsplit=1) != [expected_sha256, apk_path]:
        raise ValueError(f"{app_id}: installed APK SHA-256 differs from the verified file")
    if shell(lookup) != paths:
        raise ValueError(f"{app_id}: install changed during verification")
    emulator_reported = "1" in {device.pop("kernel_qemu"), device.pop("boot_qemu")}
    return {
        **device,
        "adb_serial": serial,
        "api_level": api,
        "page_size": page_size,
        "emulator_reported": emulator_reported,
        "apk_sha256": expected_sha256,
    }


def verify(apk, tools, expected_cert, previous_apk=None, *,
           preview=False, application_id=None, adb_device=None, expected_version_name=None,
           expected_catalogue_sha256=None, expected_qemu_sha256=None, qemu_archive=None, archive_sha256=None,
           require_qemu_capabilities=False):
    if preview and application_id is not None:
        raise ValueError("specify Preview or an explicit application ID")
    app_id = "fans.irix.origami.preview" if preview else "fans.irix.origami"
    if application_id is not None:
        if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+", application_id):
            raise ValueError("expected a valid Android application ID")
        app_id = application_id

    def run(tool, *args):
        return subprocess.check_output([tools / tool, *args], text=True)

    def identity(path):
        signatures = run("apksigner", "verify", "--print-certs", path)
        signers = re.findall(
            r"^(?:Signer #\d+|V\d+(?:\.\d+)? Signer(?: #\d+)?:)"
            r" certificate SHA-256 digest: ([a-fA-F0-9]{64})$",
            signatures,
            flags=re.MULTILINE,
        )
        if {signer.lower() for signer in signers} != {expected_cert}:
            raise ValueError(f"{path.name}: APK signer differs from the expected release certificate")
        lines = run("aapt2", "dump", "badging", path).splitlines()
        package = next((line for line in lines if line.startswith("package: ")), "")
        match = re.match(rf"package: name='{re.escape(app_id)}' versionCode='([0-9]+)'(?: |$)", package)
        if not match:
            raise ValueError(f"{path.name}: unexpected Android application ID or versionCode")
        tree = run("aapt2", "dump", "xmltree", path, "--file", "AndroidManifest.xml")
        major = re.search(r":versionCodeMajor\([^)]+\)=([^\r\n]+)$", tree, flags=re.MULTILINE)
        high = int(major[1]) if major else 0
        low = int(match[1])
        if not 0 <= high < (1 << 31) or low >= (1 << 32) or (high == 0 and low == 0):
            raise ValueError(f"{path.name}: invalid Android version code")
        return lines, package, (high << 32) | low, tree

    manifest, package_line, version, tree = identity(apk)
    name_match = re.search(r"(?:^| )versionName='([^']*)'(?: |$)", package_line)
    version_name = name_match[1] if name_match else None
    if expected_version_name is not None and version_name != expected_version_name:
        raise ValueError(f"APK versionName must be {expected_version_name!r}, got {version_name!r}")
    if "application-debuggable" in manifest:
        raise ValueError("the release APK is debuggable")
    if "minSdkVersion:'30'" not in manifest:
        raise ValueError("the release APK must support Android API 30")
    if "targetSdkVersion:'37'" not in manifest:
        raise ValueError("the release APK must target Android API 37")
    update = {}
    if previous_apk is not None:
        _, _, previous_version, _ = identity(previous_apk)
        if version <= previous_version:
            raise ValueError(f"versionCode must increase from {previous_version}, got {version}")
        update = {
            "previous_apk_sha256": apk_sha256(previous_apk),
            "previous_version_code": previous_version,
        }
    if not re.search(r":extractNativeLibs\([^)]+\)=true$", tree, flags=re.MULTILINE):
        raise ValueError("the APK must extract native executables for the app to launch")
    run("zipalign", "-c", "-P", "16", "4", apk)

    catalogue = {}
    with ZipFile(apk) as package:
        if qemu_archive is not None:
            verify_qemu_archive(qemu_archive, archive_sha256, package, require_qemu_capabilities)
            catalogue["qemu_archive_sha256"] = archive_sha256
        names = [name for name in package.namelist() if not name.endswith("/")]
        libraries = [name for name in names if name.startswith("lib/")]
        if len(set(libraries)) != len(libraries) or any(
            not re.fullmatch(r"lib/arm64-v8a/[^/]+\.so", name) for name in libraries
        ):
            raise ValueError("the release APK must contain only ARM64 native libraries")
        missing = NATIVE_LIBS - {Path(name).name for name in libraries}
        if missing:
            raise ValueError("missing native files: " + ", ".join(sorted(missing)))
        if qemu_archive is None:
            keymap = "assets/qemu/keymaps/en-us"
            if names.count(keymap) != 1 or package.getinfo(keymap).file_size == 0:
                raise ValueError("missing QEMU en-us keymap")
        if expected_catalogue_sha256 is not None:
            name = "assets/qemu/sgi-machines.json"
            if names.count(name) != 1:
                raise ValueError("missing or duplicated packaged QEMU catalogue")
            with package.open(name) as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            if digest != expected_catalogue_sha256:
                raise ValueError("the packaged QEMU catalogue SHA-256 differs from the release pin")
            catalogue["qemu_catalogue_sha256"] = digest
        native_hashes = {name: check_elf(package, name) for name in sorted(libraries)}
        if expected_qemu_sha256 is not None:
            executable = "lib/arm64-v8a/libqemu-system-mips64.so"
            if native_hashes[executable] != expected_qemu_sha256:
                raise ValueError("the packaged QEMU executable SHA-256 differs from the release pin")
    artifact_sha256 = apk_sha256(apk)
    device = {}
    if adb_device is not None:
        device["installed_device"] = verify_installed(adb_device, app_id, artifact_sha256)
    return {
        "apk_sha256": artifact_sha256,
        "certificate_sha256": expected_cert,
        "package": package_line,
        "version_code": version,
        "version_name": version_name,
        "native_sha256": native_hashes,
        **catalogue,
        **update,
        **device,
    }


def main():
    action = sys.argv[1:2]
    if action in (["--fetch-qemu-archive"], ["--check-qemu-archive"]):
        parser = argparse.ArgumentParser(description="Verify the pinned Android QEMU release archive.")
        parser.add_argument("archive", type=Path)
        parser.add_argument("--require-qemu-capabilities", action="store_true")
        args = parser.parse_args(sys.argv[2:])
        try:
            lock = ROOT / "runtime.lock"
            if action == ["--fetch-qemu-archive"]:
                if fetch_qemu_archive(lock, args.archive, args.require_qemu_capabilities):
                    print(args.archive)
            else:
                pin = qemu_release_pin(lock)
                if pin is None:
                    raise ValueError("runtime.lock has no android-arm64 QEMU release archive")
                with qemu_archive_payload(args.archive, pin["sha256"], args.require_qemu_capabilities):
                    pass
        except (KeyError, OSError, ValueError, subprocess.SubprocessError, tarfile.TarError) as error:
            print(f"Android QEMU archive: {error}", file=sys.stderr)
            return 1
        return 0

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path)
    parser.add_argument("build_tools", type=Path)
    parser.add_argument("certificate_sha256", help="Trusted release signing certificate fingerprint")
    parser.add_argument("--previous-apk", type=Path, help="Verify an update from this signed APK")
    identity = parser.add_mutually_exclusive_group()
    identity.add_argument("--preview", action="store_true", help="Expect the Preview application ID")
    identity.add_argument("--application-id", metavar="ID", help="Expect an explicit application ID")
    parser.add_argument("--adb-device", metavar="SERIAL", help="Verify the installed APK with ADB")
    parser.add_argument("--version-name", metavar="VERSION", help="Require the exact APK versionName")
    parser.add_argument("--catalogue-sha256", metavar="SHA256", help="Verify the packaged QEMU catalogue")
    parser.add_argument("--require-qemu-capabilities", action="store_true",
                        help="Require the verified release capability receipt")
    parser.add_argument("--qemu-archive", type=Path, help="Verify against the QEMU release archive pinned in runtime.lock")
    parser.add_argument("--qemu-sha256", metavar="SHA256", help="Verify the packaged QEMU executable")
    args = parser.parse_args()
    expected = args.certificate_sha256.replace(":", "").lower()
    if not re.fullmatch(r"[0-9a-f]{64}", expected):
        parser.error("expected a SHA-256 certificate fingerprint")
    for name, digest in (("catalogue", args.catalogue_sha256), ("executable", args.qemu_sha256)):
        if digest is not None and not re.fullmatch(r"[0-9a-f]{64}", digest):
            parser.error(f"expected a lowercase SHA-256 QEMU {name} digest")
    try:
        pin = qemu_release_pin(ROOT / "runtime.lock")
        if pin is not None and (args.qemu_archive is None or args.catalogue_sha256 is not None or args.qemu_sha256 is not None):
            raise ValueError("Use --qemu-archive for the pinned Android QEMU release archive")
        if pin is None and (args.qemu_archive is not None or args.require_qemu_capabilities):
            raise ValueError("runtime.lock has no android-arm64 QEMU release archive")
        previous_apk = args.previous_apk.resolve() if args.previous_apk else None
        receipt = verify(
            args.apk.resolve(), args.build_tools.resolve(), expected, previous_apk,
            preview=args.preview, application_id=args.application_id, adb_device=args.adb_device,
            expected_version_name=args.version_name,
            expected_catalogue_sha256=args.catalogue_sha256,
            expected_qemu_sha256=args.qemu_sha256,
            qemu_archive=args.qemu_archive, archive_sha256=pin["sha256"] if pin is not None else None,
            require_qemu_capabilities=args.require_qemu_capabilities,
        )
    except (BadZipFile, KeyError, OSError, ValueError, struct.error, subprocess.SubprocessError, tarfile.TarError) as error:
        print(f"verify-apk: {error}", file=sys.stderr)
        return 1
    print(json.dumps(receipt, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
