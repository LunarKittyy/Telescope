# Fun pack clip: the real looks one after another, with the real card showing which one is on. python fun.py
import json, os, subprocess, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import *

# [second it's picked, its saved name]
LOOKS = [(0.0, "off"), (2.0, "vhs"), (4.3, "game_boy"), (6.8, "crt"), (9.0, "webcam"), (11.4, "off")]
FADE = 8
CARDS = WORK / "cards-fun"
lines = WORK / "_fun-cards.jsonl"
WORK.mkdir(exist_ok=True)
lines.write_text("".join(json.dumps({"effect": look}) + "\n" for _, look in LOOKS))
subprocess.run([BIN, "scenes", str(CARDS), "--card", "fun_pack", "--config-lines", str(lines), "--name", "f", "--scale", "2"], check=True)
paths = sorted((SEQ / "fun").glob("f*.png"))
starts = [round(t * FPS) for t, _ in LOOKS] + [len(paths)]

def look(n):
    """The frames of look n, from when it's picked until the next one has faded in."""
    part = paths[starts[n]:min(len(paths), starts[n + 1] + FADE)]
    return (bgr(p) for p in part) if LOOKS[n][1] == "off" else effect(part, "fun_pack", {"effect": LOOKS[n][1]})

def the_card(n):
    im = card(CARDS / "2x" / f"f-{n:03d}.png", CROP)
    mask = Image.new("L", im.size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, im.width - 1, im.height - 1), 24, fill=255)
    im.putalpha(mask)
    return im.resize((640, round(im.height * 640 / im.width)), Image.LANCZOS)

# the card's title and its list, without what each look adds below
CROP = (32, 32, 926, 236)
old, i = None, 0
for n in range(len(LOOKS)):
    new, shown = look(n), the_card(n)
    for k in range(starts[n + 1] - starts[n]):
        f = next(new)
        if old is not None and k < FADE:
            f = cv2.addWeighted(f, (k + 1) / (FADE + 1), next(old), 1 - (k + 1) / (FADE + 1), 0)
        out = f.copy()
        over(out, shown, (W - shown.width) / 2, H - shown.height - 36)
        save("fun", i, out); i += 1
    old = new
print("fun done", i)
