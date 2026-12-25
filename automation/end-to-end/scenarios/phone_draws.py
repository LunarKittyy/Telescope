"""A computer too slow for its effects has the phone draw them, and does them itself again when the phone gets warm. No picture misses an effect or has it twice. Needs --gpu host: a phone without a graphics card only gets to say no"""

import json
import time

import numpy as np

import picture
from lab import Trouble, wait

HEAVY = {"filters": {"on": False, "denoise": 40, "dehaze": 30, "clarity": 40, "sharpen": 40}, "colour_grading": {"on": False}}
OFF = 18  # how far a colour may be from the one with the effect on once, of 255: half of what the effect changes


def settings(rig) -> None:
    """Gives the paired desktop heavy filters that are still off, and no graphics card."""
    rig.desktop.quit()
    path = rig.desktop.profile / "telescope_config.json"
    config = json.loads(path.read_text())
    config["plugins"] = {"on": ["filters", "colour_grading"]}
    for place in (config, *config.get("devices", {}).values()):
        for name, values in HEAVY.items():
            place.setdefault("plugin_configs", {}).setdefault(name, {}).update(values)
    path.write_text(json.dumps(config))
    rig.desktop.env["TELESCOPE_NO_GPU"] = "1"
    try:
        rig.desktop.start()
    finally:
        del rig.desktop.env["TELESCOPE_NO_GPU"]


def colours(rig, seconds: float = 1) -> np.ndarray:
    """The four squares' colours in every picture of the last seconds."""
    return np.array([list(s.colours.values()) for s in rig.seen(seconds) if s])


class Eyes:
    """Looks at every picture that comes out until it's asked what it saw."""

    def __init__(self, rig, once: np.ndarray):
        self.rig, self.once, self.last, self.wrong, self.offs = rig, once, time.monotonic(), [], []

    def look(self) -> None:
        for at, (w, h, _, _), data in self.rig.camera.since(self.last):
            if at <= self.last:
                continue
            self.last = at
            if seen := picture.find(picture.i420_to_rgb(data, w, h, 2)):
                off = np.abs(np.array(list(seen.colours.values())) - self.once).max()
                self.offs.append(off)
                if off > OFF:
                    self.wrong.append(f"{off:.0f} off at picture {seen.number}")

    def until(self, what: str, check, seconds: float) -> None:
        def looked():
            self.look()
            return check()
        wait(what, looked, seconds)

    def through(self, seconds: float) -> None:
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.look()
            time.sleep(0.2)

    def verdict(self) -> None:
        self.rig.notes.append(f"looked at {len(self.offs)} pictures, colours off by {np.median(self.offs):.0f} in the middle and {max(self.offs):.0f} at most of 255")
        if self.wrong:
            raise Trouble(f"{len(self.wrong)} of {len(self.offs)} pictures had the grade missing or twice: {'; '.join(self.wrong[:5])}")


def run(rig):
    rig.pair()
    settings(rig)
    rig.on_desktop("Ready")
    rig.start()
    plain = np.median(colours(rig), axis=0)
    rig.desktop.action("colour_grading.on", mode="on")
    rig.desktop.action("colour_grading.gain_master", op="set", value=0.75)
    rig.settle()
    once = np.median(colours(rig), axis=0)
    if np.abs(once - plain).max() < 2 * OFF:
        raise Trouble("the grade is too weak to tell once from twice")

    def said(text: str) -> int:
        return rig.desktop.log.read_text(errors="replace").count(text)
    eyes = Eyes(rig, once)
    rig.desktop.action("filters.on", mode="on")
    if rig.args.gpu != "host":
        eyes.until("The phone saying it's too slow", lambda: "The computer draws its steps itself" in rig.phone.adb("logcat", "-d", "-s", "FrameGate").stdout, 40)
        eyes.through(5)
        return eyes.verdict()
    eyes.until("The phone drawing the effects", lambda: said("The phone draws effects now") == 1, 40)
    eyes.through(5)
    rig.phone.shell("cmd thermalservice override-status 2")
    try:
        eyes.until("The computer drawing them again on a warm phone", lambda: said("The phone stopped drawing effects") == 1, 10)
        eyes.through(3)
    finally:
        rig.phone.shell("cmd thermalservice override-status 0")
    eyes.until("The phone drawing them again once it cooled down", lambda: said("The phone draws effects now") == 2, 60)
    eyes.through(3)
    rig.phone.shell("cmd thermalservice reset")
    eyes.verdict()
