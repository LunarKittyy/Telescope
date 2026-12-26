# The two pictures of straightening a crooked webcam: a turned photo with Desk mode's corners on it, and what Desk mode makes of it. python straighten.py
import math, sys
from lib import *
sys.path.insert(0, str(ROOT))
import doc_pictures

w, h, turn = 1600, 900, math.radians(9)
src = bgr(PICTURES / "lens-15.webp")
high, wide = src.shape[:2]

def corners(share, angle=0):
    """The corners of a box around the photo's middle, this share of its width wide."""
    c, s, half = math.cos(angle), math.sin(angle), wide * share / 2
    return np.float32([[wide / 2 + x * c - y * s, high / 2 + x * s + y * c] for x, y in ((a * half, b * half * h / w) for a, b in ((-1, -1), (1, -1), (1, 1), (-1, 1)))])

camera = cv2.getPerspectiveTransform(corners(0.76, turn), np.float32([(0, 0), (w, 0), (w, h), (0, h)]))
crooked = cv2.warpPerspective(src, camera, (w, h), flags=cv2.INTER_CUBIC)
box = cv2.perspectiveTransform(corners(0.57)[None], camera)[0]
WORK.mkdir(parents=True, exist_ok=True)
photo_ = WORK / "_crooked.png"
cv2.imwrite(str(photo_), crooked)
done = next(effect([photo_], "desk", {"on": True, "corners": [[float(x) / w, float(y) / h] for x, y in box]}, w=w, h=h))
# the box as the preview draws it
poly = np.round(box * 16).astype(np.int32)
shade = np.full((h, w), 90, np.uint8)
cv2.fillPoly(shade, [poly], 0, cv2.LINE_AA, 4)
marked = (crooked * (1 - (shade / 255)[..., None])).astype(np.uint8)
for colour, thick in (((0, 0, 0), 10), ((255, 255, 255), 5)):
    cv2.polylines(marked, [poly], True, colour, thick, cv2.LINE_AA, 4)
for x, y in poly.tolist():
    cv2.circle(marked, (x, y), 17 * 16, (235, 235, 235), -1, cv2.LINE_AA, 4)
    cv2.circle(marked, (x, y), 17 * 16, (40, 40, 40), 5, cv2.LINE_AA, 4)
for name, im in (("straighten-box", marked), ("straighten-done", done)):
    doc_pictures.save(name, Image.fromarray(im[..., ::-1]).resize((800, 450), Image.LANCZOS))
