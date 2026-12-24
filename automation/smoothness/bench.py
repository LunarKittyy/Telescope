#!/usr/bin/env python3
"""The smoothness benchmark: how smooth and how late a phone's video comes out of the desktop's reader over an emulated Wi-Fi link.

  bench.py run (--ref GIT_REF | --probe BIN) --out RESULT.json [--profiles a,b] [--transports tcp,udp] [--repeats 3] [--seconds 45]
               [--jobs 3] [--keep-ms MS] [--key-s S] [--bitrate BPS] [--wrap "CMD --"]
  bench.py compare A.json B.json
  bench.py show RESULT.json

docs/development/smoothness-benchmark.md says what it measures and how."""

import argparse
import concurrent.futures
import json
import math
import os
import random
import re
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
from profiles import PROFILES  # noqa: E402

CACHE = Path(os.environ.get("SMOOTHNESS_CACHE", Path.home() / ".cache" / "telescope-scratch" / "smoothness"))
PROBE_SOURCE = REPO / "rust" / "crates" / "link" / "examples" / "smoothness_probe.rs"
WARMUP_S = 5.0
PERIOD_MS = 1000 / 30
STUTTER_MS = 1.5 * PERIOD_MS  # a frame shown this much after the one before is a visible hitch
FREEZE_MS = 100.0             # three frames missing: the picture stands still
RECOVERY_S = 2.0
BLOCKY_PSNR = 30.0            # dB: under this the blocks show in phone.py's picture (3.6 Mbps gives 34.7, 1 Mbps 29.3)
DAMAGED = 3200                # the luma sum of 1600 pixels: off by more than 2 each
SHARP_DB = 1.5                # within this of the run's own best is sharp again

# What compare weighs: whether lower is better and the smallest change that counts at all
HEADLINE = {
    "frozen_ms_per_min": (True, 50.0),
    "worst_freeze_ms": (True, 50.0),
    "interval_p99_ms": (True, 10.0),
    "shown_pct": (False, 1.0),
    "latency_p50_ms": (True, 10.0),
    "latency_p95_ms": (True, 15.0),
    "latency_spread_ms": (True, 15.0),
    "recovery_stutters": (True, 0.5),
}


def pct(values: list, q: float) -> float:
    if not values:
        return float("nan")
    values = sorted(values)
    k = (len(values) - 1) * q / 100
    lo, hi = math.floor(k), math.ceil(k)
    return values[lo] + (values[hi] - values[lo]) * (k - lo)


