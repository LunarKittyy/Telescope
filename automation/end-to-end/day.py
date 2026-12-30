"""A day of use in minutes: one desktop app stays open while somebody does everything with it in a random order, and the virtual camera is judged after every step."""

import json
import os
import random
import re
import threading
import time
import zipfile
from pathlib import Path
from typing import NamedTuple

import numpy as np
from PIL import Image

import picture
import test_cameras
from day_kinds import LONG_LOOKS, Kinds
from day_outputs import HUB_PORT, Outputs
from day_picture import Picture
from day_setup import Setup
from extra_cameras import ExtraCameras
from lab import Trouble, wait
from test_cameras import COLOURS, TestCameras

ON = ("filters cinema fun_pack privacy_blur chroma_key face_exposure stargazer phototrap background composite on_air desk name_tag qr_reader photos framing stereo notes "
      "colour_grading stats network_stream browser_camera webcam spout_send mcp").split()
CAMERAS = {colour: f"network:{i}" for i, colour in enumerate(("orange", "pink", "teal", "person"), 1)}
NAMES = {"orange": "Stream from this computer", **{c: f"Stream from this computer ({c})" for c in CAMERAS if c != "orange"}}
OTHER_NAMES = ["Desk", "Door", "Whiteboard", "Küche", "Балкон", "A name that is a good deal longer than any place for it"]
HOMES = Path(__file__).resolve().parents[2] / "rust" / "fixtures" / "homes"
# (source, x, y, width, height) of each tile, as parts of the picture
LAYOUTS = {
    "Two": [("orange", 0, 0.25, 0.5, 0.5), ("phone", 0.5, 0.25, 0.5, 0.5)],
    "Three": [("phone", 0, 0, 0.5, 0.5), ("orange", 0.5, 0, 0.5, 0.5), ("pink", 0.25, 0.5, 0.5, 0.5)],
    "Four": [("orange", 0, 0, 0.5, 0.5), ("pink", 0.5, 0, 0.5, 0.5), ("teal", 0, 0.5, 0.5, 0.5), ("phone", 0.5, 0.5, 0.5, 0.5)],
    "Corner": [("phone", 0, 0, 1, 1), ("teal", 0.7, 0.7, 0.25, 0.25)],
    "Pair": [("person", 0, 0.25, 0.5, 0.5), ("teal", 0.5, 0.25, 0.5, 0.5)],
    "Talk": [("person", 0, 0, 1, 1), ("pink", 0.7, 0.7, 0.25, 0.25)],
}
OWN = "my picture.png"
WAIT_SCREENS = [OWN, OWN, "Telescope", "Camp", "Tonight's moon", "Note on the lens", "Clear skies soon", "Test card", "Over the roofs", "Lamp", "Moth to the light"]
LANGUAGES = ["Deutsch*", "Русский*", "日本語*", "Svenska*"]
STARTS = ["Simple", "Warp", "First light", "Iris", "Star trails", "Constellation", "Wait screen", "Off"]
# Actions that switch an effect on and off again. Every one may change the picture's colours and shapes
EFFECTS = {
    "colour grading": (("colour_grading.on", {"mode": "on"}), ("colour_grading.saturation", {"op": "set", "value": 1.6}), ("colour_grading.on", {"mode": "off"})),
    "filters": (("filters.on", {"mode": "on"}), None, ("filters.on", {"mode": "off"})),
    "chroma key": (("chroma_key.on", {"mode": "on"}), None, ("chroma_key.on", {"mode": "off"})),
    "background blur": (("background.mode", {"op": "set", "option": "blur"}), None, ("background.mode", {"op": "set", "option": "off"})),
    "background picture": (("background.mode", {"op": "set", "option": "picture"}), None, ("background.mode", {"op": "set", "option": "off"})),
    "desk": (("desk.on", {"mode": "on"}), None, ("desk.on", {"mode": "off"})),
    "framing": (("framing.on", {"mode": "on"}), None, ("framing.on", {"mode": "off"})),
    "name tag": (("name_tag.on", {"mode": "on"}), None, ("name_tag.on", {"mode": "off"})),
    "face exposure": (("face_exposure.on", {"mode": "on"}), None, ("face_exposure.on", {"mode": "off"})),
    "QR reader": (("qr_reader.on", {"mode": "on"}), None, ("qr_reader.on", {"mode": "off"})),
    **{effect: (("fun_pack.effect", {"op": "set", "option": effect}), None, ("fun_pack.effect", {"op": "set", "option": "Off"}))
       for effect in ("Clone party", "Light painting", "Slit-scan", "Game Boy", "1998 webcam", "VHS", "CRT", "ASCII", "Datamosh")},
}
# These leave no wall to be seen behind the person
NO_WALL = {"background blur", "background picture"}
CINEMA = ["peaking", "zebras", "false_colour", "level"]
TURNS = {"mirror": ("transforms.flip_horizontal", {"mode": "on"}), "upside down": ("transforms.flip_vertical", {"mode": "on"}), "quarter turn": ("transforms.rotation", {"op": "set", "option": "90 CW"}),
         "half turn": ("transforms.rotation", {"op": "set", "option": "180"}), "zoom": ("transforms.zoom", {"op": "set", "value": 2.5}), "stretch": ("transforms.stretch_x", {"op": "set", "value": 150})}


