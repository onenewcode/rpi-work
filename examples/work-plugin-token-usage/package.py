#!/usr/bin/env python3
"""Build the exact Work plugin TAR from the files in this example."""

import argparse
import io
import tarfile
from pathlib import Path


ROOT = Path(__file__).resolve().parent
FILES = (
    "plugin.json",
    "panels/component.json",
    "panels/usage.html",
    "panels/client.json",
    "panels/client/usage.mjs",
    "panels/client/labels.json",
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    with tarfile.open(args.output, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for name in FILES:
            contents = (ROOT / name).read_bytes()
            info = tarfile.TarInfo(name)
            info.size = len(contents)
            info.mode = 0o644
            archive.addfile(info, io.BytesIO(contents))


if __name__ == "__main__":
    main()
