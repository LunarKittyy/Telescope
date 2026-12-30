#!/usr/bin/env python3
"""A pretend camera that speaks Telescope's camera API (camera-api.md), to try Telescope with or to start your own from.

    python3 pretend_camera.py              then add http://<this computer>:8088 in Telescope
    python3 pretend_camera.py --key cat    the same, asking for a key
    python3 pretend_camera.py --kind slow  another kind of camera, listed under --help
    python3 pretend_camera.py --all        every kind, each on a port of its own

The API is the first part. The rest draws the picture, which a real device has its own way for, and has the other kinds.
"""

import argparse
import hmac
import json
import math
import multiprocessing
import socket
import struct
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer
from socketserver import TCPServer

# ---- The camera API ----

CAMERA = {
    "telescope": 1,
    "name": "Pretend camera",
    "video": "/stream",
    "controls": {
        "zoom": {"value": 1.0, "min": 1.0, "max": 4.0},
        "torch": {"value": False},
        "exposureMode": {"value": "continuous", "options": ["continuous", "manual"]},
        "exposureTime": {"value": 0.01, "min": 0.001, "max": 0.033, "disabled": True},
        "aperture": {"value": 2.8, "options": [1.8, 2.8, 4, 5.6, 8]},
        "nightLight": {"value": 0, "min": 0, "max": 100, "unit": "%", "label": "Night light"},
    },
}


def change(controls, wanted):
    """Takes {"zoom": 2.0} and the like. Names this camera hasn't got are skipped."""
    for name, value in wanted.items():
        if name in controls:
            controls[name]["value"] = closest(controls[name], value)
    if "exposureMode" in controls:
        controls["exposureTime"]["disabled"] = controls["exposureMode"]["value"] != "manual"


def closest(control, value):
    """The nearest value the control can have, or the one it has now when `value` makes no sense."""
    is_number = isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)
    if "options" in control:
        numbers = [o for o in control["options"] if isinstance(o, (int, float))]
        if is_number and numbers:
            return min(numbers, key=lambda option: abs(option - value))
        return value if value in control["options"] else control["value"]
    if "min" in control:
        return min(max(value, control["min"]), control["max"]) if is_number else control["value"]
    return value if isinstance(value, bool) else control["value"]


class Api(BaseHTTPRequestHandler):
    camera = CAMERA
    key = None

    def do_GET(self):
        if not self.has_key():
            self.answer(401, {"error": "This camera needs its key"})
        elif self.path == "/telescope/camera":
            self.answer(200, self.camera)
        elif self.path == "/stream":
            self.send_video()
        else:
            self.answer(404, {"error": "Nothing here. Try /telescope/camera"})

    def do_POST(self):
        body = self.rfile.read(min(int(self.headers.get("Content-Length") or 0), 65536))
        if "Origin" in self.headers:  # only web pages send it
            return self.answer(403, {"error": "Web pages can't change this camera"})
        if not self.has_key():
            return self.answer(401, {"error": "This camera needs its key"})
        if self.path != "/telescope/camera":
            return self.answer(404, {"error": "Nothing here. Try /telescope/camera"})
        try:
            change(self.camera.get("controls", {}), dict(json.loads(body)))
        except (ValueError, TypeError):
            return self.answer(400, {"error": 'Send JSON like {"zoom": 2}'})
        self.answer(200, self.camera)

    def has_key(self):
        sent = self.headers.get("Authorization") or ""
        return not self.key or hmac.compare_digest(sent.encode(), f"Bearer {self.key}".encode())

    def answer(self, status, document):
        body = json.dumps(document).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    # ---- The rest isn't part of the API ----

    def send_video(self):
        """MJPEG: one JPEG after another in a single endless answer."""
        self.send_response(200)
        self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=picture")
        self.end_headers()
        try:
            while self.is_there():
                started = time.monotonic()
                jpeg = draw(self.camera.get("controls", {}), started)
                self.wfile.write(b"--picture\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n%s\r\n" % (len(jpeg), jpeg))
                time.sleep(max(0.0, 1 / FPS - (time.monotonic() - started)))
        except OSError:
            pass  # whoever watched has gone

    def log_message(self, *_):
        pass

    def is_there(self):
        return True

    @classmethod
    def by_itself(cls, seconds):
        """Called ten times a second with the time since the start, for what a camera does without being asked."""


FPS = 15
COLUMNS, ROWS = 80, 60  # squares of 8 x 8 pixels, which makes 640 x 480


