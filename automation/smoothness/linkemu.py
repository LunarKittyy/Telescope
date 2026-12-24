#!/usr/bin/env python3
"""One benchmark run: the stand-in phone and the probe in two network namespaces of a user namespace (no root needed), joined by a
TUN device each and this process in between, which passes every packet on late, lost or held back as the profile says.

  linkemu.py --profile NAME --seed N --transport tcp|udp|udp-paced|udp-roomy --seconds S --probe BIN --folder DIR [--keep-ms MS] [--key-s S]

udp-paced spreads the phone's datagrams out the way Dynamic does (2.5 times the video's rate, at least 2 Mbps), udp-roomy the way it does
before the link has shown its limit (6 times).
DIR gets sender.log, probe.log, probe.err and link.json (what the emulated link did)."""

import argparse
import fcntl
import heapq
import json
import math
import os
import random
import select
import signal
import struct
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from profiles import PROFILES  # noqa: E402

TUNSETIFF, IFF_TUN, IFF_NO_PI = 0x400454CA, 0x0001, 0x1000
DESK, PHONE = "10.77.0.1", "10.77.0.2"
NET = "10.77.0.0/24"
ALL = (1 << 64) - 1


def windows(spec, rng: random.Random, seconds: float) -> list:
    """Seeded (start, end) stalls from the start of the run; `within` keeps them inside windows of their own."""
    if not spec:
        return []
    if isinstance(spec, list):
        return sorted(w for s in spec for w in windows(s, rng, seconds))
    outer = windows(spec["within"], rng, seconds) if "within" in spec else [(0.0, seconds)]
    out = []
    for start, end in outer:
        t = start + rng.uniform(*spec["every"])
        while t < end:
            length = rng.uniform(*spec["for"])
            out.append((t, t + length))
            t += length + rng.uniform(*spec["every"])
    return sorted(out)


class Stalls:
    def __init__(self, spans: list):
        self.spans, self.i = spans, 0

    def on(self, t: float) -> bool:
        """Whether t is in one of the spans; t only goes forward."""
        return self.release(t) > t

    def release(self, t: float) -> float:
        """When something arriving at t gets through: t itself, or the end of the stall it falls in."""
        while self.i < len(self.spans) and self.spans[self.i][1] <= t:
            self.i += 1
        moved = True
        while moved:
            moved = False
            for start, end in self.spans[self.i:self.i + 4]:
                if start <= t < end:
                    t, moved = end, True
        return t


class Dice:
    """Seeded chance that goes by the moment and not by the packet, so every build meets the same link whatever it sends."""

    SLOT = 2e-5

    def __init__(self, rng: random.Random):
        self.seed = rng.getrandbits(64)
        self.slot, self.throws = -1, 0  # packets of the same moment don't share their fate

    def at(self, t: float) -> float:
        """The number between 0 and 1 for this moment (splitmix64)."""
        slot = int(t / self.SLOT)
        self.slot, self.throws = slot, self.throws + 1 if slot == self.slot else 0
        z = (self.seed + slot * 0x9E3779B97F4A7C15 + self.throws * 0xD1B54A32D192ED03) & ALL
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & ALL
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & ALL
        return ((z ^ (z >> 31)) >> 11) / (1 << 53)


class Direction:
    """One way through the emulated link."""

    def __init__(self, spec: dict, radio: Stalls, rng: random.Random, seconds: float, outages: list = (), pulses: list = (), beat: float = 0.0):
        self.spec, self.radio = spec, radio
        self.fate, self.wait, self.order = (Dice(rng) for _ in range(3))
        self.beat = beat  # where in the pulse's period the first frame falls, 0 to 1
        self.stalls = Stalls(windows(spec.get("stalls"), random.Random(rng.random()), seconds))
        self.bad, self.bad_since = False, 0.0
        self.outages = Stalls(outages)
        self.drops = Stalls(windows(spec.get("rate_drops"), random.Random(rng.random()), seconds)) if "rate_drops" in spec else None
        self.pulses = Stalls(pulses)
        self.link_free = self.last_out = 0.0
        self.last_up = 0.0  # when the phone last sent (psm)
        self.awake_until = 0.0
        self.stats = {"packets": 0, "lost": 0, "queue_drops": 0, "held": 0}

    def lost(self, t: float) -> bool:
        s = self.spec
        if "burst" in s:
            b, was = s["burst"], self.bad
            self.bad = self.wait.at(t) >= b["p_bg"] if self.bad else self.wait.at(t) < b["p_gb"]
            if self.bad and not was:
                self.bad_since = t
            self.bad = self.bad and t - self.bad_since <= b.get("longest_ms", math.inf) / 1000
            if self.bad and self.fate.at(t) < b["loss_bad"]:
                return True
        if self.outages.on(t):
            return True
        if "pulse" in s and self.pulses.on(t):
            period = s["pulse"]["period_ms"] / 1000
            if (t + self.beat * period) % period < s["pulse"]["busy_ms"] / 1000:
                return self.fate.at(t) < s["pulse"]["loss"]
        return self.fate.at(t) < s.get("loss", 0.0)

    def when(self, size: int, t: float):
        """When a packet of `size` bytes that arrives at t (seconds into the run) comes out, None when it's lost."""
        s = self.spec
        self.stats["packets"] += 1
        if self.lost(t):
            self.stats["lost"] += 1
            return None
        out = self.radio.release(self.stalls.release(t))
        if "slots" in s:
            period, busy = s["slots"]["period_ms"] / 1000, s["slots"]["busy_ms"] / 1000
            if out % period < busy:
                out += busy - out % period
        if "psm" in s and out >= self.awake_until and out - self.last_up >= s["psm"]["awake_ms"] / 1000:
            every = s["psm"]["beacon_ms"] / 1000 * s["psm"]["dtim"]
            out = math.ceil(out / every) * every
            self.awake_until = out + s["psm"]["awake_ms"] / 1000
        if out > t:
            self.stats["held"] += 1
        if "rate_mbps" in s:
            start = max(out, self.link_free)
            if start - out > s.get("queue_ms", 100) / 1000:
                self.stats["queue_drops"] += 1
                return None
            mbps = s["rate_drops"]["mbps"] if self.drops is not None and self.drops.on(t) else s["rate_mbps"]
            self.link_free = start + size * 8 / (mbps * 1e6)
            out = self.link_free
        out += s.get("delay_ms", 0) / 1000
        if s.get("jitter_ms"):
            out += -math.log(1 - self.wait.at(t)) * s["jitter_ms"] / 1000
        if "reorder" in s and self.order.at(t) < s["reorder"]["share"]:
            least, most = s["reorder"]["late_ms"]
            return out + (least + (most - least) * self.order.at(t) / s["reorder"]["share"]) / 1000  # the ones behind it overtake it
        out = max(out, self.last_out)
        self.last_out = out
        return out


