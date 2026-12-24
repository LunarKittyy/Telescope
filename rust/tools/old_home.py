#!/usr/bin/env python3
"""Adds a release's settings file to fixtures/homes, which app/tests/old_homes.rs updates from.

  python tools/old_home.py 5.5.0

Downloads the release for Linux and has the program itself save the newest home there is. What the release added is moved off its
default where a simple change will do. The rest is listed, to change by hand if it's worth keeping an eye on.
"""

import json
import os
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

HOMES = Path(__file__).resolve().parents[1] / "fixtures" / "homes"
URL = "https://github.com/LunarKittyy/Telescope/releases/download/v{}/Telescope-linux.tar.gz"


def saved_by(program: Path, settings: dict) -> dict:
    """What the program saves after starting on these settings, in a home of its own."""
    with tempfile.TemporaryDirectory() as home:
        (Path(home) / "telescope_config.json").write_text(json.dumps(settings))
        env = {"PATH": os.defpath, "HOME": home, "TMPDIR": home, "XDG_RUNTIME_DIR": home, "TELESCOPE_ADB": "/bin/false", "LD_LIBRARY_PATH": str(program.parent / "lib")}
        run = subprocess.run([program, "config-snapshot", home], env=env, capture_output=True, text=True, timeout=120)
    if run.returncode:
        sys.exit(f"The release couldn't start on the settings: {run.stderr[-500:]}")
    return json.loads(run.stdout)["saved"]


def values(node, place=()):
    """Every single value with its place."""
    if isinstance(node, dict):
        for key, inner in node.items():
            yield from values(inner, (*place, key))
    else:
        yield place, node


def put(node: dict, place: tuple, value) -> None:
    for key in place[:-1]:
        node = node[key]
    node[place[-1]] = value


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    version = sys.argv[1]
    homes = sorted(HOMES.glob("*.json"), key=lambda p: [int(n) for n in p.stem.split(".")])
    before = json.loads(homes[-1].read_text())
    with tempfile.TemporaryDirectory() as folder:
        archive, _ = urllib.request.urlretrieve(URL.format(version), Path(folder) / "release.tar.gz")
        with tarfile.open(archive) as tar:
            tar.extractall(folder, filter="data")
        program = Path(folder) / "telescope-rs"
        home = saved_by(program, before)
        old = {place for place, _ in values(before)}
        new = [(place, value) for place, value in values(home) if place not in old]
        moved = {place: not value if isinstance(value, bool) else value + 1 for place, value in new if isinstance(value, (bool, int, float))}
        for place, value in moved.items():
            put(home, place, value)
        home = saved_by(program, home)
    now = dict(values(home))
    left = [".".join(place) for place, value in new if now.get(place) == value]
    (HOMES / f"{version}.json").write_text(json.dumps(home, indent=1, ensure_ascii=False, sort_keys=True) + "\n")
    print(f"Saved fixtures/homes/{version}.json with {len(new)} new settings.")
    if left:
        print("Still at their defaults:", *left, sep="\n  ")


if __name__ == "__main__":
    main()
