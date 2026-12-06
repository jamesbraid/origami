#!/usr/bin/env python3
"""Verify the signed Android assets before release publication."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tomllib
from zipfile import BadZipFile, ZipFile

ROOT = Path(__file__).resolve().parents[2]


def verify(version, directory):
    prefix = f"origami-{version}-android"
    files = set(directory.glob(f"{prefix}*"))
    files.update(path for path in directory.glob("origami-*") if path.suffix.lower() == ".apk")
    with (ROOT / "apps/android/release-inputs.lock").open("rb") as lock:
        inputs = tomllib.load(lock)
    if not files and version != inputs["required_release_version"]:
        return
    apk = directory / f"{prefix}-arm64.apk"
    receipt = directory / f"{prefix}-arm64-receipt.json"
    source = directory / f"{prefix}-qemu-source.tar.gz"
    notices = directory / f"{prefix}-notices.txt"
    required = (apk, receipt, source, notices)
    unexpected = files - set(required)
    if unexpected:
        names = ", ".join(path.name for path in sorted(unexpected))
        raise ValueError(f"Unexpected Android release asset: {names}")
    for path in required:
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"Missing Android release asset: {path.name}")

    for path, field in ((source, "qemu_source_sha256"), (notices, "notices_sha256")):
        with path.open("rb") as asset:
            if hashlib.file_digest(asset, "sha256").hexdigest() != inputs[field]:
                raise ValueError(f"The Android release asset differs from its pinned SHA-256: {path.name}")

    certificate = os.environ.get("ORIGAMI_ANDROID_CERT_SHA256")
    tools = os.environ.get("ORIGAMI_ANDROID_BUILD_TOOLS")
    if not certificate or not tools:
        raise ValueError("Android publication requires the maintained certificate fingerprint and Android build tools")
    with (ROOT / "runtime.lock").open("rb") as lock:
        qemu = tomllib.load(lock)["qemu"]
    release = qemu["platforms"].get("android-arm64")
    if release is not None:
        archive = os.environ.get("ORIGAMI_ANDROID_QEMU_ARCHIVE")
        if not archive:
            raise ValueError("Supply the pinned Android QEMU release archive in ORIGAMI_ANDROID_QEMU_ARCHIVE")
        qemu_args = ["--qemu-archive", archive, "--require-qemu-capabilities"]
    else:
        pin = qemu["android"]
        qemu_args = ["--catalogue-sha256", pin["catalogue_sha256"], "--qemu-sha256", pin["executable_sha256"]]
    checked = json.loads(subprocess.check_output([
        sys.executable, str(ROOT / "apps/android/verify-apk.py"), str(apk), tools, certificate,
        "--version-name", version, *qemu_args,
    ], text=True))
    recorded = json.loads(receipt.read_text())
    if not isinstance(recorded, dict) or any(recorded.get(key) != value for key, value in checked.items()):
        raise ValueError("The Android signing receipt differs from the verified APK")
    unsigned = recorded.get("unsigned_apk_sha256")
    if not (isinstance(unsigned, str) and re.fullmatch(r"[0-9a-f]{64}", unsigned)
            and recorded.get("reproduced_unsigned_apk_sha256") == unsigned):
        raise ValueError("The Android signing receipt requires matching unsigned build digests")

    if release is None:
        with tarfile.open(source, "r:gz") as bundle:
            manifests = [item for item in bundle.getmembers()
                         if item.name.removeprefix("./") == "qemu/QEMU-SOURCE-SHA256SUMS"]
            if len(manifests) != 1 or not manifests[0].isfile():
                raise ValueError("The Android QEMU source archive requires its pinned source manifest")
            with bundle.extractfile(manifests[0]) as manifest:
                if hashlib.file_digest(manifest, "sha256").hexdigest() != pin["source_manifest_sha256"]:
                    raise ValueError("The Android QEMU source manifest differs from the release pin")
    with ZipFile(apk) as package:
        if notices.read_bytes() not in package.read("lib/arm64-v8a/liborigami_ffi.so"):
            raise ValueError("The Android notices differ from the notices embedded in the APK")
    print(f"Verified Android release APK: {checked['apk_sha256']}")


if __name__ == "__main__":
    try:
        verify(sys.argv[1], Path(sys.argv[2]))
    except (BadZipFile, OSError, ValueError, KeyError, subprocess.SubprocessError, tarfile.TarError) as error:
        print(f"Android release assets: {error}", file=sys.stderr)
        sys.exit(1)
