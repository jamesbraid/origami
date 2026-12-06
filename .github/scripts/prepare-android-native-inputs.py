#!/usr/bin/env python3
"""Unpack a verified native input bundle for an Android APK build."""

from hashlib import file_digest
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
import tomllib

ROOT = Path(__file__).resolve().parents[2]


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def verify_native(stage):
    listed = {}
    for line in (stage / "native.sha256").read_text().splitlines():
        checksum, separator, path = line.partition("  ")
        if not separator or not re.fullmatch(r"[0-9a-f]{64}", checksum) or path in listed:
            raise ValueError("Invalid Android native input manifest")
        listed[path] = checksum
    actual = {
        file.relative_to(stage).as_posix(): file
        for file in stage.rglob("*")
        if file.is_file() and file != stage / "native.sha256"
    }
    if not actual or actual.keys() != listed.keys():
        raise ValueError("The Android native input manifest does not match the files")
    for path, file in actual.items():
        if digest(file) != listed[path]:
            raise ValueError(f"The native input SHA-256 differs for {path}")


def prepare(archive, destination, expected_digest, revision, version, pins):
    if digest(archive) != expected_digest:
        raise ValueError("The Android native input archive SHA-256 differs")
    if destination.exists() or destination.is_symlink():
        raise ValueError(f"Destination exists: {destination}")
    with TemporaryDirectory(dir=destination.parent, prefix=".android-inputs-") as temporary:
        staged = Path(temporary) / "staged"
        with tarfile.open(archive, "r:gz") as bundle:
            names = set()
            members = bundle.getmembers()
            for member in members:
                name = PurePosixPath(member.name)
                if (name.is_absolute() or ".." in name.parts or name in names
                        or not (member.isfile() or member.isdir())):
                    raise ValueError(f"Invalid Android native input archive member: {member.name}")
                names.add(name)
            bundle.extractall(staged, members=members, filter="data")
        if (staged / "product-revision").read_text().strip() != revision:
            raise ValueError("The Android native inputs differ from the checkout revision")
        if (staged / "product-version").read_text().strip() != version:
            raise ValueError("The Android native inputs differ from the release version")
        for filename, key in (("qemu-source.tar.gz", "qemu_source_sha256"), ("notices.txt", "notices_sha256")):
            if digest(staged / filename) != pins[key]:
                raise ValueError(f"The Android input {filename} differs from its release pin")
        verify_native(staged / "native")
        subprocess.run(["mv", "-nT", "--", staged, destination], check=True)
        if staged.exists():
            raise ValueError(f"Destination exists: {destination}")


if __name__ == "__main__":
    try:
        _, archive, destination, expected_digest, revision, version = sys.argv
        with (ROOT / "apps/android/release-inputs.lock").open("rb") as lock:
            pins = tomllib.load(lock)
        prepare(Path(archive), Path(destination), expected_digest, revision, version, pins)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError, tarfile.TarError) as error:
        print(f"Android native inputs: {error}", file=sys.stderr)
        sys.exit(1)
