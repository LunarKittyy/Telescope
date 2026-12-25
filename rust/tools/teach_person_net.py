#!/usr/bin/env python3
"""Teaches the person model behind Background to use what the app knows from the pictures before: its own last answer, the remembered room and what moved.
It starts from MediaPipe's selfie segmenter (Apache 2.0), whose layers stay as they are, and learns from short made up scenes: free photos of people as they
were taken, and the people cut out of them in front of photos of rooms, moving, with shadows, noise and compression. Writes crates/person-net/assets/person_net.f16, which core::person_net runs.

  teach_person_net.py photos WORK                fetches the photos in teach_person_net.txt from Wikimedia Commons into WORK (slowly, as they ask)
  teach_person_net.py cut WORK MATTING.onnx      cuts the people out with Robust Video Matting (needs onnxruntime and OpenCV)
  teach_person_net.py teach WORK MODEL.tflite    teaches the model and writes the weights (needs PyTorch and a graphics card)

`teach` takes --minutes (60), --seed and --out. The same photos and seed give a model as good, though not the same to the last bit."""
import argparse
import json
import math
import re
import struct
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

import numpy as np

TOOLS = Path(__file__).resolve().parent
OUT = TOOLS.parent / "crates/person-net/assets/person_net.f16"
CANVAS = 720  # a cut-out's largest side
ROOM = (1280, 853)
SHAPES = [(256, 144), (224, 160), (192, 192), (160, 224), (144, 256)]  # person_net::SHAPES


# --- photos ---------------------------------------------------------------------------------------------------------------------------------

def fetched(url, gap):
    """One request at a time, a gap after each, and as long as the server asks for after a refusal."""
    for _ in range(12):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "segmentation-training/1.0"}), timeout=60) as answer:
                data = answer.read()
            time.sleep(gap)
            return data
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            time.sleep(int(error.headers.get("retry-after") or 30) + 15)
        except OSError:
            time.sleep(20)
    sys.exit("Commons doesn't answer")


def photos(work):
    for kind in ("people", "rooms"):
        (work / kind).mkdir(parents=True, exist_ok=True)
    wanted = [line.split(" | ") for line in (TOOLS / "teach_person_net.txt").read_text().splitlines() if line and not line.startswith("#")]
    wanted = [("File:" + title, work / kind / (re.sub(r"\W+", "_", title[:-4])[:70] + ".jpg")) for kind, title in wanted]
    wanted = [(title, path) for title, path in wanted if not path.exists()]
    for i in range(0, len(wanted), 50):
        some = dict(wanted[i:i + 50])
        query = dict(action="query", format="json", maxlag=5, titles="|".join(some), prop="imageinfo", iiprop="url|extmetadata", iiurlwidth=1280)
        answer = json.loads(fetched("https://commons.wikimedia.org/w/api.php?" + urllib.parse.urlencode(query), 12))
        for page in answer.get("query", {}).get("pages", {}).values():
            info = page.get("imageinfo", [None])[0]
            if not info or info["extmetadata"].get("LicenseShortName", {}).get("value") not in ("CC0", "Public domain"):
                print("left out:", page["title"])
                continue
            data = fetched(info.get("thumburl") or info["url"], 2)
            if data:
                some[page["title"]].write_bytes(data)


# --- people cut out of their photos ----------------------------------------------------------------------------------------------------------