def analyse(folder: Path) -> dict:
    """The numbers of one run from what the stand-in phone sent and what the probe showed."""
    captured, counts, made = {}, {}, {}
    for line in (folder / "sender.log").read_text().splitlines():
        part = line.split()
        if part[0] == "frame":
            captured[int(part[1])] = int(part[2])
            if len(part) > 6:
                made[int(part[1])] = (float(part[6]), int(part[7]))
        elif part[0] == "counts":
            counts = json.loads(line[7:])
    shown, sums = [], {}
    for line in (folder / "probe.log").read_text().splitlines():
        at, number, *rest = line.split()
        shown.append((int(at), int(number)))
        sums[int(number)] = int(rest[1]) if len(rest) > 1 else None
    err = (folder / "probe.err").read_text()
    if not shown:
        return {"error": "nothing was shown", "probe_err": err[-2000:]}
    start, end = shown[0][0] + WARMUP_S * 1e9, shown[-1][0]
    window = [(at, n) for at, n in shown if at >= start]
    unreadable = sum(1 for _, n in window if n < 0)
    seen, repeats, backwards, latest = set(), 0, 0, -1
    frames = []
    for at, n in window:
        if n < 0:
            continue
        if n in seen:
            repeats += 1
            continue
        if n < latest:
            backwards += 1
        seen.add(n)
        latest = max(latest, n)
        frames.append((at, n))
    # Frames the phone captured inside the window that had time to arrive before the probe stopped
    sent = [n for n, cap in captured.items() if start <= cap + 0.1e9 and cap <= end - 1e9]
    shown_of_sent = sum(1 for n in sent if n in seen)
    intervals = [(b[0] - a[0]) / 1e6 for a, b in zip(frames, frames[1:])]
    latency = [(at - captured[n]) / 1e6 for at, n in frames if n in captured]
    minutes = (end - start) / 60e9
    freezes = [(i, v) for i, v in enumerate(intervals) if v >= FREEZE_MS]
    # After a freeze: hitches in the next RECOVERY_S, the way the picture limps back
    recovery = []
    for i, _ in freezes:
        t0, k, hitches = frames[i + 1][0], i + 1, 0
        while k < len(intervals) and frames[k + 1][0] - t0 <= RECOVERY_S * 1e9:
            hitches += intervals[k] >= STUTTER_MS
            k += 1
        recovery.append(hitches)
    steps = [abs(b - a) for a, b in zip(latency, latency[1:])]
    link = json.loads((folder / "link.json").read_text()) if (folder / "link.json").exists() else {}
    return {
        "frames_sent": len(sent),
        "shown_pct": 100 * shown_of_sent / max(1, len(sent)),
        "repeated": repeats,
        "out_of_order": backwards,
        "unreadable": unreadable,
        "interval_p50_ms": pct(intervals, 50),
        "interval_p95_ms": pct(intervals, 95),
        "interval_p99_ms": pct(intervals, 99),
        "interval_sd_ms": statistics.pstdev(intervals) if intervals else float("nan"),
        "worst_freeze_ms": max(intervals, default=float("nan")),
        "stutters_per_min": sum(v >= STUTTER_MS for v in intervals) / minutes,
        "freezes_per_min": len(freezes) / minutes,
        "frozen_ms_per_min": sum(v for _, v in freezes) / minutes,
        "latency_p50_ms": pct(latency, 50),
        "latency_p95_ms": pct(latency, 95),
        "latency_p99_ms": pct(latency, 99),
        "latency_max_ms": max(latency, default=float("nan")),
        "latency_spread_ms": pct(latency, 95) - pct(latency, 5),
        "latency_step_ms": statistics.fmean(steps) if steps else float("nan"),
        "recovery_stutters": statistics.fmean(recovery) if recovery else 0.0,
        "feed_restarts": len(re.findall(r"feed-ended \d+ (?!Stopped)", err)),
        "fell_back_to_tcp": "fell back to TCP" in err,
        "phone": counts,
        "link": {way: link.get(way) for way in ("up", "down")},
        **(quality(frames, made, sums, link, start, end) if made else {}),
    }


def quality(frames: list, made: dict, sums: dict, link: dict, start: float, end: float) -> dict:
    """What phone.py's log adds: how blocky the picture was, whether any came out damaged, and how each outage ended."""
    psnr = [(at, made[n][0]) for at, n in frames if n in made]
    good = pct([v for _, v in psnr], 90)  # as sharp as this run's link let it be
    held = [(b[0] - a[0], a[1]) for a, b in zip(psnr, psnr[1:])]
    total = sum(t for t, _ in held) or 1
    # A decoder may round a little differently all the time, so only a picture that's further off than the others counts
    off = {n: sums[n] - made[n][1] for _, n in frames if n in made and sums.get(n) is not None}
    usual = statistics.median(off.values()) if off else 0
    back, sharp, beyond = [], [], []
    for a, b in ((link["start_ns"] + s * 1e9, link["start_ns"] + e * 1e9) for s, e in link.get("outages", [])):
        if a < start or b > end - 3e9:
            continue
        before = [at for at, _ in psnr if at < a + 0.05e9]
        after = [(at, v) for at, v in psnr if at >= b]
        if not before or not after:
            continue
        back.append((after[0][0] - b) / 1e6)
        beyond.append(max(0.0, (after[0][0] - before[-1] - (b - a)) / 1e6))
        # Sharp once half a second in a row is
        run = next((i for i in range(len(after)) if all(v >= good - SHARP_DB for _, v in after[i:i + 15])), None)
        sharp.append((after[run][0] - b) / 1e6 if run is not None else (end - b) / 1e6)
    return {
        "psnr_p50": pct([v for _, v in psnr], 50),
        "psnr_p5": pct([v for _, v in psnr], 5),
        "blocky_pct": 100 * sum(t for t, v in held if v < BLOCKY_PSNR) / total,
        "damaged": sum(abs(v - usual) > DAMAGED for v in off.values()),
        "outages": len(back),
        "back_ms": statistics.median(back) if back else None,
        "back_worst_ms": max(back, default=None),
        "sharp_ms": statistics.median(sharp) if sharp else None,
        "sharp_worst_ms": max(sharp, default=None),
        "beyond_ms": statistics.median(beyond) if beyond else None,
    }


