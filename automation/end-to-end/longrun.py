"""One stream for as long as you like, and what slowly got worse meanwhile: both apps' memory, files and threads, and the delay of picture and sound."""

import argparse
import json
import statistics
import subprocess
import threading
import time
from pathlib import Path

import numpy as np

from lab import Trouble, wait
from phone import TONE

EVERY = 30  # seconds from one look to the next
# How much each may grow over a run before it counts, past what it varies by in a healthy one
LIMITS = {
    "desktop memory": (25, "MB"), "desktop graphics memory": (25, "MB"), "desktop files": (8, ""), "desktop threads": (8, ""),
    "phone memory": (25, "MB"), "phone files": (8, ""), "phone threads": (8, ""),
    "picture delay": (150, "ms"), "sound delay": (100, "ms"), "sound behind picture": (100, "ms"),
}


def length(text: str) -> float:
    """'90m' or '2h' in seconds."""
    units = {"s": 1, "m": 60, "h": 3600}
    try:
        return float(text[:-1]) * units[text[-1]]
    except (KeyError, ValueError, IndexError):
        raise argparse.ArgumentTypeError(f"'{text}' isn't a length, try 90m or 2h") from None


class Ear:
    """Listens to the virtual microphone all the time."""

    CHUNK = 480

    def __init__(self):
        self.heard, self.wave = [], np.exp(-2j * np.pi * TONE * np.arange(self.CHUNK) / 48000)
        self.recorder = subprocess.Popen(["parec", "--latency-msec=20", "--device=telescope_dev_mic", "--rate=48000", "--channels=1", "--format=s16le"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        threading.Thread(target=self._listen, daemon=True).start()

    def _listen(self) -> None:
        while len(data := self.recorder.stdout.read(self.CHUNK * 2)) == self.CHUNK * 2:
            loud = abs((np.frombuffer(data, np.int16) * self.wave).mean()) > 600
            self.heard = [*self.heard[-1000:], (time.monotonic(), loud)]

    def tone_after(self, moment: float) -> float | None:
        return next((at for at, loud in self.heard if loud and at > moment), None)

    def silent(self) -> bool:
        """Whether nothing was heard for the last 0.3 s."""
        return not any(loud for _, loud in self.heard[-30:])

    def close(self) -> None:
        self.recorder.kill()
        self.recorder.wait()


def sound_delay(rig, ear: Ear) -> float:
    """Milliseconds from sound at the phone's microphone to the virtual one, the middle of three."""
    delays = []
    for _ in range(3):
        rig.phone.deaf(True)
        wait("Silence in the virtual microphone", ear.silent, 10, 0.05)
        began = time.monotonic()
        rig.phone.deaf(False)
        # The switch takes effect somewhere inside the command
        switched = (began + time.monotonic()) / 2
        delays.append((wait("The tone in the virtual microphone", lambda: ear.tone_after(began), 10, 0.05) - switched) * 1000)
    return statistics.median(delays)


def look(rig, ear: Ear, usual) -> dict:
    now = {f"desktop {k}": v for k, v in rig.desktop.use().items()} | {f"phone {k}": v for k, v in rig.phone.use().items()}
    now["picture delay"] = rig.watch(3, usual).late * 1000
    now["sound delay"] = sound_delay(rig, ear)
    now["sound behind picture"] = now["sound delay"] - now["picture delay"]
    return now


def judge(looks: list) -> list:
    """(what, its middle at the end, growth over the run, grew) for each number.

    The growth comes from the middle step between looks a fifth of the run apart. One jump doesn't change it, such as the memory the desktop gives back after 10 minutes. The first fifth is left out as warming up."""
    steady = looks[len(looks) // 5:]
    apart, out = len(steady) // 5, []
    for what, (limit, _) in LIMITS.items():
        values = [look[what] for look in steady]
        growth = statistics.median(b - a for a, b in zip(values, values[apart:])) * len(steady) / apart
        out.append((what, statistics.median(values[-apart:]), growth, growth > limit))
    return out


def report(looks: list, seconds: float) -> tuple:
    """The table people read, and how many numbers grew."""
    hours, lines, rows = seconds / 3600 * 0.8, [], judge(looks)
    for what, last, growth, grew in rows:
        lines.append(f"{'GREW' if grew else 'ok':5}{what:25}{last:6.0f} {LIMITS[what][1]:3}" + (f" about {growth / hours:.0f} more an hour" if grew else ""))
    return "\n".join(lines), sum(r[3] for r in rows)


def run(rig, seconds: float, out: Path) -> int:
    if seconds < 20 * EVERY:
        raise Trouble(f"a long run takes at least {20 * EVERY // 60} minutes")
    # A debug build has Vulkan's checks on, and those keep about 4 MB a minute that isn't the app's
    rig.desktop.env["WGPU_VALIDATION"] = "0"
    rig.pair(cable=False)
    rig.start()
    rig.desktop.action("microphone.on", mode="on")
    wait("The phone's microphone starting", rig.phone.recording)
    time.sleep(5)
    ear, looks, problem = Ear(), [], ""
    began = time.monotonic()
    try:
        usual, drops = rig.watch(10), rig.drops()
        while time.monotonic() - began < seconds:
            due = began + (len(looks) + 1) * EVERY
            looks.append({"seconds": round(time.monotonic() - began)} | look(rig, ear, usual))
            (out / "looks.json").write_text(json.dumps(looks, indent=1))
            if len(looks) % 10 == 1:
                print(f"{looks[-1]['seconds'] // 60:4} min  " + ", ".join(f"{k} {v:.0f}" for k, v in looks[-1].items() if k != "seconds"), flush=True)
            if rig.drops() > drops:
                raise Trouble("the stream dropped")
            time.sleep(max(0, due - time.monotonic()))
    except (Trouble, OSError, subprocess.SubprocessError) as e:
        problem = f"It stopped after {(time.monotonic() - began) / 60:.0f} minutes: {e}"
    ear.close()
    problem = "; ".join(filter(None, [problem, *rig.finish(out)]))
    grew = 0
    if len(looks) >= 20:
        table, grew = report(looks, looks[-1]["seconds"])
        print(table)
    print(problem or f"{grew} of {len(LIMITS)} numbers grew in {looks[-1]['seconds'] / 60:.0f} minutes. Every look is in {out / 'looks.json'}")
    return int(bool(problem) or grew > 0)
