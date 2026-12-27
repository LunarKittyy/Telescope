#!/usr/bin/env python3
"""A stand-in phone for measuring desktops: the session and stream ports of docs/development/protocol.md over TLS, serving a
pre-encoded Annex-B clip at its frame rate as /v1/video.h264. It's already paired: it accepts one token and prints
the phone entry (id, token, certificate pin) to put in a desktop's config. With --record it writes every request a
desktop sends, one JSON line each.

For scripted sessions it can also pair from a desktop's QR offer (pair()), switch between its two lenses, drop off
the network for a while (drop()) and be plugged in over USB (plug()), which fake_adb.py answers for.

  python fake_phone.py [CLIP.h264] [--host 127.0.0.2] [--fps 30] [--token TOKEN] [--record FILE]
                       [--video-file ANY_VIDEO] [--res 1080|4k] [--clip-seconds 10] [--heavy [--jpegs DIR]]
                       [--audio speech|FILE] [--overdrive works|refused|stopped|slow|preview] [--phones N] [--name NAME] [--session-port 7480] [--stream-port 8080]

Without a clip it makes a short test pattern with ffmpeg.
For measuring, --video-file serves any video scaled and cropped to --res (cached under ~/.cache/telescope-scratch/stock/derived),
--heavy sends it as MJPEG on /v1/video instead of H.264, --audio adds /v1/audio (a generated speech-like signal, or any
audio file as 48 kHz mono s16le) and --phones N starts N phones in one process on 127.0.0.2, .3, ... (one entry line each,
so a desktop can pair them all). Nothing is downloaded.
--overdrive gives its first lens a slow motion mode at 720p, which works or fails with one of the phone's reasons.
It takes photos too (/v1/still, JPEG only: the picture in fake_phone_still.jpg), so Photos can be tried without a phone.
Encode the clip with an access unit delimiter per frame and SPS/PPS on every keyframe, like the phone sends, e.g.
  ffmpeg -f lavfi -i "testsrc2=size=1920x1080:rate=30,noise=alls=12:allf=t" -t 60 -c:v libx264 -profile:v high
         -bf 0 -g 30 -b:v 8M -x264-params aud=1:repeat-headers=1 -f h264 clip.h264
"""

import argparse
import contextlib
import hashlib
import hmac
import http.client
import json
import ipaddress
import re
import os
import secrets
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

PHONE_ID = "fake-phone-0000-0000-0000-000000000001"
PHONE_NAME = "Fake phone"
SESSION_PROTOCOL = 4
SIZES = {"1080": (1920, 1080), "4k": (3840, 2160)}
SCRATCH = Path.home() / ".cache" / "telescope-scratch"
CACHE = SCRATCH / "stock" / "derived"
AUDIO_RATE = 48000
STILL_JPEG = Path(__file__).with_name("fake_phone_still.jpg")
AUDIO_CHUNK_MS = 10


def access_units(data: bytes) -> list:
    """The clip split at each access unit delimiter (00 00 00 01 09)."""
    marks = []
    i = data.find(b"\x00\x00\x00\x01\x09")
    while i != -1:
        marks.append(i)
        i = data.find(b"\x00\x00\x00\x01\x09", i + 5)
    marks.append(len(data))
    return [data[a:b] for a, b in zip(marks, marks[1:])]


def sei(ns: int, zoom: tuple) -> bytes:
    """What the phone puts in front of each picture: when it was taken and the crop it was taken with (docs/development/protocol.md)."""
    raw = b"\x05\x19TELESCOPE-TIME11\x00" + ns.to_bytes(8, "big") + b"\x05\x20TELESCOPE-CROP11" + struct.pack(">4f", *zoom) + b"\x80"
    # Emulation prevention: a 03 after 00 00 when a byte up to 03 follows
    return b"\x00\x00\x00\x01\x06" + re.sub(rb"\x00\x00(?=[\x00-\x03])", b"\x00\x00\x03", raw)


def marked(unit: bytes, ns: int, zoom: tuple) -> bytes:
    """An access unit with its SEI right before the picture, after any SPS and PPS."""
    slices = [i for i in (unit.find(b"\x00\x00\x01" + bytes([kind])) for kind in (0x65, 0x61, 0x41, 0x21, 0x01, 0x25, 0x45)) if i > 0]
    if not slices:
        return unit
    at = min(slices)
    at -= unit[at - 1] == 0
    return unit[:at] + sei(ns, zoom) + unit[at:]


def make_clip(path: Path, fps: float = 30):
    """Two seconds of 640x360 test pattern, encoded the way the phone sends H.264."""
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=size=640x360:rate={fps:g}", "-t", "2",
                    "-c:v", "libx264", "-profile:v", "high", "-bf", "0", "-g", str(int(fps)), "-b:v", "1M",
                    "-x264-params", "aud=1:repeat-headers=1", "-f", "h264", str(path)], check=True)


def cached(kind: str, source, res: str, fps: float, seconds: float, suffix: str) -> Path:
    """A path in the cache for this source, size, rate and length; its mtime and size are part of the name."""
    if source is None:
        key = "testpattern"
    else:
        st = Path(source).stat()
        key = f"{Path(source).resolve()}|{st.st_mtime_ns}|{st.st_size}"
    key += f"|{kind}|{res}|{fps:g}|{seconds:g}"
    CACHE.mkdir(parents=True, exist_ok=True)
    return CACHE / f"{kind}-{res}-{hashlib.sha256(key.encode()).hexdigest()[:12]}{suffix}"


def finish(tmp: Path, out: Path, source):
    """Moves a finished cache file into place and adds a line for it to DOWNLOADS.md, so it is cleaned up with the rest."""
    tmp.rename(out)
    with (SCRATCH / "DOWNLOADS.md").open("a", encoding="utf-8") as f:
        f.write(f"- stock/derived/{out.name}: made by rust/tools/fake_phone.py from {source or 'a generated signal'}\n")


def source_args(source, res: str, fps: float, seconds: float) -> list:
    """ffmpeg input and filter arguments: the video (looped to fill seconds) or a test pattern, filled and cropped to res."""
    w, h = SIZES[res]
    fit = f"fps={fps:g},scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},setsar=1"
    if source is None:
        return ["-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate={fps:g},noise=alls=12:allf=t", "-t", f"{seconds:g}", "-vf", "setsar=1"]
    return ["-stream_loop", "-1", "-i", str(source), "-t", f"{seconds:g}", "-vf", fit, "-an"]


