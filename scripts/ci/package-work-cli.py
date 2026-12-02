#!/usr/bin/env python3
"""Package the console executable separately from desktop updater archives."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tarfile
import zipfile


def package(target, name):
    windows = "-windows-" in target
    binary = f"rpi-work{'.exe' if windows else ''}"
    executable = Path("target", target, "release", binary)
    help_text = subprocess.check_output([str(executable.resolve()), "--help"], text=True)
    if "rpi-work install" not in help_text:
        raise ValueError("The packaged executable is missing its plugin commands")
    dist = Path("target/ci-dist")
    dist.mkdir(parents=True, exist_ok=True)
    if windows:
        destination = dist / f"{name}.zip"
        with zipfile.ZipFile(destination, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            archive.write(executable, binary)
    else:
        destination = dist / f"{name}.tar.gz"
        with tarfile.open(destination, "w:gz") as archive:
            archive.add(executable, arcname=binary)
    with destination.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    destination.with_name(f"{destination.name}.sha256").write_bytes(
        f"{digest}  {destination.name}\n".encode("ascii")
    )


if __name__ == "__main__":
    package(*sys.argv[1:])