def phone_at(ref: str, file: str, name: str, default: int) -> int:
    """A constant of the phone app at this ref."""
    text = subprocess.run(["git", "-C", str(REPO), "show", f"{ref}:android/app/src/main/kotlin/com/telescope/{file}"],
                          capture_output=True, text=True).stdout
    found = re.search(rf"\b{name}\s*=\s*([\d_]+)", text)
    return int(found.group(1).replace("_", "")) if found else default


def build(ref: str, wrap: list) -> Path:
    """The probe built from `ref`, with this checkout's probe source when the ref has none. Cached by commit."""
    sha = subprocess.run(["git", "-C", str(REPO), "rev-parse", f"{ref}^{{commit}}"], capture_output=True, text=True, check=True).stdout.strip()
    probe = CACHE / "bin" / sha / "smoothness_probe"
    if probe.exists():
        return probe
    tree = CACHE / "trees" / sha
    if not tree.exists():
        subprocess.run(["git", "-C", str(REPO), "worktree", "add", "--detach", str(tree), sha], check=True, capture_output=True)
    example = tree / "rust" / "crates" / "link" / "examples" / "smoothness_probe.rs"
    example.parent.mkdir(exist_ok=True)
    shutil.copy(PROBE_SOURCE, example)
    env = dict(os.environ, CARGO_TARGET_DIR=str(CACHE / "target"))
    cmd = wrap + ["cargo", "build", "--release", "--locked", "-p", "telescope-link", "--example", "smoothness_probe"]
    print(f"building {ref} ({sha[:9]})", flush=True)
    subprocess.run(cmd, cwd=tree / "rust", env=env, check=True)
    probe.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(CACHE / "target" / "release" / "examples" / "smoothness_probe", probe)
    subprocess.run(["git", "-C", str(REPO), "worktree", "remove", "--force", str(tree)], capture_output=True)
    return probe


def one(job: tuple) -> dict:
    probe, folder, profile, transport, seed, seconds, keep_ms, key_s, bitrate, spread = job
    if folder.exists():
        shutil.rmtree(folder)
    cmd = [sys.executable, str(HERE / "linkemu.py"), "--profile", profile, "--seed", str(seed), "--transport", transport,
           "--seconds", str(seconds), "--probe", str(probe), "--folder", str(folder), "--keep-ms", str(keep_ms), "--key-s", str(key_s), "--bitrate", str(bitrate), "--pace-spread-ms", str(spread)]
    done = subprocess.run(cmd, capture_output=True, text=True, timeout=seconds + 120)
    run = {"profile": profile, "transport": transport, "seed": seed, "folder": str(folder)}
    run["metrics"] = analyse(folder) if done.returncode == 0 else {"error": done.stderr[-2000:]}
    return run


def cells(result: dict) -> dict:
    out = {}
    for r in result["runs"]:
        out.setdefault((r["profile"], r["transport"]), []).append(r)
    return out


