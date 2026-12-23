# python pictures.py [v5.5.0 | PROGRAM] [NAME...] [--no-clips]: every picture on the website and in the README that shows the desktop app, made again from a release (the newest one unless named).
# Only files that look different are replaced, and it ends with a page of them before and after. A PROGRAM of your own gives the page and replaces nothing. pictures_list.py has a line for each picture.
import argparse, json, os, re, shlex, shutil, subprocess, sys, urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import cv2
import numpy as np
from PIL import Image, ImageDraw
import doc_pictures
from app import HERE, ROOT, WORK, Problem, find
from compare import difference, git

MEDIA = ROOT / "site" / "media"
MADE_FROM = HERE / "made-from.txt"
RELEASES = "https://github.com/LunarKittyy/Telescope/releases"
APK = f"{RELEASES}/latest/download/Telescope.apk"
OUT = WORK / "pictures"
PAD = 5  # between a button and its outline
SCALE = 2
PROGRAMS = 8

def release(version):
    """The AppImage of a stable release, unpacked: (its folder, its version)."""
    where = f"download/v{version}" if version else "latest/download"
    try:
        about = json.load(urllib.request.urlopen(f"{RELEASES}/{where}/manifest.json", timeout=30))
        version = about["version"]
        folder = WORK / "releases" / version
        if not (folder / "squashfs-root" / "telescope-rs").is_file():
            shutil.rmtree(folder, ignore_errors=True)
            folder.mkdir(parents=True)
            image = folder / "Telescope-x86_64.AppImage"
            with urllib.request.urlopen(f"{RELEASES}/download/v{version}/{image.name}", timeout=60) as from_, image.open("wb") as to:
                shutil.copyfileobj(from_, to)
            image.chmod(0o755)
            subprocess.run([image, "--appimage-extract"], cwd=folder, check=True, stdout=subprocess.DEVNULL)
    except (OSError, KeyError, ValueError) as e:
        raise Problem(f"couldn't get {version or 'the newest release'}: {e}")
    if about.get("channel") != "stable":
        raise Problem(f"{version} isn't a stable release, and the website only shows those")
    return folder, version

