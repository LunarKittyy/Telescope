"""Cameras for the desktop's Network stream: each a colour of its own over HTTP, with the time it was drawn in black and white cells. One has somebody in front of a striped wall."""

import functools
import io
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from pathlib import Path

import numpy as np
from PIL import Image

COLOURS = {"orange": (225, 120, 30), "pink": (205, 50, 160), "teal": (30, 150, 160), "person": (45, 80, 200), "olive": (150, 150, 40), "red": (200, 40, 40)}
PORT, FPS = 8099, 20
WIDTH, HEIGHT, CELL, ACROSS, BITS = 640, 360, 40, 8, 16
LEFT, TOP = 160, 100  # of the cells
# The wall behind the person: the finest thing in the picture, so it's the first to go when that is blurred
WALL = ((60, 230, 60), (150, 40, 255))
STRIPE = 10
SOMEBODY = Path(__file__).resolve().parents[2] / "rust" / "crates" / "effects" / "assets" / "framing-scene.jpg"


@functools.cache
def somebody() -> np.ndarray:
    """Head and chest of the drawn person the app itself has a picture of, with a bit of what is behind them."""
    return np.asarray(Image.open(SOMEBODY).crop((530, 5, 750, 270)).resize((146, 176)))


def draw(colour: str, at: float, second: float = 0) -> np.ndarray:
    """second: how far a second person is in the picture, of 1."""
    picture = np.empty((HEIGHT, WIDTH, 3), np.uint8)
    picture[:] = COLOURS[colour]
    if colour == "person":
        for x in range(100, WIDTH, STRIPE):
            picture[8:TOP - 4, x:x + STRIPE] = picture[TOP + 84:, x:x + STRIPE] = WALL[x // STRIPE % 2]
    stamp = int(at * 10) & 0xFFFF
    for i in range(BITS):
        x, y = LEFT + i % ACROSS * CELL, TOP + i // ACROSS * CELL
        picture[y:y + CELL, x:x + CELL] = 235 if stamp >> (BITS - 1 - i) & 1 else 20
    # Something that moves in every picture
    x, y = (100 + int(at * 120) % (WIDTH - 100 - CELL), 20) if colour == "person" else (int(at * 120) % (WIDTH - CELL), HEIGHT - 60)
    picture[y:y + CELL, x:x + CELL] = 235
    if colour == "person":
        for x in (470, 110 - int((1 - second) * 280)):  # the model takes two next to each other for one
            x += int(12 * np.sin(at))
            if x > -146:
                picture[HEIGHT - 176:, max(x, 0):x + 146] = somebody()[:, max(-x, 0):]
    return picture


def wall_seen(data, width: int, height: int) -> float:
    """How much of an I420 picture is the wall as it is, of 1. Blurred, its two colours are one."""
    size = width * height
    u, v = (np.frombuffer(data, np.uint8, size // 4, size + i * size // 4).reshape(height // 2, width // 2)[::3, ::3].astype(int) for i in range(2))
    return min(float(((abs(u - cb) < 24) & (abs(v - cr) < 24)).mean()) for cb, cr in WALL_CHROMA)


def chroma(rgb: tuple) -> tuple:
    r, g, b = rgb
    return 128 - 0.148 * r - 0.291 * g + 0.439 * b, 128 + 0.439 * r - 0.368 * g - 0.071 * b


WALL_CHROMA = [chroma(colour) for colour in WALL]


def colour_off(rgb: np.ndarray, colour: str) -> float:
    """How far the corner of a picture is from this camera's colour, of 255."""
    y, x = rgb.shape[0] // 12, rgb.shape[1] // 20
    return float(np.abs(rgb[y - 2:y + 3, x - 2:x + 3].reshape(-1, 3).mean(0) - COLOURS[colour]).max())


def age(rgb: np.ndarray, now: float) -> float | None:
    """How many seconds ago a camera drew this picture, None when its cells can't be read."""
    down, across, stamp = rgb.shape[0] / HEIGHT, rgb.shape[1] / WIDTH, 0
    for i in range(BITS):
        x, y = int((LEFT + (i % ACROSS + 0.5) * CELL) * across), int((TOP + (i // ACROSS + 0.5) * CELL) * down)
        level = rgb[y - 1:y + 2, x - 1:x + 2].mean()
        if 70 < level < 180:
            return None
        stamp = stamp << 1 | (level > 125)
    old = ((int(now * 10) - stamp + 100) & 0xFFFF) - 100
    return old / 10


class TestCameras:
    """Serves them all until the rig ends. Whoever is in `away` stops answering, and `people` are in front of the wall: the second one walks in or out in a second."""

    def __init__(self):
        self.away, self._people, self._since = set(), 1, 0
        cameras, away = self, self.away

        class Answer(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                colour = self.path.strip("/")
                if colour not in COLOURS or colour in away:
                    return self.send_error(404)
                self.send_response(200)
                self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=next")
                self.end_headers()
                try:
                    while colour not in away:
                        out = io.BytesIO()
                        Image.fromarray(draw(colour, time.monotonic(), cameras.second())).save(out, "JPEG", quality=85)
                        self.wfile.write(b"--next\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n%b\r\n" % (len(out.getvalue()), out.getvalue()))
                        time.sleep(1 / FPS)
                except OSError:
                    pass
        self.server = ThreadingHTTPServer(("127.0.0.1", PORT), Answer)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    @property
    def people(self) -> int:
        return self._people

    @people.setter
    def people(self, count: int) -> None:
        if count != self._people:
            self._people, self._since = count, time.monotonic()

    def second(self) -> float:
        """How far the second person is in, of 1."""
        walked = min(1.0, time.monotonic() - self._since)
        return walked if self._people > 1 else 1 - walked

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
