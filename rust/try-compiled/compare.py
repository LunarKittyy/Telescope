"""Draws every dumped state compiled and interpreted, compares the pictures and prints a table: compare.py PROGRAM OUT WINDOW..."""

import json
import os
import subprocess
import sys
from pathlib import Path

import numpy as np
from PIL import Image

program, out = sys.argv[1], Path(sys.argv[2])
dumps = Path(__file__).parent / "dumps"
out.mkdir(parents=True, exist_ok=True)
# Only a program with the languages in it can draw the ones in another
# Without the interpreter in the program there is only one way to draw
HOWS = os.environ.get("HOWS", "interpreted compiled").split()
LANGUAGES = os.environ.get("LANGUAGES") == "1"
rows, wrong = [], 0
for window in sys.argv[3:]:
    for state in sorted(p for p in dumps.glob(f"{window}-*.json") if LANGUAGES or json.loads(p.read_text()).get("language", "en") == "en"):
        took = {}
        for how in HOWS:
            runs = []
            for _ in range(5):
                done = subprocess.run([program, how, window, str(state), str(out / f"{state.stem}-{how}")], capture_output=True, text=True, timeout=600)
                if done.returncode:
                    print(f"{state.stem} {how}: {done.stdout[-500:]}{done.stderr[-2500:]}")
                    break
                runs.append(json.loads(done.stdout.strip().splitlines()[-1])["took"])
            if runs:
                took[how] = {k: sorted(r.get(k, 0) for r in runs)[len(runs) // 2] for k in ("compile_ms", "made_ms", "set_ms", "first_paint_ms", "made_mb", "painted_mb", "all_mb")}
                took[how]["clicks_ms"] = [sorted(r["clicks_ms"][i] for r in runs)[len(runs) // 2] for i in range(len(runs[0]["clicks_ms"]))]
                if runs[0]["unset"]:
                    print(f"{state.stem} {how} couldn't set {runs[0]['unset'][:12]} ({len(runs[0]['unset'])})")
        for a in sorted(out.glob(f"{state.stem}-interpreted*.png")):
            b = Path(str(a).replace("-interpreted", "-compiled"))
            if not b.exists():
                continue
            x, y = (np.asarray(Image.open(p).convert("RGB")).astype(int) for p in (a, b))
            off = np.abs(x - y).max(axis=2)
            n = int((off > 0).sum())
            wrong += n > 0
            print(f"{'SAME' if n == 0 else 'DIFFERENT'} {a.name}: {n} of {off.size} pixels, by up to {off.max()}" + (f", in x {np.nonzero(off.any(axis=0))[0][[0, -1]]} y {np.nonzero(off.any(axis=1))[0][[0, -1]]}" if n else ""))
        rows.append((state.stem, took))
# The window with every card in it and the extra ones hidden, against the smaller window interpreted
a, b = (out / n for n in ("window-wide-interpreted.png", "all-few-compiled.png"))
if a.exists() and b.exists():
    x, y = (np.asarray(Image.open(p).convert("RGB")).astype(int) for p in (a, b))
    print("cards switched off:", "SAME" if x.shape == y.shape and (x == y).all() else f"DIFFERENT {x.shape} {y.shape} {(x != y).any(axis=2).sum() if x.shape == y.shape else ''}")
for name, took in rows:
    for how, t in took.items():
        print(f"{name:24} {how:12} " + "  ".join(f"{k} {v}" if not isinstance(v, float) else f"{k} {v:.2f}" for k, v in t.items()))
print(f"{wrong} pictures differ")