class Drawer:
    """Runs `telescope-rs scenes` where it can't see this computer: another home, another name, no network."""
    def __init__(self, folder=None, program=None):
        apps = "/home/you/Applications"
        self.box = ["bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--tmpfs", "/home", "--unshare-all", "--hostname", "computer", "--die-with-parent"]
        env = {"HOME": "/home/you", "USER": "you", "LOGNAME": "you", "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"}
        if folder:
            # the name of a mounted AppImage, so the app shows the AppImage's path and not the program's
            self.run = [f"{apps}/.mount_Telescope/telescope-rs"]
            self.box += ["--ro-bind", folder / "squashfs-root", f"{apps}/.mount_Telescope", "--ro-bind", folder / "Telescope-x86_64.AppImage", f"{apps}/Telescope-x86_64.AppImage"]
            env |= {"APPDIR": f"{apps}/.mount_Telescope", "APPIMAGE": f"{apps}/Telescope-x86_64.AppImage"}
        else:
            self.run = [f"{apps}/telescope-rs"]
            # a build from a checkout reads its .slint files from there
            self.box += ["--ro-bind", program, self.run[0], "--ro-bind", ROOT / "rust", ROOT / "rust"]
        for key, value in env.items():
            self.box += ["--setenv", key, value]

    def scenes(self, out, *words):
        out.mkdir(parents=True, exist_ok=True)
        still = ["--clearenv", *self.box[self.box.index("--setenv"):], "--setenv", "TELESCOPE_LANG", "en", "--setenv", "SCENES_LOOK", "dark", "--setenv", "TELESCOPE_MOTION", "off"]
        run = subprocess.run([str(w) for w in [*self.box, *still, "--bind", out, "/tmp/out", "--chdir", "/tmp/out", *self.run, "scenes", *words]], capture_output=True, text=True)
        return run.stdout, [line for line in re.split(r"[\r\n]+", run.stderr) if line and " of " not in line]

    def program(self, path):
        """The app as a program of its own, for howto.py."""
        path.write_text(f'#!/bin/sh\nexec {shlex.join(map(str, [*self.box, *self.run]))} "$@"\n')
        path.chmod(0o755)
        return path

    def check(self):
        said, errors = self.scenes(WORK / "list", "--list")
        if not said:
            raise Problem("the app doesn't start here: " + " ".join(errors)[-400:])
        if "pictures" not in json.loads(said).get("options", []):
            raise Problem("this release is too old: it can't say where the buttons on its cards are. The one after 5.4.1 can")

    def draw(self, sources, out):
        """Draws these sources, {name: what to give the scenes command}: their pictures end up as out/NAME.png and .json."""
        shutil.rmtree(out, ignore_errors=True)
        scenes = [name for name, how in sources.items() if how is None]
        jobs = [[out / f"scenes-{n}", ".", *scenes[n::PROGRAMS]] for n in range(PROGRAMS) if scenes[n::PROGRAMS]]
        for (flag, *more), names in grouped(sources).items():
            folder = out / f"{flag.strip('-')}-{len(jobs)}"
            folder.mkdir(parents=True)
            (folder / "lines.jsonl").write_text("\n".join(json.dumps(sources[name][1]) for name in names) + "\n")
            jobs.append([folder, ".", flag, *more, *(["--config-lines"] if flag == "--card" else []), "/tmp/out/lines.jsonl"])
        with ThreadPoolExecutor(PROGRAMS) as pool:
            said = list(pool.map(lambda job: self.scenes(*job, "--scale", str(SCALE), "--controls")[1], jobs))
        for (flag, *more), names in grouped(sources).items():
            folder = next(job[0] for job in jobs if job[2:3 + len(more)] == [flag, *more])
            made = sorted(folder.glob("*x/*.png")) if flag != "--setup-clip" else sorted(folder.glob("*x/s2-vcam.png"))
            for name, png in zip(names, made):
                for end in (".png", ".json"):
                    shutil.copy(png.with_suffix(end), out / f"{name}{end}")
        for png in out.glob("scenes-*/*x/*.*"):
            shutil.move(png, out / png.name)
        return [line for lines in said for line in lines]

def grouped(sources):
    """The sources one run of the command can draw together."""
    groups = {}
    for name, how in sources.items():
        if how:
            groups.setdefault(how[0], []).append(name)
    return groups