def cut(work, matting):
    """Each photo with how much of each pixel is a person, and its largest person as colours times share and the share, with which sides of the photo cut them off. Unsure ones are left out."""
    import cv2
    import onnxruntime
    session = onnxruntime.InferenceSession(matting, providers=["CPUExecutionProvider"])
    whole, wholes, people, sizes, touching, names = [], [], [], [], [], []

    def on_canvas(picture):
        scale = min(CANVAS / max(picture.shape[:2]), 1)
        picture = cv2.resize(picture.astype(np.float32), None, fx=scale, fy=scale, interpolation=cv2.INTER_AREA)
        canvas = np.zeros((CANVAS, CANVAS, 4), np.uint8)
        canvas[:picture.shape[0], :picture.shape[1]] = (picture + 0.5).clip(0, 255)
        return canvas.transpose(2, 0, 1), picture.shape[1::-1]

    for path in sorted((work / "people").glob("*.jpg")):
        photo = cv2.imread(str(path))
        scale = 1100 / max(photo.shape[:2])
        photo = cv2.resize(photo, None, fx=scale, fy=scale, interpolation=cv2.INTER_AREA)
        source = (photo[:, :, ::-1].astype(np.float32) / 255).transpose(2, 0, 1)[None]
        memory = [np.zeros((1, 1, 1, 1), np.float32)] * 4
        for _ in range(4):
            colours, share, *memory = session.run(None, dict(src=source, downsample_ratio=np.array([0.45], np.float32), **{f"r{i + 1}i": m for i, m in enumerate(memory)}))
        share = np.clip((share[0, 0] - 0.02) / 0.96, 0, 1)
        share[share < 0.03] = 0
        everyone = share
        count, marked, stats, _ = cv2.connectedComponentsWithStats((share > 0.5).astype(np.uint8))
        if count < 2:
            continue
        largest = (marked == 1 + stats[1:, cv2.CC_STAT_AREA].argmax()).astype(np.uint8)
        share = share * (cv2.dilate(largest, np.ones((25, 25))) > 0)
        solid = share > 0.5
        if ((share > 0.1) & (share < 0.9)).sum() > 0.16 * solid.sum() or not 0.04 < solid.mean() < 0.8:
            continue
        ys, xs = np.where(solid)
        top, bottom, left, right = max(0, ys.min() - 12), ys.max() + 13, max(0, xs.min() - 12), xs.max() + 13
        person = np.dstack([colours[0].transpose(1, 2, 0).clip(0, 1) * share[..., None], share])[top:bottom, left:right] * 255
        solid = solid[top:bottom, left:right]
        touching.append([(side > 0).mean() > 0.03 for side in (solid[:, 0], solid[:, -1], solid[0])])
        canvas, size = on_canvas(person)
        people.append(canvas)
        sizes.append(size)
        canvas, size = on_canvas(np.dstack([source[0].transpose(1, 2, 0), everyone]) * 255)
        whole.append(canvas)
        wholes.append(size)
        names.append(path.name)
    rooms = []
    for path in sorted((work / "rooms").glob("*.jpg")):
        photo = cv2.imread(str(path))
        scale = max(ROOM[0] / photo.shape[1], ROOM[1] / photo.shape[0])
        photo = cv2.resize(photo, None, fx=scale, fy=scale, interpolation=cv2.INTER_AREA if scale < 1 else cv2.INTER_CUBIC)
        top, left = (photo.shape[0] - ROOM[1]) // 2, (photo.shape[1] - ROOM[0]) // 2
        rooms.append(photo[top:top + ROOM[1], left:left + ROOM[0], ::-1].transpose(2, 0, 1))
    np.savez(work / "scenes.npz", people=np.stack(people), sizes=np.array(sizes), photos=np.stack(whole), photo_sizes=np.array(wholes), touching=np.array(touching), rooms=np.stack(rooms), names=np.array(names))
    print(len(people), "people,", len(rooms), "rooms")


# --- the model -------------------------------------------------------------------------------------------------------------------------------

