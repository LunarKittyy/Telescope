# python window_parts.py [--full FOLDER]: the pictures in docs/development/window-parts.md, which name the parts of the windows. It writes docs/assets/parts-*.webp from the desktop app built in rust/ and the phone's screen in phone/en-dark.
# Every line ends on a part because the places come from the app. A part that's gone is an error with the names on that screen. --full also keeps them as large PNGs.
import argparse, json, sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont
import pictures
from app import HERE, ROOT, WORK, Problem, binary
sys.path.insert(0, str(HERE / "clips"))
from states import state

PINK, PAPER = "#c2185b", "#fafafa"
SCALE = pictures.SCALE = 3
WIDE = 2600  # of the pictures in the repo
FONTS = ROOT / "rust/crates/ui-kit/ui/fonts"
ON = {"background": {"mode": "blur"}, "framing": {"on": True}, "microphone": {"enabled": True}}

class Sheet:
    """A screen with a margin around it for the names. Every number is in the screen's own pixels, `unit` of them make one of the app's."""
    def __init__(self, screen, unit, left, top, right, bottom):
        self.unit, self.w, self.h = unit, screen.width, screen.height
        self.at = (left * unit, top * unit)
        self.image = Image.new("RGB", (self.w + (left + right) * unit, self.h + (top + bottom) * unit), PAPER)
        self.image.paste(screen, self.at)
        self.draw = ImageDraw.Draw(self.image)
        self.font = ImageFont.truetype(str(FONTS / "IBMPlexSans-SemiBold.ttf"), 17 * unit)
        self.taken = []

    def outline(self, box, inside=0):
        d = inside * self.unit
        x0, y0, x1, y1 = (v + self.at[i % 2] for i, v in enumerate(box))
        self.draw.rounded_rectangle((x0 + d, y0 + d, x1 - d, y1 - d), 6 * self.unit, outline=PINK, width=2 * self.unit)

    def name(self, text, x, y, to=None):
        """The name with its middle at x, y and a line from it to a point on its part."""
        u = self.unit
        x, y = x + self.at[0], y + self.at[1]
        half_w, half_h = self.font.getlength(text) / 2 + 9 * u, 14 * u
        box = (x - half_w, y - half_h, x + half_w, y + half_h)
        if box[0] < 0 or box[1] < 0 or box[2] > self.image.width or box[3] > self.image.height:
            raise Problem(f'"{text}" doesn\'t fit in the margin')
        if hit := next((t for t, b in self.taken if box[0] < b[2] and b[0] < box[2] and box[1] < b[3] and b[1] < box[3]), None):
            raise Problem(f'"{text}" lies on "{hit}"')
        self.taken.append((text, box))
        if to:
            end = (to[0] + self.at[0], to[1] + self.at[1])
            self.draw.line((x, y, *end), fill=PINK, width=2 * u)
            r = 5 * u
            self.draw.ellipse((end[0] - r, end[1] - r, end[0] + r, end[1] + r), fill=PINK, outline="white", width=round(1.5 * u))
        self.draw.rounded_rectangle(box, 6 * u, fill=PINK)
        self.draw.text((x, y), text, font=self.font, fill="white", anchor="mm")

    def beside(self, text, box, at=0.5):
        """A name in the left or right margin, whichever is nearer, level with its part."""
        y = box[1] + (box[3] - box[1]) * at
        half, gap = self.font.getlength(text) / 2 + 9 * self.unit, 20 * self.unit
        left = box[0] <= self.w - box[2]
        self.name(text, -gap - half if left else self.w + gap + half, y, (box[0] if left else box[2], y))

    def above(self, text, box):
        x = (box[0] + box[2]) / 2
        self.name(text, x, -26 * self.unit, (x, box[1]))

    def below(self, text, box):
        x = (box[0] + box[2]) / 2
        self.name(text, x, self.h + 26 * self.unit, (x, box[3]))

    def save(self, name, full):
        if full:
            self.image.save(full / f"{name}.png", optimize=True)
        small = self.image
        if small.width > WIDE:
            small = small.resize((WIDE, round(WIDE * small.height / small.width)), Image.LANCZOS)
        file = ROOT / "docs/assets" / f"{name}.webp"
        small.save(file, quality=88, method=6)
        print(f"{file.relative_to(ROOT)}  {small.width}x{small.height}  {file.stat().st_size // 1024} KB")

