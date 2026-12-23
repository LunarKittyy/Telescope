"""The generated camera video and the reader that finds it again in any picture: which frame it shows, how it's turned, how far it's zoomed and its colours.

Four coloured squares sit around a grid of black and white cells. The squares' places give the turn, mirroring and zoom. The cells hold the frame number and a checksum."""

from dataclasses import dataclass
from pathlib import Path

import numpy as np

WIDTH, HEIGHT, FPS, FRAMES = 720, 1280, 30, 900
# The emulator shows only x 0 to 304 and y 370 to 910 of a video this size, so that's where the code sits, small enough for a 2x zoom
MIDDLE = (152, 640)
SHOWN = (304, 540)
FINE = 2           # a screen's QR code needs more detail: its video is this many times the size
SPREAD = 60        # from the middle of the picture to a square's middle, in pixels
SQUARE = 28
CELLS, CELL = 5, 15
BACK = (110, 110, 110)
SQUARES = {"red": (210, 40, 40), "green": (40, 180, 60), "blue": (40, 70, 210), "yellow": (215, 205, 40)}
CORNERS = {"red": (-1, -1), "green": (1, -1), "blue": (-1, 1), "yellow": (1, 1)}


def checksum(number: int) -> int:
    return (number * 167 + (number >> 5) * 59 + 0x5A) & 0xFF


def bits_of(number: int) -> list:
    """16 bits of number, 8 of checksum and one cell that is always white."""
    word = number << 8 | checksum(number)
    return [word >> (23 - i) & 1 for i in range(24)] + [1]