class Shot:
    """One picture of the app with where its controls are, in its pixels."""
    def __init__(self, folder, source):
        self.path = folder / f"{source}.png"
        if not self.path.is_file():
            raise Problem(f"the app has no {source} to draw")
        self.image = Image.open(self.path).convert("RGB")
        self.controls = json.loads(self.path.with_suffix(".json").read_text())["controls"]
        # scenes run without this computer's home or name, so either one here is a mistake
        said = json.dumps(self.controls).lower()
        for secret in {str(Path.home()).lower(), os.uname().nodename.lower()}:
            if secret in said:
                raise Problem(f"{source} shows this computer's name or home folder")

    def rect(self, what):
        """Where a control is: "Name", ("Name", more of what app.find takes), or a list of them for the box around all."""
        if isinstance(what, list):
            boxes = [self.rect(w) for w in what]
            return [f(b[i] for b in boxes) for i, f in enumerate((min, min, max, max))]
        name, more = (what, {}) if isinstance(what, str) else what
        x, y, w, h = find(self.controls, name, **more)["rect"]
        return [v * SCALE for v in (x, y, x + w, y + h)]

    def card(self, what):
        """The card or dialog around a box."""
        x, y = (what[0] + what[2]) / 2, (what[1] + what[3]) / 2
        areas = [[v * SCALE for v in (a, b, a + w, b + h)] for a, b, w, h in (c["rect"] for c in self.controls if c["role"] == "area")]
        around = [a for a in areas if a[0] <= x <= a[2] and a[1] <= y <= a[3]]
        if not around:
            raise Problem("what it outlines isn't on a card. Name one with at=")
        return min(around, key=lambda a: (a[2] - a[0]) * (a[3] - a[1]))

    def crop(self, name, *outlined, at=None, margin=6, above=None, row=False, w=None, h=478, code=None):
        """The card with `outlined` in it from its top, or from `above` pixels over that, with an outline around it (the whole row with `row`). `at` names the card, for a picture without an outline or a button outside every card."""
        base = self.rect(at) if at else None
        marks = [[base[i % 2] + v * SCALE for i, v in enumerate(o)] if isinstance(o, tuple) and len(o) == 4 else self.rect(o) for o in outlined]
        card = base or self.card(marks[0])
        if row:
            marks = [[card[0] + 11 * SCALE, y0, card[2] - 8 * SCALE, y1] for _, y0, _, y1 in marks]
        rings = [(x0 - PAD * SCALE, y0 - PAD * SCALE, x1 + PAD * SCALE, y1 + PAD * SCALE) for x0, y0, x1, y1 in marks]
        x, wide = card[0] - margin * SCALE, w * SCALE if w else card[2] - card[0] + 2 * margin * SCALE
        y = card[1] - margin * SCALE if above is None else (marks[0] if marks else card)[1] - above * SCALE
        for ring in rings:
            if ring[0] < x or ring[1] < y or ring[2] > x + wide or ring[3] > y + wide * h / 800:
                raise Problem("what it outlines is no longer inside the picture. Change its line in pictures_list.py")
        return doc_pictures.panel(self.image, x, y, wide, *rings, h=h, code=code and self.code(code))

    def code(self, name):
        """What doc_pictures.recode needs to put the newest release's link in a download code."""
        x0, y0, x1, y1 = (round(v) for v in self.rect(name))
        middle = self.image.crop((x0, y0, x1, y1)).convert("L").point(lambda v: 255 * (v < 40)).crop((4, 4, x1 - x0 - 4, y1 - y0 - 4)).getbbox()
        return [x0 + 4 + middle[0], y0 + 4 + middle[1], x0 + 4 + middle[2], y0 + 4 + middle[3]], APK

    def whole(self, name, size=None, box=None, code=None):
        """The picture as it is, or a box of it in the app's pixels, this many pixels wide."""
        im = doc_pictures.recode(self.image, *self.code(code)) if code else self.image
        im = im.crop([round(v * SCALE) for v in box]) if box else im
        return im.resize((size, round(size * im.height / im.width)), Image.LANCZOS) if size else im

def read(path):
    """A picture as compare.difference wants it, softened so that an encoder's noise isn't a change."""
    im = cv2.imread(str(path))
    return None if im is None else cv2.blur(im, (3, 3))

def changed(old, new, again=None):
    before, after = (read(p) if isinstance(p, Path) else cv2.blur(p, (3, 3)) for p in (old, new))
    if before is None:
        return [[0, 0, after.shape[1], after.shape[0]]]
    boxes = difference(before, after, again and read(again), nothing=24)[0]
    # the box has 8 pixels of room on each side; a speck isn't a change
    return [b for b in boxes if b[2] > 20 or b[3] > 20]

def frames(path, every=15):
    """Every half second of a clip, and how many frames it has."""
    clip, out, n = cv2.VideoCapture(str(path)), {}, 0
    while clip.grab():
        if n % every == 0:
            out[n] = clip.retrieve()[1]
        n += 1
    return out, n

def make(names, shots, out):
    """Makes the pictures in out/media from shots. Gives {name: what went wrong}."""
    failed = {}
    steps = out / "media" / "steps"
    steps.mkdir(parents=True, exist_ok=True)
    for name in names:
        source, kind, args, kw = LIST[name]
        try:
            doc_pictures.save(name, getattr(Shot(shots, source), kind)(name, *args, **kw), steps)
        except Problem as e:
            failed[name] = str(e)
    return failed

