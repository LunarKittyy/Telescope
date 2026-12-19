# Auto framing clip: the real plugin with the real pose model, switched on after a moment. python framing.py
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import *
# The pose model looks for people. It finds the moth in most crops but often takes its antennae for a head. In this one, with Mirror on, it frames the face
wide = photo("lens-15", view=SET.get("framing_view", (252, 60, 1280)), mirror=True)
N, ON, BACK = round(9.0 * FPS), 1.6, 8.4
lines = [{"on": i / FPS >= ON, "framing": 10, "speed": 5, "room": 0} for i in range(N)]
start = bgr(wide)
for i, f in enumerate(effect([wide] * N, "framing", lines=lines)):
    k = ramp(i / FPS, BACK, 8.95)
    save("framing", i, cv2.addWeighted(start, k, f, 1 - k, 0) if k > 0 else f)
print("framing done", i + 1)
