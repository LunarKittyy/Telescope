# python phone.py [--serial emulator-5554] [--lang de] [--look light]: the phone app's screens for howto.py, from an emulator with a debug build of the app installed (README.md says how to start it).
# Each goes to phone/LANG-LOOK/NAME.webp with NAME.json: where its views are, by the id they have in the layout, so scripts don't depend on the language.
import argparse, json, re, subprocess, sys, time
import xml.etree.ElementTree as ET
from pathlib import Path
import cv2
import numpy as np
from app import App, HERE, WORK, Problem, find

APP = "com.telescope"
CODE = "Pairing code"
COMPUTER = [{"id": "example", "name": "Studio PC", "token": "example-token", "pairedAtMs": 1}]

class Phone:
    def __init__(self, serial):
        # the app's data is wiped for a clean start
        if not serial.startswith("emulator-"):
            raise Problem("only an emulator: this wipes the app's data")
        self.serial = serial

    def adb(self, *args, data=None):
        return subprocess.run(["adb", "-s", self.serial, *args], input=data, check=True, capture_output=True, timeout=60).stdout

    def shell(self, line):
        return self.adb("shell", line).decode(errors="replace")

    def prefs(self, name, entries):
        """Writes one of the app's settings files, while it isn't running."""
        root = ET.Element("map")
        for key, value in entries.items():
            ET.SubElement(root, "string", name=key).text = value
        self.adb("exec-in", f"run-as {APP} sh -c 'mkdir -p shared_prefs; cat > shared_prefs/{name}.xml'", data=ET.tostring(root))

    def start(self, lang, look, computers):
        self.shell(f"am force-stop {APP}; pm clear {APP}; pm grant {APP} android.permission.CAMERA; pm grant {APP} android.permission.POST_NOTIFICATIONS")
        self.shell(f"dumpsys deviceidle whitelist +{APP}; cmd locale set-app-locales {APP} --locales {lang.replace('_', '-')}")
        self.prefs("telescope", {"look": look})
        if computers:
            self.prefs("telescope_pairing", {"computers": json.dumps(computers)})
        self.shell(f"am start -W -n {APP}/.MainActivity")
        time.sleep(2.5)

    def quiet_bar(self):
        """9:41 with full bars and no notifications, by Android's own demo mode, and no camera dot halfway in."""
        self.adb("root")
        self.adb("wait-for-device")
        self.shell("cmd device_config put privacy camera_mic_icons_enabled false default")
        self.shell("settings put global sysui_demo_allowed 1; cmd overlay enable com.android.internal.systemui.navbar.gestural")
        for command in ("exit", "enter", "clock -e hhmm 0941", "battery -e level 100 -e plugged false", "network -e wifi show -e level 4 -e fully true -e mobile hide", "notifications -e visible false"):
            self.shell(f"am broadcast -a com.android.systemui.demo -e command {command}")

    def views(self):
        xml = self.shell("uiautomator dump /sdcard/views.xml >/dev/null; cat /sdcard/views.xml")
        out = {}
        for node in ET.fromstring(xml[xml.index("<?xml"):]).iter("node"):
            name = node.get("resource-id", "").rpartition("/")[2]
            box = [int(v) for v in re.findall(r"\d+", node.get("bounds", ""))]
            if name and node.get("package") == APP and len(box) == 4:
                out.setdefault(name, {"text": node.get("text", ""), "rect": [box[0], box[1], box[2] - box[0], box[3] - box[1]]})
        return out

    def picture(self):
        return self.adb("exec-out", "screencap", "-p")

