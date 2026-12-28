#!/usr/bin/env python3
"""Puts another release of scrcpy's server in the app, checked against the release's published SHA-256.

Usage: update_scrcpy.py VERSION     (for example 5.1)
       update_scrcpy.py --check     (prints the newest release if it's newer than the bundled one)
See docs/development/packaging.md for what to try afterwards.
"""

import hashlib
import json
import os
import re
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FOLDER = ROOT / "rust" / "crates" / "streams" / "scrcpy"
PROTOCOL = ROOT / "rust" / "crates" / "streams" / "src" / "scrcpy" / "protocol.rs"
REPO = "Genymobile/scrcpy"
# Every place that names the version, as (file, the text around it)
PLACES = [
    (PROTOCOL, 'pub const VERSION: &str = "{}";'),
    (PROTOCOL.with_name("adb.rs"), 'scrcpy/scrcpy-server-v{}");'),
    (PROTOCOL.with_name("tests.rs"), 'com.genymobile.scrcpy.Server {}"'),
    (ROOT / "rust" / "tools" / "write_notices.py", "Version {}, used as released."),
    (ROOT / "docs" / "licenses.md", "Version {}, used as released."),
]


def download(url: str) -> bytes:
    headers = {}
    token = os.environ.get("GITHUB_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        headers["Authorization"] = f"Bearer {token}"
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=60) as answer:
        return answer.read()


def bundled() -> str:
    return re.search(r'pub const VERSION: &str = "([^"]+)";', PROTOCOL.read_text(encoding="utf-8")).group(1)


def numbers(version: str) -> list[int]:
    return [int(n) for n in version.split(".")]


def check() -> int:
    latest = json.loads(download(f"https://api.github.com/repos/{REPO}/releases/latest"))["tag_name"].removeprefix("v")
    if numbers(latest) > numbers(bundled()):
        print(latest)
    return 0


def update(new: str) -> int:
    old = bundled()
    name = f"scrcpy-server-v{new}"
    release = f"https://github.com/{REPO}/releases/download/v{new}"
    sums = dict(line.split()[::-1] for line in download(f"{release}/SHA256SUMS.txt").decode().splitlines() if line.strip())
    server = download(f"{release}/{name}")
    found = hashlib.sha256(server).hexdigest()
    if found != sums.get(name):
        raise SystemExit(f"Nothing changed. {name} has SHA-256 {found} and the release lists {sums.get(name)}.")
    licence = download(f"https://raw.githubusercontent.com/{REPO}/v{new}/LICENSE")

    # Every place is found before anything is written
    edits = {}
    had = hashlib.sha256((FOLDER / f"scrcpy-server-v{old}").read_bytes()).hexdigest()
    swaps = [(path, around.format(old), around.format(new)) for path, around in PLACES]
    # The test that pins the bundled server's checksum
    swaps.append((PROTOCOL.with_name("tests.rs"), f'("{old}", "{had}")', f'("{new}", "{found}")'))
    for path, before, after in swaps:
        text = edits.get(path) or path.read_text(encoding="utf-8")
        if before not in text:
            raise SystemExit(f"Nothing changed. {path.relative_to(ROOT)} has no {before!r}.")
        edits[path] = text.replace(before, after)

    files = {path: text.encode() for path, text in edits.items()} | {FOLDER / name: server, FOLDER / "LICENSE": licence}
    changed = []
    for path, data in files.items():
        if not path.exists() or path.read_bytes() != data:
            path.write_bytes(data)
            changed.append(path)
    removed = [other for other in FOLDER.glob("scrcpy-server-v*") if other.name != name]
    for other in removed:
        other.unlink()

    print(f"scrcpy server {old} -> {new}, SHA-256 {found}")
    for what, paths in (("changed", changed), ("removed", removed)):
        for path in paths:
            print(f"  {what} {path.relative_to(ROOT)}")
    if not changed and not removed:
        print("  nothing changed")
    if FOLDER / "LICENSE" in changed:
        print("The licence changed: check the copyright lines in docs/licenses.md and rust/tools/write_notices.py.")
    if old != new:
        print("Now check the protocol and try it on a real phone: docs/development/packaging.md#the-scrcpy-server")
    return 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    sys.exit(check() if sys.argv[1] == "--check" else update(sys.argv[1].removeprefix("v")))
