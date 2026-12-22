# The desktop app for howto.py, compare.py and gallery.py: which program to run, and its window driven frame by frame (`telescope-rs scenes --play`).
import difflib, json, os, subprocess
from pathlib import Path
import numpy as np

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
WORK = Path(os.environ.get("SITE_MEDIA_WORK", HERE / "work"))
BIN = Path(os.environ.get("TELESCOPE_RS", ROOT / "rust" / "target" / "debug" / "telescope-rs"))

class Problem(Exception):
    """Something to tell the person running the script, without a traceback."""

def environment(lang="en", look="dark", motion="full"):
    """The app in one language and look, with its motion like this whatever this computer's settings are."""
    env = {k: v for k, v in os.environ.items() if k not in ("SCENES_LOOK", "SCENES_CLASSIC", "SCENES_TEXT", "TELESCOPE_LANG")}
    return env | {"TELESCOPE_LANG": lang, "SCENES_LOOK": look, "TELESCOPE_MOTION": motion}

def binary(path=None):
    path = Path(path or BIN)
    if not path.is_file():
        raise Problem(f"{path} isn't there. Build it with `cargo build -p telescope-app` in rust/, or name one with TELESCOPE_RS.")
    return path

def describe(c):
    return f'{c["role"]} "{(c["names"] or [c["id"]])[0]}"'

def find(controls, name, role=None, area=None, nth=None):
    """The one control a script means by a name: its English text, its component ("ConnectionCard") or its id. The front dialog wins over what's under it, a control over the plain text in it."""
    pool = controls
    if area:
        x, y, w, h = find(controls, area)["rect"]
        inside = lambda r: x <= r[0] + r[2] / 2 <= x + w and y <= r[1] + r[3] / 2 <= y + h
        pool = [c for c in pool if inside(c["rect"])]
    hits = [c for c in pool if name in c["names"] or name in (c["kind"], c["id"])]
    if role:
        hits = [c for c in hits if c["role"] == role]
    elif any(c["role"] != "text" for c in hits):
        hits = [c for c in hits if c["role"] != "text"]
    if hits:
        front = max(c["layer"] for c in hits)
        hits = [c for c in hits if c["layer"] == front]
    where = f' in "{area}"' if area else ""
    what = f'{role + " " if role else ""}"{name}"{where}'
    if not hits:
        known = sorted({n for c in pool for n in [*c["names"], c["id"]] if n})
        close = difflib.get_close_matches(name, known, 4, 0.5)
        there = "Close to it: " + ", ".join(f'"{n}"' for n in close) if close else "On screen: " + ", ".join(sorted({describe(c) for c in pool if c["role"] != "text" and c["names"]})[:40])
        raise Problem(f"there's no {what} on screen. {there}")
    if nth is not None:
        if nth > len(hits):
            raise Problem(f"there are only {len(hits)} of {what}")
        return hits[nth - 1]
    if len(hits) > 1:
        raise Problem(f"{len(hits)} controls are called {what}: " + ", ".join(f'{describe(c)} (id {c["id"] or "none"}) at {[round(v) for v in c["rect"][:2]]}' for c in hits) + '. Add `in "Area"`, a role or `nth 1`')
    return hits[0]

class App:
    """One window of the app that only moves on when a frame is asked for."""
    def __init__(self, scene, size, scale=2, lang="en", look="dark", program=None):
        args = [str(binary(program)), "scenes", "--play", scene, "--size", f"{size[0]}x{size[1]}", "--scale", str(scale)]
        self.log = open(WORK / "app.log", "w+")
        self.run = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, env=environment(lang, look))
        self._answer()

    def _answer(self):
        line = self.run.stdout.readline()
        if not line:
            self.log.seek(0)
            raise Problem("the app stopped: " + (self.log.read().strip()[-800:] or "it said nothing"))
        said = json.loads(line)
        if "error" in said:
            raise Problem(said["error"])
        return said

    def ask(self, do, **more):
        self.run.stdin.write((json.dumps({"do": do, **more}) + "\n").encode())
        self.run.stdin.flush()
        return self._answer()

    def frame(self, ms, whole=False):
        """{window: RGBA picture, or None when it looks as it did}, for the windows that are open."""
        out = {}
        for w in self.ask("frame", ms=ms, whole=whole)["windows"]:
            out[w["name"]] = None
            if w["size"]:
                width, height = w["size"]
                data = self.run.stdout.read(width * height * 4)
                out[w["name"]] = np.frombuffer(data, np.uint8).reshape(height, width, 4)
        return out

    def controls(self, window="main"):
        return self.ask("controls", window=window)["controls"]

    def close(self):
        self.run.stdin.close()
        try:
            self.run.wait(20)
        except subprocess.TimeoutExpired:
            self.run.kill()
        self.log.close()
