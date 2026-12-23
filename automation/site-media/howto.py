# python howto.py howtos/NAME.txt [--lang de] [--look light] [--shape vertical] [--stills 1,4.5] [--plan] [--keep] [--site]: a how-to clip of the real app from a short script (README.md has the words).
import argparse, json, math, os, random, re, shlex, shutil, subprocess, sys
from pathlib import Path
import cv2
from app import App, HERE, WORK, Problem, find

FPS = 60
SHAPES = {"wide": (1920, 1080), "vertical": (1080, 1920)}
# where the window is shown; the caption has the rest: x, y, width, height
STAGE = {"wide": (0, 0, 1920, 912), "vertical": (0, 0, 1080, 1560)}
ROLES = {"button", "text-input", "combobox", "checkbox", "switch", "tab", "slider", "list-item", "text", "area", "radio-button", "link"}
MAX_ZOOM = 2.1

clamp = lambda v, a, b: min(b, max(a, v))
ease = lambda t: t * t * t * (t * (6 * t - 15) + 10)

def read_script(path):
    steps = []
    for n, line in enumerate(path.read_text().splitlines(), 1):
        try:
            words = shlex.split(line, comments=True)
        except ValueError as e:
            raise Problem(f"{path.name} line {n}: {e}")
        if words:
            steps.append((n, words[0], words[1:]))
    return steps

def target(words):
    """[role] "Name" [in "Area"] [nth N] as find()'s arguments."""
    words, out = list(words), {}
    if len(words) > 1 and words[0] in ROLES:
        out["role"] = words.pop(0)
    if not words:
        raise Problem("a name is missing")
    out["name"] = words.pop(0)
    while words:
        key = words.pop(0)
        if key not in ("in", "nth") or not words:
            raise Problem(f"didn't expect {key!r} here")
        out["area" if key == "in" else "nth"] = words.pop(0) if key == "in" else int(words.pop(0))
    return out

