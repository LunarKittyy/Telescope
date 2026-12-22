# python gallery.py [--lang en,de,uk,ja] [--look dark,light] [--width 0,560] [--scale 1] [IDS...]: every screen of the app on one page, with search and switches.
import argparse, json, shutil, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from app import WORK, Problem, binary
from compare import draw

def texts(path):
    """The words on a picture, for the search: what is shown and its English."""
    if not path.is_file():
        return ""
    words = dict.fromkeys(w for c in json.loads(path.read_text())["controls"] for w in [c["text"], *c["names"]] if w)
    return " ".join(words)

def size_of(png):
    head = png.open("rb").read(24)
    return [int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")]

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("ids", nargs="*")
    ap.add_argument("--lang", default="en,de,uk,ja")
    ap.add_argument("--look", default="dark,light")
    ap.add_argument("--width", default="0,560", help="window widths, 0 for each scene's own")
    ap.add_argument("--scale", default="1")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--out", type=Path, default=WORK / "gallery")
    a = ap.parse_args()
    prog = binary()
    shutil.rmtree(a.out, ignore_errors=True)
    runs = [(lang, look, int(width)) for lang in a.lang.split(",") for look in a.look.split(",") for width in a.width.split(",")]
    screens, failed = {}, []
    def one(run):
        lang, look, width = run
        key = f"{lang}-{look}-{width}"
        return key, *draw(prog, a.out / key, lang, look, a.scale, width, ["--controls", *a.ids])
    with ThreadPoolExecutor(a.jobs) as pool:
        for key, folder, bad in pool.map(one, runs):
            failed += [f"{key}: {line}" for line in bad]
            for png in sorted(folder.glob("*.png")):
                info = png.with_suffix(".json")
                screens.setdefault(png.stem, {})[key] = [str(png.relative_to(a.out)), *size_of(png), texts(info)]
                info.unlink(missing_ok=True)
            print(f"{key}: drawn")
    data = {"screens": screens, "langs": a.lang.split(","), "looks": a.look.split(","), "widths": [int(w) for w in a.width.split(",")], "scale": float(a.scale)}
    page = (Path(__file__).parent / "scenes" / "studio" / "gallery.html").read_text()
    (a.out / "index.html").write_text(page.replace("/*DATA*/null", json.dumps(data, ensure_ascii=False).replace("</", "<\\/")))
    for line in failed:
        print(line)
    print(f"{len(screens)} screens: {a.out / 'index.html'}")

if __name__ == "__main__":
    try:
        main()
    except Problem as e:
        sys.exit(str(e))
