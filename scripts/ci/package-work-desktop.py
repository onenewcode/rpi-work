#!/usr/bin/env python3
"""Assemble the desktop download from the verified platform archives."""
import argparse
from copy import copy
import hashlib
from pathlib import Path, PurePosixPath
import shutil
import stat
import tarfile
from tempfile import TemporaryDirectory
import zipfile


PLATFORMS = ("macos-arm64", "macos-x64", "linux-arm64", "linux-x64", "windows-arm64", "windows-x64")
MAC_FILES = {
    "WorkrPi.app/Contents/Info.plist",
    "WorkrPi.app/Contents/MacOS/work-gpui",
    "WorkrPi.app/Contents/Resources/rpi.icns",
    "WorkrPi.app/Contents/_CodeSignature/CodeResources",
}


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_checksum(path):
    checksum = path.with_name(f"{path.name}.sha256").read_text(encoding="ascii").rstrip("\n")
    if checksum != f"{digest(path)}  {path.name}":
        raise ValueError(f"Checksum mismatch: {path}")


def mac_metadata(name):
    return name.startswith("__MACOSX/WorkrPi.app/") or name == "__MACOSX/._WorkrPi.app"


def add_zip(path, platform, bundle):
    macos = platform.startswith("macos-")
    expected = MAC_FILES if macos else {"WorkrPi.exe"}
    with zipfile.ZipFile(path) as source:
        entries = [entry for entry in source.infolist() if not entry.is_dir()]
        names = {entry.filename for entry in entries}
        files = {name for name in names if not (macos and mac_metadata(name))}
        if len(names) != len(entries) or files != expected:
            raise ValueError(f"Unexpected names in {path}: expected {sorted(expected)}, found {sorted(files)}")
        for entry in entries:
            name = entry.filename
            parts = PurePosixPath(name).parts
            if (name != "/".join(parts) or ".." in parts or "\\" in name
                    or stat.S_ISLNK(entry.external_attr >> 16)):
                raise ValueError(f"Unexpected entry in {path}: {name}")
            # Keep AppleDouble metadata beside the corresponding platform bundle.
            info = copy(entry)
            if macos and mac_metadata(name):
                info.filename = f"__MACOSX/{platform}/{name.removeprefix('__MACOSX/')}"
            else:
                info.filename = f"{platform}/{name}"
            with source.open(entry) as content, bundle.open(info, "w") as output:
                shutil.copyfileobj(content, output)


def add_linux(path, platform, bundle):
    expected = f"Expected only the executable WorkrPi in {path}"
    with tarfile.open(path, "r|gz") as source:
        entry = source.next()
        if entry is None or entry.name != "WorkrPi" or not entry.isfile() or not entry.mode & 0o111:
            raise ValueError(expected)
        info = zipfile.ZipInfo(f"{platform}/WorkrPi")
        info.create_system = 3  # Unix, so unzip restores the executable mode.
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = (stat.S_IFREG | entry.mode) << 16
        info.file_size = entry.size
        with source.extractfile(entry) as content, bundle.open(info, "w") as output:
            shutil.copyfileobj(content, output)
        if source.next() is not None:
            raise ValueError(expected)


def package(artifacts, output):
    output.mkdir(parents=True, exist_ok=True)
    destination = output / "WorkrPi.zip"
    with TemporaryDirectory(prefix=".workrpi-package-", dir=output) as stage:
        archive = Path(stage) / destination.name
        with zipfile.ZipFile(archive, "w") as bundle:
            for platform in PLATFORMS:
                directory = artifacts / f"WorkrPi-{platform}"
                if platform.startswith("linux-"):
                    path = directory / "WorkrPi.tar.gz"
                    verify_checksum(path)
                    add_linux(path, platform, bundle)
                else:
                    path = directory / "WorkrPi.zip"
                    verify_checksum(path)
                    add_zip(path, platform, bundle)
        if archive.stat().st_size >= 2 * 1024**3:
            raise ValueError(f"{destination} exceeds the GitHub release asset size limit")
        checksum = archive.with_suffix(".zip.sha256")
        checksum.write_text(f"{digest(archive)}  {destination.name}\n", encoding="ascii")
        archive.replace(destination)
        checksum.replace(destination.with_suffix(".zip.sha256"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    package(args.artifacts, args.output)