def prepare_clip(source, res: str, fps: float, seconds: float) -> Path:
    """The source as an Annex-B H.264 clip at res, in the way the phone sends it (cached)."""
    out = cached("h264", source, res, fps, seconds, ".h264")
    if not out.exists():
        tmp = out.with_suffix(".part")
        bitrate = "25M" if res == "4k" else "8M"
        subprocess.run(["ffmpeg", "-v", "error", "-y", *source_args(source, res, fps, seconds), "-c:v", "libx264", "-preset", "veryfast",
                        "-profile:v", "high", "-bf", "0", "-g", str(int(fps)), "-b:v", bitrate, "-x264-params", "aud=1:repeat-headers=1",
                        "-f", "h264", str(tmp)], check=True)
        finish(tmp, out, source)
    return out


def prepare_jpegs(source, res: str, fps: float, seconds: float) -> list:
    """The source as JPEG frames at res for the Heavy route (cached as one file of concatenated JPEGs)."""
    out = cached("mjpeg", source, res, fps, seconds, ".mjpeg")
    if not out.exists():
        tmp = out.with_suffix(".part")
        subprocess.run(["ffmpeg", "-v", "error", "-y", *source_args(source, res, fps, seconds), "-c:v", "mjpeg", "-q:v", "3",
                        "-f", "image2pipe", "-vcodec", "mjpeg", str(tmp)], check=True)
        finish(tmp, out, source)
    data = out.read_bytes()
    marks = []
    i = data.find(b"\xff\xd8\xff")
    while i != -1:
        marks.append(i)
        i = data.find(b"\xff\xd8\xff", i + 3)
    marks.append(len(data))
    return [data[a:b] for a, b in zip(marks, marks[1:])]


def speech_pcm(seconds: float = 12.0) -> bytes:
    """A speech-like 48 kHz mono s16le signal: a voiced pulse train with a moving pitch through three vowel formants,
    in syllables with pauses between, over a low hiss and a mains hum, so noise suppression has both to work on."""
    import array
    import math
    import random
    rng = random.Random(7)
    rate, n = AUDIO_RATE, int(seconds * AUDIO_RATE)
    vowels = [(730, 1090, 2440), (270, 2290, 3010), (300, 870, 2240), (530, 1840, 2480), (570, 840, 2410)]

    def resonator(freq, width):
        r = math.exp(-math.pi * width / rate)
        a1, a2 = 2 * r * math.cos(2 * math.pi * freq / rate), -r * r
        return a1, a2, 1 - r

    out, state = [], [[0.0, 0.0] for _ in range(3)]
    phase, t, syllable_end, pause_end, vowel, f0, hum = 0.0, 0, 0, 0, vowels[0], 120.0, 0.0
    coeffs = [resonator(f, 90 + f / 10) for f in vowel]
    for i in range(n):
        if i >= syllable_end and i >= pause_end:
            # A new syllable of 120-280 ms, a new vowel and pitch, then a gap of 30-250 ms
            length = rng.randint(int(0.12 * rate), int(0.28 * rate))
            syllable_end, pause_end = i + length, i + length + rng.randint(int(0.03 * rate), int(0.25 * rate))
            vowel, f0 = rng.choice(vowels), rng.uniform(95, 190)
            coeffs = [resonator(f, 90 + f / 10) for f in vowel]
        voiced = i < syllable_end
        env = 0.0
        if voiced:
            pos = (i - (syllable_end - length)) / length
            env = math.sin(math.pi * pos) ** 0.6
        phase += (f0 * (1 + 0.05 * math.sin(i / rate * 2 * math.pi * 5.5))) / rate
        if phase >= 1:
            phase -= 1
        # A glottal-ish pulse: a falling ramp, with a little breath noise
        excitation = ((1 - phase) ** 3 - 0.25 + rng.uniform(-0.08, 0.08)) * env
        v = 0.0
        for k, (a1, a2, gain) in enumerate(coeffs):
            y = gain * excitation + a1 * state[k][0] + a2 * state[k][1]
            state[k][1], state[k][0] = state[k][0], y
            v += y * (1.0, 0.7, 0.4)[k]
        hum += 2 * math.pi * 50 / rate
        sample = 0.9 * v + rng.uniform(-1, 1) * 0.012 + math.sin(hum) * 0.004
        out.append(sample)
    peak = max(abs(x) for x in out) or 1.0
    scale = 0.5 * 32767 / peak
    pcm = array.array("h", (max(-32768, min(32767, int(x * scale))) for x in out))
    if sys.byteorder == "big":
        pcm.byteswap()
    return pcm.tobytes()


def prepare_audio(source: str) -> bytes:
    """48 kHz mono s16le for /v1/audio: "speech" is the generated signal, anything else an audio or video file (cached)."""
    if source == "speech":
        out = CACHE / "audio-speech-v1.pcm"
        CACHE.mkdir(parents=True, exist_ok=True)
        if not out.exists():
            tmp = out.with_suffix(".part")
            tmp.write_bytes(speech_pcm())
            finish(tmp, out, source)
        return out.read_bytes()
    out = cached("audio", source, "-", 0, 0, ".pcm")
    if not out.exists():
        tmp = out.with_suffix(".part")
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(source), "-vn", "-ac", "1", "-ar", str(AUDIO_RATE), "-f", "s16le", str(tmp)], check=True)
        finish(tmp, out, source)
    return out.read_bytes()


class Recorder:
    """Every request a desktop sends, one JSON line each: seconds since the start, port, method, path, query, body
    and how it came (via "wifi" or "usb"). Opened for appending, so fake_adb.py can add its own lines in between."""

    def __init__(self, path: Path):
        path.write_text("", encoding="utf-8")
        self.path = path
        self.file = path.open("a", encoding="utf-8")
        self.start = time.monotonic()
        self.lock = threading.Lock()

    def __call__(self, port: int, method: str, target: str, body, via: str = "wifi"):
        parts = urlsplit(target)
        line = {"t": round(time.monotonic() - self.start, 3), "port": port, "method": method, "path": parts.path,
                "query": {k: v[0] if len(v) == 1 else v for k, v in parse_qs(parts.query).items()}, "body": body,
                "via": via}
        self.write(line)

    def mark(self, name: str):
        self.write({"t": round(time.monotonic() - self.start, 3), "mark": name})

    def write(self, line: dict):
        with self.lock:
            self.file.write(json.dumps(line, ensure_ascii=False) + "\n")
            self.file.flush()

    def close(self):
        with self.lock:
            self.file.close()