def hero(shots, out):
    """The first screen's window with an empty stage, and its Camera card once for each lens."""
    folder = out / "media" / "hero"
    folder.mkdir(parents=True, exist_ok=True)
    for mm in (15, 23, 85):
        shot = Shot(shots, f"window-{mm}")
        x, y, right, _ = (round(v) for v in shot.rect("CameraCard"))
        shot.image.crop((x, y, right, y + 508)).save(folder / f"camera-card-{mm}.webp", quality=90, method=6)
    shot = Shot(shots, "window-23")
    # the page puts the live picture on the stage, so its "Not streaming" goes
    x0, y0, x1, y1 = shot.rect("Not streaming")
    ImageDraw.Draw(shot.image).rectangle((x0, y0, x1, y1), fill=shot.image.getpixel((round((x0 + x1) / 2), round(y0) - 20)))
    shot.image.save(folder / "app.webp", quality=88, method=6)
    subprocess.run([sys.executable, HERE / "banner.py", out / "banner", "--window", folder / "app.webp"], check=True, stdout=subprocess.DEVNULL)

def clips(drawer, out):
    """The how-to clips, wide and upright. Gives {name: what went wrong}."""
    failed, folder, program = {}, out / "media" / "howto", drawer.program(out / "telescope-rs")
    folder.mkdir(parents=True, exist_ok=True)
    def film(job):
        script, shape = job
        return subprocess.run([sys.executable, HERE / "howto.py", script, "--shape", shape, "--site"], env=os.environ | {"TELESCOPE_RS": str(program)}, capture_output=True, text=True)
    jobs = [(script, shape) for script in sorted((HERE / "howtos").glob("*.txt")) for shape in ("wide", "vertical")]
    with ThreadPoolExecutor(2) as pool:
        for (script, shape), run in zip(jobs, pool.map(film, jobs)):
            name = script.stem + ("-vertical" if shape == "vertical" else "")
            if run.returncode:
                failed[f"howto/{name}"] = (run.stderr.strip().splitlines() or ["it said nothing"])[-1]
                continue
            for made in (WORK / name / "out" / "site").iterdir():
                shutil.copy(made, folder)
    return failed