class Clip:
    """Plays a script on the app and keeps what every frame of the clip shows: the window's picture, the pointer, the view and the caption."""
    def __init__(self, name, lang, look, shape, out):
        self.name, self.lang, self.look, self.shape, self.out = name, lang, look, shape, out
        self.app, self.frames, self.captions, self.phone, self.clicks = None, [], [], [], []
        self.window, self.shown, self.pictures = "main", {}, 0
        self.random = random.Random(name)
        self.phone_pictures, self.dialog = {}, None

    @property
    def now(self):
        return len(self.frames) / FPS

    def open(self, scene, size):
        self.size = size
        self.app = App(scene, size, 2, self.lang, self.look)
        stage = STAGE[self.shape]
        self.base = min(stage[2] * (0.94 if self.shape == "vertical" else 0.92) / size[0], stage[3] * 0.92 / size[1])
        self.view = self.from_view = self.to_view = (size[0] / 2, size[1] / 2, self.base)
        self.view_at, self.view_takes = 0, 1
        self.pointer = (size[0] * 0.62, size[1] * 0.8)
        self.app.ask("move", x=self.pointer[0], y=self.pointer[1], window="main")
        self.tick(whole=True)

    def tick(self, whole=False):
        """One frame of the clip."""
        got = self.app.frame(1000 / FPS, whole)
        for name in list(self.shown):
            if name not in got:
                del self.shown[name]
        for name, picture in got.items():
            if picture is not None:
                file = f"{self.pictures:05d}.png"
                cv2.imwrite(str(self.out / "app" / file), cv2.cvtColor(picture, cv2.COLOR_RGBA2BGR), [cv2.IMWRITE_PNG_COMPRESSION, 1])
                self.pictures += 1
                self.shown[name] = [file, picture.shape[1] / 2, picture.shape[0] / 2]
                if name == "main":
                    self.dialog = next((c["rect"] for c in self.app.controls() if c["kind"] == "DialogFrame"), None)
        k = ease(clamp((self.now - self.view_at) / self.view_takes, 0, 1))
        a, b = self.from_view, self.to_view
        # zooming by ratios keeps the speed even to the eye
        zoom = a[2] * (b[2] / a[2]) ** k
        # the point that stays still during a zoom, so it doesn't swing past what it zooms to
        far = k if abs(a[2] - b[2]) < 1e-6 else (1 / a[2] - 1 / zoom) / (1 / a[2] - 1 / b[2])
        self.view = (a[0] + (b[0] - a[0]) * far, a[1] + (b[1] - a[1]) * far, zoom)
        self.frames.append({"app": self.shown["main"][0], "over": self.shown.get("settings"), "dialog": self.dialog, "at": [round(v, 2) for v in self.pointer], "view": [round(v, 4) for v in self.view]})

    def hold(self, seconds):
        for _ in range(round(seconds * FPS)):
            self.tick()

    def offset(self):
        """Where the window the pointer is on starts, in the main window."""
        if self.window == "main" or self.window not in self.shown:
            return 0, 0
        _, w, h = self.shown[self.window]
        return (self.size[0] - w) / 2, (self.size[1] - h) / 2

    def send(self, do, **more):
        x, y = self.offset()
        return self.app.ask(do, x=self.pointer[0] - x, y=self.pointer[1] - y, window=self.window, **more)

    def where(self, words):
        """The rectangle of a control, in the main window."""
        self.window = "settings" if "settings" in self.shown else "main"
        x, y, w, h = find(self.app.controls(self.window), **target(words))["rect"]
        dx, dy = self.offset()
        return x + dx, y + dy, w, h

    def look_at(self, view, takes=None):
        distance = abs(math.log(view[2] / self.view[2])) + math.hypot(view[0] - self.view[0], view[1] - self.view[1]) / 900
        if distance < 0.02:
            return
        self.from_view, self.to_view, self.view_at, self.view_takes = self.view, view, self.now, takes or clamp(0.9 + 0.6 * distance, 0.9, 1.6)

    def zoom_to(self, rect, room=0.8, closer=None):
        x, y, w, h = rect
        _, _, sw, sh = STAGE[self.shape]
        zoom = clamp(min(sw * room / w, sh * room / h), self.base, MAX_ZOOM)
        if closer:
            # upright, the window is already as close as it gets
            zoom = self.base * (closer if self.shape == "wide" else 1)
        # the window's own edges stay at the edge of the view or further out, with the gap they have when it's whole
        def middle(at, size, view):
            gap = (view - size * self.base) / 2 / zoom
            half = view / 2 / zoom
            return size / 2 if size + 2 * gap <= 2 * half else clamp(at, half - gap, size - half + gap)
        self.look_at((middle(x + w / 2, self.size[0], sw), middle(y + h / 2, self.size[1], sh), zoom))

    def go(self, to):
        """The pointer to a point as a hand moves it: slow at both ends, a little off the straight line."""
        a, distance = self.pointer, math.dist(self.pointer, to)
        if distance < 3:
            return
        takes = clamp(0.42 + 0.032 * math.sqrt(distance), 0.5, 1.25)
        bend = distance * self.random.uniform(0.05, 0.09) * self.random.choice((-1, 1))
        nx, ny = -(to[1] - a[1]) / distance, (to[0] - a[0]) / distance
        for i in range(1, round(takes * FPS) + 1):
            t = i / round(takes * FPS)
            # peaks before the middle, as real reaches do
            k = ease(t ** 0.88)
            off = math.sin(math.pi * k) * bend
            self.pointer = (a[0] + (to[0] - a[0]) * k + nx * off, a[1] + (to[1] - a[1]) * k + ny * off)
            self.send("move")
            self.tick()

    def click(self, words):
        x, y, w, h = self.where(words)
        # low and right of the middle, so the pointer doesn't cover the words
        self.go((x + w / 2 + min(w * 0.18, 40), y + h * 0.7))
        self.hold(0.22)
        self.clicks.append(round(self.now, 4))
        self.send("press")
        self.hold(0.1)
        self.send("release")
        self.tick()

    def type(self, text):
        for i, c in enumerate(text):
            self.app.ask("key", text=c, window=self.window)
            pause = 0.075 + self.random.random() * 0.06
            self.hold(pause + (0.09 if c in ":/." else 0))

    def read(self):
        """Waits until the caption has been up long enough to read, about three words a second after noticing it."""
        if self.captions and self.captions[-1]["to"] is None:
            last = self.captions[-1]
            words = max(len(last["plain"].split()), len(last["plain"]) / 7)
            self.hold(max(0, last["from"] + 1.1 + words / 3 - self.now))

    def caption(self, text):
        self.read()
        if self.captions and self.captions[-1]["to"] is None:
            self.captions[-1]["to"] = round(self.now, 4)
        if text:
            named = re.sub(r"\{([^{}]+)\}", lambda m: "\u2068" + self.say(m[1]) + "\u2069", text)
            self.captions.append({"from": round(self.now, 4), "to": None, "text": named, "plain": re.sub("[\u2068\u2069]", "", named)})
            self.hold(0.55)

    def say(self, name):
        """A {name} in a caption as the app has it in this language: its English text, or phone:VIEW for what a view of the phone app says."""
        if not name.startswith("phone:"):
            return self.app.ask("say", text=name)["text"]
        view = json.loads((self.phone_folder() / "home.json").read_text()).get(name[6:])
        if not view or not view["text"]:
            raise Problem(f"the phone's home screen has no text in {name[6:]!r}")
        return view["text"]

    def wait(self, words, gone=False, limit=8):
        start = self.now
        while True:
            try:
                self.where(words)
                there = True
            except Problem as e:
                if not str(e).startswith("there's no"):
                    raise
                there, why = False, e
            if there != gone:
                return
            if self.now - start > limit:
                raise Problem(f"waited {limit} seconds and {words[0]!r} is still there" if gone else f"waited {limit} seconds: {why}")
            self.app.ask("settle")
            self.hold(0.1)

    def phone_folder(self):
        for look in (self.look, "dark"):
            for lang in (self.lang, "en"):
                folder = HERE / "phone" / f"{lang}-{look}"
                if folder.is_dir():
                    if (lang, look) != (self.lang, self.look) and not self.phone_pictures:
                        print(f"No phone/{self.lang}-{self.look}, so the phone shows {folder.name}. phone.py takes them.")
                    return folder
        raise Problem("there are no phone pictures. phone.py takes them")

    def phone_does(self, what, words):
        """The phone comes in, shows one of its screens, is tapped on a view by its id, goes over a control or leaves."""
        w, h = SHAPES[self.shape]
        beside = (w * 0.8, h * 0.45, -2.5, 0.98) if self.shape == "wide" else (w * 0.7, h * 0.56, -2.5, 1.15)
        # it comes and goes at the side, so it never passes over the caption
        away = (w + 290 * beside[3], beside[1] + 90, 7, beside[3])
        def pose(to, takes):
            self.phone.append({"at": round(self.now, 4), "do": "pose", "from": away, "to": to, "takes": takes})
            self.hold(takes)
        def screen(name):
            path = self.phone_folder() / f"{name}.webp"
            if not path.is_file():
                raise Problem(f"there's no {path.name} in {path.parent}")
            self.phone_pictures[name] = str(path)
            self.phone.append({"at": round(self.now, 4), "do": "screen", "more": name})
        if what == "in":
            screen(words[0])
            pose(beside, 1.0)
        elif what == "show":
            screen(words[0])
        elif what == "tap":
            showing = next(s["more"] for s in reversed(self.phone) if s["do"] == "screen")
            views = json.loads((self.phone_folder() / f"{showing}.json").read_text())
            if words[0] not in views:
                raise Problem(f"the phone's {showing} screen has no view {words[0]!r}. It has " + ", ".join(sorted(views)))
            x, y, vw, vh = views[words[0]]["rect"]
            self.phone.append({"at": round(self.now, 4), "do": "touch", "to": [(x + vw / 2) / 1080, (y + vh / 2) / 2400]})
            self.hold(0.24)
        elif what == "over":
            x, y, cw, ch = self.where(words)
            cx, cy, zoom = self.to_view
            sx, sy, sw, sh = STAGE[self.shape]
            # its camera is at the top of its back, so the phone sits lower than what it looks at
            pose((sx + sw / 2 + (x + cw / 2 - cx) * zoom + 40, sy + sh / 2 + (y + ch / 2 - cy) * zoom + 120, -1, beside[3]), 1.1)
        elif what == "out":
            pose(away, 1.0)
        else:
            raise Problem(f"the phone can't {what!r}: in, show, tap, over or out")

    def step(self, do, words):
        if do == "start":
            wide, *rest = words[1:] or ["1300x760"]
            size = rest[1] if self.shape == "vertical" and len(rest) == 2 and rest[0] == "vertical" else wide
            self.open(words[0], tuple(int(v) for v in size.split("x")))
            return
        if self.app is None:
            raise Problem("the first step has to be `start`")
        if do == "caption":
            self.caption(words[0] if words else "")
        elif do == "click":
            self.click(words)
        elif do == "move":
            x, y, w, h = self.where(words)
            self.go((x + w / 2, y + h / 2))
        elif do == "type":
            self.type(words[0])
        elif do == "key":
            self.app.ask("key", text={"Enter": "\n", "Escape": "\u001b", "Tab": "\t"}.get(words[0], words[0]), window=self.window)
            self.tick()
        elif do == "scroll":
            for _ in range(24):
                self.send("scroll", by=-float(words[0]) / 24)
                self.tick()
        elif do == "zoom":
            if words == ["out"]:
                self.look_at((self.size[0] / 2, self.size[1] / 2, self.base))
            else:
                closer = float(words.pop()) if len(words) > 1 and re.fullmatch(r"[\d.]+", words[-1]) and words[-2] != "nth" else None
                self.zoom_to(self.where(words), closer=closer)
        elif do == "wait":
            gone = words[-1] == "gone" and len(words) > 1
            self.wait(words[:-1] if gone else words, gone)
        elif do == "read":
            self.read()
        elif do == "pause":
            self.hold(float(words[0]))
        elif do == "cue":
            self.app.ask("cue", name=words[0])
        elif do == "phone":
            self.phone_does(words[0], words[1:])
        elif do == "poster":
            self.poster = len(self.frames)
        else:
            raise Problem(f"there's no step called {do!r}")

    def finish(self):
        self.caption("")
        self.look_at((self.size[0] / 2, self.size[1] / 2, self.base), 1.1)
        # back to where it began, so the clip can loop
        self.go((self.size[0] * 0.62, self.size[1] * 0.8))
        self.hold(max(0, 1.15 - (self.now - self.view_at)))
        self.hold(0.7)