class Link:
    """Both ways through a profile's link, between the computer's and the phone's network devices. pass_on() has to be called all the time."""

    def __init__(self, profile: dict, seed: int, seconds: float, desk_fd: int, phone_fd: int):
        rng = random.Random(seed)
        radio = Stalls(windows(profile.get("radio"), random.Random(rng.random()), seconds))
        up_rng, down_rng = random.Random(rng.random()), random.Random(rng.random())
        moves = windows(profile.get("moves"), random.Random(rng.random()), seconds)
        self.moves = [end for _, end in moves]  # when the phone gets a new address
        self.outages = sorted(windows(profile.get("outages"), random.Random(rng.random()), seconds) + moves)
        pulses = windows(profile.get("pulses"), random.Random(rng.random()), seconds)
        beat = rng.random()
        self.up = Direction(profile.get("up", {}), radio, up_rng, seconds, self.outages, pulses, beat)
        self.down = Direction(profile.get("down", {}), radio, down_rng, seconds, self.outages, pulses, beat)
        self.desk_fd, self.phone_fd = desk_fd, phone_fd
        self.start = time.monotonic()
        self.heap, self.order = [], 0

    def now(self) -> float:
        return time.monotonic() - self.start

    def count_from(self, start: float) -> None:
        """Starts the seeded link at this moment (monotonic seconds): the phone's first frame, so a run meets the same one every time."""
        later = start - self.start
        self.start = start
        self.heap = [(at - later, *rest) for at, *rest in self.heap]
        for way in (self.up, self.down):
            way.link_free = way.last_out = 0.0

    def pass_on(self, *others: int) -> list:
        """Waits up to 50 ms for packets, takes them in and lets out the ones whose time has come. Gives those of others that can be read."""
        wait = min(0.05, max(0.0, self.heap[0][0] - self.now())) if self.heap else 0.05
        ready, _, _ = select.select([self.desk_fd, self.phone_fd, *others], [], [], wait)
        for fd in ready:
            if fd in others:
                continue
            way, out_fd = (self.up, self.desk_fd) if fd == self.phone_fd else (self.down, self.phone_fd)
            while True:
                try:
                    packet = os.read(fd, 65536)
                except OSError:  # nothing left, or the device is down
                    break
                t = self.now()
                if way is self.up:
                    self.down.last_up = t
                at = way.when(len(packet), t)
                if at is not None:
                    heapq.heappush(self.heap, (at, self.order, out_fd, packet))
                    self.order += 1
        self.let_out(self.now())
        return [fd for fd in ready if fd in others]

    def let_out(self, until: float) -> None:
        while self.heap and self.heap[0][0] <= until:
            _, _, out_fd, packet = heapq.heappop(self.heap)
            try:
                os.write(out_fd, packet)
            except OSError:
                pass


def run(cmd: list, **kw):
    subprocess.run(cmd, check=True, capture_output=True, **kw)


def tun(name: str, here: str, there: str) -> int:
    fd = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
    fcntl.ioctl(fd, TUNSETIFF, struct.pack("16sH", name.encode(), IFF_TUN | IFF_NO_PI))
    run(["ip", "link", "set", "lo", "up"])
    run(["ip", "addr", "add", here, "peer", there, "dev", name])
    run(["ip", "link", "set", name, "txqueuelen", "4000", "up"])
    return fd