def make_cert(folder: Path) -> tuple:
    key, cert = folder / "key.pem", folder / "cert.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                    "-keyout", str(key), "-out", str(cert), "-days", "30", "-subj", "/CN=Telescope"],
                   check=True, capture_output=True)
    der = ssl.PEM_cert_to_DER_cert(cert.read_text())
    return str(cert), str(key), hashlib.sha256(der).hexdigest()


# A second lens, so a desktop has something to switch to: the first one's entry with these changes
ULTRA_WIDE = {"id": "3", "label": "Back ~13mm [phys]", "focalMm": 13, "current": False, "hasOis": False,
              "isoMax": 1600, "shutterMaxNs": 500000000, "supportsManualFocus": False, "minFocusDistance": 0.0,
              "supportsFlash": False, "supportsFocusPoint": False, "zoomRatioMax": 4.0, "lensZooms": [], "maxFps": 30}
# What Overdrive takes away from a lens while it runs
BY_HAND = ("supportsManualSensor", "supportsManualWB", "supportsManualFocus")


def pairing_proof(token: str, nonce: str, phone_id: str, cert_sha256: str) -> str:
    """What the phone's pairingProof() sends (rust/crates/link/src/pairing.rs checks it)."""
    message = f"telescope-pair-v4\n{nonce}\n{phone_id}\n{cert_sha256}".encode()
    return hmac.new(token.encode(), message, hashlib.sha256).hexdigest()


PRESENCE_PORT = 7483


def presence_packet(token: str, kind: str, sender: str, recipient: str, challenge: str, version: str, addresses: list) -> bytes:
    body = "\n".join(["TP1", kind, sender, recipient, challenge, version, ",".join(addresses)]).encode("ascii")
    key = hmac.new(token.encode(), b"telescope-presence-key-v1", hashlib.sha256).digest()
    return body + b"\n" + hmac.new(key, body, hashlib.sha256).hexdigest().encode("ascii")


def valid_presence_address(ip: str) -> bool:
    try:
        address = ipaddress.ip_address(ip)
        return not (address.is_loopback or address.is_multicast or address.is_unspecified or address.is_link_local)
    except ValueError:
        return False


def read_presence(token: str, raw: bytes):
    if len(raw) > 512:
        return None
    try:
        fields = raw.decode("ascii").split("\n")
        if len(fields) != 8 or fields[0] != "TP1" or fields[1] not in ("q", "a"):
            return None
        if any(re.fullmatch(r"[A-Za-z0-9_-]{1,64}", value) is None for value in fields[2:4]):
            return None
        if re.fullmatch(r"[0-9a-f]{32}", fields[4]) is None or re.fullmatch(r"[0-9a-f]{64}", fields[7]) is None:
            return None
        if len(fields[5]) > 64 or any(ord(c) < 32 or ord(c) > 126 for c in fields[5]):
            return None
        addresses = fields[6].split(",") if fields[6] else []
        if len(addresses) > 4 or any(not valid_presence_address(ip) for ip in addresses):
            return None
        expected = presence_packet(token, *fields[1:6], addresses)
        return fields if hmac.compare_digest(raw, expected) else None
    except (ValueError, UnicodeError):
        return None


class PresenceResponder:
    def __init__(self, phone, host: str, port: int = PRESENCE_PORT):
        self.phone = phone
        self.host = host
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind((host, port))
        self.socket.settimeout(0.1)
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def run(self):
        seen, last, pending = {}, {}, {}
        while not self.stopped.is_set():
            try:
                raw, source = self.socket.recvfrom(513)
            except socket.timeout:
                continue
            except OSError:
                break
            phone = self.phone
            if phone.down or phone.presence_blocked or phone.local_only:
                continue
            fields = read_presence(phone.token, raw)
            if fields is None or fields[3] != phone.id:
                continue
            _, kind, sender, _, challenge, version, addresses, _ = fields
            now = time.monotonic()
            if kind == "a":
                if pending.pop((sender, challenge, source), 0) > now:
                    phone.desktop_versions[sender] = version
                    phone.desktop_addresses[sender] = [source[0]] + ([ip for ip in addresses.split(",") if ip] if addresses else [])
                continue
            seen = {key: until for key, until in seen.items() if until > now}
            if (sender, challenge) in seen or now - last.get(sender, -1) < 0.25 or len(seen) >= 256:
                continue
            seen[(sender, challenge)] = now + 30
            last[sender] = now
            advertised = [] if self.host.startswith("127.") else [self.host]
            answer = presence_packet(phone.token, "a", phone.id, sender, challenge, phone.version, advertised)
            phone.record(PRESENCE_PORT, "UDP", "/presence", {"kind": kind, "sender": sender, "version": version})
            pending = {key: until for key, until in pending.items() if until > now}
            try:
                self.socket.sendto(answer, source)
                if not any(key[0] == sender for key in pending) and len(pending) < 64:
                    nonce = secrets.token_hex(16)
                    pending[(sender, nonce, source)] = now + 10
                    self.socket.sendto(presence_packet(phone.token, "q", phone.id, sender, nonce, phone.version, advertised), source)
            except OSError:
                pass

    def stop(self):
        self.stopped.set()
        self.socket.close()
        self.thread.join(timeout=1)