def camera_picture(lang, look, path):
    """What the emulator's camera should see: a photo of the real pairing dialog on a monitor, its code in the middle."""
    WORK.mkdir(parents=True, exist_ok=True)
    app = App("start-empty", (1300, 760), 2, lang, look)
    def click(**name):
        x, y, w, h = find(app.controls(), **name)["rect"]
        for do in ("move", "press", "release"):
            app.ask(do, x=x + w / 2, y=y + h / 2)
        for _ in range(40):
            app.frame(20)
    try:
        app.frame(20)
        click(name="Add a source", role="button", area="OnboardingCard")
        x, y, w, h = find(app.controls(), CODE)["rect"]
        shot = cv2.cvtColor(app.frame(20, whole=True)["main"], cv2.COLOR_RGBA2BGR)
    finally:
        app.close()
    # the emulator shows the left 1080 pixels of it, and the scanner's frame is the 425 in the middle of those
    size = 330 / h
    turn = cv2.getRotationMatrix2D(((x + w / 2) * 2, (y + h / 2) * 2), -1.2, size / 2)
    turn[:, 2] += (540 - (x + w / 2) * 2, 540 - (y + h / 2) * 2)
    photo = cv2.warpAffine(shot, turn, (1920, 1080), flags=cv2.INTER_AREA, borderValue=(22, 18, 15))
    cv2.imwrite(str(path), cv2.GaussianBlur(cv2.convertScaleAbs(photo, alpha=0.92, beta=10), (0, 0), 1.3))

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--serial", default="emulator-5554")
    ap.add_argument("--lang", default="en")
    ap.add_argument("--look", default="dark")
    ap.add_argument("--camera", type=Path, default=WORK / "monitor.png", help="the picture the emulator's camera shows (its -camera-back imagefile:FILE), written here each time")
    a = ap.parse_args()
    # it reads the file again whenever a camera opens, so one running emulator does for every language
    camera_picture(a.lang, a.look, a.camera)
    if a.serial not in subprocess.run(["adb", "devices"], capture_output=True, text=True).stdout.split():
        raise Problem(f"no {a.serial}. Start an emulator with -camera-back imagefile:{a.camera.resolve()}")
    phone, out = Phone(a.serial), HERE / "phone" / f"{a.lang}-{a.look}"
    out.mkdir(parents=True, exist_ok=True)
    phone.quiet_bar()
    def keep(name, picture, views):
        pixels = cv2.imdecode(np.frombuffer(picture, np.uint8), cv2.IMREAD_COLOR)
        cv2.imwrite(str(out / f"{name}.webp"), pixels, [cv2.IMWRITE_WEBP_QUALITY, 92])
        if views:
            (out / f"{name}.json").write_text(json.dumps(views, ensure_ascii=False) + "\n")
    phone.start(a.lang, a.look, COMPUTER)
    keep("paired", phone.picture(), phone.views())
    phone.start(a.lang, a.look, [])
    views = phone.views()
    keep("home", phone.picture(), views)
    x, y, w, h = views["btnPairFirst"]["rect"]
    # it leaves the scanner as soon as it has read the code, which is quicker than asking for one picture after another from here
    phone.shell(f"rm -f /sdcard/shot-*.png; (for i in 10 11 12 13 14 15 16 17; do screencap -p /sdcard/shot-$i.png; done) & sleep 0.3; input tap {x + w // 2} {y + h // 2}; wait")
    scan = None
    for i in range(10, 18):
        picture = phone.adb("exec-out", f"cat /sdcard/shot-{i}.png")
        pixels = cv2.imdecode(np.frombuffer(picture, np.uint8), cv2.IMREAD_COLOR)
        # only the scanner has plain black behind the status bar, and its code is the whitest thing in the middle
        if pixels is not None and pixels[10:120, 200:700].max() < 6 and pixels[820:1640, 120:960].max() > 240:
            scan = picture
    if not scan:
        raise Problem("no picture of the scanner with the code in it. Is the emulator's camera showing " + str(a.camera.resolve()) + "?")
    keep("scan", scan, {})
    print(out)

if __name__ == "__main__":
    try:
        main()
    except (Problem, subprocess.SubprocessError) as e:
        sys.exit(f"{e}{(getattr(e, 'stderr', None) or b'').decode()}")
