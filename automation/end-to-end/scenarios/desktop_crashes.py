"""The desktop is killed six times, while it streams and while settings are being saved: every time the phone, the settings and the camera are there again, and nothing half-written, no sound device and no process stays"""

import json
import os
import random
import time

from lab import run as command

ROUNDS = 6


def left_over(rig) -> dict:
    """What the desktop has outside its own process and in its folder."""
    folder = rig.desktop.profile
    halves = sorted(p.name for p in folder.rglob("*") if ".tmp" in p.name or p.name.endswith((".part", ".new")))
    sound = [line.split("\t")[1] for kind in ("sources", "sinks") for line in command("pactl", "list", "short", kind).stdout.splitlines()]
    running = command("pgrep", "-c", "-f", f"^{rig.desktop.program}").stdout.strip()
    return {"half-written files": halves, "sound devices": sorted(s for s in sound if "telescope" in s), "processes": running}


def run(rig):
    dice = random.Random(1)
    rig.pair()
    rig.start()
    rig.desktop.action("microphone.on", mode="on")
    rig.hears()
    usual, path = left_over(rig), rig.desktop.profile / "telescope_config.json"
    for turn in range(ROUNDS):
        zoom = 1.1 + turn / 10
        rig.desktop.action("transforms.zoom", op="set", value=round(zoom, 2))
        rig.pause(2)
        before = json.loads(path.read_text())
        # Settings change until the very moment it ends
        until = time.monotonic() + dice.uniform(0.2, 1.5)
        while time.monotonic() < until:
            rig.desktop.action("transforms.pan_x", op="up", amount=1)
        rig.desktop.kill()
        after = json.loads(path.read_text())
        for what in ("connection", "setup", "wait_screen"):
            if before["plugin_configs"][what] != after["plugin_configs"][what]:
                raise rig.failed(f"{what}'s settings changed by the kill")
        for half in rig.desktop.profile.glob("*.tmp-*"):
            rig.notes.append(f"killed with {half.name.split('.tmp')[0]} half saved")
            os.utime(half, (time.time() - 7200,) * 2)
        rig.phone.open()
        rig.desktop.start()
        rig.on_desktop("Ready")
        phone = after["plugin_configs"]["connection"]["phones"][0]["id"]
        saved = json.loads(path.read_text())["devices"][phone]["plugin_configs"]["transforms"]["zoom"]
        rig.close_to("The zoom from before the kill", saved, zoom, 0.02)
        rig.start()
        rig.hears()
        now = left_over(rig)
        if now != usual:
            raise rig.failed(f"after kill {turn + 1} it has {now} and not {usual}")
