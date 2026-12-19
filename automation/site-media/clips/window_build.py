# The first screen's window (site/media/hero) from `telescope-rs scenes work/window --site-window`: the window with an empty stage and the top of the Camera card for each lens. python window_build.py
import os, sys
from PIL import Image, ImageDraw
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import WORK, ROOT
OUT = ROOT.parent.parent / "site" / "media" / "hero"
wins = [Image.open(WORK / "window" / "2x" / f"window-{i}.png").convert("RGB") for i in range(3)]
for mm, im in zip((15, 23, 85), wins):
    im.crop((2422, 152, 2422 + 824, 152 + 508)).save(OUT / f"camera-card-{mm}.webp", quality=90, method=6)
# the page puts the live picture on the stage, so its "Not streaming" goes
main = wins[1]
ImageDraw.Draw(main).rectangle((1400, 660, 1850, 760), fill=main.getpixel((1000, 700)))
main.save(OUT / "app.webp", quality=88, method=6)
print("built", len(wins))