def summarise(result: dict) -> str:
    keys = ["shown_pct", "frozen_ms_per_min", "worst_freeze_ms", "interval_p99_ms", "stutters_per_min", "latency_p50_ms", "latency_p95_ms",
            "latency_spread_ms", "recovery_stutters"]
    short = ["shown%", "frozen/min", "worst", "int p99", "hitch/min", "lat p50", "lat p95", "lat spread", "rec hitch"]
    lines = [f"{result['label']}: medians of {result['repeats']} runs of {result['seconds']:g} s (ms unless marked)",
             f"{'profile':<15}{'way':<5}" + "".join(f"{s:>11}" for s in short)]
    for (profile, transport), runs in cells(result).items():
        row = f"{profile:<15}{transport:<5}"
        for k in keys:
            vals = [r["metrics"][k] for r in runs if k in r["metrics"]]
            row += f"{statistics.median(vals):>11.1f}" if vals else f"{'n/a':>11}"
        lines.append(row)
    broken = [r for r in result["runs"] if "error" in r["metrics"]]
    if broken:
        lines.append(f"{len(broken)} runs failed, e.g. {broken[0]['folder']}")
    return "\n".join(lines)


def cmd_run(a):
    wrap = a.wrap.split() if a.wrap else []
    if a.ref:
        probe, label = build(a.ref, wrap), a.label or a.ref
        keep = a.keep_ms or phone_at(a.ref, "UdpVideo.kt", "KEEP_MS", 1000)
        key_s = a.key_s or phone_at(a.ref, "H264Encoder.kt", "KEYFRAME_S", 1)
    else:
        probe, label, keep, key_s = Path(a.probe).resolve(), a.label or a.probe, a.keep_ms or 1000, a.key_s or 1
    profiles = a.profiles.split(",") if a.profiles else list(PROFILES)
    transports = a.transports.split(",")
    out = Path(a.out).resolve()
    runs_dir = out.with_suffix("")
    jobs = [(probe, runs_dir / f"{p}-{t}-{s}", p, t, s, a.seconds, keep, key_s, a.bitrate, a.pace_spread_ms)
            for s in range(1, a.repeats + 1) for p in profiles for t in transports]
    began = time.time()
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        runs = list(pool.map(one, jobs))
    result = {"label": label, "probe": str(probe), "keep_ms": keep, "key_s": key_s, "bitrate": a.bitrate, "seconds": a.seconds, "repeats": a.repeats,
              "took_s": round(time.time() - began), "runs": runs}
    out.write_text(json.dumps(result, indent=1))
    text = summarise(result)
    out.with_suffix(".txt").write_text(text + "\n")
    print(text)


def paired(a: dict, b: dict) -> dict:
    """{(profile, transport): [(a's numbers, b's numbers)]} for the runs both have, matched by seed."""
    index = {(r["profile"], r["transport"], r["seed"]): r for r in b["runs"] if "error" not in r["metrics"]}
    out = {}
    for r in a["runs"]:
        other = index.get((r["profile"], r["transport"], r["seed"]))
        if other and "error" not in r["metrics"]:
            out.setdefault((r["profile"], r["transport"]), []).append((r["metrics"], other["metrics"]))
    return out


def flip_test(diffs: list, rng: random.Random, rounds: int = 20000) -> float:
    """Two-sided p of a sign-flip permutation test on paired differences: how often random signs give a mean this far from 0."""
    if not diffs:
        return 1.0
    seen = abs(statistics.fmean(diffs))
    hits = sum(abs(statistics.fmean([d if rng.random() < 0.5 else -d for d in diffs])) >= seen - 1e-12 for _ in range(rounds))
    return (hits + 1) / (rounds + 1)


def better_or_worse(d: list, floor: float) -> str:
    """+ when every paired run got better by at least the floor, x when every one got worse by it."""
    if all(x <= -floor for x in d):
        return "+"
    return "x" if all(x >= floor for x in d) else " "