class Stills:
    """The phone's /v1/still requests: a photo waits out its timer, takes a moment a picture and ends at done. Only JPEG, a plain
    lens. Like the phone it takes one request at a time and keeps each until it's told to forget it."""
    PICTURE_S = 0.05
    STATUS_WAIT_S = 2.0
    FILE_WAIT_S = 5.0
    MAX_SHOTS = 60
    MAX_TIMER_S = 30

    def __init__(self, jpeg: bytes):
        self.jpeg, self.jobs, self.lock = jpeg, {}, threading.Lock()

    @staticmethod
    def refuse(code: str, text: str) -> dict:
        return {"ok": False, "error": text, "code": code}

    def check(self, params: dict):
        """The count of pictures asked for, or the refusal (the phone's own codes and words)."""
        fmt = str(params.get("format") or "")
        fmt = "" if fmt == "none" else fmt
        raw = str(params.get("raw")) == "1"
        if not fmt and not raw:
            return self.refuse("bad_option", "Ask for a format or RAW")
        if fmt in ("heic", "ultrahdr"):
            return self.refuse("unsupported", "This lens can't save " + ("HEIC" if fmt == "heic" else "Ultra HDR"))
        if fmt not in ("", "jpeg"):
            return self.refuse("bad_option", f"Unknown format '{fmt}'")
        if raw:
            return self.refuse("unsupported", "This lens can't save RAW")
        if str(params.get("max_res")) == "1":
            return self.refuse("unsupported", "This lens has no full resolution mode")
        extension = str(params.get("extension") or "")
        if extension not in ("", "none"):
            return self.refuse("unsupported", f"This lens has no '{extension}' mode")
        if any(str(params.get(k) or "").strip() for k in ("exposure_ns", "iso", "bracket_ev")):
            return self.refuse("unsupported", "This lens has no manual exposure")
        if any(str(params.get(k) or "").strip() for k in ("focus_steps", "focus_diopters")):
            return self.refuse("unsupported", "This lens has no manual focus")
        try:
            count = int(params.get("count", 1))
        except (TypeError, ValueError):
            count = 1
        if count < 1:
            return self.refuse("bad_option", "Take at least one picture")
        if count > self.MAX_SHOTS:
            return self.refuse("bad_option", f"At most {self.MAX_SHOTS} pictures at once")
        if str(params.get("distortion")) in ("0", "1"):
            return self.refuse("unsupported", "This lens can't switch distortion correction")
        return count

    def take(self, params: dict) -> dict:
        shots = self.check(params)
        if isinstance(shots, dict):
            return shots
        try:
            timer = min(max(int(params.get("timer_s") or 0), 0), self.MAX_TIMER_S)
        except ValueError:
            timer = 0
        with self.lock:
            id = str(params.get("id") or "")
            if id in self.jobs:
                return {"ok": True, "id": id}
            if any(self.state(job, time.monotonic())[0] != "done" for job in self.jobs.values()):
                return self.refuse("busy", "The phone is already taking a photo")
            job = {"id": id if re.fullmatch("[0-9a-f]{16}", id) else secrets.token_hex(8), "shots": shots, "at": time.monotonic(), "timer": timer,
                   "stamp": time.strftime("%Y%m%d_%H%M%S")}
            self.jobs[job["id"]] = job
            return {"ok": True, "id": job["id"]}

    def state(self, job: dict, now: float) -> tuple:
        """The request's state and how many pictures are in by now."""
        shooting = now - job["at"] - job["timer"]
        if shooting < 0:
            return "waiting", 0
        taken = min(job["shots"], int(shooting / self.PICTURE_S))
        return ("done" if taken >= job["shots"] else "capturing"), taken

    def name(self, job: dict, n: int) -> str:
        return f"IMG_{job['stamp']}_{n + 1:02d}.jpg"

    def waiting(self) -> dict:
        """Every photo that hasn't been fetched and forgotten."""
        with self.lock:
            return {"photos": [{"id": id} for id in self.jobs]}

    def rev(self, id: str):
        """A number that goes up with every step of the request, None for one the phone doesn't have."""
        with self.lock:
            job = self.jobs.get(id)
            state, taken = self.state(job, time.monotonic()) if job else ("", 0)
            return (state != "waiting") + taken if job else None

    def wait(self, seconds: float, ready):
        until = time.monotonic() + seconds
        while not ready() and time.monotonic() < until:
            time.sleep(0.005)

    def status(self, id: str, rev=None):
        if rev is not None:
            self.wait(self.STATUS_WAIT_S, lambda: self.rev(id) != rev)
        rev = self.rev(id)
        with self.lock:
            job = self.jobs.get(id)
            if job is None:
                return None
            now = time.monotonic()
            state, taken = self.state(job, now)
            return {"id": id, "rev": rev, "state": state, "shots": job["shots"], "taken": taken, "paused": False,
                    "files": [{"name": self.name(job, n), "size": len(self.jpeg), "type": "image/jpeg"} for n in range(taken)],
                    **({"countdown_ms": int((job["at"] + job["timer"] - now) * 1000) + 1} if state == "waiting" else {})}

    def coming(self, id: str, n: int) -> bool:
        with self.lock:
            job = self.jobs.get(id)
            return job is not None and self.state(job, time.monotonic())[1] <= n < job["shots"]

    def file(self, id: str, n: int, wait=False):
        """The picture and its name, None for a request or file the phone doesn't have (yet, after waiting for it a moment)."""
        if wait:
            self.wait(self.FILE_WAIT_S, lambda: not self.coming(id, n))
        with self.lock:
            job = self.jobs.get(id)
            if job is None or not 0 <= n < self.state(job, time.monotonic())[1]:
                return None
            return self.jpeg, self.name(job, n)

    def forget(self, id: str):
        with self.lock:
            self.jobs.pop(id, None)


GROUPS = ("exposure", "wb", "focus", "zoom", "lens")
GROUP_OF = {"ae_lock": "exposure", "awb_lock": "wb", "af_lock": "focus", "auto": "exposure", "iso": "exposure", "shutter": "exposure", "exposure": "exposure", "ae_comp": "exposure",
            "meter_point": "exposure", "focus_mode": "focus", "focus_distance": "focus", "focus_point": "focus",
            "wb_auto": "wb", "wb_kelvin": "wb", "wb_hold": "wb", "zoom": "zoom", "camera": "lens"}
CHANGES_WAIT = 20.0
MEASURE_AFTER = 0.5