def by_hand(version):
    """The hand-made pictures whose part of the app changed since they were taken, with the commits that did."""
    to = f"v{version}" if version else "HEAD"
    try:
        git("rev-parse", "--verify", f"{to}^{{commit}}")
    except subprocess.CalledProcessError:
        raise Problem(f"this checkout doesn't have {to}. Run `git fetch --tags`")
    old = {}
    for name, (covers, how) in HAND.items():
        taken = git("log", "-1", "--format=%h", "--", f"site/media/{name}")
        since = [c for c in git("log", "--no-merges", "--format=%s", f"{taken}..{to}", "--", *covers.split()).splitlines() if c]
        if since:
            old.setdefault(how, ([], {}))[0].append(Path(name).stem)
            old[how][1].update(dict.fromkeys(since))
    return [f"{how} ({', '.join(names)}): {'. '.join(list(since)[:3])}" + (f" and {len(since) - 3} more" if len(since) > 3 else "") for how, (names, since) in old.items()]

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("build", nargs="?", default="", help="a release like v5.5.0, or a telescope-rs program")
    ap.add_argument("names", nargs="*", help="only these pictures of pictures_list.py")
    ap.add_argument("--no-clips", action="store_true", help="leave the how-to clips out, which take the longest")
    a = ap.parse_args()
    version = None
    if Path(a.build).is_file():
        title = Path(a.build).name
        drawer = Drawer(program=Path(a.build).resolve())
    elif not a.build or re.fullmatch(r"v?\d+\.\d+\.\d+", a.build):
        folder, version = release(a.build.lstrip("v"))
        title, drawer = f"v{version}", Drawer(folder)
    else:
        raise Problem(f"{a.build} is neither a release nor a program")
    if unknown := [n for n in a.names if n not in LIST]:
        raise Problem(f"not in pictures_list.py: {', '.join(unknown)}")
    drawer.check()
    old = [] if a.names else by_hand(version)
    names = a.names or list(LIST)
    needed = {LIST[n][0] for n in names} | (set() if a.names else {"window-15", "window-23", "window-85"})
    sources = {s: SOURCES.get(s) for s in sorted(needed)}
    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)
    said = drawer.draw(sources, OUT / "drawn")
    failed = make(names, OUT / "drawn", OUT)
    if not a.names:
        try:
            hero(OUT / "drawn", OUT)
        except Problem as e:
            failed["hero and banner"] = str(e)
        doc_pictures.drawings([], OUT / "media" / "steps")
        if not a.no_clips:
            failed |= clips(drawer, OUT)
    pairs = {f"site/media/{p.relative_to(OUT / 'media')}": p for p in sorted((OUT / "media").rglob("*.*"))}
    pairs |= {to: OUT / "banner" / f for f, to in (("banner.png", "docs/assets/banner.png"), ("social-preview.png", "site/media/social-preview.png")) if (OUT / "banner" / f).is_file()}
    stills = {to: new for to, new in pairs.items() if new.suffix != ".mp4" and "/howto/" not in to}
    different = {to: boxes for to, new in stills.items() if (boxes := changed(ROOT / to, new))}
    # a clock isn't the same twice: what differs between two pictures of the same app isn't a change
    restless = [n for n in names if f"site/media/steps/{n}.webp" in different]
    if restless:
        drawer.draw({s: SOURCES.get(s) for s in sorted({LIST[n][0] for n in restless})}, OUT / "twice" / "drawn")
        make(restless, OUT / "twice" / "drawn", OUT / "twice")
        for name in restless:
            to = f"site/media/steps/{name}.webp"
            different[to] = changed(ROOT / to, pairs[to], OUT / "twice" / "media" / "steps" / f"{name}.webp")
    page = [entry(to, ROOT / to, pairs[to], boxes) for to, boxes in different.items() if boxes]
    replace = [to for to, boxes in different.items() if boxes]
    for to in [t for t in pairs if re.search(r"/howto/[^.]+\.mp4$", t)]:
        now, count = frames(pairs[to])
        was, before = frames(ROOT / to) if (ROOT / to).is_file() else ({}, 0)
        at = next((n for n in now if n not in was or changed(was[n], now[n])), None)
        if at is None and abs(count - before) < 3:
            continue
        at = min(now) if at is None else at
        for side, of in (("was", was), ("now", now)):
            if at in of:
                cv2.imwrite(str(OUT / f"{Path(to).stem}-{side}.png"), of[at])
        page.append(entry(f"{to} at {at / 30:g} s", OUT / f"{Path(to).stem}-was.png", OUT / f"{Path(to).stem}-now.png", []))
        replace += [t for t in pairs if re.fullmatch(re.escape(to[:-4]) + r"(\.mp4|\.av1\.mp4|-poster\.webp)", t)]
    notes = [f"{name} couldn't be made: {why}" for name, why in failed.items()] + [f"By hand, may be old: {line}" for line in old]
    data = {"titles": {"before": "On the website", "after": title}, "changed": page, "total": len(pairs), "failed": [], "runs": ["pictures"], "width": None, "notes": notes}
    html = (HERE / "scenes" / "studio" / "compare.html").read_text()
    (OUT / "index.html").write_text(html.replace("/*DATA*/null", json.dumps(data).replace("</", "<\\/")))
    if version:
        for to in replace:
            (ROOT / to).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(pairs[to], ROOT / to)
        if not a.names and not a.no_clips and not failed:
            MADE_FROM.write_text(f"v{version}\n")
    for line in [*(said if failed else []), *notes]:
        print(line)
    print(f"{len(page)} pictures changed{' and replaced' if version and page else ''}: {OUT / 'index.html'}")
    if failed:
        raise Problem(f"{len(failed)} couldn't be made and stay as they were")

def entry(name, old, new, boxes):
    """What the page needs about one picture."""
    out = {"id": name, "group": "pictures", "before": None, "after": None, "boxes": boxes, "share": 1.0}
    for side, path in (("before", old), ("after", new)):
        if path.is_file():
            kept = OUT / side / f"{re.sub(r'[^a-z0-9]+', '-', name)}{path.suffix}"
            kept.parent.mkdir(exist_ok=True)
            shutil.copy(path, kept)
            out[side] = [str(kept.relative_to(OUT)), *Image.open(path).size]
    return out

LIST, SOURCES, HAND = {}, {}, {}
exec((HERE / "pictures_list.py").read_text())

if __name__ == "__main__":
    try:
        main()
    except Problem as e:
        sys.exit(str(e))