def draw(number: int) -> np.ndarray:
    picture = np.empty((HEIGHT, WIDTH, 3), np.uint8)
    picture[:] = BACK
    cx, cy = MIDDLE

    def box(x, y, size, colour):
        top, left = cy + y - size // 2, cx + x - size // 2
        picture[top:top + size, left:left + size] = colour

    for name, (sx, sy) in CORNERS.items():
        box(sx * SPREAD, sy * SPREAD, SQUARE, SQUARES[name])
    for i, bit in enumerate(bits_of(number)):
        box((i % CELLS - CELLS // 2) * CELL, (i // CELLS - CELLS // 2) * CELL, CELL, (235,) * 3 if bit else (20,) * 3)
    # Something moves outside the code too, or the encoder would have nothing to do
    y = cy - 260 + number * 6 % 480
    picture[y:y + 40, 4:24] = (150, 90, 160)
    return picture


def write_video(path: Path, frames: int = FRAMES) -> None:
    import av
    with av.open(str(path), "w") as out:
        stream = out.add_stream("libx264", rate=FPS, options={"crf": "12", "preset": "veryfast", "g": "30", "bf": "0"})
        stream.width, stream.height, stream.pix_fmt = WIDTH, HEIGHT, "yuv420p"
        for number in range(frames):
            out.mux(stream.encode(av.VideoFrame.from_ndarray(draw(number), format="rgb24")))
        out.mux(stream.encode())


def _white_frame(screen: np.ndarray, place: tuple) -> tuple:
    """The box on the screen of a QR code the window has at place: the window doesn't know where it is, so the code's white edge tells."""
    x, y, w, h = place
    white = np.pad((screen.min(-1) > 150).astype(np.int32).cumsum(0).cumsum(1), ((1, 0), (1, 0)))

    def filled(x0, y0, x1, y1):
        return white[y1, x1] - white[y0, x1] - white[y1, x0] + white[y0, x0]
    fits = [(filled(a, b, a + w, b + h) - filled(a + 5, b + 5, a + w - 5, b + h - 5), a, b)
            for a in range(x, min(x + 300, screen.shape[1] - w)) for b in range(y, min(y + 200, screen.shape[0] - h))]
    _, a, b = max(fits)
    return a, b, a + w, b + h


def write_still(path: Path, shot: Path, place: tuple, across: int, seconds: int = 4) -> None:
    """A video of a phone held in front of a QR code on a screenshot, about this many of the screen's pixels across with the code in the middle."""
    import av
    from PIL import Image
    screen = Image.open(shot).convert("RGB")
    left, top, right, bottom = _white_frame(np.asarray(screen), place)
    x, y = (left + right) / 2, (top + bottom) / 2
    size, at = tuple(n * FINE for n in SHOWN), tuple((m * 2 - n) * FINE // 2 for m, n in zip(MIDDLE, SHOWN))
    picture = Image.new("RGB", (WIDTH * FINE, HEIGHT * FINE), (235, 235, 235))
    with av.open(str(path), "w") as out:
        stream = out.add_stream("libx264", rate=FPS, options={"crf": "8", "preset": "veryfast", "g": "30", "bf": "0"})
        stream.width, stream.height, stream.pix_fmt = *picture.size, "yuv420p"
        for number in range(FPS * seconds):
            # A hand never holds quite still: a little nearer and further away again
            w = across * (1 + 0.05 * np.sin(2 * np.pi * number / (FPS * seconds)))
            h = w * SHOWN[1] / SHOWN[0]
            corner = (w / size[0], 0, x - w / 2, 0, h / size[1], y - h / 2)
            picture.paste(screen.transform(size, Image.Transform.AFFINE, corner, Image.Resampling.BICUBIC), at)
            out.mux(stream.encode(av.VideoFrame.from_ndarray(np.asarray(picture), format="rgb24")))
        out.mux(stream.encode())


@dataclass
class Seen:
    number: int | None  # None when the checksum is wrong
    turn: int           # degrees clockwise from how it was drawn
    mirrored: bool
    scale: float        # distance between the squares over the picture's longer side
    colours: dict


def _mask(rgb: np.ndarray, name: str) -> np.ndarray:
    r, g, b = (rgb[..., i].astype(np.int16) for i in range(3))
    return {"red": (r - g > 60) & (r - b > 60), "green": (g - r > 45) & (g - b > 45),
            "blue": (b - r > 50) & (b - g > 50), "yellow": (r - b > 70) & (g - b > 70)}[name]


def find(rgb: np.ndarray) -> Seen | None:
    """The code in an RGB picture, None when it isn't there."""
    step = max(1, max(rgb.shape[:2]) // 640)
    small = rgb[::step, ::step]
    centres, colours = {}, {}
    for name in SQUARES:
        ys, xs = np.nonzero(_mask(small, name))
        if len(xs) < 30:
            return None
        x, y = np.median(xs), np.median(ys)
        # Edges bleed into each other, so only what is near the middle counts
        near = (abs(xs - x) < 60) & (abs(ys - y) < 60)
        if near.mean() < 0.8:
            return None
        x, y = xs[near].mean() * step, ys[near].mean() * step
        centres[name] = np.array([x, y])
        patch = rgb[max(0, int(y) - 4):int(y) + 5, max(0, int(x) - 4):int(x) + 5]
        colours[name] = tuple(int(v) for v in patch.reshape(-1, 3).mean(axis=0))
    middle = sum(centres.values()) / 4
    right = (centres["green"] + centres["yellow"] - centres["red"] - centres["blue"]) / 4
    down = (centres["blue"] + centres["yellow"] - centres["red"] - centres["green"]) / 4
    if np.hypot(*right) < 8 or np.hypot(*down) < 8:
        return None
    levels = []
    for i in range(CELLS * CELLS):
        at = middle + right * (i % CELLS - CELLS // 2) * CELL / SPREAD + down * (i // CELLS - CELLS // 2) * CELL / SPREAD
        x, y = int(at[0]), int(at[1])
        if not (2 <= x < rgb.shape[1] - 2 and 2 <= y < rgb.shape[0] - 2):
            return None
        levels.append(rgb[y - 2:y + 3, x - 2:x + 3].mean())
    word = 0
    limit = (max(levels) + min(levels)) / 2
    for level in levels[:24]:
        word = word << 1 | (level > limit)
    number = word >> 8
    good = levels[24] > limit and checksum(number) == word & 0xFF
    turn = round(np.degrees(np.arctan2(right[1], right[0])) / 90) % 4 * 90
    mirrored = right[0] * down[1] - right[1] * down[0] < 0
    return Seen(number if good else None, turn, bool(mirrored), float(np.hypot(*right) * 2 / max(rgb.shape[:2])), colours)


def i420_to_rgb(data, width: int, height: int, step: int = 1) -> np.ndarray:
    """BT.709 limited range, as the desktop writes it. step: 1, or an even number to take only every so many pixels, which is a lot faster."""
    raw = np.frombuffer(data, np.uint8, width * height * 3 // 2)
    y = (raw[:width * height].reshape(height, width)[::step, ::step].astype(np.float32) - 16) * 1.164
    chroma = raw[width * height:].reshape(2, height // 2, width // 2)
    chroma = chroma.repeat(2, 1).repeat(2, 2) if step == 1 else chroma[:, ::step // 2, ::step // 2]
    u, v = chroma[:, :y.shape[0], :y.shape[1]].astype(np.float32) - 128
    return np.stack([y + 1.793 * v, y - 0.213 * u - 0.533 * v, y + 2.112 * u], -1).clip(0, 255).astype(np.uint8)


def number(data, width: int, height: int) -> int | None:
    """Only the frame's number, quick enough for every picture of a stream."""
    seen = find(i420_to_rgb(data, width, height, max(1, max(width, height) // 960 * 2)))
    return seen and seen.number


@dataclass
class Flow:
    """How the pictures came out of the virtual camera for a while."""
    fps: float      # different pictures a second
    freeze: float   # the longest time one stood still, in seconds
    clock: float    # when the video's frame 0 would have come out. A later one is a longer delay, and only that
    late: float     # how much later than usual the pictures came, median, in seconds
    latest: float   # the same for the latest twentieth

    def __str__(self) -> str:
        return f"{self.fps:.0f} fps, longest freeze {self.freeze:.1f} s, {self.late:.1f} s later than usual and {self.latest:.1f} s at worst"


def flow(shown: list, usual: Flow | None, until: float) -> Flow:
    """shown: (time, number) of each picture. usual: the same stream on a good network."""
    fresh = [shown[0], *(b for a, b in zip(shown, shown[1:]) if b[1] != a[1])]
    times = [t for t, _ in fresh]
    clocks = np.array([t - n / FPS for t, n in fresh])
    since = usual.clock if usual else clocks[0]
    # The video starts over, so a delay is only known up to its length. Five seconds of it are left for being early
    loop = FRAMES / FPS
    late = (clocks - since + 5) % loop - 5
    return Flow(len(fresh) / (until - times[0]), max(b - a for a, b in zip(times, [*times[1:], until])), since + float(np.median(late)), float(np.median(late)), float(np.percentile(late, 95)))