class Phone:
    def __init__(self, units: list, fps: float, token: str, version: str, record=None, phone_id=PHONE_ID, name=PHONE_NAME,
                 audio=None, jpegs=None):
        self.units, self.fps, self.token, self.version = units, fps, token, version
        self.id, self.name = phone_id, name
        self.audio = audio  # 48 kHz mono s16le served on /v1/audio; None leaves it out
        self.jpegs = jpegs  # JPEG frames served on /v1/video (Heavy); None leaves it out
        self.record = record or (lambda *_args, **_kw: None)
        self.stills = Stills(STILL_JPEG.read_bytes())
        self.streaming = False
        self.presence_blocked = False
        self.local_only = False
        self.desktop_versions = {}
        self.desktop_version = None
        self.desktop_candidates = []
        self.desktop_addresses = {}
        self.down_until = 0.0  # off the network until then: every connection is cut without an answer
        self.plugged = False
        self.pin = ""
        self.adb_state = None  # where fake_adb.py reads what's plugged in and which ports forward where
        self.usb_ports = {}
        # Per control group: a revision that rises with every change and who made it (the phone's own screen or the computer);
        # /v1/changes holds until a revision differs from what the desktop asked with
        self.revs = {g: 0 for g in GROUPS}
        self.origin = {g: "computer" for g in GROUPS}
        self.changed = threading.Condition()
        self.measured = True  # false right after a lens switch, until a frame is measured: wb_hold has nothing to freeze
        # The protocol's own full example (docs/state.json), streaming H.264 at 1080p30
        self.state = json.loads((Path(__file__).resolve().parents[2] / "docs" / "state.json").read_text())
        # Fields that report trouble (a failed codec, heat, a taken camera, notes) stay out, as on a phone with none
        for key in [k for k in self.state if k.startswith(("codec_error", "camera_error", "camera_gone", "mic_silenced", "heat_", "notes", "dynamic_fps", "overdrive"))]:
            del self.state[key]
        for key in ("codec_unsupported", "camera_off", "low_light"):
            self.state[key] = False
        self.state.update({"auto": True, "wb_manual": False, "iso": None, "shutter_ns": None, "focus_mode": "continuous",
                           "jpeg_quality": 85, "battery_temp_c": 31.0, "charging": True})
        self.state.update({"codec": "h264", "codecs": ["mjpeg", "h264"], "stream_width": 1920, "stream_height": 1080,
                           "phone_fps": int(fps), "camera_fps": float(fps), "bitrate": 8000000})
        self.state["cameras"] = self.state["cameras"] + [{**self.state["cameras"][0], **ULTRA_WIDE}]
        self.state.update({"wb_mode": "auto", "wb_kelvin": None, "wb_tint": None, "zoom_ratio": 1.0, "zoom_crop": 1.0, "zoom_x": 0.5,
                           "zoom_y": 0.5,
                           "ae_lock": False, "awb_lock": False, "af_lock": False})
        # How the phone is held (0, 90, 180 or 270); hold() turns it, and lying flat just keeps the last value
        self.state["orientation"] = 0
        # Photos are plain JPEGs at the size of the picture in fake_phone_still.jpg
        for cam in self.state["cameras"]:
            cam["stills"] = {"formats": ["jpeg"], "width": 160, "height": 120, "burstMax": Stills.MAX_SHOTS}
        for cam in self.state["cameras"]:
            cam.pop("overdrive", None)
        self.overdrive = None  # "works" or why it fails once offer_overdrive() was called
        self.kept = {}  # what was set by hand, while Overdrive runs
        if jpegs:
            self.state.update({"codec": "mjpeg"})

    def offer_overdrive(self, how: str = "works"):
        """The first lens gets a slow motion mode and stops at 30 fps without it."""
        self.overdrive = how
        self.state["cameras"][0].update({"maxFps": 30, "overdrive": [{"width": 1280, "height": 720, "rates": [60, 120]}]})
        self.state.update({"overdrive": False, "overdrive_active": False})

    def settle_overdrive(self):
        """Overdrive runs for a rate the lens hasn't got otherwise, and the lens then has nothing to set by hand."""
        if not self.overdrive:
            return
        lens = self.state["cameras"][0]
        wanted = (self.state["overdrive"] and "overdrive_error_code" not in self.state and lens["current"] and self.state["phone_fps"] > 30
                  and (self.state["stream_width"], self.state["stream_height"]) == (1280, 720))
        if wanted and self.overdrive != "works":
            self.state["overdrive_error_code"] = self.overdrive
            wanted = False
        if wanted == self.state["overdrive_active"]:
            return
        self.state["overdrive_active"] = wanted
        if wanted:
            self.kept = {k: self.state[k] for k in ("auto", "wb_manual", "wb_mode", "wb_kelvin", "wb_tint", "focus_mode")}
            self.state.update({"auto": True, "wb_manual": False, "wb_mode": "auto", "wb_kelvin": None, "wb_tint": None, "focus_mode": "continuous"})
        else:
            self.state.update(self.kept)
        for key in BY_HAND:
            lens[key] = not wanted
        for group in ("exposure", "wb", "focus"):
            self.touch(group, "phone")

    def rate(self) -> float:
        """Frames a second to send: the clip's own, or what Overdrive runs at."""
        return self.state["phone_fps"] if self.state.get("overdrive_active") else self.fps

    @property
    def down(self) -> bool:
        return time.monotonic() < self.down_until

    def drop(self, seconds: float = None):
        """Off the network for seconds (until back() without), as when Wi-Fi drops: open streams end and nothing
        answers meanwhile."""
        self.down_until = float("inf") if seconds is None else time.monotonic() + seconds

    def back(self):
        self.down_until = 0.0

    def switch_lens(self, lens_id: str):
        for cam in self.state["cameras"]:
            cam["current"] = cam["id"] == lens_id
        # Camera2's locks end with the lens they were held on
        self.state.update({"ae_lock": False, "awb_lock": False, "af_lock": False})
        # The new lens has no measured white balance for a moment
        self.measured = False
        timer = threading.Timer(MEASURE_AFTER, setattr, (self, "measured", True))
        timer.daemon = True
        timer.start()

    def snapshot(self) -> dict:
        """What /v1/state answers: the settings, with the groups' revisions and origins."""
        with self.changed:
            return {**self.state, "revs": dict(self.revs), "origin": dict(self.origin)}

    def touch(self, group: str, origin: str):
        """A group changed: its revision rises and /v1/changes answers."""
        with self.changed:
            self.revs[group] += 1
            self.origin[group] = origin
            self.changed.notify_all()

    def by_hand(self, **changes):
        """The phone's person set something on the phone's screen: its group moves with origin "phone"."""
        for key, value in changes.items():
            if key == "camera":
                self.switch_lens(str(value))
            elif key == "wb_kelvin":
                self.state.update({"wb_manual": True, "wb_mode": "kelvin", "wb_kelvin": value[0], "wb_tint": value[1]})
            elif key == "zoom":
                self.state.update({"zoom_ratio": value[0], "zoom_crop": value[1], "zoom_x": value[2], "zoom_y": value[3]})
            elif key == "exposure":
                self.state.update({"auto": False, "iso": value[0], "shutter_ns": value[1]})
            else:
                self.state[key] = value
            self.touch(GROUP_OF.get(key, "exposure"), "phone")

    def hold(self, degrees: int):
        """The phone is held another way: /v1/changes answers a poll that asked with the old way."""
        with self.changed:
            self.state["orientation"] = degrees
            self.changed.notify_all()

    def changes(self, revs: list, orientation: int = None) -> dict:
        """GET /v1/changes: answers at once when a revision or the way it's held differs from the asker's, else holds up to 20 s."""
        deadline = time.monotonic() + CHANGES_WAIT
        with self.changed:
            while True:
                now = [self.revs[g] for g in GROUPS]
                if now != revs or self.down or (orientation is not None and orientation != self.state["orientation"]):
                    break
                left = deadline - time.monotonic()
                if left <= 0:
                    break
                self.changed.wait(min(left, 0.25))
            return {"revs": dict(self.revs), "origin": dict(self.origin), "orientation": self.state["orientation"]}

    def control(self, body: dict) -> dict:
        """POST /v1/control: the computer is above the phone, so nothing is refused for a group's sake; last change wins."""
        action, value = body.get("action"), body.get("value")
        group = GROUP_OF.get(action)
        if action in ("ois", "torch", "black_level_lock"):
            self.state[action] = str(value) == "1"
        elif action in ("nr_mode", "edge_mode", "ae_comp", "focus_mode"):
            self.state[action] = value
        elif action == "camera":
            self.switch_lens(str(body.get("id")))
        elif action in ("ae_lock", "awb_lock", "af_lock"):
            self.state[action] = str(value) == "1"
        elif action == "auto":
            self.state["auto"] = True
        elif action == "exposure":
            self.state.update({"auto": False, "iso": body.get("iso"), "shutter_ns": body.get("shutter")})
        elif action in ("iso", "shutter"):
            self.state["auto"] = False
            self.state["iso" if action == "iso" else "shutter_ns"] = value
        elif action == "wb_auto":
            self.state.update({"wb_manual": False, "wb_mode": "auto", "wb_kelvin": None, "wb_tint": None})
        elif action == "wb_kelvin":
            self.state.update({"wb_manual": True, "wb_mode": "kelvin", "wb_kelvin": body.get("kelvin"), "wb_tint": body.get("tint")})
        elif action == "wb_hold":
            if not self.measured:
                return {"ok": False, "error": "no_measurement"}
            self.state.update({"wb_manual": True, "wb_mode": "hold", "wb_kelvin": None, "wb_tint": None})
        elif action == "zoom":
            self.state.update({"zoom_ratio": body.get("ratio"), "zoom_crop": body.get("crop"), "zoom_x": body.get("x"), "zoom_y": body.get("y")})
        elif self.overdrive and action in ("overdrive", "fps_target", "resolution"):
            if action == "overdrive":
                self.state["overdrive"] = str(value) == "1"
                if not self.state["overdrive"]:
                    self.state.pop("overdrive_error_code", None)
            fps = value if action == "fps_target" else body.get("fps")
            if fps:
                self.state["phone_fps"] = int(fps)
            if body.get("width") and body.get("height"):
                self.state.update({"stream_width": int(body["width"]), "stream_height": int(body["height"])})
        self.settle_overdrive()
        if group:
            self.touch(group, "computer")
        return {"ok": True}

    def plug(self, plugged: bool = True):
        """Plugged in over USB (fake_adb.py lists it and forwards to it) or pulled out (USB streams end)."""
        self.plugged = plugged
        self.write_adb_state()

    def write_adb_state(self):
        if self.adb_state is None:
            return
        record = getattr(self.record, "path", None)
        state = {"devices": [["FAKE0001", "device", self.name]] if self.plugged else [],
                 "ports": {str(k): v for k, v in self.usb_ports.items()},
                 "record": str(record) if record else None, "start": getattr(self.record, "start", time.monotonic())}
        tmp = self.adb_state.with_suffix(".tmp")
        tmp.write_text(json.dumps(state), encoding="utf-8")
        os.replace(tmp, self.adb_state)

    def gone(self, via: str) -> bool:
        return self.down or (via == "usb" and not self.plugged)

    def pair(self, offer: dict, host: str) -> int:
        """Answers a desktop's QR offer the way the phone does after scanning it: POST /pair/{nonce} from host with
        a proof of the token. Takes the token on success and returns the desktop's HTTP status."""
        nonce, token = offer["nonce"], offer["token"]
        body = {"name": self.name, "phone_id": self.id, "cert_sha256": self.pin,
                "proof": pairing_proof(token, nonce, self.id, self.pin), "ips": [host]}
        raw = json.dumps(body).encode()
        conn = http.client.HTTPConnection("127.0.0.1", int(offer.get("pairing_port", offer["port"])), timeout=10, source_address=(host, 0))
        try:
            conn.request("POST", f"/pair/{nonce}", raw, {"Content-Type": "application/json"})
            status = conn.getresponse().status
        finally:
            conn.close()
        if status == 200:
            self.token = token
        # What's compared: the offer's fields and version, and the desktop's answer (the nonce and token change)
        self.record(7479, "PAIR", "/pair", {"status": status, "version": offer.get("version"),
                                            "offer": sorted(offer)}, via="wifi")
        return status


