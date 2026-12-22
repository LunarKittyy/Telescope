#!/usr/bin/env python3
"""A stand-in phone for the smoothness benchmark. It encodes a live picture with a frame counter drawn in its top rows and serves it as
/v1/video.h264 and /v1/video.udp over TLS, framed the way the phone frames it (capture time SEI, the encoder's frame, a closing access unit
delimiter). It follows the phone's own rules for a slow viewer (H264ClientQueue over TCP, UdpVideoClient over UDP) without Dynamic.

Every frame is logged as `frame <number> <capture ns> <bytes> <keyframe> <out ns>` (monotonic clock), which lets a probe on the same
computer tell when each picture it shows was captured. Effects on the phone itself (a hot encoder, a busy CPU) come from --phone, a JSON
object from profiles.py."""

import argparse
import base64
import hashlib
import json
import os
import random
import signal
import socket
import ssl
import struct
import subprocess
import threading
import time
from fractions import Fraction
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import av
import numpy as np
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

BITS, BLOCK = 40, 32
AUD = bytes([0, 0, 0, 1, 0x09, 0xF0])
TCP_CAPACITY, TCP_MAX_WAIT_S = 90, 1.0  # H264ClientQueue and H264Stream.LATENCY_BUDGET_MS
UDP_QUEUE, UDP_MAX_AGE_S, KEY_ASK_GAP_S, PIECE = 8, 0.3, 0.3, 1100  # UdpVideoClient
REPAIR_TTL_S, REPAIR_QUEUE = 0.2, 512
REPAIR_BPS = 8_000_000  # repairBpsFor(0): what may go out again each second without Dynamic
PACE_BURST = 16 * 1024  # UdpVideoClient.PACE_BURST: what Dynamic's pacing lets go at once
FEEDBACK_TIMEOUT_S = 5.0


def now_ns() -> int:
    return time.monotonic_ns()


def check(number: int) -> int:
    """The barcode's check byte (smoothness_probe.rs frame_number)."""
    c = 0xA5
    for b in number.to_bytes(4, "big"):
        c = (c + b) & 0xFF
        c = ((c << 1) | (c >> 7)) & 0xFF
    return c


def sei(capture_ns: int) -> bytes:
    """The capture time SEI on the phone's System.nanoTime clock (clock byte 1), escaped like H264Stream.captureTimeSei."""
    rbsp = bytes([5, 25]) + b"TELESCOPE-TIME11" + bytes([1]) + capture_ns.to_bytes(8, "big") + bytes([0x80])
    out, zeros = bytearray([0, 0, 0, 1, 0x06]), 0
    for b in rbsp:
        if zeros >= 2 and b <= 3:
            out.append(3)
            zeros = 0
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


class Schedule:
    """Seeded windows in time, (start s, end s) from the run's start: spec is {"every": [min s, max s], "for": [min s, max s]}."""

    def __init__(self, spec, rng: random.Random, seconds: float):
        self.windows = []
        if not spec:
            return
        t = rng.uniform(*spec["every"])
        while t < seconds:
            length = rng.uniform(*spec["for"])
            self.windows.append((t, t + length))
            t += length + rng.uniform(*spec["every"])

    def end_of(self, t: float):
        """The end of the window t is in, None outside them."""
        for start, end in self.windows:
            if start <= t < end:
                return end
            if start > t:
                return None
        return None


