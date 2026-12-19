# python doc_pictures.py SOURCES [NAME...]: the cropped screens and drawings in the guides, written to site/media/steps
import os, sys
from pathlib import Path
from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
OUT = HERE.parents[1] / "site/media/steps"
ICONS = HERE.parents[1] / "rust/crates/ui-kit/ui/icons"
SIZE = (800, 478)  # every panel has this shape, which lines up two next to each other
BACK = (22, 26, 33)  # --night-raised, behind windows that are cut out
LAVENDER, RING, RADIUS, SS = (170, 156, 245), 5.6, 22, 3


def recode(src, box, text):
    """src with the QR code at box (its squares, without the white around them) saying text instead. 5.3's checklist links to the nightly phone app."""
    import qrcode
    q = qrcode.QRCode(border=0, box_size=8, error_correction=qrcode.constants.ERROR_CORRECT_M)
    q.add_data(text)
    q.make()
    im = src.convert("RGB")
    im.paste(q.make_image().convert("RGB").resize((box[2] - box[0], box[3] - box[1]), Image.LANCZOS), box[:2])
    return im


def panel(src, x, y, w, *rings, h=None, back=None, code=None):
    """A crop of src from x, y that's w wide. Past the edges of src it's back, or the colour of src's corner."""
    src = recode(src, *code) if code else src
    out = SIZE if h is None else (SIZE[0], h)
    im = src.convert("RGB")
    k = out[0] / w
    c = Image.new("RGB", (round(w), round(out[1] / k)), back or im.getpixel((2, 2)))
    c.paste(im, (-round(x), -round(y)))
    c = c.resize((out[0] * SS, out[1] * SS), Image.LANCZOS)
    d = ImageDraw.Draw(c)
    for x0, y0, x1, y1 in rings:
        b = [(x0 - x) * k * SS, (y0 - y) * k * SS, (x1 - x) * k * SS, (y1 - y) * k * SS]
        d.rounded_rectangle(b, min(RADIUS * SS, (b[3] - b[1]) * 0.36), outline=LAVENDER, width=round(RING * SS))
    return c.resize(out, Image.LANCZOS)


def window(src, box, x, y, w, *rings, radius=12, h=None):
    """Like panel, with the window at box (or several) cut out of its desktop and put on the plain background."""
    im = Image.new("RGB", src.size, BACK)
    mask = Image.new("L", (src.width * 2, src.height * 2))
    for b in box if isinstance(box, list) else [box]:
        ImageDraw.Draw(mask).rounded_rectangle([2 * v for v in b], radius * 2, fill=255)
    im.paste(src.convert("RGB"), (0, 0), mask.resize(src.size, Image.LANCZOS))
    return panel(im, x, y, w, *rings, h=h, back=BACK)


P = {}


def add(name, kind, source, *args, **kw):
    P[name] = (kind, source, args, kw)


exec((HERE / "doc_pictures_list.py").read_text())


def drawings(names):
    """Drawings for what can't be photographed: sections of scenes/docs/index.html, by id"""
    from playwright.sync_api import sync_playwright
    with sync_playwright() as p:
        b = p.chromium.launch(executable_path=os.environ.get("CHROMIUM") or None, args=["--force-color-profile=srgb", "--disable-lcd-text"])
        pg = b.new_page(viewport={"width": 900, "height": 900}, device_scale_factor=2)
        pg.goto((HERE / "scenes/docs/index.html").as_uri())
        for i in pg.query_selector_all("i[data-icon]"):  # the desktop app's own icons
            i.evaluate("(e, svg) => e.innerHTML = svg", (ICONS / f"{i.get_attribute('data-icon')}.svg").read_text())
        pg.evaluate("document.fonts.ready")
        for s in pg.query_selector_all("section"):
            name = s.get_attribute("id")
            if names and name not in names:
                continue
            s.screenshot(path="/tmp/_drawing.png")
            save(name, Image.open("/tmp/_drawing.png").convert("RGB"))
        b.close()
    os.remove("/tmp/_drawing.png") if os.path.exists("/tmp/_drawing.png") else None


def save(name, im):
    f = OUT / f"{name}.webp"
    for q in (86, 78, 70):
        im.save(f, quality=q, method=6)
        if f.stat().st_size < 40_000:
            break
    print(f"{name}  {im.width}x{im.height}  {f.stat().st_size // 1024} KB")


if __name__ == "__main__":
    src, names = Path(sys.argv[1]), sys.argv[2:]
    for name, (kind, source, args, kw) in P.items():
        if not names or name in names:
            save(name, globals()[kind](Image.open(src / source), *args, **kw))
    drawings(names)
