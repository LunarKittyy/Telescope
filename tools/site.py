#!/usr/bin/env python3
"""Build the website from site/ and site-docs/ with Zola.

Usage: site.py serve     preview at http://127.0.0.1:1111, reloads when a file changes
       site.py build     write the finished site to site/public
       site.py check     build, then check links, addresses and each page's basics

The first run downloads the Zola version below into site/.zola. docs/development/website.md has the rest.
"""

import argparse
import hashlib
import io
import json
import os
import platform
import re
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
PUBLIC = SITE / "public"
HOME = "https://telescope.webcam"

ZOLA = "0.23.6"
# SHA-256 of each archive on https://github.com/getzola/zola/releases
ARCHIVES = {
    ("Linux", "x86_64"): ("x86_64-unknown-linux-musl.tar.gz", "7d77a4220a4f699cba2fc0e0c7859f780e887e269159ad4fab90e11ea16c906f"),
    ("Linux", "aarch64"): ("aarch64-unknown-linux-gnu.tar.gz", "266448fffbf7c7004ca399d0e76dd699541771096d8a42aede98cebe2a029d02"),
    ("Windows", "AMD64"): ("x86_64-pc-windows-msvc.zip", "79179284f816febc281adbedb27189806cf22f83e8be4d0fca6835fbeeb09587"),
    ("Darwin", "arm64"): ("aarch64-apple-darwin.tar.gz", "cbffbd29b3f59c3f52633507c8cb945a7a02d8b1399b43b235f5932912297aa3"),
    ("Darwin", "x86_64"): ("x86_64-apple-darwin.tar.gz", "79a4d0ab51a4d863c068e6e594c6fce36f0aa17429a414ea63066f5910d14460"),
}

# Addresses that were public before the site had a generator. They're in other people's links and have to keep working.
OLD_ADDRESSES = ["/", "/compare.html", "/favicon.svg", "/robots.txt", "/sitemap.xml"]
OLD_ANCHORS = ["top", "setup", "connect", "get", "plugins", "controls", "more", "faq", "downloads"]

# The only file pages may load from another website. It counts visits
VISIT_COUNTER = "https://static.cloudflareinsights.com/beacon.min.js"


def zola() -> Path:
    """The pinned Zola, downloaded the first time."""
    exe = SITE / ".zola" / ZOLA / ("zola.exe" if os.name == "nt" else "zola")
    if exe.is_file():
        return exe
    key = (platform.system(), platform.machine())
    if key not in ARCHIVES:
        sys.exit(f"There's no Zola build for {key[0]} on {key[1]}.")
    name, digest = ARCHIVES[key]
    url = f"https://github.com/getzola/zola/releases/download/v{ZOLA}/zola-v{ZOLA}-{name}"
    print(f"Downloading Zola {ZOLA}")
    with urllib.request.urlopen(url, timeout=60) as r:
        data = r.read()
    if hashlib.sha256(data).hexdigest() != digest:
        sys.exit(f"{url} isn't the file this script expects.")
    if name.endswith(".zip"):
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            program = z.read(exe.name)
    else:
        with tarfile.open(fileobj=io.BytesIO(data)) as t:
            program = t.extractfile(exe.name).read()
    exe.parent.mkdir(parents=True, exist_ok=True)
    exe.write_bytes(program)
    exe.chmod(0o755)
    return exe


def link(where: Path, to: Path) -> None:
    """Zola only reads content/ and static/ inside site/. This links in the folders that live elsewhere."""
    if where.exists():
        return
    if os.name == "nt":  # a junction needs no admin rights
        subprocess.run(["cmd", "/c", "mklink", "/J", str(where), str(to)], check=True, stdout=subprocess.DEVNULL)
    else:
        where.symlink_to(os.path.relpath(to, where.parent))


def icons() -> dict:
    """The icons of both apps as SVG for the button_icon component, from the files the apps are built with."""
    desktop = {}
    for f in sorted((ROOT / "rust/crates/ui-kit/ui/icons").glob("*.svg")):
        svg = f.read_text(encoding="utf-8").strip()
        # Some cut a gap with a mask, whose id can't be on a page twice. The same shape in the button's colour looks no different
        if mask := re.search(r'<mask.*?stroke="none"/>(.*?)</mask>', svg):
            gap = mask[1].replace("#000000", "var(--night-raised)")
            svg = re.sub(r'(<g) mask="[^"]+"(>.*?</g>)|(<rect[^>]*?) mask="[^"]+"(/>)',
                         lambda m: "".join(p or "" for p in m.groups()) + gap, svg.replace(mask[0], ""))
        desktop[f.stem] = svg.replace("#ffffff", "currentColor")
    phone = {}
    for f in sorted((ROOT / "android/app/src/main/res/drawable").glob("ic_*.xml")):
        paths = "".join(f'<path d="{d}"/>' for d in re.findall(r'android:pathData="([^"]+)"', f.read_text(encoding="utf-8")))
        phone[f.stem.removeprefix("ic_")] = ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" '
                                             f'stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>')
    return {"desktop": desktop, "phone": phone}