def around(boxes):
    return [f(b[i] for b in boxes) for i, f in enumerate((min, min, max, max))]

def main_window(shot, full):
    u, rect = SCALE, shot.rect
    stage = rect(("Preview", {"role": "image"}))
    # the page's own photo of the camera's picture, where the app would draw it
    photo = Image.open(ROOT / "site/media/pictures/lens-23.webp").convert("RGB")
    wide, tall = round(stage[2] - stage[0]), round(stage[3] - stage[1])
    size = min(wide / photo.width, tall / photo.height)
    photo = photo.resize((round(photo.width * size), round(photo.height * size)), Image.LANCZOS)
    shot.image.paste(photo, (round(stage[0] + (wide - photo.width) / 2), round(stage[1] + (tall - photo.height) / 2)))
    s = Sheet(shot.image, u, 150, 52, 150, 52)
    # the bars are as tall as leaves their buttons in the middle
    middle = lambda box: (box[1] + box[3]) / 2
    start, count = rect("Stop streaming"), rect(("Active cards", {"role": "list"}))
    header = [0, 0, s.w, 2 * middle(start)]
    status_bar = [0, 2 * middle(count) - s.h, s.w, s.h]
    boxes = lambda **more: [[v * u for v in (x, y, x + w, y + h)] for x, y, w, h in (c["rect"] for c in shot.controls if all(c[k] == v for k, v in more.items()))]
    cards = [b for b in boxes(role="area") if b[1] < status_bar[1]]
    # a column goes from the header bar to the status bar and as far as its scroll bar, which has the 17 pixels beside its cards
    column = lambda cards: [cards[0][0] - 6 * u, stage[1] - 6 * u, cards[0][2] + 17 * u, status_bar[1] - 10 * u]
    left, right = column([c for c in cards if c[2] < stage[0]]), column([c for c in cards if c[0] > stage[2]])
    card = rect("CameraCard")
    under = [b for b in boxes() if stage[0] <= b[0] and b[2] <= stage[2] and stage[3] <= b[1] < status_bar[1]]
    bar = [stage[0], stage[3], stage[2], 2 * middle(around(under)) - stage[3]]
    live = rect("Live")
    word = ImageFont.truetype(str(FONTS / "IBMPlexSans-Regular.ttf"), 13 * u).getlength("Live")
    status = [live[0] - 6 * u, middle(live) - 13 * u, live[0] + word + 6 * u, middle(live) + 13 * u]
    wider = lambda box: [box[0] - 5 * u, box[1] - 3 * u, box[2] + 5 * u, box[3] + 3 * u]
    active, pins = wider(around([rect("3 on"), count])), wider(around(boxes(kind="PinReadout")))
    for box in (header, status_bar, left, right, stage, bar, card):
        s.outline(box, 1)
    for box in (status, active, pins):
        s.outline(box)
    for text, button in (("Source picker", "Source"), ("Sources", ("Sources", {"role": "button"})), ("Presets", ("Presets", {"role": "button"})), ("Settings", "Settings"), ("Plugins", "Plugins"), ("Cameras", "Cameras"), ("Start button", "Stop streaming")):
        s.above(text, rect(button))
    s.beside("Header bar", header)
    s.beside("Left column", left)
    s.beside("Status bar", status_bar)
    s.beside("Card", card, 0.4)
    s.beside("Right column", right, 0.75)
    s.name("Preview", (stage[0] + stage[2]) / 2, stage[1] + 40 * u)
    # in the widest gap between its buttons
    edges = sorted([bar[0], *(x for b in under for x in (b[0], b[2])), bar[2]])
    gap = max(range(0, len(edges), 2), key=lambda i: edges[i + 1] - edges[i])
    s.name("Preview bar", (edges[gap] + edges[gap + 1]) / 2, middle(bar))
    s.below("Status", status)
    s.below("Active cards", active)
    s.below("Pinned stats", pins)
    s.save("parts-window", full)

