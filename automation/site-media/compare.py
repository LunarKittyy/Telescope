# python compare.py BEFORE AFTER [--lang en,de,uk,ja] [--look dark,light] [--width 560] [--scale 1] [IDS...]: every scene from two builds of the app, and a page with only the ones that differ.
# BEFORE and AFTER are telescope-rs programs, or commits to build (each in a worktree of its own under WORK/builds).
import argparse, json, os, shutil, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import cv2
import numpy as np
from app import ROOT, WORK, Problem, binary, environment

# a step of a colour nobody sees: how a rounding in the renderer comes out
NOTHING = 6
# one run's scenes go to this many programs, each short enough that none is left drawing alone at the end
PARTS = 8

def git(*args):
    return subprocess.run(["git", "-C", str(ROOT), *args], check=True, capture_output=True, text=True).stdout.strip()

def program(what, build):
    """The telescope-rs a person named, or the one built from the commit they named."""
    if Path(what).is_file():
        return Path(what).resolve(), what
    try:
        commit = git("rev-parse", "--verify", f"{what}^{{commit}}")
    except subprocess.CalledProcessError:
        raise Problem(f"{what} is neither a program nor a commit")
    kept, tree = WORK / "builds" / commit[:12] / "telescope-rs", WORK / "builds" / "tree"
    # a build made from a checkout reads its .slint files from there as it draws, so the tree goes to the commit even when the program is kept
    if tree.is_dir():
        subprocess.run(["git", "-C", str(tree), "checkout", "-q", "--detach", commit], check=True)
    else:
        git("worktree", "add", "--detach", str(tree), commit)
    if not kept.is_file():
        subprocess.run([*build.split(), "cargo", "build", "-p", "telescope-app", "--locked"], cwd=tree / "rust", check=True)
        kept.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(tree / "rust" / "target" / "debug" / "telescope-rs", kept)
    return kept, f"{what} ({commit[:9]})"

def in_one_place(prog):
    """The program under a path that is the same for every build, since the app shows its own path in places."""
    here = WORK / "builds" / "drawing" / "telescope-rs"
    here.parent.mkdir(parents=True, exist_ok=True)
    here.unlink(missing_ok=True)
    try:
        os.link(prog, here)
    except OSError:
        shutil.copy2(prog, here)
    return here

def listing(prog):
    return json.loads(subprocess.run([str(prog), "scenes", "--list"], check=True, capture_output=True, text=True).stdout)

def draw(prog, jobs, runs, ids, more=()):
    """Draws the scenes once per run, {folder: (language, look, scale, width)}, shared out over this many programs. Gives what failed in each run."""
    parts = [ids[n::PARTS] for n in range(min(PARTS, len(ids)))]
    def one(job):
        out, n = job
        lang, look, scale, width = runs[out]
        wide = ["--width", str(width)] if width else []
        # the app empties the folder it draws into, so each part gets its own
        run = subprocess.run([str(prog), "scenes", str(out / f"part-{n}"), *parts[n], "--scale", str(scale), *wide, *more], env=environment(lang, look, "off"), capture_output=True, text=True)
        return out, n, run.stderr
    said = {}
    for out in runs:
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir(parents=True)
    with ThreadPoolExecutor(jobs) as pool:
        for out, n, errors in pool.map(one, [(out, n) for out in runs for n in range(len(parts))]):
            said[out] = said.get(out, "") + errors
            for path in (out / f"part-{n}").glob("*x/*.*"):
                path.rename(out / path.name)
            shutil.rmtree(out / f"part-{n}", ignore_errors=True)
    for out, errors in said.items():
        # some scenes may fail and the rest still count; none at all is a mistake in how it was run
        if not any(out.glob("*.png")):
            raise Problem(f"{prog} drew nothing: {errors.strip()[-500:]}")
    return {out: [l for l in errors.splitlines() if l.startswith("couldn't render")] for out, errors in said.items()}

def mask(before, after, nothing=NOTHING):
    """Where two pictures differ. A different size counts where only one has pixels."""
    h, w = max(before.shape[0], after.shape[0]), max(before.shape[1], after.shape[1])
    a, b = (np.full((h, w, 3), (255, 0, 255), np.uint8) for _ in range(2))
    a[:before.shape[0], :before.shape[1]] = before
    b[:, :] = (0, 255, 0)
    b[:after.shape[0], :after.shape[1]] = after
    return (cv2.absdiff(a, b).max(axis=2) > nothing).astype(np.uint8)