def draw(controls, now):
    """The test picture: a ball going round over a chequered wall, with every control changing it in its own way."""
    def value(name, usual):
        return controls.get(name, {}).get("value", usual)

    def by_hand(mode, name, usual):
        return value(name, usual) if value(mode, "continuous") == "manual" else usual

    light = by_hand("exposureMode", "exposureTime", 0.01) / 0.01 * by_hand("exposureMode", "iso", 400) / 400
    light = light * 2 ** value("exposureCompensation", 0) * 0.8 + (0.5 if value("torch", False) else 0.0)
    warm = value("nightLight", 0) / 100 + (by_hand("whiteBalanceMode", "colorTemperature", 5000) - 5000) / 8000
    grey = 1.0 if value("look", "") == "Black and white" else 0.0
    # A wide aperture (a small number) blurs the wall and leaves the ball sharp, and so does a focus nearer than the wall
    wall_contrast = min(1.0, value("aperture", 8) / 8 + 0.1) * min(1.0, by_hand("focusMode", "focusDistance", 2.0) / 2)
    light = min(light, 2.5)
    zoom, aside = max(1.0, value("zoom", 1.0)), value("pan", 0) / 180
    ball_x, ball_y = 0.5 + 0.18 * math.cos(now), 0.5 + 0.18 * math.sin(now)
    squares = []
    for row in range(ROWS):
        y = 0.5 + (row / ROWS - 0.5) / zoom
        for column in range(COLUMNS):
            x = 0.5 + (column / COLUMNS - 0.5) / zoom + aside
            if (x - ball_x) ** 2 + ((y - ball_y) * 0.75) ** 2 < 0.004:
                red, green, blue = 240, 120, 60
            else:
                shade = 110 + (45 if (int(x * 16 + 16) + int(y * 12)) % 2 else -45) * wall_contrast
                red, green, blue = shade * 0.7, shade * 0.9, shade * 1.2
            if grey:
                red = green = blue = (red + green + blue) / 3
            squares.append((red * light, green * light * (1 - 0.3 * warm), blue * light * (1 - 0.8 * warm)))
    return jpeg_of_squares(squares)


# The shortest JPEG there is: every 8 x 8 square has one colour, so only its average (the "DC" value) is written.
SIZES = bytes([0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])  # twelve codes of 4 bits each, 0 to 11
JPEG_START = (
    b"\xff\xd8"
    + b"\xff\xdb" + struct.pack(">HB", 67, 0) + bytes([8] * 64)
    + b"\xff\xc0" + struct.pack(">HBHHB", 17, 8, ROWS * 8, COLUMNS * 8, 3) + bytes([1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0])
    + b"\xff\xc4" + struct.pack(">HB", 31, 0x00) + SIZES + bytes(range(12))
    + b"\xff\xc4" + struct.pack(">HB", 20, 0x10) + bytes([1] + [0] * 15) + b"\x00"
    + b"\xff\xda" + struct.pack(">HB", 12, 3) + bytes([1, 0, 2, 0, 3, 0, 0, 63, 0])
)


def jpeg_of_squares(squares):
    bits, count, out, before = 0, 0, bytearray(), [0, 0, 0]
    for red, green, blue in squares:
        red, green, blue = (max(0, min(part, 255)) for part in (red, green, blue))
        luma = 0.299 * red + 0.587 * green + 0.114 * blue
        for part, level in enumerate((luma - 128, (blue - luma) * 0.564, (red - luma) * 0.713)):
            level = round(level)
            step, before[part] = level - before[part], level
            size = abs(step).bit_length()
            # The code for the size, the step itself in that many bits, then a 0 for "nothing finer in this square"
            bits = (((bits << 4 | size) << size) | (step if step >= 0 else step + (1 << size) - 1)) << 1
            count += 5 + size
        while count >= 8:
            count -= 8
            byte = bits >> count & 0xFF
            out += b"\xff\x00" if byte == 0xFF else bytes([byte])
        bits &= (1 << count) - 1
    out.append((bits << (8 - count) | (1 << (8 - count)) - 1) & 0xFF)
    return JPEG_START + bytes(out) + b"\xff\xd9"


# ---- The kinds of camera, each to see how Telescope copes with it ----

AUTO = ["continuous", "manual"]
PACE = 1.0  # how much faster than usual everything below happens