def handler_for(phone: Phone, port: int = None, via: str = "wifi"):
    """Serves the phone's port (the server's own unless given, as for a USB forward) and records it as come via."""
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_args):
            pass

        def _port(self) -> int:
            return port or self.server.server_address[1]

        def _gone(self) -> bool:
            """Off the network or unplugged: cut the connection without an answer."""
            if not phone.gone(via):
                return False
            self.close_connection = True
            with contextlib.suppress(OSError):
                self.connection.shutdown(socket.SHUT_RDWR)
            return True

        def _json(self, body, status=200):
            raw = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(raw)
            self.close_connection = True

        def _authorized(self) -> bool:
            if self.headers.get("Authorization") == f"Bearer {phone.token}":
                phone.desktop_version = self.headers.get("X-Telescope-Version", "")
                addresses = self.headers.get("X-Telescope-Addresses", "").split(",")[:8]
                phone.desktop_candidates = [ip for ip in addresses if ip and valid_presence_address(ip)]
                return True
            self._json({"error": "Unauthorized"}, 401)
            return False

        def _body(self) -> dict:
            length = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(length)
            try:
                body = json.loads(raw or b"{}")
            except ValueError:
                body = raw.decode("utf-8", "replace")
            phone.record(self._port(), "POST", self.path, body, via=via)
            return body if isinstance(body, dict) else {}

        def do_GET(self):
            path = self.path.split("?")[0]
            phone.record(self._port(), "GET", self.path, None, via=via)
            if self._gone():
                return
            if path == "/v1/hello":
                return self._json({"protocol": SESSION_PROTOCOL, "phoneId": phone.id, "phoneName": phone.name,
                                   "appVersion": phone.version, "build": 1})
            if not self._authorized():
                return
            if path == "/v1/ping":
                return self._json({"protocol": SESSION_PROTOCOL, "streaming": phone.streaming, "busy": False,
                                   "localOnly": phone.local_only, "phoneId": phone.id, "phoneName": phone.name,
                                   "clock_boot_ns": time.clock_gettime_ns(time.CLOCK_BOOTTIME), "clock_mono_ns": time.monotonic_ns()})
            if path == "/v1/state" and phone.streaming:
                return self._json(phone.snapshot())
            if path == "/v1/changes" and phone.streaming:
                query = parse_qs(urlsplit(self.path).query)
                try:
                    revs = [int(n) for n in query.get("revs", [""])[0].split(",")]
                except ValueError:
                    revs = []
                try:
                    held = int(query["orientation"][0])
                except (KeyError, ValueError):
                    held = None
                return self._json(phone.changes(revs, held))
            if path in ("/v1/still", "/v1/still/file") and self._port() == self.server.stream_port:
                return self._still(path, parse_qs(urlsplit(self.path).query))
            if path == "/v1/video.h264" and phone.streaming:
                return self._video()
            if path == "/v1/video" and phone.streaming and phone.jpegs:
                return self._mjpeg()
            if path == "/v1/audio.udp":
                return self._json({"error": "UDP needs Wi-Fi"}, 409)  # like a phone over USB: the desktop takes /v1/audio
            if path == "/v1/audio":
                if phone.audio is None:
                    return self._json({"error": "No microphone", "code": "mic_none"}, 404)
                if not phone.streaming:
                    return self._json({"error": "Not streaming", "code": "mic_not_streaming"}, 409)
                return self._audio()
            self._json({"error": "Not Found"}, 404)

        def do_POST(self):
            path = self.path.split("?")[0]
            body = self._body()
            if self._gone() or not self._authorized():
                return
            if path == "/v1/session" and body.get("action") == "start" and self.headers.get("X-Telescope-Protocol") != str(SESSION_PROTOCOL):
                return self._json({"error": "Upgrade Required"}, 426)
            if path == "/v1/session":
                phone.streaming = body.get("action") == "start"
                if phone.streaming and phone.overdrive:
                    phone.control({**body, "action": "overdrive", "value": body.get("overdrive", "0")})
                return self._json({"ok": True})
            if path == "/v1/still" and self._port() == self.server.stream_port:
                return self._json(self._take(body))
            if path == "/v1/control":
                return self._json(phone.control(body))
            if path == "/v1/unpair":
                return self._json({"ok": True})
            self._json({"error": "Not Found"}, 404)

        def _take(self, body: dict) -> dict:
            """POST /v1/still: a photo asked for, or forgotten."""
            action = body.get("action", "take")
            if action == "forget":
                phone.stills.forget(str(body.get("id")))
                return {"ok": True}
            if action != "take":
                return phone.stills.refuse("bad_option", f"unknown action '{action}'")
            if not phone.streaming or phone.state["camera_off"] or phone.state.get("camera_gone"):
                return phone.stills.refuse("camera_off", "The camera isn't running")
            return phone.stills.take(body)

        def _still(self, path: str, query: dict):
            """GET /v1/still?id=&rev= (how a photo is getting on, all that are left without an id) and /v1/still/file?id=&n=&wait= (a picture)."""
            id = (query.get("id") or [None])[0]
            if path == "/v1/still":
                if not id:
                    return self._json(phone.stills.waiting())
                rev = (query.get("rev") or [""])[0]
                status = phone.stills.status(id, int(rev) if rev.isdigit() else None)
                return self._json(status) if status else self._json({"error": "Not Found"}, 404)
            try:
                found = phone.stills.file(id, int((query.get("n") or [""])[0]), query.get("wait") == ["1"]) if id else None
            except ValueError:
                found = None
            if found is None:
                return self._json({"error": "Not Found"}, 404)
            self.send_response(200)
            self.send_header("Content-Type", "image/jpeg")
            self.send_header("Content-Length", str(len(found[0])))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(found[0])
            self.close_connection = True

        def _video(self):
            self.send_response(200)
            self.send_header("Content-Type", "video/h264")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            # Start at a keyframe (the first unit carries SPS/PPS), then keep the clip's rate, looping it
            due, n = time.monotonic(), 0
            try:
                while phone.streaming and not phone.gone(via):
                    zoom = tuple(float(phone.state[key]) for key in ("zoom_ratio", "zoom_crop", "zoom_x", "zoom_y"))
                    self.wfile.write(marked(phone.units[n % len(phone.units)], time.clock_gettime_ns(time.CLOCK_BOOTTIME), zoom))
                    self.wfile.flush()
                    n += 1
                    due += 1.0 / phone.rate()
                    wait = due - time.monotonic()
                    if wait > 0:
                        time.sleep(wait)
            except OSError:
                pass

        def _mjpeg(self):
            self.send_response(200)
            self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=--frame")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            period, start, n = 1.0 / phone.fps, time.monotonic(), 0
            try:
                while phone.streaming and not phone.gone(via):
                    jpeg = phone.jpegs[n % len(phone.jpegs)]
                    self.wfile.write(b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: " + str(len(jpeg)).encode() + b"\r\n\r\n" + jpeg + b"\r\n")
                    self.wfile.flush()
                    n += 1
                    wait = start + n * period - time.monotonic()
                    if wait > 0:
                        time.sleep(wait)
            except OSError:
                pass

        def _audio(self):
            self.send_response(200)
            self.send_header("Content-Type", "application/x-telescope-audio")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            # Real time, in numbered chunks of 10 ms, looping the signal
            chunk = AUDIO_RATE * 2 * AUDIO_CHUNK_MS // 1000
            data, start, n = phone.audio, time.monotonic(), 0
            try:
                while phone.streaming and not phone.gone(via):
                    at = (n * chunk) % len(data)
                    piece = data[at:at + chunk]
                    if len(piece) < chunk:
                        piece += data[:chunk - len(piece)]
                    self.wfile.write(struct.pack(">I", n) + piece)
                    self.wfile.flush()
                    n += 1
                    wait = start + n * AUDIO_CHUNK_MS / 1000 - time.monotonic()
                    if wait > 0:
                        time.sleep(wait)
            except OSError:
                pass

    return Handler


def serve(clip, host="127.0.0.2", fps=30.0, token="", record=None, adb_state=None, phone_id=PHONE_ID, name=PHONE_NAME,
          audio=None, jpegs=None, size=None, presence=True, presence_blocked=False, ports=(7480, 8080)) -> tuple:
    """Starts the phone's two ports on threads; returns the phone, its entry for a desktop's config, and a stop().
    With adb_state (a file for fake_adb.py) the two ports also listen on 127.0.0.1 for USB forwards. phone_id and name tell
    phones apart (give each its own host too); audio (PCM bytes) adds /v1/audio, jpegs (frames) adds the Heavy /v1/video and
    size is (width, height) of the stream when it isn't 1080p. ports are the session and the stream port."""
    # Everything in it is read right away, so a phone that's killed leaves nothing either
    with tempfile.TemporaryDirectory(prefix="fake-phone-") as folder:
        if clip is None:
            clip = Path(folder) / "clip.h264"
            make_clip(clip, fps)
        units = access_units(Path(clip).read_bytes())
        cert, key, pin = make_cert(Path(folder))
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        ctx.load_cert_chain(cert, key)
    version = (Path(__file__).resolve().parents[2] / "VERSION").read_text().strip()
    phone = Phone(units, fps, token or secrets.token_urlsafe(32), version, record, phone_id, name, audio, jpegs)
    phone.presence_blocked = presence_blocked
    if size:
        phone.state.update({"stream_width": size[0], "stream_height": size[1]})
    phone.pin = pin
    servers = []
    listens = [(host, port, port, "wifi") for port in ports]
    if adb_state is not None:
        listens += [("127.0.0.1", 0, port, "usb") for port in ports]
    for address, bind, port, via in listens:
        server = ThreadingHTTPServer((address, bind), handler_for(phone, port, via))
        server.daemon_threads = True
        server.stream_port = ports[1]
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        servers.append(server)
        if via == "usb":
            phone.usb_ports[port] = server.server_address[1]
    if adb_state is not None:
        phone.adb_state = Path(adb_state)
        phone.write_adb_state()

    responder = PresenceResponder(phone, host) if presence else None

    def stop():
        if responder:
            responder.stop()
        phone.streaming = False
        for server in servers:
            server.shutdown()
            server.server_close()
    entry = {"id": phone_id, "name": name, "token": phone.token, "ips": [host], "active_ip": host,
             "cert_sha256": pin}
    return phone, entry, stop


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("clip", nargs="?")
    parser.add_argument("--host", default="127.0.0.2", help="the first phone's address; more phones take the next ones")
    parser.add_argument("--fps", type=float, default=30)
    parser.add_argument("--token", default="")
    parser.add_argument("--record", type=Path, help="write every request here, one JSON line each")
    parser.add_argument("--video-file", type=Path, help="any video, scaled and cropped to --res, looped (instead of CLIP)")
    parser.add_argument("--res", choices=sorted(SIZES), help="1080 or 4k for --video-file, --heavy or a test pattern")
    parser.add_argument("--clip-seconds", type=float, default=10, help="how much of --video-file to loop")
    parser.add_argument("--heavy", action="store_true", help="send MJPEG on /v1/video, as Heavy does")
    parser.add_argument("--jpegs", type=Path, help="with --heavy: a folder of .jpg frames to loop instead of encoding a video")
    parser.add_argument("--audio", metavar="speech|FILE", help="serve /v1/audio: a generated speech-like signal, or this file")
    parser.add_argument("--phones", type=int, default=1, help="how many phones to start (127.0.0.2, 127.0.0.3, ...)")
    parser.add_argument("--overdrive", choices=["works", "refused", "stopped", "slow", "preview"], help="give the first lens Overdrive, and how it goes")
    parser.add_argument("--name", default=PHONE_NAME)
    parser.add_argument("--session-port", type=int, default=7480)
    parser.add_argument("--stream-port", type=int, default=8080)
    parser.add_argument("--no-presence", action="store_true", help="leave the UDP presence port alone, for another phone on the same address")
    parser.add_argument("--block-presence", action="store_true", help="discard UDP presence packets")
    args = parser.parse_args()
    res = args.res or ("1080" if args.video_file or (args.heavy and not args.jpegs) else None)
    source = args.video_file
    clip = args.clip
    if (source or (res and not clip)) and not (args.heavy and args.jpegs):
        clip = prepare_clip(source, res, args.fps, args.clip_seconds)
    jpegs = None
    if args.heavy and args.jpegs:
        jpegs = [f.read_bytes() for f in sorted(args.jpegs.glob("*.jpg"))]
    elif args.heavy:
        jpegs = prepare_jpegs(source, res, args.fps, args.clip_seconds)
    audio = prepare_audio(args.audio) if args.audio else None
    recorder = Recorder(args.record) if args.record else None
    base, last = args.host.rsplit(".", 1)
    hosts = []
    phone = None
    for n in range(args.phones):
        host = args.host if n == 0 else f"{base}.{int(last) + n}"
        phone_id = PHONE_ID[:-3] + f"{n + 1:03d}"
        name = args.name if n == 0 else f"{args.name} {n + 1}"
        phone, entry, _stop = serve(clip, host, args.fps, args.token if n == 0 else "", recorder, None, phone_id, name, audio, jpegs,
                                    SIZES[res] if res else None, not args.no_presence, args.block_presence,
                                    (args.session_port, args.stream_port))
        if args.overdrive:
            phone.offer_overdrive(args.overdrive)
        print(json.dumps(entry), flush=True)
        hosts.append(host)
    extras = (" heavy" if jpegs else "") + (" audio" if audio else "")
    # A reader that took the entry line and left is no reason to stop serving
    with contextlib.suppress(BrokenPipeError):
        print(f"{len(phone.units)} frames at {args.fps:g} fps{extras} on {', '.join(f'{h}:{args.session_port}/:{args.stream_port}' for h in hosts)}", flush=True)
    threading.Event().wait()


if __name__ == "__main__":
    main()