def run(*args: str) -> int:
    link(SITE / "content", ROOT / "site-docs")
    link(SITE / "static" / "media", SITE / "media")
    (SITE / "icons.json").write_text(json.dumps(icons(), indent=1), encoding="utf-8")
    return subprocess.run([str(zola()), "--root", str(SITE), *args]).returncode


class Page(HTMLParser):
    """What the checks need from one built page."""

    def __init__(self, text: str):
        super().__init__()
        self.ids, self.links, self.loads, self.h1 = [], [], [], 0
        self.title, self.description, self.no_alt, self.noindex = "", "", [], False
        self.in_title = False
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if a.get("id"):
            self.ids.append(a["id"])
        if tag == "a" and a.get("href"):
            self.links.append(a["href"])
        elif tag == "h1":
            self.h1 += 1
        elif tag == "title":
            self.in_title = True
        elif tag == "meta" and a.get("name") == "description":
            self.description = a.get("content") or ""
        elif tag == "meta" and a.get("name") == "robots":
            self.noindex = "noindex" in (a.get("content") or "")
        if tag == "img" and "alt" not in a:
            self.no_alt.append(a.get("src"))
        if tag == "link" and a.get("rel") in ("stylesheet", "icon", "preload", "modulepreload"):
            self.loads.append(a.get("href"))
        if tag in ("script", "img", "video", "source", "iframe", "audio", "embed"):
            self.loads += [a[k] for k in ("src", "poster") if a.get(k)]
            self.loads += [part.split()[0] for part in (a.get("srcset") or "").split(",") if part.strip()]

    def handle_endtag(self, tag):
        if tag == "title":
            self.in_title = False

    def handle_data(self, data):
        if self.in_title:
            self.title += data


def file_for(path: str) -> Path:
    f = PUBLIC / unquote(path).lstrip("/")
    return f / "index.html" if path.endswith("/") else f


def resolve(page: str, target: str):
    """The target as (path, anchor), or None when it's on another site."""
    u = urlsplit(urljoin(HOME + page, target))
    return (u.path, unquote(u.fragment)) if f"{u.scheme}://{u.netloc}" == HOME else None


def check_page(name: str, p: Page, pages: dict) -> list[str]:
    out = []
    for href in p.links:
        at = resolve(name, href)
        if not at:
            continue
        if not file_for(at[0]).is_file():
            out.append(f"{href} leads nowhere")
        elif at[1] and at[0] in pages and at[1] not in pages[at[0]].ids:
            out.append(f"{href} has no such place on that page")
    for src in p.loads:
        at = resolve(name, src)
        if not at and src != VISIT_COUNTER and not src.startswith("data:"):
            out.append(f"loads {src} from another site")
        elif at and not file_for(at[0]).is_file():
            out.append(f"{src} doesn't exist")
    out += [f"the picture {src} has no alt text" for src in p.no_alt]
    out += [f"the id {i} is used twice" for i in sorted({i for i in p.ids if p.ids.count(i) > 1})]
    if name != "/compare.html":  # only a redirect
        if p.h1 != 1:
            out.append(f"has {p.h1} main headings instead of one")
        out += [f"has no {what}" for what in ("title", "description") if not getattr(p, what).strip()]
    return out


def check() -> int:
    pages = {}
    for f in sorted(PUBLIC.rglob("*.html")):
        pages[("/" + f.relative_to(PUBLIC).as_posix()).removesuffix("index.html")] = Page(f.read_text(encoding="utf-8"))
    problems = [f"{name}: {text}" for name, p in pages.items() for text in check_page(name, p, pages)]

    listed = {name: p for name, p in pages.items() if not p.noindex and name != "/compare.html"}
    for what in ("title", "description"):
        first = {}
        for name, p in listed.items():
            if first.setdefault(getattr(p, what), name) != name:
                problems.append(f"{name}: has the same {what} as {first[getattr(p, what)]}")
    for f in sorted(PUBLIC.rglob("*.css")):
        name = "/" + f.relative_to(PUBLIC).as_posix()
        for src in re.findall(r"url\([\"']?([^\"')]+)", f.read_text(encoding="utf-8")):
            at = resolve(name, src)
            if not at or not file_for(at[0]).is_file():
                problems.append(f"{name}: {src} isn't a file of this site")
    for f in sorted((PUBLIC / "js").glob("*.js")):
        if re.search(r"\(\?<[=!]", f.read_text(encoding="utf-8")):
            problems.append(f"/js/{f.name}: Safari before 16.4 can't read a file with a lookbehind, (?<= or (?<!, in it")
    problems += [f"{path} used to be here and is gone" for path in OLD_ADDRESSES if not file_for(path).is_file()]
    problems += [f"/#{a} used to be a place on the home page and is gone" for a in OLD_ANCHORS if a not in pages["/"].ids]

    print("\n".join(problems) if problems else f"All {len(pages)} pages are fine.")
    return 1 if problems else 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=["serve", "build", "check"])
    what = ap.parse_args().what
    if what == "serve":
        return run("serve")
    return run("build") or (check() if what == "check" else 0)


if __name__ == "__main__":
    sys.exit(main())
