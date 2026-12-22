#!/usr/bin/env python3
"""A pretend camera that speaks Telescope's camera API (camera-api.md), to try Telescope with or to start your own from.

    python3 pretend_camera.py            then add http://<this computer>:8088 in Telescope, or pick it from the found ones
    python3 pretend_camera.py --key cat  the same, asking for a key

The API is the first part. The rest draws the picture and announces the camera, which a real device has its own ways for.
"""

import argparse
import hmac
import json
import math
import socket
import struct
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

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


def change(wanted):
    """Takes {"zoom": 2.0} and the like. Names this camera hasn't got are skipped."""
    controls = CAMERA["controls"]
    for name, value in wanted.items():
        if name in controls:
            controls[name]["value"] = closest(controls[name], value)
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
    key = None

    def do_GET(self):
        if not self.has_key():
            self.answer(401, {"error": "This camera needs its key"})
        elif self.path == "/telescope/camera":
            self.answer(200, CAMERA)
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
            change(dict(json.loads(body)))
        except (ValueError, TypeError):
            return self.answer(400, {"error": 'Send JSON like {"zoom": 2}'})
        self.answer(200, CAMERA)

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
            while True:
                started = time.monotonic()
                jpeg = draw(started)
                self.wfile.write(b"--picture\r\nContent-Type: image/jpeg\r\nContent-Length: %d\r\n\r\n%s\r\n" % (len(jpeg), jpeg))
                time.sleep(max(0.0, 1 / FPS - (time.monotonic() - started)))
        except OSError:
            pass  # whoever watched has gone

    def log_message(self, *_):
        pass


FPS = 15
COLUMNS, ROWS = 80, 60  # squares of 8 x 8 pixels, which makes 640 x 480


def draw(now):
    """The test picture: a ball going round over a chequered wall, with every control changing it in its own way."""
    value = {name: control["value"] for name, control in CAMERA["controls"].items()}
    light = value["exposureTime"] / 0.01 if value["exposureMode"] == "manual" else 1.0
    light = light * 0.8 + (0.5 if value["torch"] else 0.0)
    warm = value["nightLight"] / 100
    # A wide aperture (a small number) blurs the wall and leaves the ball sharp
    wall_contrast = min(1.0, value["aperture"] / 8 + 0.1)
    ball_x, ball_y = 0.5 + 0.18 * math.cos(now), 0.5 + 0.18 * math.sin(now)
    squares = []
    for row in range(ROWS):
        y = 0.5 + (row / ROWS - 0.5) / value["zoom"]
        for column in range(COLUMNS):
            x = 0.5 + (column / COLUMNS - 0.5) / value["zoom"]
            if (x - ball_x) ** 2 + ((y - ball_y) * 0.75) ** 2 < 0.004:
                red, green, blue = 240, 120, 60
            else:
                shade = 110 + (45 if (int(x * 16) + int(y * 12)) % 2 else -45) * wall_contrast
                red, green, blue = shade * 0.7, shade * 0.9, shade * 1.2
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
        red, green, blue = min(red, 255), min(green, 255), min(blue, 255)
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


SERVICE = "_telescope-camera._tcp.local"
MDNS = ("224.0.0.251", 5353)


def announce(name, port, address):
    """Answers mDNS questions for cameras, so Telescope finds this one. Most boards and systems have a library for it (Bonjour, Avahi, ESPmDNS)."""
    def text(*labels):
        return b"".join(bytes([len(part)]) + part for part in (label.encode() for label in labels)) + b"\0"

    def record(owner, kind, data):
        return owner + struct.pack(">HHIH", kind, 1 if kind == 12 else 0x8001, 120, len(data)) + data

    service, host = text(*SERVICE.split(".")), text(f"pretend-camera-{port}", "local")
    instance = text(name[:60], *SERVICE.split("."))
    records = [
        record(service, 12, instance),
        record(instance, 33, struct.pack(">HHH", 0, 0, port) + host),
        record(instance, 16, b"\0"),
        record(host, 1, socket.inet_aton(address)),
    ]
    message = struct.pack(">HHHHHH", 0, 0x8400, 0, len(records), 0, 0) + b"".join(records)

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    for option in ("SO_REUSEADDR", "SO_REUSEPORT"):
        if hasattr(socket, option):
            sock.setsockopt(socket.SOL_SOCKET, getattr(socket, option), 1)
    sock.bind(("", MDNS[1]))
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(address))
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton(MDNS[0]) + socket.inet_aton(address))
    sock.sendto(message, MDNS)
    while True:
        question, _ = sock.recvfrom(9000)
        is_question = len(question) > 2 and not question[2] & 0x80
        if is_question and service[:-1] in question:
            sock.sendto(message, MDNS)


def own_address():
    """This computer's address on its network. Nothing is sent to find it."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.connect(("192.0.2.1", 9))
            return probe.getsockname()[0]
        except OSError:
            return "127.0.0.1"


def main():
    options = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    options.add_argument("--port", type=int, default=8088, help="0 picks a free one")
    options.add_argument("--name", default=CAMERA["name"])
    options.add_argument("--key", help="ask for this key")
    options.add_argument("--hidden", action="store_true", help="don't announce the camera on the network")
    options.add_argument("--address", default=own_address(), help="this computer's address to announce")
    chosen = options.parse_args()
    CAMERA["name"], Api.key = chosen.name, chosen.key
    server = ThreadingHTTPServer(("", chosen.port), Api)
    server.daemon_threads = True
    port = server.server_address[1]
    if not chosen.hidden:
        threading.Thread(target=announce, args=(chosen.name, port, chosen.address), daemon=True).start()
    print(f"Pretend camera at http://{chosen.address}:{port}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