class Watch:
    """Looks at every picture of a virtual camera: its size, how bright it is, whether it changed, whose it is and whether the person's wall can be seen."""

    def __init__(self, camera):
        self.camera, self.seen, self.ended = camera, [], False
        self.rooms = []  # the last pictures with the wall in them
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self) -> None:
        last = time.monotonic()
        while not self.ended:
            for at, (w, h, _, _), data in self.camera.since(last):
                if at > last:
                    last = at
                    luma = np.frombuffer(data, np.uint8, w * h).reshape(h, w)
                    few = luma[8::23, 8::25]  # not in step with what an effect draws
                    row = luma[[h // 9, h * 8 // 9], ::4].tobytes()  # the thing that moves goes along here
                    self.seen = [*self.seen[-4000:], Look(at, (w, h), float(few.mean()), float(few.std()), few.tobytes(), hash(row), self._whose(data, w, h), test_cameras.wall_seen(data, w, h))]
                    if self.seen[-1].wall > 0.002:
                        self.rooms = [*self.rooms[-3:], (at, (w, h), data)]
            time.sleep(0.2)

    @staticmethod
    def _whose(data, w: int, h: int) -> str:
        """The test camera whose colour is in the corner."""
        x, y, size = w // 40, h // 24, w * h
        cb, cr = (int(data[size + i * size // 4 + y * (w // 2) + x]) for i in range(2))
        return next((c for c, (u, v) in CHROMA.items() if abs(u - cb) + abs(v - cr) < 14), "")

    def since(self, moment: float) -> list:
        return [s for s in self.seen if s.at >= moment]


class Look(NamedTuple):
    at: float
    size: tuple
    bright: float
    varied: float
    few: bytes
    row: int
    whose: str
    wall: float

    @property
    def black(self) -> bool:
        return self.bright < 17.5 and self.varied < 2


CHROMA = {c: test_cameras.chroma(rgb) for c, rgb in COLOURS.items()}


class Day(Outputs, Picture, Setup, Kinds):
    def __init__(self, rig, seed: int, phone: bool = True, home: str | None = None, kind: str = ""):
        """kind: see day_kinds.py. home: the release whose settings the day starts with, as on the first day after an update."""
        self.rig, self.desktop, self.dice, self.phone_there = rig, rig.desktop, random.Random(seed), phone
        self.found, self.read, self.at, self.told = [], 0, 0, []
        self.ids, self.names = dict(CAMERAS), dict(NAMES)
        # The download that finds people, when the rig was given it
        self.people = rig.args.vision is not None
        # What the desktop is meant to be doing. places: the camera that goes to each virtual one, 0 for Telescope itself
        self.streaming, self.places, self.layout, self.hidden, self.hide_how = False, {0: "orange"}, None, False, "blur"
        self.hides_crowds, self.home, self.size = False, home, (1920, 1080)
        # Which camera a layout went out with before this step, and when the browser camera last started streaming by itself
        self.joined_by, self.joined_alone = "", 0.0
        # What each camera's cards were changed to, by source, and whose sound the virtual microphone has
        self.changed, self.sound = {}, None
        self.open_picture(LAYOUTS if phone else {name: [t for t in tiles if t[0] != "phone"] for name, tiles in LAYOUTS.items()})
        # What it took up at rest, which start of Telescope that was and the last start there was, both as the step they came after
        self.before, self.before_of, self.started, self.before_with = None, -1, 0, 0
        self.excused = "nothing"  # errors in the log with these words are the step's own
        self.open_kind(kind)
        # When the second person last walked out
        self.left = 0.0

    # Getting ready

    def begin(self) -> None:
        """A paired phone, every plugin on, three test cameras, layouts and own pictures."""
        self.cameras = TestCameras()
        self.extra, self.watches, self.program_watches = ExtraCameras(self.rig.lab, self.rig.camera.library), {}, {}
        self.open_outputs()
        self.open_setup()
        self.desktop.env["WGPU_VALIDATION"] = "0"  # its records grow all day
        self.desktop.env["TELESCOPE_LANG"] = ""  # or the language in Settings does nothing
        if self.phone_there:
            self.rig.pair(cable=False)
            # Its settings keep the lens that shows the video, and the second start has that one's size
            for _ in range(2):
                self.rig.start()
                self.phone_size = self.rig.camera.since(0)[-1][1][:2]
                self.rig.stop()
        else:
            self.desktop.fresh(cable=False)
        self.desktop.quit()
        path = self.desktop.profile / "telescope_config.json"
        config = json.loads(path.read_text()) if path.exists() else {"version": 3}
        if self.home:
            paired = config.get("plugin_configs", {}).get("connection", {}).get("phones", [])
            config = json.loads((HOMES / f"{self.home}.json").read_text())
            old = config["plugin_configs"]
            old["connection"]["phones"][:0] = paired
            old["setup"].update(canvas_preset="Custom...", language="en")  # the labels are looked for in English
            old["startup"]["start_on"] = "off"  # only the day starts and stops
            old["connection"]["route"] = "auto"  # the phone here is on Wi-Fi
            for source in CAMERAS.values():
                old["connection"].get("source_names", {}).pop(source, None)
        plugins = config.setdefault("plugin_configs", {})
        if self.phone_there:
            self.ids["phone"] = plugins["connection"]["phones"][0]["id"]
        config["plugins"] = {"on": sorted({*config.get("plugins", {}).get("on", []), *ON})}
        plugins["network_stream"] = {"streams": [{"id": i, "protocol": "http", "address": f"http://127.0.0.1:{test_cameras.PORT}/{c}"} for c, i in CAMERAS.items()]}
        config["devices"] = {i: d for i, d in config.get("devices", {}).items() if i not in CAMERAS.values()}
        plugins["on_air"] = {**plugins.get("on_air", {}), "trigger": "streaming", "page": True, "webhook_url": f"http://127.0.0.1:{HUB_PORT}/light", "webhook_method": "POST",
                             "webhook_on": '{"on": true}', "webhook_off": '{"on": false}'}
        plugins["shortcuts"] = {"bindings": [{"action": "transforms.flip_horizontal", "global": False, "id": "b0", "keys": "F9", "params": {"mode": "toggle"}},
                                             {"action": "privacy_blur.now", "global": False, "id": "b1", "keys": "F10", "params": {"mode": "toggle"}}], "notify": False}
        plugins["onboarding"] = {"streamed": True, "picked": True}
        plugins.setdefault("connection", {})["selected_phone"] = config["selected_device"] = CAMERAS["orange"]
        plugins["composite"] = {"on": False, "layouts": [{"name": name, "tiles": [{"source_id": self.ids[s], "name": s, "x": x, "y": y, "w": w, "h": h} for s, x, y, w, h in self.tiles(name)]} for name in self.layouts]}
        own = str(self.desktop.profile / OWN)
        Image.effect_mandelbrot((1201, 803), (-3, -2.5, 2, 2.5), 60).convert("RGB").save(own)
        plugins.setdefault("wait_screen", {})["own_pictures"] = [own]
        plugins.setdefault("background", {})["picture"] = own
        path.write_text(json.dumps(config))
        if self.people:
            install(self.rig.args.vision, self.desktop.profile / "vision")
        self.desktop.start()
        self.watches[0] = Watch(self.rig.camera)
        self.tall()
        if self.home:
            self.first_day(plugins)

    def first_day(self, old: dict) -> None:
        """What the old settings mean for the day, and nothing that would change every picture."""
        self.size = (old["setup"]["custom_canvas_w"], old["setup"]["custom_canvas_h"])
        self.hides_crowds, self.hide_how = old["privacy_blur"]["on"], old["privacy_blur"]["mode"]
        time.sleep(3)
        if left := self.new_log():
            self.tell("the first start after the update", "; ".join(left))
        self.act("streaming.start_stop", mode="stop")
        self.act("stereo.on", mode="off")

    @property
    def layouts(self) -> list:
        """One needs two cameras, or it isn't a picture of several."""
        return [name for name in self.saved_layouts if len(self.tiles(name)) > 1]

    def tiles(self, layout: str) -> list:
        return [t for t in self.saved_layouts[layout] if t[0] != "phone" or self.phone_there]

    def tall(self, above: int = 900) -> None:
        """Every card and setting in reach: what is scrolled away has no buttons. The preview is in the middle, which is what the screen shows."""
        self.grown("Telescope (dev)", 1500, 3000, above)

    def grown(self, title: str, width: int, height: int, above: int = 0) -> None:
        """Gives a window this size and waits until it has it: one that just opened takes its own size back."""
        def has_it() -> bool:
            self.rig.lab.size_window(title, width, height, above)
            time.sleep(0.4)
            frames = [(name, n) for role, name, n in self.desktop.nodes() if role == "frame"]
            its = [n for name, n in frames if name.startswith(title)] or [n for _, n in frames]
            sizes = self.desktop.still_there(lambda: [n.get_extents(1).height for n in its]) or []
            self.sizes = sizes, [name for name, _ in frames]
            return any(abs(size - height) < 100 for size in sizes)
        try:
            wait(f"The {title} window being {height} pixels high", has_it, 6)
        except Trouble as e:
            raise Trouble(f"{e}, the windows are {self.sizes}") from None

    def all_cards(self) -> None:
        """Even taller, for the cards at the end of a column."""
        self.grown("Telescope (dev)", 1500, 10000)
        time.sleep(0.4)

    # What there should be to see

    def act(self, name: str, /, **settings) -> str:
        return self.desktop.action(name, **settings)

    @property
    def main(self) -> str | None:
        """The camera that goes to Telescope when no layout does."""
        return self.places.get(0)

    def live(self) -> list:
        """Every camera that is to be seen anywhere, the layout's or Telescope's first."""
        return list(dict.fromkeys(source for slot in range(4) for source, *_ in self.shown(slot)))

    def phone_shown(self) -> bool:
        return "phone" in self.live()

    def shown(self, slot: int = 0) -> list:
        """(source, x, y, width, height) of everything that should be in a virtual camera's picture."""
        if slot == 0 and self.layout:
            tiles = [t for t in self.now if t[0] not in self.waiting()]
            # It goes out with a camera that has nowhere of its own to be, or not at all
            return tiles if self.main or any(source not in self.places.values() and source not in self.shared for source, *_ in tiles) else []
        if slot and not self.extra.at(slot):
            return []
        return [(self.places[slot], 0, 0, 1, 1)] if slot in self.places else []

    new_watch = staticmethod(Watch)

    def extra_there(self, slot: int) -> bool:
        return not slot or self.extra.at(slot) is not None

    def shown_name(self, source: str) -> str:
        """What the app calls a camera."""
        return self.names[source] if source in self.names else self.saved("connection")["phones"][0]["name"]

    def waiting(self) -> list:
        """The cameras picked for a virtual one that isn't set up. They're off, and a banner says why."""
        return [source for slot, source in self.places.items() if slot and not self.extra.at(slot)]

    def no_wall(self, source: str = "person") -> bool:
        """Whether something hides the person's room, so not one picture may have it."""
        return self.hidden or bool(NO_WALL & self.changed.get(source, set())) or (self.hides_crowds and self.cameras.people > 1)

    def wrong(self, window: bool = True) -> str:
        """What is wrong with the virtual cameras and the window's preview right now, or nothing."""
        for slot in range(4):
            camera = self.extra.at(slot) if slot else self.rig.camera
            if camera and slot not in self.watches:
                self.watches[slot] = Watch(camera)
            elif not camera and slot in self.watches:
                self.watches.pop(slot).ended = True
            if camera and (problem := self.wrong_at(slot, camera)):
                return f"Telescope #{slot + 1}: {problem}" if slot else problem
        if problem := self.wrong_for_programs():
            return problem
        if window and self.streaming and not self.hidden and self.shown():
            last = [(self.extra.at(n) if n else self.rig.camera).since(0)[-1] for n in self.watches if self.filled(n)]
            return self.preview_black([picture.i420_to_rgb(data, w, h, 2) for _, (w, h, _, _), data in last])
        return ""

    def wrong_at(self, slot: int, camera) -> str:
        shown = self.shown(slot)
        if self.streaming and self.layout and not slot and not shown:
            return ""  # it goes out all the same with a camera the layout before had and this one has no place for
        phone = any(source == "phone" for source, *_ in shown) or slot == 0 and self.main == "phone"
        return self.wrong_in(camera, self.watches[slot], shown, {self.size, *([self.phone_size] if phone else [])}, joined=not slot and bool(self.layout))

    def wrong_in(self, camera, watch: Watch, shown: list, sizes: set, joined: bool) -> str:
        """What is wrong with the pictures of the last second that go to an app. shown: what should be in them, joined: whether that's a layout."""
        now = time.monotonic()
        last, full = watch.since(now - 1.2), camera.since(now - 1.2)
        if not self.streaming or not shown:
            if full and (left := self.sources_in(full[-1], shown or [(s, 0, 0, 1, 1) for s in self.ids])):
                return f"{left} in the camera without a stream"
            return ""
        if not full or not last:
            return "no pictures for 1.2 s"
        if last[-1].black:
            return "a black picture"
        if self.layout and self.hides_crowds and self.cameras.people > 1 and ("person" not in self.live() or joined and self.hide_how == "wait"):
            return ""  # the person's camera may stream on behind the layout and hide all of them, and the wait screen covers the whole layout
        # Two people in the one the cards show blur all the others too
        crowd = self.hides_crowds and self.cameras.people > 1 and "person" in self.live()
        crowded = crowd and shown[0][0] == "person"
        if self.hidden or (crowded and len(shown) == 1):
            # The wait screen is for the camera the cards show, the others are blurred
            left = self.sources_in(full[-1], shown, full[0])
            return f"{left} can be read while hidden" if left else ""
        # A background picture is all there is to see where nobody is, and a waiting screen stays on one the cards have left
        still = crowd and self.hide_how == "wait" or all("background picture" in self.changed.get(s, ()) and s != "person" for s, *_ in shown)
        if not still and (different := len({s.few for s in last})) < (2 if waits_for_processor() > 30 else 5):
            return f"only {different} different pictures in 1.2 s"
        phone = any(source == "phone" for source, *_ in shown)
        if last[-1].size not in sizes:
            return f"the picture is {last[-1].size}"
        if len(shown) == 1 and shown[0][3] == 1 and not phone and not crowd and self.changed.get(shown[0][0], set()) <= {"background blur"} and (rate := len({s.row for s in last}) / 1.2) < test_cameras.FPS * (0.1 if waits_for_processor() > 30 else 0.3):
            return f"{rate:.0f} pictures a second"
        at, (w, h, _, _), data = full[-1]
        rgb = picture.i420_to_rgb(data, w, h, 2)
        for i, (source, x, y, across, down) in enumerate(shown):
            # Whether a part of it, of 1, is out to be seen
            clear = lambda l, t, w, h: not any(x + (l + w) * across > a and x + l * across < a + c and y + (t + h) * down > b and y + t * down < b + d for _, a, b, c, d in shown[i + 1:])
            if self.changed.get(source) or crowd:
                continue
            part = rgb[int(y * h / 2):int((y + down) * h / 2), int(x * w / 2):int((x + across) * w / 2)]
            if w * across < 400:
                continue  # a program's picture is small, and a tile's corner in it is mostly its edge
            if source == "phone":
                if not clear(0, 0, 1, 1):
                    continue
                seen = [s for f in full[::3] if (s := self.phone_in(f, x, y, across, down))]
                if not seen or len({s.number for s in seen}) < 3:
                    return f"the phone's picture is {'frozen' if seen else 'missing'}"
                continue
            if clear(0.03, 0.06, 0.04, 0.05) and (off := test_cameras.colour_off(part, source)) > 45:
                return f"{source} isn't in its place, {off:.0f} off"
            old = test_cameras.age(part, at)
            if clear(0.24, 0.26, 0.52, 0.25) and across > 0.15 and (old is None or not -0.3 < old < 1.5):
                return f"{source}'s picture is {'unreadable' if old is None else f'{old:.1f} s old'}"
        return ""

    def preview_black(self, cameras: list) -> str:
        """The preview takes up a third of its column on the screen, and is dark only when the camera it shows is, any of them."""
        lit = lambda rgb: (rgb.max(axis=2) > 50).mean()
        dark = lambda: all(lit(camera) > 0.5 for camera in cameras) and lit(self.rig.lab.screen()[::4, 500:1000:4]) < 0.05
        if dark():
            self.tall()  # KWin moves the window back now and then
            return "the preview is black" if dark() else ""
        return ""

    @staticmethod
    def phone_in(frame, x=0, y=0, across=1, down=1):
        _, (w, h, _, _), data = frame
        rgb = picture.i420_to_rgb(data, w, h, 2)
        edge = 2 if across < 1 else 0  # a row of the tile under it would count as one of the code's squares
        seen = picture.find(rgb[int(y * h / 2) + edge:int((y + down) * h / 2) - edge, int(x * w / 2) + edge:int((x + across) * w / 2) - edge])
        return seen if seen and seen.number is not None else None

    def sources_in(self, frame, shown: list, before=None) -> str:
        """The first source that can be told in this picture. With an earlier picture too: the first whose clock can be read."""
        at, (w, h, _, _), data = frame
        rgb = picture.i420_to_rgb(data, w, h, 2)
        if self.phone_in(frame):
            return "the phone"
        for source, x, y, across, down in shown:
            if source != "phone":
                part = lambda rgb: rgb[int(y * h / 2):int((y + down) * h / 2), int(x * w / 2):int((x + across) * w / 2)]
                its_colour = test_cameras.colour_off(part(rgb), source) < 30
                if not before:
                    if its_colour:
                        return source
                    continue
                old = test_cameras.age(part(rgb), at)
                # A waiting screen that stands still can look like a clock, one that gets older all the time
                then = test_cameras.age(part(picture.i420_to_rgb(before[2], w, h, 2)), before[0]) if before[1][:2] == (w, h) else None
                if old is not None and -0.3 < old < 60 and (its_colour or then is None or abs(old - then) < (at - before[0]) / 2):
                    return source
        return ""

    # A step and what is looked at after it

    def step(self, name: str, does) -> bool:
        """Does it and judges the picture, the banners and the log. False when something was wrong."""
        self.at += 1
        began, problem = time.monotonic(), ""
        before, no_wall = {slot: {s for s, *_ in self.shown(slot)} for slot in range(4)}, self.no_wall()
        self.joined_by, self.many = self.main if self.layout else "", False
        self.excused = "nothing"
        try:
            if said := does():
                name = f"{name}: {said}"
            settled = time.monotonic()
            until = settled + 15
            while ((problem := self.wrong() or self.wrong_sign()) or self.banner()) and time.monotonic() < until:
                time.sleep(0.25)
            took = time.monotonic() - settled
            if not problem:
                time.sleep(0.6)
                problem = self.wrong()
                if problem:
                    time.sleep(5 if self.hides_crowds else 2)  # Privacy blur counts for a while before it hides or shows
                    again = self.wrong()
                    if not again and waits_for_processor() > 30 and re.search(r"different pictures|pictures a second|is frozen|no pictures", problem):
                        print(f"{self.at:4} busy  for a moment: {problem}", flush=True)
                        problem = ""
                    else:
                        problem = f"right at first, then {problem}{'' if again else ', for a moment'}"
            if not problem and self.dice.random() < 0.3:
                # A camera that was away may still be connecting again, which its last picture doesn't show
                until = time.monotonic() + 8
                while (problem := self.wrong_sound()) and time.monotonic() < until:
                    time.sleep(1)
        except Trouble as e:
            took, problem = time.monotonic() - began, str(e)
            if "answer in time" in problem and self.desktop.alive and waits_for_processor() > 30:
                # Where the window's thread was is in stacks-*.txt
                print(f"{self.at:4} busy {took:4.1f} s  {name} -> {problem}", flush=True)
                self.recover()
                self.new_log()
                return True
        self.watch_stack()
        for line in self.in_between(began, before, no_wall and self.no_wall() and not self.many):
            self.tell(name, line)
        said = self.new_log()
        # One that only came up after the picture was found right gets its time too
        until = time.monotonic() + 15
        if self.banner() and took < 14:
            self.hand.move(700, 12)  # a banner under the pointer stays on purpose
        while (banner := self.banner()) and took < 14 and time.monotonic() < until:
            time.sleep(0.25)
        if "in another program: " in problem:
            problem += f" ({self.about_programs()})"
        for line in [*([problem] if problem else []), *said, *([f"the banner '{banner}' stays"] if banner else [])]:
            self.tell(name, line)
        print(f"{self.at:4} {'FAIL' if problem or said or banner else 'ok  '} {took:4.1f} s  {name}{f' -> {problem}' if problem else ''}", flush=True)
        if problem:
            self.recover()
        return not problem

    def in_between(self, began: float, before: dict, no_wall: bool) -> list:
        """What was wrong with single pictures since then, in cameras that showed `before`. no_wall: the person's room was hidden all along."""
        problems = []
        # The one a layout goes out with, now or until this step, shares the whole of it
        others = [(source, watch) for source, watch in self.program_watches.items() if source not in (self.main, self.joined_by)]
        before = {**before, **{source: {source} for source, _ in others}}
        for slot, watch in [*self.watches.items(), *others]:
            seen, name = watch.since(began), f"{slot} in another program: " if slot in self.ids else f"Telescope #{slot + 1}: " if slot else ""
            if black := [s for s in seen if s.black]:
                problems.append(f"{name}{len(black)} black pictures")
            # The cutout holds on to somebody who walked out for up to a second, with the room where they were
            if no_wall and (clear := [s for s in seen if s.wall > (0.04 if 0 < s.at - self.left < 2.5 else 0.002)]):
                problems.append(f"{name}{len(clear)} pictures with the room behind the person, {clear[0].at - began:.2f} s after the step began, {max(s.wall for s in clear):.4f} of it")
                self.keep_rooms(slot, watch, began)
            meant = before[slot] | ({s for s, *_ in self.shown(slot)} if slot not in self.ids else set())
            if self.joined_alone > began and not slot:
                meant.add("red")
            # One camera's colour in the corner says nothing where a layout goes out
            joined = not slot and (self.layout or len(before[slot]) > 1 or self.many)
            if not joined and (strange := [s for s in seen if s.whose and s.whose not in meant]):
                problems.append(f"{name}{len(strange)} pictures of {strange[0].whose}, which doesn't go there")
        return problems

    def keep_rooms(self, slot, watch: Watch, began: float) -> None:
        """Saves the pictures that had the person's room in them, which are gone from the camera by now."""
        folder = self.rig.out / "day"
        folder.mkdir(exist_ok=True)
        for at, (w, h), data in watch.rooms:
            if at >= began:
                Image.fromarray(picture.i420_to_rgb(data, w, h, 1)).save(folder / f"{self.at}-room-{slot}-{at - began:.2f}.png")

    def keep_screen(self, what: str) -> None:
        folder = self.rig.out / "day"
        folder.mkdir(exist_ok=True)
        self.rig.lab.screenshot(folder / f"{self.at}-{what}.png")

    def tell(self, step: str, what: str) -> None:
        self.found.append(f"step {self.at}, {step}: {what}")
        folder = self.rig.out / "day"
        folder.mkdir(exist_ok=True)
        with open(folder / "found.txt", "a") as out:
            out.write(f"{time.strftime('%H:%M:%S')} {self.found[-1]}   [{'streaming' if self.streaming else 'stopped'} {self.layout or ''} {self.places}, hidden {self.hidden}, {self.changed}{', hides crowds' if self.hides_crowds else ''}{', two people' if self.cameras.people > 1 else ''}]\n")
        self.rig.lab.screenshot(folder / f"{self.at}-preview.png")
        if self.desktop.alive:
            (folder / f"{self.at}-says.txt").write_text("".join(f"{role}: {name}\n" for role, name, _ in self.desktop.nodes()))
        self.tall(above=0)
        self.rig.lab.screenshot(folder / f"{self.at}-window.png")
        self.tall(above=1000)  # where a dialog is
        self.rig.lab.screenshot(folder / f"{self.at}-dialog.png")
        self.tall()
        for slot in self.watches:
            if frames := (self.extra.at(slot) if slot else self.rig.camera).since(0):
                _, (w, h, _, _), data = frames[-1]
                Image.fromarray(picture.i420_to_rgb(data, w, h, 2)).save(folder / f"{self.at}-camera{slot or ''}.png")
        for source, watch in self.program_watches.items():
            if frames := watch.camera.since(0):
                _, (w, h, _, _), data = frames[-1]
                Image.fromarray(picture.i420_to_rgb(data, w, h, 2)).save(folder / f"{self.at}-program-{source}.png")

    def new_log(self) -> list:
        """Errors and panics since the last look, and the banners that came up."""
        text = self.desktop.log.read_text(errors="replace")
        # The log goes on over a restart, and starts anew once it's long
        fresh, self.read = text[self.read if self.read <= len(text) else 0:], len(text)
        self.told += re.findall(r"NOTE Banner: (.*)", fresh)
        return [line[20:] for line in fresh.splitlines() if (" ERROR " in line or "CRASH" in line) and self.excused not in line][:3]

    def banner(self) -> str:
        """A banner on the window although everything works."""
        names = [name for role, name, _ in self.desktop.nodes() if role == "panel"]
        busy = waits_for_processor() > 30  # then a phone's frames do come late
        return next((n for n in names if n in self.told and not (self.waiting() and "isn't set up yet" in n) and not (busy and n.startswith("Can't keep up"))), "")

    def recover(self) -> None:
        """Back to something that works, so one fault isn't counted in every step after it."""
        try:
            for title in ("Settings", "Cameras"):
                self.rig.lab.close_windows(title)
            if self.desktop.alive:
                # An action given up on is still carried out once the app gets to it
                self.hidden = False
                wait("An answer after what went wrong", self.shows_again, 60)
            self.changed_back()
            self.cameras.people = 1
            if self.hides_crowds:
                self.crowds()
            if self.sound and self.live():
                # Its card is that camera's, which another one may have taken the place of
                self.act("phone.pick", op="set", option=self.ids[self.sound])
                self.act("microphone.on", mode="off")
                self.act("phone.pick", op="set", option=self.ids[self.live()[0]])
            for source in self.cameras_away():
                self.come_back(source)
            if self.waiting():
                # Their banner would be on every step
                self.extra.password(True)
                self.set_up("OK")
            self.act("streaming.start_stop", mode="stop")
            time.sleep(2)
            self.streaming, self.sound = False, None
        except Trouble as e:
            self.tell("recover", str(e))
        if not self.desktop.alive:
            self.desktop.start()
            self.tall()
            self.streaming, self.layout, self.hidden = False, None, False

    def shows_again(self) -> bool:
        try:
            self.act("privacy_blur.now", mode="off")
        except Trouble as e:
            if "answer in time" in str(e):
                return False
            raise
        return True

    def someone(self) -> str:
        """One of the cameras to be seen, with the cards showing its settings."""
        source = self.dice.choice(self.live())
        self.show_cards(source)
        return source

    def show_cards(self, source: str) -> None:
        # One camera alone is the one the cards show, unless another still runs for other programs
        if len(self.live()) > 1 or self.layout or self.shared:
            self.act("phone.pick", op="set", option=self.ids[source])

    def changed_back(self) -> str:
        """Everything that changes a picture off again, on each camera to be seen that had it."""
        for source in self.live():
            if changes := self.changed.pop(source, None):
                self.show_cards(source)
                for name in changes:
                    does = EFFECTS[name][2] if name in EFFECTS else ("transforms.reset", {})
                    self.act(does[0], **does[1])
        return "off"

    # What a person does

    def start_stop(self) -> str:
        how = self.dice.choice(["", "", "", "twice"])
        for _ in range(3 if how else 1):
            self.streaming = not self.streaming
            self.act("streaming.start_stop", mode="start" if self.streaming else "stop")
            if how:
                time.sleep(self.dice.choice([0.05, 0.4, 1.5]))
        began = self.streaming
        if not self.live():
            self.streaming = False  # it says why in a banner
        return ("start" if began else "stop") + (", quickly after each other" if how else "")

    def other_camera(self, slot: int | None = None, new: str = "", add=None, how: str = "") -> str:
        """Another source for one of the virtual cameras, in the Cameras window. One that goes somewhere already changes places. add: presses what makes the new one, from Add a source on. how: the answer about more virtual cameras."""
        slot = self.dice.choice([0, 0, 1, 1, 2, 3]) if slot is None else slot
        source = new or self.dice.choice([s for s in self.ids if s != self.places.get(slot) or (slot == 0 and self.layout)])
        output = f"Telescope #{slot + 1}" if slot else "Telescope"
        self.desktop.click("Cameras")
        time.sleep(0.3)
        name = "Add a source" if add else "sdk*" if source == "phone" else self.names[source]
        self.desktop.open_list(f"Change what goes to {output}" if self.filled(slot) else output, name)
        if not self.desktop.can_press(name):
            # The last one that can carry the layout, which its entry says
            self.desktop.click("Close the list")
            self.desktop.click("Done")
            return f"{source} can't go to {output}"
        self.desktop.click(name)
        if add:
            add()
        self.rig.wait(f"The list of cameras closing after {source} was picked for {output}", lambda: "Close the list" not in self.desktop.texts(), 3)
        there = next((n for n, s in self.places.items() if s == source), None)
        # One that streams never goes where no virtual camera is, and beside a layout none does: the app asks for them first
        ready = lambda n: not n or self.extra.at(n)
        runs = lambda n: n is not None and self.streaming and ready(n) and self.filled(n)
        stays = (runs(there) and not ready(slot)) or (there is not None and runs(slot) and not ready(there)) or bool(self.streaming and self.layout and not ready(slot))
        said = self.answer(how) if stays or not ready(slot) else ""
        if said and not ready(slot):
            # After a no, one that was in a layout before stays out, and any other has the place to wait at
            stays = stays or not self.says()[slot]
        if not stays or (ready(slot) and ready(there or 0)):
            if slot == 0:
                self.layout = None
            old, self.places[slot] = self.places.get(slot), source
            if there is not None and there != slot:
                self.places.pop(there)
                if there == 0 and self.layout:
                    pass  # the layout has that place, and this one may carry it now
                elif old:
                    self.places[there] = old
                elif slot == 0 and (its := self.says()[there]) and its not in self.places.values():
                    self.places[there] = its  # the one the layout went out with, which nobody else had a place for
        self.leave_cameras()
        if not add and source in self.more and self.more[source].away:
            self.come_back(source)
        return f"{source} to {output}{said}"

    def filled(self, slot: int) -> bool:
        return slot in self.places or (slot == 0 and self.layout is not None)

    def answer(self, how: str = "") -> str:
        """The question about more virtual cameras, when it's up."""
        until = time.monotonic() + 2
        while not (up := any(role == "frame" and name == "Set up more virtual cameras" for role, name, _ in self.desktop.nodes())) and time.monotonic() < until:
            time.sleep(0.1)
        if not up:
            return ", not asked"
        how = how or self.dice.choice(["Cancel", "wrong password", "OK", "OK", "OK"])
        self.extra.password(how == "OK")
        self.desktop.click("Cancel" if how == "Cancel" else "OK")
        if how == "OK":
            wait("Telescope #2 to #4", lambda: all(self.extra.at(n) for n in (1, 2, 3)), 10)
        time.sleep(1)
        # What waited for them has a Start button now
        for button in [node for role, name, node in self.desktop.nodes() if role == "button" and name.startswith("Start ") and name[6:] in self.names.values()]:
            button.do_action(0)
        return f", {how}"

    def says(self) -> dict:
        """Which camera the open Cameras window has for each virtual one, "" for none."""
        panels = self.panels = {name: node.get_description() for role, name, node in self.desktop.nodes() if role == "panel" and re.fullmatch(r"Telescope( #\d)?", name)}
        whose = {**{name: source for source, name in self.names.items()}, "sdk": "phone"}
        return {slot: next((s for name, s in whose.items() if re.match(re.escape(name) + r"(?! \()", panels.get(f"Telescope #{slot + 1}" if slot else "Telescope", ""))), "") for slot in range(4)}

    def leave_cameras(self) -> None:
        """Shuts the Cameras window, once what it says goes where is what should."""
        should = {slot: self.places.get(slot, "") for slot in range(4) if slot or not self.layout}
        until = time.monotonic() + 8
        while (now := {n: s for n, s in self.says().items() if n in should}) != should and time.monotonic() < until:
            time.sleep(0.2)
        self.desktop.click("Done")
        if now != should:
            self.places = {slot: source for slot, source in {0: self.main, **now}.items() if source}
            raise Trouble(f"the Cameras window says {now}, not {should}, in full {self.panels}")

    def spare(self) -> list:
        """The virtual cameras that can do without theirs: something else goes on."""
        return [n for n in self.places if len(self.places) > 1 and (n or not self.layout) and (self.layout or any(m != n and (not m or self.extra.at(m)) for m in self.places))]

    def take_out(self) -> str:
        """Nothing goes to one of the virtual cameras any more."""
        slot = self.dice.choice(self.spare())
        source = self.places.pop(slot)
        self.desktop.click("Cameras")
        self.desktop.click("Take sdk*" if source == "phone" else f"Take {self.names[source]} out")
        self.leave_cameras()
        return f"{source} from Telescope{f' #{slot + 1}' if slot else ''}"

    def set_up(self, how: str = "") -> str:
        """More virtual cameras, after a no or once they were removed."""
        self.desktop.click("Cameras")
        self.desktop.click("Set up Telescope #*")
        said = self.answer(how)
        self.leave_cameras()
        return said[2:]

    def remove_cameras(self) -> str:
        """The extra virtual cameras go, in Settings. Not while a camera goes to one of them, or an app has one open."""
        used, read = self.streaming and any(self.places.get(n) for n in (1, 2, 3)), self.dice.random() < 0.3
        slot = self.dice.choice([1, 2, 3])
        before = [n for n in (1, 2, 3) if self.extra.at(n)]
        read = read and slot in before
        if read:
            self.extra.read_by_app(slot, True)
        self.settings("Virtual camera & phone", close=False)
        buttons = [n for role, name, n in self.desktop.nodes() if role == "button" and name == "Remove" and n.get_description().startswith(("Remove the extra", "Stop the streams"))]
        if not buttons:
            raise Trouble("there's no button to remove the extra cameras")
        buttons[-1].do_action(0)
        time.sleep(3)
        there = [n for n in (1, 2, 3) if self.extra.at(n)]
        self.rig.lab.close_windows("Settings")
        if read and there:
            self.extra.read_by_app(slot, False)
        if used and there != before:
            raise Trouble(f"only {there} are left although cameras go to them")
        if not used and not read and there:
            raise Trouble(f"{there} are still there")
        return "refused, in use" if used else f"left {there}, an app has #{slot + 1} open" if read else "gone"

    def restart(self) -> str:
        """Telescope quit and opened again, with another name for a source. Everything is as it was, but nothing streams."""
        source, name = self.dice.choice(list(self.names)), self.dice.choice([n for n in OTHER_NAMES if n not in self.names.values()])
        self.desktop.quit()
        self.drop_readers()
        self.check_files()
        self.names[source] = name
        path = self.desktop.profile / "telescope_config.json"
        config = json.loads(path.read_text())
        config["plugin_configs"]["connection"].setdefault("source_names", {})[self.ids[source]] = name
        path.write_text(json.dumps(config))
        self.open_again()
        self.desktop.click("Cameras")
        self.leave_cameras()
        return f"{source} is {name} now"

    def pick_layout(self) -> str:
        self.layout = self.dice.choice([name for name in self.layouts if name != self.layout])
        self.now = self.tiles(self.layout)
        self.act("composite.layout", op="set", option=self.layout)
        self.act("composite.on", mode="on")
        return self.layout

    def layout_off(self) -> str:
        self.act("composite.on", mode="off")
        self.layout = None
        return self.after_layout()

    def after_layout(self) -> str:
        """Which camera Telescope has once the layout is off, as the Cameras window says."""
        self.desktop.click("Cameras")
        time.sleep(0.5)
        until = time.monotonic() + 3
        while not (now := self.says())[0] and self.main and time.monotonic() < until:
            time.sleep(0.2)
        self.desktop.click("Done")
        # A camera that got a virtual one of its own meanwhile may have left Telescope without any
        if not now[0]:
            self.places.pop(0, None)
        elif self.main and now[0] != self.main:
            raise Trouble(f"Telescope has {now[0]} after the layout, not {self.main}")
        self.places.update({0: now[0]} if now[0] else {})
        return f"{self.main} on Telescope"

    def effect(self) -> str:
        return self.changed_back() if self.changed and self.dice.random() < 0.5 else self.effect_on()

    def effect_on(self) -> str:
        source = self.someone()
        name = self.dice.choice([e for e in EFFECTS if source == "phone" or e != "face exposure"])
        for does in EFFECTS[name][:2]:
            if does:
                self.act(does[0], **does[1])
        self.changed.setdefault(source, set()).add(name)
        return f"{name} on {source}"

    def auto_colours(self) -> str:
        """Colour grading's Auto looks at the picture for a second, its button dimmed meanwhile."""
        source = self.someone()
        # The button answers only while the grade is on, and only where it can be seen
        self.act("colour_grading.on", mode="on")
        self.all_cards()
        self.desktop.click("Auto colour grading")
        self.changed.setdefault(source, set()).add("colour grading")
        time.sleep(0.3)
        wait("Auto being done", lambda: self.desktop.can_press("Auto colour grading"), 10)
        self.tall()
        return f"on {source}"

    def cinema(self) -> str:
        tool = self.dice.choice(CINEMA)
        self.act(f"cinema.{tool}")
        return tool

    def turn(self) -> str:
        source = self.someone()
        # Auto framing has the zoom to itself
        name = self.dice.choice([t for t in TURNS if t != "zoom" or "framing" not in self.changed.get(source, ())])
        self.act(TURNS[name][0], **TURNS[name][1])
        self.changed.setdefault(source, set()).add(name)
        return f"{name} on {source}"

    def hide(self) -> str:
        self.hidden = not self.hidden
        self.act("privacy_blur.now", mode="on" if self.hidden else "off")
        return "on" if self.hidden else "off"

    def crowds(self) -> str:
        """Privacy blur's switch: hide everything while more than one person is there."""
        self.hides_crowds = not self.hides_crowds
        self.act("privacy_blur.auto", mode="on" if self.hides_crowds else "off")
        return "on" if self.hides_crowds else "off"

    def busy(self) -> tuple:
        """What the app has used so far, in seconds of a processor thread and of the graphics card."""
        process, card = Path(f"/proc/{self.rig.lab.running['desktop'].pid}"), {}
        for file in (process / "fdinfo").iterdir():
            try:
                text = file.read_text()
            except OSError:
                continue
            if client := re.search(r"drm-client-id:\s*(\d+)", text):
                card[client[1]] = sum(int(ns) for ns in re.findall(r"drm-engine-(?:gfx|compute):\s*(\d+) ns", text))
        return sum(int(v) for v in (process / "stat").read_text().rsplit(")", 1)[1].split()[11:13]) / os.sysconf("SC_CLK_TCK"), sum(card.values()) / 1e9

    def load(self) -> str:
        """Everything that looks for people on and off again. What the app takes comes back to what it was."""
        source = "person" if "person" in self.live() else self.someone()
        self.show_cards(source)

        def takes(seconds: float = 3) -> tuple:
            time.sleep(2.5)
            before = self.busy()
            time.sleep(seconds)
            return tuple((now - then) / seconds * 100 for now, then in zip(self.busy(), before))
        names = ("background blur", "framing")
        first = takes()
        for name in names:
            self.act(EFFECTS[name][0][0], **EFFECTS[name][0][1])
        self.crowds()
        during = takes()
        for name in names:
            self.act(EFFECTS[name][2][0], **EFFECTS[name][2][1])
        self.crowds()
        stays = lambda now: now[0] > first[0] * 1.3 + 6 or now[1] > first[1] * 1.3 + 2
        # It also depends on what else the computer does, so one look that is too high says little
        after = next((now for now in (takes() for _ in range(4)) if not stays(now)), None) or takes(8)
        text = "processor {0:.0f}, {1:.0f}, {2:.0f} %, graphics card {3:.1f}, {4:.1f}, {5:.1f} %".format(*(t[i] for i in (0, 1) for t in (first, during, after)))
        if stays(after):
            raise Trouble(f"the load stays up: {text}")
        return text

    def walk_in(self) -> str:
        """Somebody else comes into the person's picture, or leaves."""
        self.cameras.people = 3 - self.cameras.people
        if self.cameras.people == 1:
            self.left = time.monotonic()
        time.sleep(1.2)  # the way in or out
        return f"{self.cameras.people} there"

    def hide_with(self) -> str:
        self.hide_how = "wait" if self.hide_how == "blur" else "blur"
        self.act("privacy_blur.mode", op="set", option="Show the wait screen" if self.hide_how == "wait" else "Blur the whole picture")
        return self.hide_how

    def cameras_window(self) -> str:
        self.desktop.click("Cameras")
        time.sleep(self.dice.choice([0.2, 1, 3]))
        self.desktop.click("Done")
        return ""

    def settings(self, page: str, *presses, close: bool = True, height: int = 1900) -> None:
        for tries_left in reversed(range(3)):
            self.desktop.click("Settings")
            # The main window has a button called Plugins too
            wait("The Settings window", lambda: "Search settings" in self.desktop.texts(), 10)
            self.desktop.click(page)
            try:
                self.grown("Settings", 1000, height)
                break
            except Trouble:
                # Telescope keeps its windows inside the screen, and now and then does that to one the rig made larger
                if not tries_left:
                    raise
                self.rig.lab.close_windows("Settings")
                wait("Settings closing", lambda: "Search settings" not in self.desktop.texts(), 10)
        for press in presses:
            self.desktop.click(press, 10)
            time.sleep(0.5)
        if close:
            self.rig.lab.close_windows("Settings")

    def wait_screen(self) -> str:
        name = self.dice.choice(WAIT_SCREENS)
        self.settings("Streaming", "Choose image", name, "Done")
        return name

    def start_animation(self) -> str:
        name = self.dice.choice(STARTS)
        self.settings("General", f"Start animation: {name}")
        return name

    def look(self) -> str:
        part, choices = self.dice.choice([("Theme", ["Dark", "Classic", "OLED", "Light"]), ("Card colours", ["Colourful", "Monochrome"]), ("Corners", ["Sharp", "Default", "Round"]),
                                          ("Text size", ["Small", "Default", "Large"]), ("Density", ["Compact", "Default", "Comfortable"])])
        name = f"{part}: {self.dice.choice(choices)}"
        self.settings("General", name)
        return name

    def window(self) -> str:
        w, h = self.dice.choice([(420, 600), (900, 700), (1300, 900), (1500, 1000), (2600, 1500)])
        self.rig.lab.size_window("Telescope (dev)", w, h)
        time.sleep(1)
        self.tall()
        return f"{w} x {h}"

    def tray(self) -> str:
        self.act("window.show_hide")
        gone = self.dice.choice([1, 4, 13])
        time.sleep(gone)
        problem = self.wrong(window=False)
        self.act("window.show_hide")
        time.sleep(1)
        self.tall()
        if problem:
            raise Trouble(f"{problem} with the window hidden")
        return f"hidden for {gone} s"

    def preview(self) -> str:
        what = self.dice.choice(["show_hide", "pop_out", *(["skeleton"] if self.people else [])])
        self.act(what)
        time.sleep(1)
        if what == "pop_out":
            self.rig.lab.close_windows("Telescope - Video Preview")
        else:
            self.act(what)
        return what

    def language(self) -> str:
        """Every text in another language while it streams, and back."""
        name = self.dice.choice(LANGUAGES)
        self.settings("General", "Language", name, close=False)
        time.sleep(2)
        problem = self.wrong(window=False)  # Settings is in front
        # Its name is in that language now: the third list on the page, behind contrast and motion
        nodes = self.desktop.nodes()
        search = max(i for i, n in enumerate(nodes) if n[0] == "entry")  # the cards can have text fields of their own
        combos = [node for role, _, node in nodes[search:] if role == "combo box"]
        combos[2].do_action(0)
        self.desktop.click("English")
        time.sleep(1.5)
        self.rig.lab.close_windows("Settings")
        if problem:
            raise Trouble(f"{problem} in {name}")
        return name

    def camera_gone(self) -> str:
        """A test camera stops answering for a while."""
        source = self.dice.choice([s for s in self.live() if s != "phone"] or ["orange"])
        self.go_away(source)
        gone = self.dice.choice([1, 5, 12])
        time.sleep(gone)
        self.come_back(source)
        return f"{source} for {gone} s"

    def phone_camera(self) -> str:
        """The phone's camera set to something else, and a photo now and then."""
        self.act("phone.pick", op="set", option=self.ids["phone"])
        name, does = self.dice.choice([("stream.fps", {"op": "set", "option": "24 fps"}), ("stream.fps", {"op": "set", "option": "30 fps"}), ("stream.format", {"op": "next"}),
                                       ("stream.bitrate", {"op": "set", "value": 12}), ("camera.compensation", {"op": "reset"}), ("camera.exposure_mode", {"op": "next"}),
                                       ("photos.take", {}), ("stream.resolution", {"op": "next"})])
        try:
            wait("The app knowing what the phone can do", lambda: self._takes(name, does), 5)
        except Trouble as e:
            # Only some formats have one, and the app says which
            if name != "stream.bitrate" or "to use this" not in str(e):
                raise
            return "a format without a bitrate"
        time.sleep(1)
        if name == "stream.resolution":
            self.act(name, op="previous")
        if name == "camera.exposure_mode":
            self.act(name, op="set", option="Auto")
        return " ".join(map(str, [name, *does.values()]))

    def _takes(self, name: str, does: dict) -> bool:
        """Does an action, or gives False while the app hasn't heard from the phone it was just switched to."""
        try:
            self.act(name, **does)
        except Trouble as e:
            if "Not streaming" in str(e) or "can be nothing right now" in str(e):
                return False
            raise
        return True

    def phone_gone(self) -> str:
        """The phone's Wi-Fi goes for a while, or Android takes the camera away."""
        how, gone = self.dice.choice(["Wi-Fi", "Wi-Fi", "camera"]), self.dice.choice([2, 6, 14])
        away = (lambda there: self.rig.phone.camera_access(there)) if how == "camera" else self.rig.lab.link
        away(False)
        time.sleep(gone)
        away(True)
        return f"{how} for {gone} s"

    def phone_app_ended(self) -> str:
        """Android ends the phone app. The person opens it again and starts everything once more."""
        self.rig.phone.kill()
        time.sleep(self.dice.choice([2, 8]))
        self.rig.phone.open()
        time.sleep(3)
        for mode in ("stop", "start"):
            self.act("streaming.start_stop", mode=mode)
            time.sleep(1)
        return ""

    def steps(self) -> list:
        """(how often, name, what) of everything that can be done now."""
        out = [(25 if not self.streaming else 3, "stream", self.start_stop), (3, "layout", self.pick_layout), (6, "camera", self.other_camera), (2, "Cameras window", self.cameras_window),
               (1, "wait screen", self.wait_screen), (1, "start animation", self.start_animation), (2, "look", self.look), (1, "language", self.language), (2, "window", self.window),
               (1, "tray", self.tray), (1, "hide with", self.hide_with), (1, "restart", self.restart), (1, "flip settings", self.flip_settings), (1, "plugin off", self.plugin_off), (1, "reset all", self.reset_all), (1, "added plugin", self.added_plugin), (2, "sign", self.on_air)]
        if len(self.ids) - self.phone_there < 6 and (not self.layout or any(self.extra_there(n) for n in (1, 2, 3))):
            out.append((2, "add a camera", self.add_camera))
        if self.unused_sources():
            out.append((1, "remove a source", self.remove_source))
        if self.sign:
            out.append((1, "new links", self.new_links))
        if self.stack:
            out.append((3, "stack done", self.stack_done))
        if self.spare():
            out.append((3, "take out", self.take_out))
        if any(self.extra.at(n) for n in (1, 2, 3)):
            out.append((1, "remove the extra cameras", self.remove_cameras))
        elif any(self.places.get(n) for n in (1, 2, 3)):
            out.append((3, "set up", self.set_up))
        if self.people:
            if self.streaming and self.live() and not self.changed and not self.hides_crowds:
                out.append((2, "load", self.load))
            out += [(2, "hide crowds", self.crowds), (3 if "person" in self.live() else 1, "somebody else", self.walk_in)]
        if self.streaming and self.live():
            out += [(7, "effect", self.effect), (3, "turn", self.turn), (2, "auto colours", self.auto_colours), (1, "cinema", self.cinema), (5, "preset", self.use_preset), (3, "share", self.share), (3, "two hands", self.two_hands), (2, "shortcut", self.shortcut), (1, "MCP", self.mcp), (5 if self.hidden else 2, "Blur now", self.hide),
                    (1, "preview", self.preview), (2, "camera gone", self.camera_gone)]
            if not self.stack and not self.hidden:
                out.append((2, "stack", self.stargazer))
            if self.tones():
                out.append((3, "microphone", self.microphone))
        if self.layout:
            out.append((3, "layout off", self.layout_off))
            if self.streaming and self.shown() and not self.hidden and not self.waiting():
                out.append((8, "by hand", self.by_hand))
        plain = {s for s in self.live() if not self.changed.get(s) and s not in ("phone", "person")}
        if self.streaming and not self.layout and self.main and len(plain) == len(self.live()) < 3 and not self.hidden and not self.hides_crowds:
            out.append((3, "headset", self.headset))
        if self.streaming and self.phone_shown():
            out += [(3, "phone's camera", self.phone_camera), (2, "phone gone", self.phone_gone), (1, "phone app ended", self.phone_app_ended), (3, "photos", self.photos)]
        out, often = self.of_its_kind(out), self.rig.args.often or []
        return [(weight * (10 if name in often else 1), name, does) for weight, name, does in out]

    def rest(self) -> dict:
        """What the desktop takes up with nothing going on: nothing streams and only its window is open."""
        self.recover()
        time.sleep(4)
        process = Path(f"/proc/{self.rig.lab.running['desktop'].pid}")
        # Two of these next to each other say what stays open
        files = [re.sub(r"\[\d+\]", "", os.path.realpath(file).removeprefix(f"{process}/fd/")) for file in (process / "fd").iterdir()]
        (self.rig.out / "day").mkdir(exist_ok=True)
        (self.rig.out / "day" / f"{self.at}-files.txt").write_text("\n".join(sorted(files)) + "\n")

        def worked() -> float:
            return sum(int(v) for v in (process / "stat").read_text().rsplit(")", 1)[1].split()[11:13]) / os.sysconf("SC_CLK_TCK")
        before = worked()
        time.sleep(5)
        use = self.desktop.use()
        return {**use, "files": use["files"] - 6 * len(self.shared), "processor": (worked() - before) / 5 * 100}  # PipeWire takes six files for each camera shared with other programs

    def more_cameras(self) -> int:
        return sum(self.extra.at(n) is not None for n in (1, 2, 3))

    def use(self, seconds: int | None, steps: int, first: int = 20) -> None:
        """Goes on for this long or this many steps. What it takes up at rest is measured first after `first` of them, and again for each new start that has seen some use."""
        until = time.monotonic() + (seconds or 1 << 30)
        while self.at < steps and time.monotonic() < until:
            if self.kind == "long" and self.at % LONG_LOOKS == 0 and len(self.looks) * LONG_LOOKS <= self.at:
                self.look_at_use()
            # More virtual cameras take files and threads of their own, for good
            there = self.more_cameras()
            if self.at >= first and (self.before_of != self.started or there > self.before_with) and self.at - self.started >= 10:
                self.before, self.before_of, self.before_with = self.rest(), self.started, there
                print(f"     at rest: {self.before}", flush=True)
            choices = self.steps()
            _, name, does = self.dice.choices(choices, [c[0] for c in choices])[0]
            self.step(name, does)
            if self.desktop.alive:
                self.watch_card()

    def end(self) -> None:
        for watch in self.watches.values():
            watch.ended = True
        self.close_kind()
        self.close_setup()
        self.close_outputs()
        self.extra.ended = True
        self.cameras.close()


def waits_for_processor() -> float:
    """How much of the last 10 s something on this computer waited for the processor, in %. Others may be at work here."""
    return float(re.search(r"some avg10=([\d.]+)", Path("/proc/pressure/cpu").read_text())[1])


def install(pack: Path, folder: Path) -> None:
    """The vision download, as the app leaves it once it's unpacked and checked."""
    name = pack.stem.rsplit("-", 1)[1]
    zipfile.ZipFile(pack).extractall(folder / name)
    (folder / name / ".verified").write_text(name)
