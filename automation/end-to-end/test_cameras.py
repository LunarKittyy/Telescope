"""Cameras for the desktop's Network stream: each a colour of its own over HTTP, with the time it was drawn in black and white cells."""

import io
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import numpy as np

COLOURS = {"orange": (225, 120, 30), "pink": (205, 50, 160), "teal": (30, 150, 160)}
PORT, FPS = 8099, 20
WIDTH, HEIGHT, CELL, ACROSS, BITS = 640, 360, 40, 8, 16
LEFT, TOP = 160, 100  # of the cells


def draw(colour: str, at: float) -> np.ndarray:
    picture = np.empty((HEIGHT, WIDTH, 3), np.uint8)
    picture[:] = COLOURS[colour]
    stamp = int(at * 10) & 0xFFFF
    for i in range(BITS):
        x, y = LEFT + i % ACROSS * CELL, TOP + i // ACROSS * CELL
        picture[y:y + CELL, x:x + CELL] = 235 if stamp >> (BITS - 1 - i) & 1 else 20
    # Something that moves in every picture
    x = int(at * 120) % (WIDTH - CELL)
    picture[HEIGHT - 60:HEIGHT - 20, x:x + CELL] = 235
    return picture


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
    """Serves them all until the rig ends. Whoever is in `away` stops answering."""

    def __init__(self):
        self.away = away = set()

        class Answer(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                from PIL import Image
                colour = self.path.strip("/")
                if colour not in COLOURS or colour in away:
                    return self.send_error(404)
                self.send_response(200)
                self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=next")
                self.end_headers()
                try:
                    while colour not in away:
                        out = io.BytesIO()
                        Image.fromarray(draw(colour, time.monotonic())).save(out, "JPEG", quality=85)
                        self.wfile.write(b"--next\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n%b\r\n" % (len(out.getvalue()), out.getvalue()))
                        time.sleep(1 / FPS)
                except OSError:
                    pass
        self.server = ThreadingHTTPServer(("127.0.0.1", PORT), Answer)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()
