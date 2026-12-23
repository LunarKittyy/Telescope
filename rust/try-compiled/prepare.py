"""Turns what `telescope-rs scenes` wrote with SLINT_DUMP into the folders and states build.rs and compare.py read: prepare.py RAW."""

import json
import re
import shutil
import sys
from pathlib import Path

raw = Path(sys.argv[1])
here = Path(__file__).parent
dumps, kit = here / "dumps", here / "../crates/ui-kit/ui"


def place(name, window, source, own_kit=False):
    to = dumps / name
    shutil.rmtree(to, ignore_errors=True)
    if own_kit:
        shutil.copytree(kit, to / "ui-kit")
    shutil.copytree(raw / source / window, to, dirs_exist_ok=True)
    if not own_kit:
        shutil.rmtree(to / "ui-kit", ignore_errors=True)
    # Slint 1.19 calls this row's height a loop: a button with a place of its own no longer counts for it
    for card in to.glob("plugins/phot*/card.slint"):
        text = card.read_text()
        old = "        Button {\n            width: parent.width;\n            height: parent.height;\n            shrinks: true;"
        assert old in text
        card.write_text(text.replace(old, old + " x: 0; y: 0;"))
    return (to / f"{window}.slint").read_text()


def cards(doc):
    """{plugin's card file: the id its card has in the document}"""
    return {file: piece for piece, file in re.findall(r'import \{ [\w-]+ as (\w+)C \} from "(plugins/[^"]+)"', doc)}


def state(source, scene):
    return json.loads((raw / source / f"{scene}.json").read_text())


def clicks(source, scene, labels):
    """The middle of the first control that says each label."""
    found = json.loads((raw / f"{source}-pictures/1x" / f"{scene}.json").read_text())["controls"]
    at = []
    for label in labels:
        c = next((c for c in found if label in (c["text"], *c["names"]) and c["enabled"]), None)
        print(f"{scene}: {label} at {c and c['rect']}")
        if c:
            x, y, w, h = c["rect"]
            at.append([x + w / 2, y + h / 2])
    return at


def write(name, value):
    (dumps / f"{name}.json").write_text(json.dumps(value))
    print(f"{name}: {len(value['properties'])} properties, {value['size']}, {len(value.get('clicks', []))} clicks")


everything, few = cards(place("all", "window", "all")), cards(place("window", "window", "few"))
print(len(everything), "cards in all,", len(few), "on a fresh start")
PRESSED = ["Presets", "Mirror", "Transforms"]
write("all-wide", {**state("all", "main-wide"), "clicks": clicks("all", "main-wide", PRESSED)})
write("all-narrow", state("all", "main-narrow"))
write("window-wide", {**state("few", "main-wide"), "clicks": clicks("few", "main-wide", PRESSED)})
# The window with every card in it, and the ones a fresh start hasn't switched on hidden: it has to look like the window without them
hidden = state("few", "main-wide")
same = {everything[file]: few[file] for file in everything if file in few}
moved = {}
for key, value in hidden["properties"].items():
    piece = next((new for new, old in same.items() if re.match(rf"{old}-", key)), None)
    moved[key if piece is None else piece + key[len(same[piece]):]] = value
for file, piece in everything.items():
    if file not in few:
        moved[f"{piece}-visible"] = False
write("all-few", {**hidden, "properties": moved})
place("settings", "settings", "all")
write("settings-video", state("all", "setup-about"))
for lang in ("de", "ja"):
    place(f"all-{lang}", "window", lang, own_kit=True)
    write(f"all-{lang}", {**state(lang, "main-wide"), "dump": f"all-{lang}"})