def layers_of(tflite):
    """The model's steps in order (what, inputs, output, stride) and its constant tensors as arrays."""
    data = Path(tflite).read_bytes()

    def at(fmt, o):
        return struct.unpack_from("<" + fmt, data, o)[0]

    def field(table, k):
        vtable = table - at("i", table)
        offset = at("H", vtable + 4 + 2 * k) if 4 + 2 * k < at("H", vtable) else 0
        return table + offset if offset else 0

    def vector(table, k):
        f = field(table, k)
        return (f + at("I", f) + 4, at("I", f + at("I", f))) if f else (0, 0)

    def tables(table, k):
        start, n = vector(table, k)
        return [start + 4 * i + at("I", start + 4 * i) for i in range(n)]

    def numbers(table, k):
        start, n = vector(table, k)
        return [at("i", start + 4 * i) for i in range(n)]

    def number(table, k, fmt="i"):
        return at(fmt, field(table, k)) if field(table, k) else 0

    model = at("I", 0)
    codes = [max(number(c, 0, "b"), number(c, 3)) for c in tables(model, 1)]
    graph, buffers = tables(model, 2)[0], tables(model, 4)
    tensors, steps, plain, constants = tables(graph, 0), [], {}, {}
    names = {0: "add", 3: "mix", 4: "deep", 14: "sigmoid", 18: "times", 19: "relu", 23: "wider", 32: "last", 40: "mean", 117: "swish"}
    for step in tables(graph, 3):
        code, inputs, (output,) = codes[number(step, 0)], numbers(step, 1), numbers(step, 2)
        if code == 6:  # 16-bit weights made 32-bit ones
            plain[output] = inputs[0]
            continue
        inputs = [plain.get(i, i) for i in inputs]
        options = field(step, 4)
        stride = number(options + at("I", options), 1) if code in (3, 4) else 1
        if names[code] in ("mix", "deep", "last"):
            for i in inputs[1:3]:
                start, n = vector(buffers[number(tensors[i], 2, "I")], 0)
                constants[i] = np.frombuffer(data, "<f2", n // 2, start).reshape(numbers(tensors[i], 0)).astype(np.float32)
        steps.append((names[code], inputs, output, stride))
    return steps, constants


def person_model(tflite):
    import torch
    import torch.nn.functional as F

    class Person(torch.nn.Module):
        """The model as it is, its first layer with four more things to look at that start out with no weight."""

        def __init__(self):
            super().__init__()
            self.steps, constants = layers_of(tflite)
            self.weights = torch.nn.ParameterDict({str(k): torch.nn.Parameter(torch.tensor(v)) for k, v in constants.items()})
            self.start = {k: v.detach().clone() for k, v in self.weights.items()}
            outs, size = constants[self.steps[0][1][1]].shape[:2]
            self.aware = torch.nn.Parameter(torch.zeros(outs, 4, size, size))

        def forward(self, colours, aware):
            """Before the sigmoid, for colours (0 to 1) and what person_net calls Aware."""
            done = {0: torch.cat([colours, aware], 1)}

            def around(x, size, stride):
                pad = [max((-(-n // stride) - 1) * stride + size - n, 0) for n in x.shape[2:]]
                return F.pad(x, (pad[1] // 2, pad[1] - pad[1] // 2, pad[0] // 2, pad[0] - pad[0] // 2))

            for n, (what, inputs, output, stride) in enumerate(self.steps):
                x = done[inputs[0]]
                if what in ("mix", "deep", "last"):
                    kernel, offset = (self.weights[str(i)] for i in inputs[1:3])
                if what == "mix":
                    kernel = kernel.permute(0, 3, 1, 2)
                    kernel = torch.cat([kernel, self.aware], 1) if n == 0 else kernel
                    y = F.conv2d(around(x, kernel.shape[2], stride), kernel, offset, stride)
                elif what == "deep":
                    kernel = kernel.permute(3, 0, 1, 2)
                    y = F.conv2d(around(x, kernel.shape[2], stride), kernel, offset, stride, groups=kernel.shape[0])
                elif what == "last":
                    return F.pixel_shuffle(F.conv2d(x, kernel[0].reshape(4, -1)[:, :, None, None]) + offset[0], 2)
                else:
                    y = {"swish": lambda: x * (x + 3).clamp(0, 6) / 6, "relu": x.relu, "sigmoid": x.sigmoid,
                         "mean": lambda: x.mean((2, 3), keepdim=True), "times": lambda: x * done[inputs[1]], "add": lambda: x + done[inputs[1]],
                         "wider": lambda: F.interpolate(x, scale_factor=2, mode="bilinear", align_corners=False)}[what]()
                done[output] = y

        def strayed(self):
            """How far the weights are from where they began, as a share of their size."""
            return sum(((v - self.start[k].to(v.device)) ** 2).sum() / (self.start[k] ** 2).sum().clamp(min=1e-3).item() for k, v in self.weights.items()) / len(self.start)

        def write(self, path):
            """The weights in the order the model runs them, as little-endian 16-bit floats."""
            out = b""
            for n, (what, inputs, _, _) in enumerate(self.steps):
                if what in ("mix", "deep", "last"):
                    kernel, offset = (self.weights[str(i)].detach().cpu().numpy() for i in inputs[1:3])
                    if n == 0:
                        kernel = np.concatenate([kernel, self.aware.detach().permute(0, 2, 3, 1).cpu().numpy()], -1)
                    out += kernel.astype("<f2").tobytes() + offset.astype("<f2").tobytes()
            Path(path).write_bytes(out)
            print(f"{path}: {len(out)} bytes")

    return Person()


# --- made up scenes --------------------------------------------------------------------------------------------------------------------------

class Scenes:
    """Runs of pictures of someone in a room at twice the model's size, with how much of each pixel is them and the room as the app would remember it."""

    def __init__(self, work, device, seed):
        import torch
        given = np.load(work / "scenes.npz")
        self.torch, self.device, self.random = torch, device, np.random.default_rng(seed)
        torch.manual_seed(seed)
        self.people, self.rooms = (torch.tensor(given[k]).to(device) for k in ("people", "rooms"))
        self.photos, self.photo_sizes = torch.tensor(given["photos"]).to(device), given["photo_sizes"]
        self.sizes, self.touching = given["sizes"], given["touching"]

    def on(self, values):
        return self.torch.tensor(np.asarray(values, np.float32), device=self.device)

    def some(self, share, n):
        """1 for about this share of n runs, 0 for the others."""
        return (self.random.random(n) < share).astype(np.float32)

    def seen(self, source, moves, size, scale, bend=0):
        """`source` where `moves` (n x 2 x 3, from this picture's pixels to the source's) says, for a picture of this size."""
        F, torch = self.torch.nn.functional, self.torch
        w, h = size
        y, x = torch.meshgrid(torch.arange(h, device=self.device, dtype=torch.float32), torch.arange(w, device=self.device, dtype=torch.float32), indexing="ij")
        at = torch.einsum("nij,hwj->nhwi", self.on(moves), torch.stack([x, y, torch.ones_like(x)], -1)) + bend
        at = (at + 0.5) / self.on(scale) * 2 - 1
        return F.grid_sample(source, at, mode="bilinear", padding_mode="border" if source.shape[1] == 3 else "zeros", align_corners=False)

    def blurred(self, x, sigma):
        F, torch = self.torch.nn.functional, self.torch
        reach = next((r for r in (2, 5, 13, 20) if r >= 2.4 * sigma), 20)
        kernel = torch.exp(-0.5 * (torch.arange(-reach, reach + 1, device=self.device) / sigma) ** 2)
        kernel, c = kernel / kernel.sum(), x.shape[1]
        x = F.conv2d(F.pad(x, (reach,) * 4, mode="replicate"), kernel.view(1, 1, 1, -1).expand(c, 1, 1, -1), groups=c)
        return F.conv2d(x, kernel.view(1, 1, -1, 1).expand(c, 1, -1, 1), groups=c)

    def compressed(self, x, levels):
        """Blocks of 8 with their finer parts rounded away. As convolutions, since some cards get large matrix products wrong."""
        F, torch = self.torch.nn.functional, self.torch
        n, c, h, w = x.shape
        wave = self.on([[math.cos((2 * i + 1) * u * math.pi / 16) * (math.sqrt(1 / 8) if u == 0 else 0.5) for i in range(8)] for u in range(8)])
        waves = torch.einsum("ux,vy->uvxy", wave, wave).reshape(64, 1, 8, 8)
        parts = F.conv2d(x.reshape(n * c, 1, h, w), waves, stride=8).reshape(n, c, 64, h // 8, w // 8)
        u = torch.arange(8, device=self.device)
        step = (levels.view(n, 1, 1, 1, 1) / 255 * 8 * (1 + 0.35 * (u.view(8, 1) + u.view(1, 8))).reshape(1, 1, 64, 1, 1)).clamp(min=1e-5)
        rounded = torch.where(parts.abs() < step * 0.6, torch.zeros_like(parts), (parts / step).round() * step)
        rounded[:, :, 0] = parts[:, :, 0]
        return F.conv_transpose2d(rounded.reshape(n * c, 64, h // 8, w // 8), waves, stride=8).reshape(n, c, h, w)

    def placed(self, n, k, size):
        """Who is in each run and where: moves for each of its pictures, and one for another place they were at before."""
        w, h = size
        r = self.random
        who = r.integers(len(self.sizes), size=n)
        speed = np.where(r.random(n) < 0.75, r.uniform(0, 1, n) ** 2 * 14, 0) * w / 1024
        moves = np.zeros((n, k + 1, 2, 3))
        for i, one in enumerate(who):
            (pw, ph), (left, right, top) = self.sizes[one], self.touching[one]
            scale = (r.uniform(0.62, 1.12) if r.random() < 0.8 else r.uniform(0.35, 0.62)) * min(h / ph, 1.35 * w / pw)
            # What the photo cut off has to be cut off here too
            scale = max(scale, h / ph * r.uniform(1, 1.15)) if top else scale
            scale = max(scale, w / pw * 1.02) if left and right else scale
            mirrored = r.random() < 0.5
            if mirrored:
                left, right = right, left
            across, down = pw * scale, ph * scale
            if left or right:
                x = -r.uniform(0, 0.05) * w if left else w - across + r.uniform(0, 0.05) * w
            else:
                x = min(max(r.uniform(-0.1, 0.9) * (w - across), -0.35 * across), w - 0.65 * across)
            y = h - down + r.uniform(0, 0.12) * h * (r.random() < 0.5)
            y = min(y, 0) if top else min(y, 0.6 * h)
            fixed = left or right or top
            angle, turn = r.normal(0, 4) * (not fixed), r.normal(0, speed[i] * 0.04) * (not fixed)
            vx, vy = r.normal(0, speed[i]) * (not (left or right)), abs(r.normal(0, speed[i] * 0.4)) * (not top)
            before = r.uniform(-0.12, 0.12) * w * (not (left or right))
            for q in range(k + 1):
                a = np.deg2rad(angle + turn * q)
                move = np.array([[np.cos(a), np.sin(a), 0], [-np.sin(a), np.cos(a), 0]]) / scale
                foot = np.array([x + across / 2 + vx * q + (before if q == k else 0), y + down + vy * q])
                move[:, 2] = np.array([pw / 2, ph]) - move[:, :2] @ foot
                if mirrored:
                    move[0] *= -1
                    move[0, 2] += pw
                moves[i, q] = move
        return who, moves, speed

    def runs(self, n, k):
        """n runs of k pictures: `colours` as Y, U, V, `share`, `room` and `known`, each n x k x channels x height x width."""
        F, torch, r = self.torch.nn.functional, self.torch, self.random
        w, h = (4 * v for v in SHAPES[r.integers(len(SHAPES))])
        all_, each = n * k, lambda values: self.on(values).repeat_interleave(k, 0)
        one = lambda values: each(values).view(all_, 1, 1, 1)
        half = lambda x: F.avg_pool2d(x, 2)

        # The room, sometimes from a hand held camera
        zoom = r.uniform(0.55, 1, n) * min(ROOM[0] / w, ROOM[1] / h)
        mirrored = r.random(n) < 0.5
        shake = np.cumsum(r.normal(0, 1, (2, n, k)), 2) * np.where(r.random(n) < 0.25, r.uniform(0, 3, n), 0)[None, :, None]
        moves = np.zeros((n, k, 2, 3))
        moves[..., 0, 0] = np.where(mirrored, -zoom, zoom)[:, None]
        moves[..., 1, 1] = zoom[:, None]
        moves[..., 0, 2] = (r.uniform(0, 1, n) * (ROOM[0] - zoom * w) + np.where(mirrored, zoom * w, 0))[:, None] + shake[0]
        moves[..., 1, 2] = (r.uniform(0, 1, n) * (ROOM[1] - zoom * h))[:, None] + shake[1]
        photos = self.rooms[r.integers(len(self.rooms), size=n)].float() / 255
        room = torch.stack([self.seen(photos, moves[:, q], (w, h), ROOM) for q in range(k)], 1).reshape(all_, 3, h, w)
        room = self.blurred(room, r.uniform(0, 1) ** 2 * 5 + 0.4)
        empty = room = (room * each(r.uniform(0.88, 1.12, (n, 3))).view(all_, 3, 1, 1) * one(r.uniform(0.75, 1.15, n))).clamp(0, 1)

        # One person, or now and then two
        share, colours = torch.zeros(all_, 1, h, w, device=self.device), torch.zeros(all_, 3, h, w, device=self.device)
        earlier = torch.zeros(n, 1, h, w, device=self.device)
        for _ in range(1 + (r.random() < 0.2)):
            who, moves, speed = self.placed(n, k, (w, h))
            bend = F.interpolate(torch.randn(n, 2, 3, 4, device=self.device), (h, w), mode="bicubic", align_corners=False).permute(0, 2, 3, 1) * self.on(np.where(r.random(n) < 0.5, speed * 0.5, 0)).view(n, 1, 1, 1)
            cut_out = self.people[who].float() / 255
            seen = [self.seen(cut_out, moves[:, q], (w, h), CANVAS, bend * min(q, k - 1)) for q in range(k + 1)]
            earlier = torch.maximum(earlier, seen.pop()[:, 3:])
            person = torch.stack(seen, 1).reshape(all_, 4, h, w)
            a, light = person[:, 3:], each(r.uniform(0.9, 1.1, (n, 3)) * r.uniform(0.75, 1.2, (n, 1))).view(all_, 3, 1, 1)
            colours = colours * (1 - a) + torch.minimum(person[:, :3] * light, a)
            share = share + a * (1 - share)

        # A third of them the photos as they were taken, whoever is in them, the camera moving a little
        which = r.integers(len(self.photos), size=n)
        moves = np.zeros((n, k, 2, 3))
        for i, (pw, ph) in enumerate(self.photo_sizes[which]):
            # As much of the photo as fits, or a piece of it
            scale = r.uniform(0.6, 1) * min(pw / w, ph / h)
            moves[i, :, 0, 0] = moves[i, :, 1, 1] = scale
            moves[i, :, 0, 2] = r.uniform(0, 1) * (pw - scale * w) + shake[0, i] * 0.5
            moves[i, :, 1, 2] = r.uniform(0, 1) ** 2 * (ph - scale * h) + shake[1, i] * 0.5
            if r.random() < 0.5:
                moves[i, :, 0, 0] *= -1
                moves[i, :, 0, 2] += scale * w
        taken = torch.stack([self.seen(self.photos[which].float() / 255, moves[:, q], (w, h), CANVAS) for q in range(k)], 1).reshape(all_, 4, h, w)
        natural = self.some(1 / 3, n)
        is_natural = one(natural) > 0
        light = each(r.uniform(0.9, 1.1, (n, 3)) * r.uniform(0.75, 1.2, (n, 1))).view(all_, 3, 1, 1)
        share, taken = torch.where(is_natural, taken[:, 3:], share), (taken[:, :3] * light).clamp(0, 1)
        room, empty, colours = (torch.where(is_natural, x, y) for x, y in ((taken, room), (taken, empty), (taken * share, colours)))

        # Their shadow, the light, noise and compression
        shadow = self.blurred(F.pad(F.interpolate(share, scale_factor=0.125, mode="area"), (8,) * 4, mode="replicate"), r.uniform(1.5, 8))
        shadow = torch.roll(shadow, (int(r.uniform(-2, 6)), int(r.uniform(-10, 10))), (2, 3))[:, :, 8:-8, 8:-8]
        room = room * (1 - one(np.where(r.random(n) < 0.7, r.uniform(0, 0.35, n), 0) * (1 - natural)) * F.interpolate(shadow, (h, w), mode="bilinear", align_corners=False))
        lamp = self.on((1.1 - 0.75 * r.uniform(0, 1, (n, 1)) ** 2) * (1 + np.cumsum(r.normal(0, 0.02, (n, k)), 1) * (r.random((n, 1)) < 0.4))).reshape(all_, 1, 1, 1)
        picture, empty, share, earlier = half((colours + room * (1 - share)) * lamp).clamp(0, 1), half(empty * lamp), half(share), half(earlier)
        picture = picture + self.blurred(torch.randn_like(picture), 0.5) * one(r.uniform(0, 1, n) ** 2 * 6 + 0.6) / 255
        picture = self.compressed(to_yuv(torch, picture), each(r.uniform(0, 1, n) ** 2 * 4)).clamp(0, 1)
        assert (picture.reshape(all_, -1).amax(1) > 0.05).all(), "the card left a picture empty"

        # The remembered room: unknown where they always were, with gaps, sometimes wrong, a little off or missing
        size = (h // 2, w // 2)
        blobs = lambda across, down, least, some: (F.interpolate(torch.randn(n, 1, down, across, device=self.device), size, mode="bicubic") > least).float().repeat_interleave(k, 0) * one(self.some(some, n))
        kept = to_yuv(torch, empty)
        kept[:, :1] = kept[:, :1] * one(1 + r.normal(0, 0.03, n))
        # Mostly only what they stood in front of before as well: a hand that moves is in front of a known wall
        always = earlier * self.on(self.some(0.7, n)).view(n, 1, 1, 1) + self.on(np.maximum(self.some(0.3, n), natural)).view(n, 1, 1, 1)
        been = torch.minimum(share.reshape(n, k, 1, *size).amax(1), always).repeat_interleave(k, 0)
        near = int(r.choice([1, 4, 8, 13]))
        known = (F.max_pool2d(F.avg_pool2d(been, 3, 1, 1), 2 * near + 1, 1, near) < 0.05).float()
        wrong = blobs(16, 10, 1.6, 0.35)
        first = picture.reshape(n, k, 3, *size)[:, :1].expand(-1, k, -1, -1, -1).reshape(all_, 3, *size)
        kept = torch.where(wrong > 0, first, kept)
        known = torch.maximum(known, wrong * one(self.some(0.5, n))) * (1 - blobs(9, 6, 1.0, 0.5)) * one(self.some(0.65, n))
        if r.random() < 0.12:
            kept = torch.roll(kept, tuple(int(v) for v in r.integers(-3, 4, 2)), (2, 3))
        return [half(x).unflatten(0, (n, k)) for x in (picture, share, kept)] + [(half(known) > 0.99).float().unflatten(0, (n, k))]

    def answers_before(self, share):
        """What the model may have said before a run began: about right, elsewhere, someone else, nothing, with blobs too much or too little."""
        F, torch, r = self.torch.nn.functional, self.torch, self.random
        n, size, out = len(share), share.shape[2:], []
        for i in range(n):
            kind = r.random()
            shift = (int(r.integers(-12, 13)), int(r.integers(-24, 25)))
            out.append(torch.roll(share[i], shift, (1, 2)) if kind < 0.35 else share[i] * 0 if kind < 0.5 else share[(i + 1) % n] if kind < 0.6 else share[i])
        out, blobs, kind = torch.stack(out), F.interpolate(torch.randn(n, 1, 5, 8, device=self.device), size, mode="bicubic"), torch.rand(n, 1, 1, 1, device=self.device)
        out = torch.where((blobs > 1.1) & (kind < 0.4), 1.0, out)
        return torch.where((blobs < -1.2) & (kind > 0.7), 0.0, out)


def to_yuv(torch, x):
    by = torch.tensor([[0.257, 0.504, 0.098], [-0.148, -0.291, 0.439], [0.439, -0.368, -0.071]], device=x.device)
    return torch.nn.functional.conv2d(x, by.view(3, 3, 1, 1), torch.tensor([16.0, 128.0, 128.0], device=x.device) / 255)


def to_rgb(torch, x):
    y, u, v = 1.164383 * (x[:, :1] - 16 / 255), x[:, 1:2] - 128 / 255, x[:, 2:] - 128 / 255
    return torch.cat([y + 1.596027 * v, y - 0.391762 * u - 0.812968 * v, y + 2.017232 * u], 1).clamp(0, 1)


# --- teaching --------------------------------------------------------------------------------------------------------------------------------

def aware(torch, now, last, answer, room, known):
    """What core::person_cut tells the model of each pixel besides its colours."""
    counts = torch.tensor([1.0, 2.0, 2.0], device=now.device).view(1, 3, 1, 1)
    apart = lambda a, b: ((a - b) * counts).abs().amax(1, keepdim=True)
    nothing = torch.zeros_like(known)
    return torch.cat([nothing if answer is None else answer * 2 - 1, (apart(now, room) * 8).clamp(max=2) * known, known, nothing if last is None else (apart(now, last) * 20).clamp(max=2)], 1)


def how_wrong(torch, answer, share, before):
    """Most along the edge, a room shown more than a person hidden, and an error that comes and goes more than one that stays. Gives the errors too."""
    F = torch.nn.functional
    p = answer.sigmoid()
    off = p - share
    spread = lambda x: F.max_pool2d(x, 5, 1, 2)
    edge = (spread(share) + spread(-share) > 0.02).float()
    weight = 1 + 4 * edge
    wrong = ((off.abs() + 0.35 * off.clamp(min=0)) * weight).mean() + 0.15 * (F.binary_cross_entropy_with_logits(answer, share, reduction="none") * weight).mean()
    for by in (1, 2, 4):
        small = F.avg_pool2d(off, by)
        wrong = wrong + 2 * (small[..., 1:] - small[..., :-1]).abs().mean() + 2 * (small[..., 1:, :] - small[..., :-1, :]).abs().mean()
    if before is not None:
        wrong = wrong + 0.5 * ((off - before).abs() * weight).mean()
    return wrong, off, ((off.abs() * edge).sum() / edge.sum().clamp(min=1)).item()


def teach(work, tflite, minutes, seed, out):
    import torch
    device = "cuda"
    model, scenes = person_model(tflite).to(device), Scenes(work, device, seed)
    fastest, runs, pictures = 6e-4, 8, 6
    optimizer = torch.optim.AdamW([dict(params=list(model.weights.values()), by=1), dict(params=[model.aware], by=5)], lr=fastest, weight_decay=0, betas=(0.9, 0.98))
    average = {k: v.clone() for k, v in model.state_dict().items()}
    began, step, edges = time.time(), 0, []
    while (done := (time.time() - began) / 60 / minutes) < 1:
        for group in optimizer.param_groups:
            group["lr"] = group["by"] * (fastest * min(1, step / 200 + 0.02) * (0.5 + 0.5 * math.cos(math.pi * done)) + 4e-6)
        with torch.no_grad():
            colours, share, room, known = scenes.runs(runs, pictures)
            if scenes.random.random() < 0.12:
                # Of someone who isn't upright it is to be half sure: that's how core::person_cut finds out which way up they are
                turns = int(scenes.random.integers(1, 4))
                colours, share, room, known = (torch.rot90(x, turns, (3, 4)) for x in (colours, share * 0.5, room, known))
        last = answer = before = None
        if step % 2:
            answer, last = scenes.answers_before(share[:, 0]), torch.roll(colours[:, 0], tuple(int(v) for v in scenes.random.integers(-1, 2, 2)), (2, 3))
        loss = 0.5 * model.strayed()
        for i in range(pictures):
            said = model(to_rgb(torch, colours[:, i]), aware(torch, colours[:, i], last, answer, room[:, i], known[:, i]))
            wrong, before, edge = how_wrong(torch, said, share[:, i], before)
            loss, answer, last = loss + wrong / pictures, said.sigmoid(), colours[:, i]
        optimizer.zero_grad()
        loss.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        optimizer.step()
        step += 1
        edges.append(edge)
        for k, v in model.state_dict().items():
            average[k].lerp_(v, 0.004 if step > 600 else 0.03)
        if step % 200 == 0:
            print(f"{done * minutes:5.1f} min, {step} steps: {np.mean(edges[-200:]):.4f} wrong along the edge, strayed {model.strayed().item():.4f}", flush=True)
            torch.save(average, work / "taught.pt")
    model.load_state_dict(average)
    model.write(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=("photos", "cut", "teach"))
    parser.add_argument("work", type=Path)
    parser.add_argument("model", nargs="?")
    parser.add_argument("--minutes", type=float, default=60)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", type=Path, default=OUT)
    given = parser.parse_args()
    if given.what == "photos":
        photos(given.work)
    elif given.what == "cut":
        cut(given.work, given.model)
    else:
        teach(given.work, given.model, given.minutes, given.seed, given.out)


if __name__ == "__main__":
    main()