def cmd_compare(a):
    first, second = json.loads(Path(a.a).read_text()), json.loads(Path(a.b).read_text())
    pairs = paired(first, second)
    rng = random.Random(1)
    print(f"A is {first['label']}, B is {second['label']}. Cells show medians as A to B, marked + where B is clearly better "
          f"and x where it's clearly worse (every pair of runs agrees, past the floor)")
    lines, verdict = [], {}
    for metric, (lower, floor) in HEADLINE.items():
        scaled, better, worse = [], 0, 0
        for runs in pairs.values():
            d = [(m2[metric] - m1[metric]) * (1 if lower else -1) for m1, m2 in runs
                 if not (math.isnan(m1[metric]) or math.isnan(m2[metric]))]
            if not d:
                continue
            spread = statistics.pstdev([m[metric] for pair in runs for m in pair])
            scaled += [x / max(spread, floor) for x in d]
            mark = better_or_worse(d, floor)
            better += mark == "+"
            worse += mark == "x"
        p = flip_test(scaled, rng)
        mean = statistics.fmean(scaled) if scaled else 0.0
        sure = "clearly" if p < 0.01 else "probably" if p < 0.05 else ""
        said = f"{sure} {'B better' if mean < 0 else 'B worse'}" if sure else "no clear difference"
        verdict[metric] = {"p": p, "mean_scaled": mean, "cells_better": better, "cells_worse": worse}
        lines.append(f"  {metric:<20} {said:<28} p={p:.3f}  cells better {better}, worse {worse}")
    print("\nOverall, from the paired runs of every cell (a sign-flip test on changes scaled by each cell's spread):")
    print("\n".join(lines))
    shown = ["frozen_ms_per_min", "worst_freeze_ms", "shown_pct", "latency_p50_ms", "latency_p95_ms"]
    print(f"\n{'profile':<15}{'way':<5}" + "".join(f"{k.replace('_ms', '').replace('_per_min', '/min'):>22}" for k in shown))
    for (profile, transport), runs in sorted(pairs.items()):
        row = f"{profile:<15}{transport:<5}"
        for k in shown:
            lower, floor = HEADLINE[k]
            m1, m2 = statistics.median(r[0][k] for r in runs), statistics.median(r[1][k] for r in runs)
            mark = better_or_worse([(r[1][k] - r[0][k]) * (1 if lower else -1) for r in runs], floor)
            row += f"{f'{m1:.0f} to {m2:.0f} {mark}':>22}"
        print(row)

    def say(names):
        sure = [verdict[k] for k in names if verdict[k]["p"] < 0.05]
        if not sure:
            return "no clear difference"
        signs = {v["mean_scaled"] < 0 for v in sure}
        return "mixed" if len(signs) > 1 else ("B better" if signs.pop() else "B worse")
    print(f"\nVerdict: smoothness {say(['frozen_ms_per_min', 'worst_freeze_ms', 'interval_p99_ms', 'shown_pct'])}, "
          f"delay {say(['latency_p50_ms', 'latency_p95_ms'])}.")


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--ref")
    r.add_argument("--probe")
    r.add_argument("--label")
    r.add_argument("--out", required=True)
    r.add_argument("--profiles")
    r.add_argument("--transports", default="tcp,udp")
    r.add_argument("--repeats", type=int, default=3)
    r.add_argument("--seconds", type=float, default=45)
    r.add_argument("--jobs", type=int, default=3)
    r.add_argument("--keep-ms", type=int)
    r.add_argument("--key-s", type=float, help="seconds between the phone's own keyframes, 1 unless the ref says otherwise")
    r.add_argument("--bitrate", type=int, default=3_000_000)
    r.add_argument("--pace-spread-ms", type=int, default=0, help="for udp-paced: the longest a frame is spread over")
    r.add_argument("--wrap", help="runs the build through this, e.g. a build queue")
    c = sub.add_parser("compare")
    c.add_argument("a")
    c.add_argument("b")
    s = sub.add_parser("show")
    s.add_argument("result")
    a = p.parse_args()
    if a.cmd == "run":
        if bool(a.ref) == bool(a.probe):
            p.error("give --ref or --probe")
        cmd_run(a)
    elif a.cmd == "compare":
        cmd_compare(a)
    else:
        print(summarise(json.loads(Path(a.result).read_text())))


if __name__ == "__main__":
    main()