class Everything(Api):
    """everything the API has: each known name, a list, sliders, a switch and one that can't be used"""

    camera = {
        "telescope": 1,
        "name": "Everything camera",
        "video": "/stream",
        "controls": {
            "zoom": {"value": 1.0, "min": 1.0, "max": 4.0, "step": 0.1},
            "torch": {"value": False},
            "exposureMode": {"value": "continuous", "options": AUTO},
            "exposureTime": {"value": 0.01, "min": 0.0001, "max": 0.033, "disabled": True},
            "iso": {"value": 400, "options": [100, 200, 400, 800, 1600]},
            "exposureCompensation": {"value": 0, "min": -2, "max": 2, "step": 0.5},
            "whiteBalanceMode": {"value": "continuous", "options": AUTO},
            "colorTemperature": {"value": 5000, "min": 2500, "max": 9000, "step": 100},
            "focusMode": {"value": "continuous", "options": AUTO},
            "focusDistance": {"value": 2.0, "min": 0.1, "max": 10},
            "aperture": {"value": 2.8, "options": [1.8, 2.8, 4, 5.6, 8]},
            "look": {"value": "Natural", "options": ["Natural", "Black and white"], "label": "Look"},
            "pan": {"value": 0, "min": -90, "max": 90, "step": 1, "unit": "\u00b0"},
            "nightLight": {"value": 0, "min": 0, "max": 100, "unit": "%", "label": "Night light"},
            "wiper": {"value": False},
            "heater": {"value": False, "label": "Lens heater", "disabled": True},
        },
    }


class Least(Api):
    """the least the API allows: a video address, with no name and no controls"""

    camera = {"telescope": 1, "video": "/stream"}


class Locked(Api):
    """asks for a key, which is cat"""

    camera = {
        "telescope": 1,
        "name": "Locked camera",
        "video": "/stream",
        "controls": {"zoom": {"value": 1.0, "min": 1.0, "max": 4.0}, "torch": {"value": False}},
    }
    key = "cat"


class Ring(Api):
    """someone turns the rings on its lens: the zoom for 4 of every 10 seconds, then a click of the aperture"""

    camera = {
        "telescope": 1,
        "name": "Ring camera",
        "video": "/stream",
        "controls": {
            "zoom": {"value": 1.0, "min": 1.0, "max": 4.0},
            "aperture": {"value": 1.8, "options": [1.8, 2.8, 4, 5.6, 8]},
            "exposureMode": {"value": "continuous", "options": AUTO},
            "exposureTime": {"value": 0.01, "min": 0.001, "max": 0.033, "disabled": True},
        },
    }
    before = 0.0
    STOPS = [1.0, 2.5, 4.0, 1.5]

    @classmethod
    def by_itself(cls, seconds):
        controls, turn, round_ = cls.camera["controls"], seconds % 10, int(seconds / 10)
        if turn < 4:
            start, end = cls.STOPS[round_ % 4], cls.STOPS[(round_ + 1) % 4]
            controls["zoom"]["value"] = round(start + (end - start) * turn / 4, 2)
        if turn < cls.before:
            stops = controls["aperture"]["options"]
            controls["aperture"]["value"] = stops[(stops.index(controls["aperture"]["value"]) + 1) % len(stops)]
        if controls["exposureMode"]["value"] != "manual":  # automatic is never still
            controls["exposureTime"]["value"] = round(0.01 + 0.002 * math.sin(seconds), 5)
        cls.before = turn


class Motor(Api):
    """its zoom has a motor: the answer to a change comes before the lens is there"""

    camera = {"telescope": 1, "name": "Motor camera", "video": "/stream", "controls": {"zoom": {"value": 1.0, "min": 1.0, "max": 4.0}}}
    goal = {"zoom": {"value": 1.0, "min": 1.0, "max": 4.0}}

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        change(self.goal, dict(json.loads(self.rfile.read(length))))
        self.answer(200, self.camera)

    @classmethod
    def by_itself(cls, seconds):
        zoom, goal = cls.camera["controls"]["zoom"], cls.goal["zoom"]["value"]
        step = 0.1 * PACE
        zoom["value"] = round(min(max(goal, zoom["value"] - step), zoom["value"] + step), 2)


class Slow(Api):
    """answers a second late, hangs up on every fourth request and restarts every 20 seconds, which loses its settings"""

    camera = {
        "telescope": 1,
        "name": "Slow camera",
        "video": "/stream",
        "controls": {"zoom": {"value": 1.0, "min": 1.0, "max": 4.0}, "torch": {"value": False}},
    }
    asked = 0
    starts = 0
    gone = False

    def handle_one_request(self):
        if self.is_there():
            super().handle_one_request()
        else:
            self.close_connection = True

    def answer(self, status, document):
        Slow.asked += 1
        time.sleep(1 / PACE)
        if Slow.asked % 4 and self.is_there():
            super().answer(status, document)
        else:
            self.close_connection = True

    def is_there(self):
        return not Slow.gone

    @classmethod
    def by_itself(cls, seconds):
        cls.gone = seconds % 20 > 17
        if int(seconds / 20) > cls.starts:
            cls.starts += 1
            change(cls.camera["controls"], {"zoom": 1.0, "torch": False})


