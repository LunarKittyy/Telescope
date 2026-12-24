#!/usr/bin/env python3
"""The phone app's own sending code for the smoothness benchmark. This encodes the picture sender.py draws, hands each frame to the app's
MjpegServer (BenchPhone.kt, run as plain Java) and does to the encoder what the app asks for: a keyframe, another bitrate.

Every frame is logged as `frame <number> <capture ns> <bytes> <keyframe> <out ns> <PSNR dB> <luma sum>`: how close the encoded picture is to
the drawn one, and the sum smoothness_probe.rs gives when the picture arrived undamaged."""

import argparse
import os
import signal
import struct
import subprocess
import threading
import time
from fractions import Fraction
from pathlib import Path

import av
import numpy as np

from sender import AUD, BLOCK, Picture, make_cert, now_ns, sei


TOP_BPS = 10_000_000


class Person(Picture):
    """The panning picture with something in the middle that keeps changing shape, as a person does: a pan alone looks as good at a tenth of the bitrate."""

    ROWS, COLS, CELL, FRAMES, EVERY, SWING = slice(208, 720), slice(320, 960), 8, 90, 6, 28

    def __init__(self, width: int, height: int, seed: int):
        super().__init__(width, height, seed)
        rng = np.random.default_rng(seed + 1)
        shape = (self.ROWS.stop - self.ROWS.start) // self.CELL, (self.COLS.stop - self.COLS.start) // self.CELL
        steps = rng.uniform(-self.SWING, self.SWING, (self.FRAMES // self.EVERY, *shape))
        self.moving = []
        for i in range(self.FRAMES):
            a, part = divmod(i / self.EVERY, 1)
            field = steps[int(a)] * (1 - part) + steps[(int(a) + 1) % len(steps)] * part
            self.moving.append(np.kron(field, np.ones((self.CELL, self.CELL))).astype(np.int8))

    def frame(self, number: int) -> np.ndarray:
        drawn = super().frame(number)
        part = drawn[self.ROWS, self.COLS]
        part[:] = np.clip(part.astype(np.int16) + self.moving[number % self.FRAMES], 16, 235).astype(np.uint8)
        return drawn


class App:
    """BenchPhone in a Java process: frames go in, what it wants of the encoder comes out."""

    def __init__(self, args, keystore: Path):
        width, height = args.size.split("x")
        self.bitrate, self.key_wanted, self.ready = 0, True, threading.Event()
        self.log = args.log.with_name("bitrate.log").open("w", buffering=1)
        self.java = subprocess.Popen(["java", "-Xmx160m", "-XX:+UseSerialGC", "-XX:TieredStopAtLevel=1", "-cp", args.classes, "com.telescope.BenchPhone",
                                      str(args.port), args.token, str(keystore), width, height, str(int(args.fps)), str(args.bitrate_control)],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        for line in self.java.stdout:
            word, *value = line.decode().split()
            if word == "key":
                self.key_wanted = True
            elif word == "bitrate":
                self.bitrate = int(value[0])
            elif word == "ready":
                self.ready.set()
            self.log.write(f"{now_ns()} {line.decode()}")
        os._exit(1)

    def send(self, packet: bytes, key: bool):
        self.java.stdin.write(struct.pack(">IB", len(packet), key) + packet)
        self.java.stdin.flush()


def encode_loop(args, app: App, log):
    width, height = map(int, args.size.split("x"))
    picture = Person(width, height, args.seed)
    ctx = av.CodecContext.create("libx264", "w")
    ctx.width, ctx.height, ctx.pix_fmt = width, height, "yuv420p"
    ctx.time_base, ctx.framerate, ctx.bit_rate = Fraction(1, 90000), Fraction(args.fps), TOP_BPS
    # Opened at the top bitrate with a cap just as high: only then does x264 take a new bitrate mid-stream, in about a second, and none above the cap
    ctx.options = {"preset": "veryfast", "tune": "zerolatency", "forced-idr": "1", "maxrate": str(TOP_BPS), "bufsize": "1800000",
                   "x264-params": f"keyint={int(args.fps * args.key_s)}:min-keyint=1:scenecut=0:repeat-headers=1:bframes=0:threads=2"}
    seen = av.CodecContext.create("h264", "r")
    number, at = 0, now_ns()
    while True:
        at += int(1e9 / args.fps)
        if at > now_ns():
            time.sleep((at - now_ns()) / 1e9)
        drawn = picture.frame(number)
        frame = av.VideoFrame.from_ndarray(drawn, format="yuv420p")
        frame.pts = number * 3000
        if number > 0 and ctx.bit_rate != min(app.bitrate, TOP_BPS):  # the first frame opens the encoder, at the top
            ctx.bit_rate = min(app.bitrate, TOP_BPS)
        if app.key_wanted:
            app.key_wanted = False
            frame.pict_type = av.video.frame.PictureType.I
        packets = ctx.encode(frame)
        data, key = b"".join(bytes(p) for p in packets), any(p.is_keyframe for p in packets)
        app.send(sei(at) + data + AUD, key)
        out = now_ns()
        for shown in seen.decode(av.Packet(data + AUD)):
            luma = shown.to_ndarray()[:height]
            error = np.mean((luma[BLOCK::4].astype(np.float32) - drawn[BLOCK:height:4]) ** 2)
            log.write(f"frame {number} {at} {len(data)} {int(key)} {out} {10 * np.log10(255 ** 2 / max(error, 1e-3)):.2f} "
                      f"{int(luma[BLOCK:6 * BLOCK:16].reshape(10, -1, 64)[:, :, :8].sum(dtype=np.int64))}\n")
        number += 1
        if now_ns() > at + 1e9 / args.fps:  # behind by more than a frame: a camera goes on with the next one
            at = now_ns()


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--port", type=int, default=8080)
    p.add_argument("--token", default="bench-token")
    p.add_argument("--folder", type=Path, required=True, help="where the certificate and its pin go")
    p.add_argument("--log", type=Path, required=True)
    p.add_argument("--seconds", type=float, default=60)
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--fps", type=float, default=30)
    p.add_argument("--size", default="1280x720")
    p.add_argument("--key-s", type=float, default=10, help="a keyframe at least this often, as H264Encoder asks for")
    p.add_argument("--classes", required=True, help="the Java classpath with the app's classes and BenchPhone")
    p.add_argument("--bitrate-control", type=int, default=0, help="the bitrate control's value: 0 is Auto, -1 Dynamic")
    args, _ = p.parse_known_args()  # linkemu.py gives sender.py's options too
    args.folder.mkdir(parents=True, exist_ok=True)
    cert, key, pin = make_cert(args.folder)
    keystore = args.folder / "phone.p12"
    subprocess.run(["openssl", "pkcs12", "-export", "-in", cert, "-inkey", key, "-out", str(keystore), "-passout", "pass:bench"], check=True)
    app = App(args, keystore)

    def done(*_):
        app.java.kill()
        os._exit(0)
    signal.signal(signal.SIGTERM, done)
    if not app.ready.wait(20):
        raise SystemExit("BenchPhone never started")
    log = args.log.open("w", buffering=1)
    threading.Thread(target=encode_loop, args=(args, app, log), daemon=True).start()
    (args.folder / "pin.new").write_text(pin)
    (args.folder / "pin.new").rename(args.folder / "pin")  # linkemu.py reads it the moment it's there
    time.sleep(args.seconds + 60)
    done()


if __name__ == "__main__":
    main()
