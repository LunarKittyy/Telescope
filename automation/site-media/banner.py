# python banner.py OUT_DIR [--picture FILE] [--window FILE]: the README banner (banner.png, 2560x1280 with round corners) and GitHub's social preview (social-preview.png, 1280x640). --picture is another 16:9 picture for the app to show and --window another site/media/hero/app.webp.
import argparse, os
from pathlib import Path
from playwright.sync_api import sync_playwright

PAGE = Path(__file__).resolve().parent / "scenes" / "banner" / "index.html"

ap = argparse.ArgumentParser()
ap.add_argument("out", type=Path); ap.add_argument("--picture", type=Path); ap.add_argument("--window", type=Path)
a = ap.parse_args()
if not a.picture and os.environ.get("SITE_MEDIA_PICTURES"):
    a.picture = Path(os.environ["SITE_MEDIA_PICTURES"]) / "lens-23.webp"
a.out.mkdir(parents=True, exist_ok=True)
query = "".join(f"&{name}={path.resolve().as_uri()}" for name, path in (("picture", a.picture), ("window", a.window)) if path)
with sync_playwright() as p:
    b = p.chromium.launch(executable_path=os.environ.get("CHROMIUM") or None, args=["--force-color-profile=srgb", "--disable-lcd-text"])
    for name, kind, scale in (("banner", "readme", 2), ("social-preview", "social", 1)):
        page = b.new_page(viewport={"width": 1280, "height": 640}, device_scale_factor=scale)
        page.goto(f"{PAGE.as_uri()}?kind={kind}{query}")
        page.evaluate("window.READY")
        page.wait_for_load_state("networkidle")
        page.screenshot(path=a.out / f"{name}.png", omit_background=kind == "readme")
        print(a.out / f"{name}.png", (a.out / f"{name}.png").stat().st_size // 1024, "KB")
    b.close()