class Swap(Api):
    """someone changes its lens every 10 seconds: one has an aperture and a light, the other zooms further and has a macro switch"""

    LENSES = [
        {
            "zoom": {"value": 1.0, "min": 1.0, "max": 2.0},
            "aperture": {"value": 1.8, "options": [1.8, 2.8, 4, 5.6]},
            "torch": {"value": False},
        },
        {"zoom": {"value": 1.0, "min": 1.0, "max": 10.0}, "macro": {"value": False}},
    ]
    camera = {"telescope": 1, "name": "Swap camera", "video": "/stream", "controls": LENSES[0]}

    @classmethod
    def by_itself(cls, seconds):
        cls.camera["controls"] = cls.LENSES[int(seconds / 10) % 2]


class Sloppy(Api):
    """written in a hurry: OK in place of its document after a change, values outside their range, numbers in quotes, no slash before the video"""

    camera = {
        "telescope": 1,
        "name": "  Sloppy\tcamera ",
        "video": "stream",
        "firmware": {"version": "0.1"},
        "controls": {
            "zoom": {"value": 0, "min": 1, "max": 4},
            "torch": {"value": 0, "min": 0, "max": 1, "step": 1},
            "aperture": {"value": 3.5, "options": [1.8, 2.8, 4]},
            "exposureMode": {"value": "auto", "options": ["auto", "manual"]},
            "exposureTime": {"value": 10, "min": 0.1, "max": 33},
            "sharpness": {"value": "2", "min": "0", "max": "4"},
            "led_ring": {"value": 5, "min": 0, "max": 10, "label": "", "unit": None},
            "temperature": {"value": 41.5},
        },
    }

    def do_POST(self):
        length = int(self.headers.get("Content-Length") or 0)
        change(self.camera["controls"], dict(json.loads(self.rfile.read(length))))
        self.wfile.write(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nOK")


class Busy(Api):
    """does one thing at a time, so its controls don't answer while the video runs"""

    camera = {
        "telescope": 1,
        "name": "Busy camera",
        "video": "/stream",
        "controls": {"zoom": {"value": 1.0, "min": 1.0, "max": 4.0}, "torch": {"value": False}},
    }


KINDS = {"plain": Api} | {kind.__name__.lower(): kind for kind in (Everything, Least, Locked, Ring, Motor, Slow, Swap, Sloppy, Busy)}


def own_address():
    """This computer's address on its network. Nothing is sent to find it."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.connect(("192.0.2.1", 9))
            return probe.getsockname()[0]
        except OSError:
            return "127.0.0.1"


class OneAtATime(HTTPServer):
    def server_bind(self):
        """HTTPServer's own also asks the network for this computer's name, which can take a Mac over a minute."""
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


class Many(OneAtATime, ThreadingHTTPServer):
    pass


def serve(kind, port, name, key, pace):
    global PACE
    PACE, camera = pace, KINDS[kind]
    if name:
        camera.camera["name"] = name
    camera.key = key or camera.key
    server = (OneAtATime if camera is Busy else Many)(("", port), camera)
    server.daemon_threads = True
    print(f"{kind.capitalize()} camera at http://{own_address()}:{server.server_address[1]}", flush=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    started, parent = time.monotonic(), multiprocessing.parent_process()
    try:
        while parent is None or parent.is_alive():
            camera.by_itself((time.monotonic() - started) * PACE)
            time.sleep(0.1)
    except KeyboardInterrupt:
        pass


def main():
    kinds = "\n".join(f"  {name:<11}{kind.__doc__ or 'the one to start your own from'}" for name, kind in KINDS.items())
    options = argparse.ArgumentParser(description=f"{__doc__}\nkinds:\n{kinds}", formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("--kind", choices=KINDS, default="plain", metavar="KIND", help="one of the kinds above")
    options.add_argument("--all", action="store_true", help="every kind at once, on this port and the ones after it")
    options.add_argument("--port", type=int, default=8088, help="0 picks a free one")
    options.add_argument("--name")
    options.add_argument("--key", help="ask for this key")
    options.add_argument("--pace", type=float, default=1.0, help="how much faster than usual the kinds change, for tests")
    chosen = options.parse_args()
    if not chosen.all:
        return serve(chosen.kind, chosen.port, chosen.name, chosen.key, chosen.pace)
    # A process each, since drawing ten pictures at once is too much for one
    cameras = [
        multiprocessing.Process(target=serve, args=(kind, chosen.port and chosen.port + place, None, chosen.key, chosen.pace))
        for place, kind in enumerate(KINDS)
    ]
    for camera in cameras:
        camera.start()
    try:
        for camera in cameras:
            camera.join()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