PACES = {"udp-paced": 2.5, "udp-roomy": 6}  # UdpVideoClient.PACE and PACE_ROOMY


def move_phone(old: str, new: str):
    """The phone gets another address, as on another router: what still goes to or comes from the old one is lost."""
    run(["ip", "addr", "add", new, "peer", DESK, "dev", "tphone"])
    run(["ip", "addr", "del", old, "peer", DESK, "dev", "tphone"])


def first_frame(log: Path):
    """When the stand-in phone made its first frame, None before it."""
    line = log.read_text().split(maxsplit=3)[:3] if log.exists() else []
    return int(line[2]) / 1e9 if len(line) == 3 and line[0] == "frame" else None


def enter_namespaces():
    uid, gid = os.getuid(), os.getgid()
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNET)
    Path("/proc/self/setgroups").write_text("deny")
    Path("/proc/self/uid_map").write_text(f"0 {uid} 1")
    Path("/proc/self/gid_map").write_text(f"0 {gid} 1")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--profile", required=True)
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--transport", choices=["tcp", "udp", *PACES], default="tcp")
    p.add_argument("--seconds", type=float, default=45)
    p.add_argument("--probe", required=True)
    p.add_argument("--folder", type=Path, required=True)
    p.add_argument("--keep-ms", type=int, default=1000)
    p.add_argument("--key-s", type=float, default=1)
    p.add_argument("--bitrate", type=int, default=3_000_000)
    p.add_argument("--pace-spread-ms", type=int, default=0)
    p.add_argument("--phone-classes", help="the phone app's own sending code (phone.py) in place of the stand-in: a Java classpath")
    p.add_argument("--phone-bitrate", type=int, default=0, help="with --phone-classes: the bitrate control's value (0 Auto, -1 Dynamic)")
    a = p.parse_args()
    profile = PROFILES[a.profile]
    a.folder.mkdir(parents=True, exist_ok=True)
    horizon = a.seconds + 60

    enter_namespaces()
    desk_fd = tun("tdesk", DESK, PHONE)
    run(["ip", "route", "add", NET, "dev", "tdesk"])
    desk_ns = os.open("/proc/self/ns/net", os.O_RDONLY)
    os.unshare(os.CLONE_NEWNET)
    phone_fd = tun("tphone", PHONE, DESK)

    here = Path(__file__).resolve().parent
    own = ["--classes", a.phone_classes, "--bitrate-control", str(a.phone_bitrate)] if a.phone_classes else []
    sender = subprocess.Popen([sys.executable, str(here / ("phone.py" if own else "sender.py")), "--host", PHONE, "--folder", str(a.folder / "phone"),
                               "--log", str(a.folder / "sender.log"), "--seconds", str(a.seconds), "--seed", str(a.seed),
                               "--keep-ms", str(a.keep_ms), "--key-s", str(a.key_s), "--bitrate", str(a.bitrate),
                               "--pace-bps", str(max(2_000_000, int(a.bitrate * PACES[a.transport])) if a.transport in PACES else 0),
                               "--pace-spread-ms", str(a.pace_spread_ms), "--phone", json.dumps(profile.get("phone", {})), *own],
                              stderr=open(a.folder / "sender.err", "w"))
    pin_file = a.folder / "phone" / "pin"
    where, at = a.folder / "address", PHONE  # the probe opens the phone wherever it is now
    where.write_text(at)
    probe = None
    link, begun = Link(profile, a.seed, horizon, desk_fd, phone_fd), False
    try:
        while True:
            if probe is None and pin_file.exists():
                url = f"https://{PHONE}:8080/v1/video.{'h264' if a.transport == 'tcp' else 'udp'}"
                probe = subprocess.Popen([a.probe, url, "bench-token", pin_file.read_text(), str(a.seconds), str(a.folder / "probe.log")],
                                         stderr=open(a.folder / "probe.err", "w"), env=dict(os.environ, BENCH_ADDRESS_FILE=str(where)),
                                         preexec_fn=lambda: os.setns(desk_ns, os.CLONE_NEWNET))
            if probe is not None and probe.poll() is not None:
                break
            if sender.poll() is not None:
                raise SystemExit(f"the stand-in phone stopped: see {a.folder / 'sender.err'}")
            if probe is None and link.now() > 30:
                raise SystemExit("the stand-in phone never started")
            if not begun and (first := first_frame(a.folder / "sender.log")) is not None:
                link.count_from(first)
                begun = True
            if link.moves and link.now() >= link.moves[0]:
                link.moves.pop(0)
                new = f"10.77.0.{int(at.rsplit('.', 1)[1]) + 1}"
                move_phone(at, new)
                at = new
                where.write_text(at)
            link.pass_on()
    finally:
        for proc in (probe, sender):
            if proc is not None and proc.poll() is None:
                proc.send_signal(signal.SIGTERM)
                try:
                    proc.wait(5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        (a.folder / "link.json").write_text(json.dumps({"up": link.up.stats, "down": link.down.stats, "start_ns": int(link.start * 1e9), "outages": link.outages,
                                                          "drops": link.up.drops.spans if link.up.drops else []}))


if __name__ == "__main__":
    main()
