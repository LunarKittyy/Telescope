"""Draws the shadows of menus and dialogs into crates/ui-kit/ui/shadows. Run it after changing a number here, then update the slices in widgets/shadow.slint."""

import math
import random
import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "crates/ui-kit/ui/shadows"
CORNER = 6
MIDDLE = 256
# This far inside the face nothing of the shadow shows, and the picture has no noise there
HIDDEN = 14
# For each size, how far down and how soft (sigma) the wide and the close layer are, in logical pixels
SIZES = {"menu": ((10, 13), (2, 2.5)), "dialog": ((14, 18), (3, 3.5))}
# How strong the two are, and the grey under the shadow that the noise is meant for (a menu's window, a dialog's dimmed one)
LOOKS = {"dark": ((0.50, 0.38), {"menu": 27, "dialog": 14}), "light": ((0.17, 0.10), {"menu": 240, "dialog": 140})}


def slices(size):
    """How far the shadow reaches past its own box, and how far into it until it stops changing."""
    sigma = SIZES[size][0][1]
    return 3 * sigma, math.ceil(2.45 * sigma)


def box(total, start, end, down):
    """How much of each pixel a rounded box covers."""
    top, bottom = start + down, end + down

    def covered(x, y):
        dx = max(start + CORNER - x, x - end + CORNER)
        dy = max(top + CORNER - y, y - bottom + CORNER)
        inside = CORNER - math.hypot(dx, dy) if dx > 0 and dy > 0 else CORNER - max(dx, dy)
        return min(1, max(0, inside + 0.5))
    return [[covered(x + 0.5, y + 0.5) for x in range(total)] for y in range(total)]


def blur(rows, sigma):
    """A gaussian blur along both axes; what is outside the picture counts as empty."""
    reach = math.ceil(4 * sigma)
    weights = [math.exp(-k * k / (2 * sigma * sigma)) for k in range(-reach, reach + 1)]
    whole = sum(weights)
    for _ in range(2):
        wide = [[0.0] * reach + row + [0.0] * reach for row in rows]
        rows = [[sum(w * v for w, v in zip(weights, row[x:x + 2 * reach + 1])) / whole for x in range(len(row) - 2 * reach)] for row in wide]
        rows = [list(column) for column in zip(*rows)]
    return rows


def png(path, rows):
    """Black with the alpha in rows, as a grey and alpha PNG."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    raw = b"".join(b"\0" + b"".join(bytes((0, a)) for a in row) for row in rows)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", len(rows[0]), len(rows), 8, 4, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def main():
    OUT.mkdir(exist_ok=True)
    for size, (wide, close) in SIZES.items():
        outside, inside = slices(size)
        total = 2 * (outside + inside) + MIDDLE
        # The picture lies `wide` lower than the face, which puts the close layer that much higher in it
        far, near = (blur(box(total, outside, total - outside, down - wide[0]), sigma) for down, sigma in (wide, close))
        for look, ((far_a, near_a), under) in LOOKS.items():
            noise = random.Random(1)
            amount = 0.5 / under[size] * 255
            rows = []
            covered_by_face = range(outside + HIDDEN, total - outside - HIDDEN)
            for y, (a, b) in enumerate(zip(far, near)):
                alphas = [255 * (1 - (1 - far_a * i) * (1 - near_a * j)) for i, j in zip(a, b)]
                noises = [0 if x in covered_by_face and y + wide[0] in covered_by_face else min(amount, v) * (noise.random() - noise.random()) for x, v in enumerate(alphas)]
                rows.append([round(min(255, max(0, v + n))) for v, n in zip(alphas, noises)])
            png(OUT / f"{size}-{look}.png", rows)
        print(f"{size}: {total}px, slices {outside + inside}, reaches {outside} and starts {wide[0]} lower")


if __name__ == "__main__":
    main()
