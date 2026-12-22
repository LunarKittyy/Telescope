# python compare.py BEFORE AFTER [--lang en,de,uk,ja] [--look dark,light] [--width 560] [--scale 1] [IDS...]: every scene from two builds of the app, and a page with only the ones that differ.
# BEFORE and AFTER are telescope-rs programs, or commits to build (each in a worktree of its own under WORK/builds).
import argparse, json, shutil, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import cv2
import numpy as np
from app import ROOT, WORK, Problem, binary, environment

# a step of a colour nobody sees: how a rounding in the renderer comes out
NOTHING = 6

def git(*args):
    return subprocess.run(["git", "-C", str(ROOT), *args], check=True, capture_output=True, text=True).stdout.strip()

def program(what, build):
    """The telescope-rs a person named, or the one built from the commit they named."""
    if Path(what).is_file():
        return Path(what).resolve(), Path(what).name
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

def draw(prog, out, lang, look, scale, width, ids):
    shutil.rmtree(out, ignore_errors=True)
    more = ["--width", str(width)] if width else []
    run = subprocess.run([str(prog), "scenes", str(out), *ids, "--scale", str(scale), *more], env=environment(lang, look), capture_output=True, text=True)
    # some scenes may fail and the rest still count; none at all is a mistake in how it was run
    folder = next(iter(out.glob("*x")), None)
    if folder is None or not any(folder.glob("*.png")):
        raise Problem(f"{prog} drew nothing: {run.stderr.strip()[-500:]}")
    return folder, [l for l in run.stderr.splitlines() if l.startswith("couldn't render")]

def difference(before, after):
    """Boxes around what changed between two pictures in the after picture's pixels, and the share of it that did. A different size counts as changed where only one has pixels."""
    h, w = max(before.shape[0], after.shape[0]), max(before.shape[1], after.shape[1])
    a, b = (np.full((h, w, 3), (255, 0, 255), np.uint8) for _ in range(2))
    a[:before.shape[0], :before.shape[1]] = before
    b[:, :] = (0, 255, 0)
    b[:after.shape[0], :after.shape[1]] = after
    changed = (cv2.absdiff(a, b).max(axis=2) > NOTHING).astype(np.uint8)
    if not changed.any():
        return [], 0.0
    near = cv2.dilate(changed, np.ones((17, 17), np.uint8))
    _, _, stats, _ = cv2.connectedComponentsWithStats(near)
    boxes = [[int(v) for v in s[:4]] for s in stats[1:]]
    return sorted(boxes, key=lambda b: (b[1], b[0])), float(changed.mean())

def pair(name, old, new, out, group):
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
        listed = json.loads(subprocess.run([str(prog), "scenes", "--list"], check=True, capture_output=True, text=True).stdout)
        if a.width and "width" not in listed.get("options", []):
            raise Problem(f"{titles[side]} is too old to draw its windows at another width")
        ids = [i for i in a.ids if i in listed["scenes"]]
        if a.ids and not ids:
            raise Problem(f"{titles[side]} has none of these scenes")
        with ThreadPoolExecutor(a.jobs) as pool:
            jobs = {run: pool.submit(draw, prog, out / "drawn" / side / "-".join(run), *run, a.scale, a.width, ids) for run in runs}
            for run, job in jobs.items():
                folders[side, run], bad = job.result()
                failed += [f"{side}, {'-'.join(run)}: {line}" for line in bad]
        print(f"{titles[side]}: drawn")
    changed, total = [], 0
    with ThreadPoolExecutor(a.jobs) as pool:
        jobs = []
        for run in runs:
            old, new = folders["before", run], folders["after", run]
            names = sorted({p.name for p in old.glob("*.png")} | {p.name for p in new.glob("*.png")})
            total += len(names)
            jobs += [pool.submit(pair, n, old, new, out, "-".join(run)) for n in names]
        changed = [e for e in (j.result() for j in jobs) if e]
    shutil.rmtree(out / "drawn")
    data = {"titles": titles, "changed": changed, "total": total, "failed": failed, "runs": ["-".join(r) for r in runs], "width": a.width}
    page = (Path(__file__).parent / "scenes" / "studio" / "compare.html").read_text()
    (out / "index.html").write_text(page.replace("/*DATA*/null", json.dumps(data).replace("</", "<\\/")))
    for line in failed:
        print(line)
    print(f"{len(changed)} of {total} pictures changed: {out / 'index.html'}")

if __name__ == "__main__":
    try:
        main()
    except Problem as e:
        sys.exit(str(e))
