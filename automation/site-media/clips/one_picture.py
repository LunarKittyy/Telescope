# Several cameras in one picture: the app's own layouts and its glide between them, with the desk as the second camera. python one_picture.py
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import *
paths = sorted((SEQ / "camA").glob("f*.png"))
desk = WORK / "_desk.rgba"
desk.write_bytes(cv2.cvtColor(bgr(photo("paper")), cv2.COLOR_BGR2RGBA).tobytes())
glide = {"kind": "glide", "ms": 1100, "ease": "smooth"}
lines = [{"layout": "side_by_side" if 3.2 <= i / FPS < 7.8 else "big_and_small", "transition": glide} for i in range(len(paths))]
for i, f in enumerate(effect(paths, "composite", lines=lines, more=["--second", desk])):
    save("one-picture", i, f)
print("one-picture done", i + 1)