def website(name, out, shape, poster):
    """The smaller files the website uses, in out/site. pictures.py copies them to site/media/howto."""
    site = out / "out" / "site"
    site.mkdir(parents=True)
    frames = ["ffmpeg", "-v", "error", "-y", "-framerate", str(FPS), "-i", str(out / "c%05d.png"), "-vf", "fps=30,scale=" + ("720:1280" if shape == "vertical" else "1440:810") + ":flags=lanczos"]
    end = ["-pix_fmt", "yuv420p", "-movflags", "+faststart", "-an"]
    subprocess.run(frames + ["-c:v", "libx264", "-preset", "slow", "-crf", "26"] + end + [str(site / f"{name}.mp4")], check=True)
    subprocess.run(frames + ["-c:v", "libaom-av1", "-crf", "34", "-b:v", "0", "-cpu-used", "4", "-row-mt", "1"] + end + [str(site / f"{name}.av1.mp4")], check=True)
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(out / f"c{poster:05d}.png"), "-vf", f"scale=-2:{SHAPES[shape][1]}:flags=lanczos", "-c:v", "libwebp", "-q:v", "82", str(site / f"{name}-poster.webp")], check=True)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("script", type=Path)
    ap.add_argument("--lang", default="en")
    ap.add_argument("--look", default="dark", choices=["dark", "light", "oled", "classic"])
    ap.add_argument("--shape", default="wide", choices=SHAPES)
    ap.add_argument("--stills", help="only these seconds, as pictures")
    ap.add_argument("--plan", action="store_true", help="play the script and write the timeline, no pictures")
    ap.add_argument("--keep", action="store_true", help="keep the frames after encoding")
    ap.add_argument("--site", action="store_true", help="only the files for the website")
    ap.add_argument("--workers", default="6")
    a = ap.parse_args()
    if not a.script.is_file():
        raise Problem(f"{a.script} isn't there")
    # pair-a-phone.de.txt next to pair-a-phone.txt is the German one, with its own captions
    own = a.script.with_name(f"{a.script.stem}.{a.lang}.txt")
    script = own if own.is_file() else a.script
    if a.lang != "en" and script is a.script:
        print(f"No {own.name}, so the captions stay English.")
    name = "-".join([a.script.stem] + [v for v, usual in ((a.lang, "en"), (a.look, "dark"), (a.shape, "wide")) if v != usual])
    out = WORK / name
    shutil.rmtree(out, ignore_errors=True)
    (out / "app").mkdir(parents=True)
    clip = Clip(name, a.lang, a.look, a.shape, out)
    line = 0
    try:
        for line, do, words in read_script(script):
            clip.step(do, words)
        clip.finish()
    except Problem as e:
        raise Problem(f"{script.name} line {line}: {e}")
    except (ValueError, IndexError):
        raise Problem(f"{script.name} line {line}: `{' '.join([do, *words])}` isn't written the way README.md has it")
    finally:
        if clip.app:
            clip.app.close()
    poster = getattr(clip, "poster", len(clip.frames) // 2)
    plan = {"fps": FPS, "shape": a.shape, "lang": a.lang, "look": a.look, "stage": STAGE[a.shape], "size": clip.size, "frames": clip.frames,
            "captions": clip.captions, "phone": clip.phone, "phonePictures": clip.phone_pictures, "clicks": clip.clicks, "duration": len(clip.frames) / FPS}
    (out / "plan.js").write_text("window.PLAN = " + json.dumps(plan) + ";\n")
    print(f"{name}: {clip.now:.1f} s, {clip.pictures} pictures of the app, poster at {poster / FPS:.2f} s")
    if a.plan:
        return
    width, height = SHAPES[a.shape]
    page = f"{HERE / 'scenes' / 'howto' / 'index.html'}?plan={out}"
    render = [sys.executable, str(HERE / "render.py"), page, str(out), "--prefix", "c", "--fps", str(FPS), "--size", f"{width}x{height}", "--workers", a.workers]
    subprocess.run(render + (["--stills", a.stills] if a.stills else []), check=True)
    if not a.stills:
        if not a.site:
            subprocess.run([str(HERE / "clips" / "encode.sh"), name, "20", "60", str(poster), str(FPS), str(height if a.shape == "vertical" else 1080)], check=True, env=os.environ | {"SITE_MEDIA_WORK": str(WORK)})
        website(name, out, a.shape, poster)
        # a clip's frames are most of a gigabyte
        if not a.keep:
            for frame in out.glob("c*.png"):
                frame.unlink()
        print(out / "out")

if __name__ == "__main__":
    try:
        main()
    except Problem as e:
        sys.exit(str(e))
    except subprocess.CalledProcessError as e:
        sys.exit(f"{Path(next(c for c in e.cmd if c != sys.executable)).name} stopped, what it said is above")