class Picture:
    """A moving textured picture with camera-like noise. The frame counter is drawn across its top rows."""

    def __init__(self, width: int, height: int, seed: int):
        rng = np.random.default_rng(seed)
        small = rng.integers(40, 216, (height // 16 + 2, width // 16 + 2)).astype(np.float32)
        texture = np.kron(small, np.ones((16, 16), np.float32))[:height, :width]
        yy, xx = np.mgrid[0:height, 0:width]
        texture = 0.6 * texture + 0.4 * (128 + 80 * np.sin(xx / 37.0) * np.cos(yy / 23.0))
        self.texture = np.tile(texture.astype(np.uint8), (1, 2))
        self.noise = [rng.integers(-6, 7, (height, width), dtype=np.int16) for _ in range(8)]
        self.width = width
        self.chroma = np.full((height // 2, width), 128, np.uint8)

    def frame(self, number: int) -> np.ndarray:
        shift = (number * 3) % self.width
        y = self.texture[:, shift:shift + self.width].astype(np.int16) + self.noise[number % len(self.noise)]
        y = np.clip(y, 16, 235).astype(np.uint8)
        value = (number << 8) | check(number)
        for i in range(BITS):
            y[0:BLOCK, i * BLOCK:(i + 1) * BLOCK] = 235 if (value >> (BITS - 1 - i)) & 1 else 16
        return np.vstack([y, self.chroma])


class TcpViewer:
    """H264ClientQueue: a backlog of packets that skips ahead to a keyframe when it overflows or its oldest waited too long."""

    def __init__(self, phone):
        self.phone, self.cond = phone, threading.Condition()
        self.packets, self.waiting_for_key, self.closed = [], True, False

    def offer(self, packet: bytes, key: bool):
        with self.cond:
            now = time.monotonic()
            if self.waiting_for_key:
                if not key:
                    return
                self.waiting_for_key = False
            elif len(self.packets) >= TCP_CAPACITY or (self.packets and now - self.packets[0][0] > TCP_MAX_WAIT_S):
                self.packets.clear()
                self.phone.count("tcp-overflow")
                if not key:
                    self.waiting_for_key = True
                    self.phone.want_key()
                    return
            self.packets.append((now, packet))
            self.cond.notify()

    def run(self, out):
        while not self.closed:
            with self.cond:
                while not self.packets and not self.closed:
                    self.cond.wait(0.5)
                if self.closed:
                    return
                _, packet = self.packets.pop(0)
            self.phone.cpu_stall()
            out.write(packet)
            out.flush()


class UdpViewer:
    """UdpVideoClient without Dynamic: frames in datagrams of up to 1100 bytes, sealed with AES-GCM and sent again when the desktop asks."""

    def __init__(self, phone, desktop: tuple, keep_s: float):
        self.phone, self.peer, self.keep_s = phone, desktop, keep_s
        self.key = os.urandom(32)
        self.aead = AESGCM(self.key)
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1 << 20)
        self.sock.bind((phone.host, 0))
        self.port = self.sock.getsockname()[1]
        self.counter, self.seen_back = 0, set()
        self.cond = threading.Condition()
        self.live, self.repairs, self.sent = [], [], {}
        self.frame_seq, self.waiting_for_key = 0, True
        self.last_key_ask, self.last_feedback, self.opened = -1e9, time.monotonic(), time.monotonic()
        self.repair_budget, self.repair_at = 32 * 1024, time.monotonic()
        self.pace_budget, self.pace_at = PACE_BURST, time.monotonic()
        self.closed = False

    def offer(self, packet: bytes, key: bool):
        with self.cond:
            now = time.monotonic()
            if self.waiting_for_key and not key:
                return
            self.waiting_for_key = False
            # dropStale: past its age the backlog goes on from a young keyframe or starts over
            if self.live and now - self.live[0][0] > UDP_MAX_AGE_S:
                keys = [i for i, (at, _, k) in enumerate(self.live) if k and now - at <= UDP_MAX_AGE_S]
                if keys:
                    del self.live[:keys[-1]]
                else:
                    self.live.clear()
                    self.phone.count("udp-stale")
                    if not key:
                        self.waiting_for_key = True
                        self.phone.want_key()
                        return
            if len(self.live) >= UDP_QUEUE:
                self.live.clear()
                self.phone.count("udp-overflow")
                if not key:
                    self.waiting_for_key = True
                    self.phone.want_key()
                    return
            self.live.append((now, packet, key))
            self.cond.notify()

    def seal(self, plain: bytes) -> bytes:
        n = self.counter
        self.counter += 1
        return n.to_bytes(8, "big") + self.aead.encrypt(bytes([1, 0, 0, 0]) + n.to_bytes(8, "big"), plain, None)

    def pace(self, size: int, frame_bytes: int = 0):
        """Dynamic's pacing (UdpPacer): datagrams go out no faster than --pace-bps after a burst of PACE_BURST. With --pace-spread-ms a
        frame is never spread out over longer than that."""
        bps = self.phone.args.pace_bps
        if not bps:
            return
        if self.phone.args.pace_spread_ms and frame_bytes:
            bps = max(bps, frame_bytes * 8 * 1000 // self.phone.args.pace_spread_ms)
        now = time.monotonic()
        self.pace_budget = min(PACE_BURST, self.pace_budget + (now - self.pace_at) * bps / 8)
        self.pace_at = now
        if self.pace_budget < size:
            time.sleep((size - self.pace_budget) * 8 / bps)
            self.pace_budget, self.pace_at = size, time.monotonic()
        self.pace_budget -= size

    def send_piece(self, seq: int, data: bytes, key: bool, index: int):
        count = (len(data) + PIECE - 1) // PIECE
        self.pace(PIECE, len(data))
        head = struct.pack(">IHHB", seq, index, count, 1 if key else 0)
        try:
            self.sock.sendto(self.seal(head + data[index * PIECE:(index + 1) * PIECE]), self.peer)
        except OSError:
            pass

    def send_loop(self):
        while not self.closed:
            with self.cond:
                while not self.live and not self.repairs and not self.closed:
                    self.cond.wait(0.5)
                if self.closed:
                    return
                job = ("repair", self.repairs.pop(0)) if self.repairs else ("live", self.live.pop(0))
            self.phone.cpu_stall()
            if job[0] == "live":
                _, packet, key = job[1]
                seq, made = self.frame_seq, time.monotonic()
                self.frame_seq += 1
                self.sent[seq] = (made, packet, key)
                for old in [s for s, (at, _, _) in self.sent.items() if made - at > self.keep_s]:
                    del self.sent[old]
                for index in range((len(packet) + PIECE - 1) // PIECE):
                    self.send_piece(seq, packet, key, index)
                continue
            queued, seq, index = job[1]
            if time.monotonic() - queued > REPAIR_TTL_S or seq not in self.sent:
                self.phone.count("repair-expired")
                continue
            now = time.monotonic()
            self.repair_budget = min(32 * 1024, self.repair_budget + (now - self.repair_at) * REPAIR_BPS / 8)
            self.repair_at = now
            if self.repair_budget < PIECE:
                time.sleep((PIECE - self.repair_budget) * 8 / REPAIR_BPS)
            self.repair_budget -= PIECE
            _, packet, key = self.sent[seq]
            self.send_piece(seq, packet, key, index)
            self.phone.count("repaired")

    def feedback_loop(self):
        self.sock.settimeout(1.0)
        while not self.closed:
            try:
                datagram, sender = self.sock.recvfrom(4096)
            except socket.timeout:
                continue
            except OSError:
                return
            if sender[0] != self.peer[0] or len(datagram) < 24:
                continue
            n = int.from_bytes(datagram[:8], "big")
            if n in self.seen_back:
                continue
            try:
                plain = self.aead.decrypt(bytes([2, 0, 0, 0]) + datagram[:8], datagram[8:], None)
            except Exception:
                continue
            self.seen_back.add(n)
            self.last_feedback, self.peer = time.monotonic(), sender
            if plain and plain[0] == 1 and len(plain) >= 5:
                seq = int.from_bytes(plain[1:5], "big")
                if seq not in self.sent:
                    self.phone.count("nack-too-old")
                    continue
                packet = self.sent[seq][1]
                wanted = [int.from_bytes(plain[i:i + 2], "big") for i in range(5, len(plain) - 1, 2)]
                wanted = wanted or list(range((len(packet) + PIECE - 1) // PIECE))
                self.phone.count("nacks")
                with self.cond:
                    queued = time.monotonic()
                    room = REPAIR_QUEUE - len(self.repairs)
                    self.repairs.extend((queued, seq, i) for i in wanted[:max(0, room)])
                    self.cond.notify()
            elif plain and plain[0] == 2:
                now = time.monotonic()
                self.phone.count("key-asks")
                if now - self.last_key_ask >= KEY_ASK_GAP_S:
                    self.last_key_ask = now
                    self.phone.want_key()

    def alive(self) -> bool:
        return not self.closed and time.monotonic() - max(self.opened, self.last_feedback) < FEEDBACK_TIMEOUT_S

    def close(self):
        self.closed = True
        with self.cond:
            self.cond.notify_all()
        self.sock.close()


class Phone:
    def __init__(self, args):
        self.args, self.host = args, args.host
        self.profile = json.loads(args.phone) if args.phone else {}
        rng = random.Random(args.seed * 7919 + 1)
        self.rng = random.Random(args.seed * 104729 + 3)
        self.viewers, self.lock = [], threading.Lock()
        self.key_wanted = False
        self.log = open(args.log, "w", buffering=1)
        self.counts = {}
        self.start = time.monotonic()
        seconds = args.seconds + 60
        self.hot = Schedule(self.profile.get("hot"), rng, seconds)
        self.stalls = Schedule(self.profile.get("cpu_stalls"), rng, seconds)
        self.spikes = Schedule(self.profile.get("key_spikes"), rng, seconds)

    def count(self, what: str):
        with self.lock:
            self.counts[what] = self.counts.get(what, 0) + 1

    def want_key(self):
        self.key_wanted = True

    def cpu_stall(self):
        """A busy phone: the sending thread doesn't run until the stall it's in ends (profile cpu_stalls)."""
        end = self.stalls.end_of(time.monotonic() - self.start)
        if end is not None:
            time.sleep(max(0.0, end - (time.monotonic() - self.start)))

    def encode_loop(self):
        a = self.args
        width, height = map(int, a.size.split("x"))
        picture = Picture(width, height, a.seed)
        ctx = av.CodecContext.create("libx264", "w")
        ctx.width, ctx.height, ctx.pix_fmt = width, height, "yuv420p"
        ctx.time_base, ctx.framerate = Fraction(1, 90000), Fraction(a.fps)
        ctx.bit_rate = a.bitrate
        kbps = a.bitrate // 1000
        ctx.options = {"preset": "veryfast", "tune": "zerolatency", "forced-idr": "1",
                       "x264-params": f"keyint={int(a.fps * a.key_s)}:min-keyint=1:scenecut=0:repeat-headers=1:bframes=0:"
                                      f"vbv-maxrate={kbps}:vbv-bufsize={kbps}:nal-hrd=none"}
        hot = self.profile.get("hot") or {}
        number, at, last_spike = 0, now_ns(), None
        while True:
            t = time.monotonic() - self.start
            hot_now = self.hot.end_of(t) is not None
            fps = hot.get("fps", a.fps) if hot_now else a.fps
            at += int(1e9 / fps)
            wait = at - now_ns()
            if wait > 0:
                time.sleep(wait / 1e9)
            capture, index = at, number
            number += 1
            frame = av.VideoFrame.from_ndarray(picture.frame(index), format="yuv420p")
            frame.pts = index * 3000
            spike = self.spikes.end_of(t)
            if self.key_wanted or (spike is not None and spike != last_spike):
                last_spike = spike if spike is not None else last_spike
                self.key_wanted = False
                frame.pict_type = av.video.frame.PictureType.I
            data, key = b"", False
            for packet in ctx.encode(frame):
                data += bytes(packet)
                key = key or packet.is_keyframe
            if not data:
                continue
            # A hot encoder takes longer and less evenly (hot.encode_ms: mean and spread)
            if hot_now and "encode_ms" in hot:
                mean, spread = hot["encode_ms"]
                ready = capture + int(max(0.0, self.rng.gauss(mean, spread)) * 1e6)
                if ready > now_ns():
                    time.sleep((ready - now_ns()) / 1e9)
            packet = sei(capture) + data + AUD
            self.log.write(f"frame {index} {capture} {len(packet)} {int(key)} {now_ns()}\n")
            with self.lock:
                viewers = list(self.viewers)
            for viewer in viewers:
                viewer.offer(packet, key)
            # A camera behind by more than a frame (a hot phone) takes its next picture when the encoder is free
            if now_ns() > at + 1e9 / fps:
                at = now_ns()


def make_cert(folder: Path) -> tuple:
    key, cert = folder / "key.pem", folder / "cert.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", str(key),
                    "-out", str(cert), "-days", "2", "-subj", "/CN=Telescope"], check=True, capture_output=True)
    return str(cert), str(key), hashlib.sha256(ssl.PEM_cert_to_DER_cert(cert.read_text())).hexdigest()


def handler_for(phone: Phone):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def do_GET(self):
            url = urlparse(self.path)
            if self.headers.get("Authorization") != f"Bearer {phone.args.token}":
                return self.empty(401)
            if url.path == "/v1/video.h264":
                return self.tcp()
            if url.path == "/v1/video.udp":
                return self.udp(int(parse_qs(url.query)["port"][0]))
            self.empty(404)

        def empty(self, status: int):
            self.send_response(status)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def start(self, kind: str):
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True

        def tcp(self):
            self.start("video/h264")
            viewer = TcpViewer(phone)
            phone.log.write(f"event {now_ns()} tcp-open\n")
            with phone.lock:
                phone.viewers.append(viewer)
            phone.want_key()
            try:
                viewer.run(self.wfile)
            except OSError:
                pass
            finally:
                viewer.closed = True
                with phone.lock:
                    phone.viewers.remove(viewer)
                phone.log.write(f"event {now_ns()} tcp-closed\n")

        def udp(self, port: int):
            viewer = UdpViewer(phone, (self.client_address[0], port), phone.args.keep_ms / 1000)
            self.start("application/x-telescope-udp")
            self.wfile.write(json.dumps({"key": base64.b64encode(viewer.key).decode(), "port": viewer.port}).encode() + b"\n")
            self.wfile.flush()
            phone.log.write(f"event {now_ns()} udp-open\n")
            threading.Thread(target=viewer.send_loop, daemon=True).start()
            threading.Thread(target=viewer.feedback_loop, daemon=True).start()
            with phone.lock:
                phone.viewers.append(viewer)
            phone.want_key()
            try:
                while viewer.alive():
                    self.wfile.write(b"\n")
                    self.wfile.flush()
                    time.sleep(1.0)
            except OSError:
                pass
            finally:
                with phone.lock:
                    phone.viewers.remove(viewer)
                viewer.close()
                phone.log.write(f"event {now_ns()} udp-closed\n")

    return Handler


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--host", default="10.77.0.2")
    p.add_argument("--port", type=int, default=8080)
    p.add_argument("--token", default="bench-token")
    p.add_argument("--folder", type=Path, required=True, help="where the certificate and its pin go")
    p.add_argument("--log", type=Path, required=True)
    p.add_argument("--seconds", type=float, default=60)
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--fps", type=float, default=30)
    p.add_argument("--size", default="1280x720")
    p.add_argument("--bitrate", type=int, default=3_000_000)
    p.add_argument("--keep-ms", type=int, default=1000, help="how long frames are kept for resending (UdpVideo.kt KEEP_MS)")
    p.add_argument("--key-s", type=float, default=1, help="seconds between keyframes nobody asked for (H264Encoder.kt KEYFRAME_S)")
    p.add_argument("--pace-bps", type=int, default=0, help="spread UDP datagrams out at this rate, as Dynamic does (0: as fast as they go)")
    p.add_argument("--pace-spread-ms", type=int, default=0, help="with --pace-bps: the longest a frame's datagrams are spread over")
    p.add_argument("--phone", default="", help="effects on the phone itself, as JSON (profiles.py)")
    args = p.parse_args()
    args.folder.mkdir(parents=True, exist_ok=True)
    cert, key, pin = make_cert(args.folder)
    phone = Phone(args)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(cert, key)
    server = ThreadingHTTPServer((args.host, args.port), handler_for(phone))
    server.daemon_threads = True
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    threading.Thread(target=phone.encode_loop, daemon=True).start()

    def done(*_):
        phone.log.write(f"counts {json.dumps(phone.counts)}\n")
        phone.log.flush()
        os._exit(0)
    signal.signal(signal.SIGTERM, done)
    # Renamed into place, so the probe never reads it half written
    (args.folder / "pin.new").write_text(pin)
    (args.folder / "pin.new").rename(args.folder / "pin")
    time.sleep(args.seconds + 30)
    done()


if __name__ == "__main__":
    main()