def cameras_window(shot, full):
    s, rect, u = Sheet(shot.image, SCALE, 150, 12, 150, 12), shot.rect, SCALE
    first, second, empty = (rect((name, {"role": "groupbox"})) for name in ("Telescope", "Telescope #2", "Telescope #3"))
    for box in (first, empty):
        s.outline(box, -2)
    s.beside("Place", first)
    s.beside("Empty place", empty)
    # the empty places under these buttons have room for a name
    for text, button in (("Edit picture", "Edit picture"), ("Change", "Change what goes to Telescope #2")):
        x0, _, x1, y1 = rect(button)
        s.name(text, (x0 + x1) / 2, empty[1] + 34 * u, ((x0 + x1) / 2, y1))
    s.beside("Take out", rect("Take Old phone out"))
    s.beside("Done", rect("Done"))
    s.save("parts-cameras", full)

def phone(full):
    folder, u = HERE / "phone" / "en-dark", 3
    views = json.loads((folder / "paired.json").read_text())
    screen = Image.open(folder / "paired.webp").convert("RGB")
    rect = lambda name: [views[name]["rect"][0], views[name]["rect"][1], views[name]["rect"][0] + views[name]["rect"][2], views[name]["rect"][1] + views[name]["rect"][3]]
    top, settings = rect("header"), rect("btnSettings")
    # over the bar is Android's own, which has the clock
    top[1] = settings[1] + settings[3] - top[3]
    # what can be touched reaches 10 pixels past what a button shows
    face = lambda name: [v + d for v, d in zip(rect(name), (10, 10, -10, -10))]
    # a card has no name in the picture's list: it's where the colour beside the text changes
    edge = rect("tvStatus")[0] - 8 * u
    ground = screen.getpixel((2, top[3] + 4 * u))
    different = lambda x, y: sum(abs(a - b) for a, b in zip(screen.getpixel((x, y)), ground)) > 12
    rows = [y for y in range(top[3] + 4 * u, screen.height - 40 * u) if different(edge, y)]
    starts = [y for y in rows if y - 1 not in rows]
    ends = [y + 1 for y in rows if y + 1 not in rows]
    middle = (starts[0] + ends[0]) // 2
    across = [x for x in range(screen.width) if different(x, middle)]
    cards = [[across[0], y0, across[-1] + 1, y1] for y0, y1 in zip(starts, ends)]
    if len(cards) != 3:
        raise Problem(f"the phone's screen has {len(cards)} cards and not 3")
    s = Sheet(screen.crop((0, 0, screen.width, cards[-1][3] + 24 * u)), u, 160, 52, 160, 12)
    s.outline(top, 1)
    for box in cards:
        s.outline(box, -2)
    s.beside("Header bar", top)
    for text, view, aside in (("Black screen", "btnBlackScreen", 60), ("Preview", "btnPreview", 0)):
        x0, y0, x1, _ = face(view)
        s.name(text, (x0 + x1) / 2 - aside * u, -26 * u, ((x0 + x1) / 2, y0))
    s.beside("Settings", face("btnSettings"))
    for text, box in zip(("Pairing card", "Status card", "Network card"), cards):
        s.beside(text, box)
    s.save("parts-phone", full)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--full", type=Path, help="a folder for the pictures at their full size")
    a = ap.parse_args()
    drawer, out = pictures.Drawer(program=binary()), WORK / "parts"
    said = drawer.draw({"parts-main": (("--site-window",), state("0", _on=ON, _size=[1380, 900])), "cameras-picture": None}, out)
    if a.full:
        a.full.mkdir(parents=True, exist_ok=True)
    try:
        main_window(pictures.Shot(out, "parts-main"), a.full)
        cameras_window(pictures.Shot(out, "cameras-picture"), a.full)
        phone(a.full)
    except Problem as e:
        raise Problem(f"{e}\n" + "\n".join(said[-5:]))

if __name__ == "__main__":
    try:
        main()
    except Problem as e:
        sys.exit(str(e))