def difference(before, after, again=None, nothing=NOTHING):
    """Boxes around what changed between two pictures and the share of them that did, leaving out what isn't the same twice in the after build either."""
    changed = mask(before, after, nothing)
    if again is not None and again.shape == after.shape:
        # a time that is drawn as 10:41:07 and then 10:41:09 may well differ in its minutes too
        restless = cv2.dilate(mask(after, again, nothing), np.ones((17, 97), np.uint8))
        changed[:restless.shape[0], :restless.shape[1]][restless > 0] = 0
    if not changed.any():
        return [], 0.0
    near = cv2.dilate(changed, np.ones((17, 17), np.uint8))
    _, _, stats, _ = cv2.connectedComponentsWithStats(near)
    boxes = [[int(v) for v in s[:4]] for s in stats[1:]]
    return sorted(boxes, key=lambda b: (b[1], b[0])), float(changed.mean())

def pair(name, old, new, twice, out, group):
    """What the page needs about one scene, None when it looks the same."""
    a, b = old / name, new / name
    key = f"{group}/{name}"
    entry = {"id": name[:-4], "group": group, "before": None, "after": None, "boxes": [], "share": 1.0}
    pictures = {}
    for side, path in (("before", a), ("after", b)):
        if path.is_file():
            pictures[side] = cv2.imread(str(path))
            entry[side] = [f"{side}/{key}", *reversed(pictures[side].shape[:2])]
    if len(pictures) == 2:
        entry["boxes"], entry["share"] = difference(pictures["before"], pictures["after"])
        if entry["boxes"] and twice and (twice / name).is_file():
            entry["boxes"], entry["share"] = difference(pictures["before"], pictures["after"], cv2.imread(str(twice / name)))
        if not entry["boxes"]:
            return None
    for side, path in (("before", a), ("after", b)):
        if side in pictures:
            kept = out / side / key
            kept.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, kept)
    return entry

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("before"); ap.add_argument("after"); ap.add_argument("ids", nargs="*")
    ap.add_argument("--lang", default="en,de,uk,ja")
    ap.add_argument("--look", default="dark")
    ap.add_argument("--width", type=int, help="draw the scenes that are a whole window this wide, 560 is the narrowest")
    ap.add_argument("--scale", default="1")
    ap.add_argument("--build", default="", help="what to put in front of cargo when a commit is built")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out", type=Path, default=WORK / "compare")
    a = ap.parse_args()
    out = a.out
    shutil.rmtree(out, ignore_errors=True)
    runs = [(lang, look) for lang in a.lang.split(",") for look in a.look.split(",")]
    folders, titles, failed = {}, {}, []
    for side, what in (("before", a.before), ("after", a.after)):
        # one side is drawn before the other is built: both commits use the same tree
        prog, titles[side] = program(what, a.build)
        prog = in_one_place(prog)
        listed = listing(prog)
        if a.width and "width" not in listed.get("options", []):
            raise Problem(f"{titles[side]} is too old to draw its windows at another width")
        ids = [i for i in a.ids or listed["scenes"] if i in listed["scenes"]]
        if not ids:
            raise Problem(f"{titles[side]} has none of these scenes")
        drawn = draw(prog, a.jobs, {out / "drawn" / side / "-".join(run): (*run, a.scale, a.width) for run in runs}, ids)
        for run, (folder, bad) in zip(runs, drawn.items()):
            folders[side, run] = folder
            failed += [f"{side}, {'-'.join(run)}: {line}" for line in bad]
        print(f"{titles[side]}: drawn")
    names = {run: sorted({p.name for side in ("before", "after") for p in folders[side, run].glob("*.png")}) for run in runs}
    def pairs(run, names, twice=None):
        return pool.map(lambda n: pair(n, folders["before", run], folders["after", run], twice, out, "-".join(run)), names)
    changed = []
    with ThreadPoolExecutor(a.jobs) as pool:
        first = {run: [e["id"] for e in pairs(run, names[run]) if e] for run in runs}
        shutil.rmtree(out / "before", ignore_errors=True); shutil.rmtree(out / "after", ignore_errors=True)
        for run in runs:
            twice = out / "drawn" / "twice" / "-".join(run)
            again = [i for i in first[run] if i in ids]
            if again:
                draw(prog, a.jobs, {twice: (*run, a.scale, a.width)}, again)
            changed += [e for e in pairs(run, [f"{i}.png" for i in first[run]], twice) if e]
    total = sum(map(len, names.values()))
    restless = sum(map(len, first.values())) - len(changed)
    shutil.rmtree(out / "drawn")
    data = {"titles": titles, "changed": changed, "total": total, "failed": failed, "runs": ["-".join(r) for r in runs], "width": a.width}
    page = (Path(__file__).parent / "scenes" / "studio" / "compare.html").read_text()
    (out / "index.html").write_text(page.replace("/*DATA*/null", json.dumps(data).replace("</", "<\\/")))
    for line in failed:
        print(line)
    if restless:
        print(f"{restless} pictures aren't the same twice in one build (a clock, a live graph) and have no other change, so they're left out")
    print(f"{len(changed)} of {total} pictures changed: {out / 'index.html'}")

if __name__ == "__main__":
    try:
        main()
    except Problem as e:
        sys.exit(str(e))
