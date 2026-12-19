# Chroma key clip: the real key on the yellow paper, its colour picked as a click on the preview would, wiped across to the swapped picture and back. python chroma.py [FRAME_COUNT]
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from lib import *
L = 9.0
frames = sorted((SEQ / "chroma").glob("f*.png"))
if len(sys.argv) > 1:
    frames = frames[:int(sys.argv[1])]
# the paper's own colour, a little right of the shark
paper = np.median(bgr(frames[0])[340:380, 1540:1580].reshape(-1, 3), axis=0).astype(int).tolist()
cfg = {"screen": "picked", "picked": paper, "tolerance": SET.get("chroma_tolerance", 35), "softness": 15, "spill": 75, "background": "picture", "picture": str(photo("lost/still"))}
xs = np.arange(W, dtype=np.float32)
for i, (p, keyed) in enumerate(zip(frames, effect(frames, "chroma_key", cfg))):
    t = i / 30
    f = cv2.imread(str(p), cv2.IMREAD_COLOR)
    k = ramp(t, 1.6, 3.6) * (1 - ramp(t, 6.2, 8.2))
    edge = lerp(-80, W + 80, k)
    m = np.clip((edge - xs) / 60 + 0.5, 0, 1)[None, :, None]
    out = (keyed * m + f * (1 - m)).astype(np.uint8)
    if 0.001 < k < 0.999:
        line = np.clip(1 - np.abs(xs - int(edge)) / 2.0, 0, 1)[None, :, None] * 0.55
        out = (out * (1 - line) + 255 * line).astype(np.uint8)
    save("chroma", i, out)
print("chroma done", i + 1)
