#!/usr/bin/env python3
"""Downloads LensLink's own test phone (tools/fake-phone.py and its picture) for the test in src/lenslink/fake_phone_tests.rs.

LensLink is GPL-2.0-or-later, so its files are only ever fetched into a folder that git ignores, never kept in this repository.

    fetch.py DEST               the pinned commit, each file checked against its SHA-256
    fetch.py DEST --ref REF     any branch or commit, unchecked (the daily run against their newest main)
    fetch.py --print-commit     the pinned commit
"""

import argparse
import hashlib
import sys
import time
import urllib.request
from pathlib import Path

REPO = "MyNamesEMurray/LensLink"
# Move it together with the hashes, after reading what changed in tools/fake-phone.py and docs/PROTOCOL.md
COMMIT = "cc30f8244c167b81a1372ed199f98fbbff893e96"
FILES = {
    "tools/fake-phone.py": ("fake-phone.py", "1d9fc47636d13c76c3a4e79d5f0734adf8e019870408d9c9834b56b7655d6037"),
    "tools/testdata/pattern.h264": ("testdata/pattern.h264", "34c685e298c9640d3986e6b9019eec457864c096ac711b42b6ec9f6f9e2228e7"),
}


def download(ref: str, path: str) -> bytes:
    url = f"https://raw.githubusercontent.com/{REPO}/{ref}/{path}"
    for attempt in range(3):
        try:
            with urllib.request.urlopen(url, timeout=30) as response:
                return response.read()
        except OSError as error:
            if attempt == 2:
                sys.exit(f"{url}: {error}")
            time.sleep(2 * (attempt + 1))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dest", nargs="?", type=Path)
    parser.add_argument("--ref")
    parser.add_argument("--print-commit", action="store_true")
    args = parser.parse_args()
    if args.print_commit:
        print(COMMIT)
        return
    if args.dest is None:
        parser.error("DEST is needed")
    for path, (name, expected) in FILES.items():
        data = download(args.ref or COMMIT, path)
        found = hashlib.sha256(data).hexdigest()
        if args.ref is None and found != expected:
            sys.exit(f"{path} at {COMMIT} has SHA-256 {found}, expected {expected}")
        target = args.dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        print(f"{target} ({found[:12]})")


if __name__ == "__main__":
    main()
