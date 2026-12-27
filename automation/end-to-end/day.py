"""A day of use in minutes: one desktop app stays open while somebody does everything with it in a random order, and the virtual camera is judged after every step."""

import json
import os
import random
import re
import threading
import time
from pathlib import Path

import numpy as np
from PIL import Image

import picture
import test_cameras
from lab import Trouble, wait
from test_cameras import COLOURS, TestCameras

ON = ("filters cinema fun_pack privacy_blur chroma_key face_exposure stargazer phototrap background composite on_air desk name_tag qr_reader photos framing stereo notes "
      "colour_grading stats network_stream browser_camera webcam").split()
CAMERAS = {colour: f"network:{i}" for i, colour in enumerate(COLOURS, 1)}
NAMES = {"orange": "Stream from this computer", "pink": "Stream from this computer (pink)", "teal": "Stream from this computer (teal)"}
# (source, x, y, width, height) of each tile, as parts of the picture
LAYOUTS = {
    "Two": [("orange", 0, 0.25, 0.5, 0.5), ("phone", 0.5, 0.25, 0.5, 0.5)],
    "Three": [("phone", 0, 0, 0.5, 0.5), ("orange", 0.5, 0, 0.5, 0.5), ("pink", 0.25, 0.5, 0.5, 0.5)],
    "Four": [("orange", 0, 0, 0.5, 0.5), ("pink", 0.5, 0, 0.5, 0.5), ("teal", 0, 0.5, 0.5, 0.5), ("phone", 0.5, 0.5, 0.5, 0.5)],
    "Corner": [("phone", 0, 0, 1, 1), ("teal", 0.7, 0.7, 0.25, 0.25)],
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
CINEMA = ["peaking", "zebras", "false_colour", "level"]
TURNS = {"mirror": ("transforms.flip_horizontal", {"mode": "on"}), "upside down": ("transforms.flip_vertical", {"mode": "on"}), "quarter turn": ("transforms.rotation", {"op": "set", "option": "90 CW"}),
         "half turn": ("transforms.rotation", {"op": "set", "option": "180"}), "zoom": ("transforms.zoom", {"op": "set", "value": 2.5}), "stretch": ("transforms.stretch_x", {"op": "set", "value": 150})}


class Watch:
    """Looks at every picture of the virtual camera: its size, how bright it is and whether it changed."""

    def __init__(self, camera):
        self.camera, self.seen, self.ended = camera, [], False
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self) -> None:
        last = time.monotonic()
        while not self.ended:
            for at, (w, h, _, _), data in self.camera.since(last):
                if at > last:
                    last = at
                    few = np.frombuffer(data, np.uint8, w * h).reshape(h, w)[8::24, 8::24]
                    self.seen = [*self.seen[-4000:], (at, (w, h), float(few.mean()), float(few.std()), few.tobytes())]
            time.sleep(0.2)

    def since(self, moment: float) -> list:
        return [s for s in self.seen if s[0] >= moment]


class Day:
    def __init__(self, rig, seed: int, phone: bool = True):
        self.rig, self.desktop, self.dice, self.phone_there = rig, rig.desktop, random.Random(seed), phone
        self.found, self.read, self.at, self.told = [], 0, 0, []
        self.ids = dict(CAMERAS)
        # The download that finds people, when the lab has it
        self.people = (Path(rig.lab.env["XDG_DATA_HOME"]) / "telescope" / "vision").exists()
        # What the desktop is meant to be doing
        self.streaming, self.main, self.layout, self.hidden, self.hide_how = False, "orange", None, False, "blur"
        # What each camera's cards were changed to, by source, and who has a preset from when nothing was
        self.changed, self.presets, self.sound = {}, set(), False

    # Getting ready

    def begin(self) -> None:
        """A paired phone, every plugin on, three test cameras, layouts and own pictures."""
        self.cameras = TestCameras()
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
        plugins = config.setdefault("plugin_configs", {})
        if self.phone_there:
            self.ids["phone"] = plugins["connection"]["phones"][0]["id"]
        config["plugins"] = {"on": ON}
        plugins["network_stream"] = {"streams": [{"id": i, "protocol": "http", "address": f"http://127.0.0.1:{test_cameras.PORT}/{c}"} for c, i in CAMERAS.items()]}
        plugins["onboarding"] = {"streamed": True, "picked": True}
        plugins.setdefault("connection", {})["selected_phone"] = config["selected_device"] = CAMERAS["orange"]
        plugins["composite"] = {"on": False, "layouts": [{"name": name, "tiles": [{"source_id": self.ids[s], "name": s, "x": x, "y": y, "w": w, "h": h} for s, x, y, w, h in self.tiles(name)]} for name in self.layouts]}
        own = str(self.desktop.profile / OWN)
        Image.effect_mandelbrot((1201, 803), (-3, -2.5, 2, 2.5), 60).convert("RGB").save(own)
        plugins["wait_screen"] = {"own_pictures": [own]}
        plugins["background"] = {"picture": own}
        path.write_text(json.dumps(config))
        self.desktop.start()
        self.watch = Watch(self.rig.camera)
        self.tall()

    @property
    def layouts(self) -> list:
        """One needs two cameras, or it isn't a picture of several."""
        return [name for name in LAYOUTS if len(self.tiles(name)) > 1]

    def tiles(self, layout: str) -> list:
        return [t for t in LAYOUTS[layout] if t[0] != "phone" or self.phone_there]

    def tall(self, above: int = 900) -> None:
        """Every card and setting in reach: what is scrolled away has no buttons. The preview is in the middle, which is what the screen shows."""
        self.rig.lab.size_window("Telescope (dev)", 1500, 3000, above)
        time.sleep(0.5)

    # What there should be to see

    def act(self, name: str, /, **settings) -> str:
        return self.desktop.action(name, **settings)

    def phone_shown(self) -> bool:
        return any(source == "phone" for source, *_ in self.shown())

    def shown(self) -> list:
        """(source, x, y, width, height) of everything that should be in the picture."""
        return self.tiles(self.layout) if self.layout else [(self.main, 0, 0, 1, 1)]

    def wrong(self, window: bool = True) -> str:
        """What is wrong with the virtual camera and the window's preview right now, or nothing."""
        now = time.monotonic()
        last = self.watch.since(now - 1.2)
        full = self.rig.camera.since(now - 1.2)
        if not self.streaming:
            if full and (left := self.sources_in(full[-1])):
                return f"{left} in the camera without a stream"
            return ""
        if not full or not last:
            return "no pictures for 1.2 s"
        if last[-1][2] < 17.5 and last[-1][3] < 2:
            return "a black picture"
        if self.hidden:
            left = self.sources_in(full[-1], self.hide_how == "blur")
            return f"{left} can be read while hidden" if left else ""
        if len({s[4] for s in last}) < 5:
            return f"only {len({s[4] for s in last})} different pictures in 1.2 s"
        if last[-1][1] not in [(1920, 1080)] + ([self.phone_size] if self.phone_shown() else []):
            return f"the picture is {last[-1][1]}"
        at, (w, h, _, _), data = full[-1]
        rgb = picture.i420_to_rgb(data, w, h, 2)
        for source, x, y, across, down in self.shown():
            if self.changed.get(source):
                continue
            part = rgb[int(y * h / 2):int((y + down) * h / 2), int(x * w / 2):int((x + across) * w / 2)]
            if source == "phone":
                seen = [s for f in full[::3] if (s := self.phone_in(f, x, y, across, down))]
                if not seen or len({s.number for s in seen}) < 3:
                    return f"the phone's picture is {'frozen' if seen else 'missing'}"
                continue
            if (off := test_cameras.colour_off(part, source)) > 45:
                return f"{source} isn't in its place, {off:.0f} off"
            old = test_cameras.age(part, at)
            covered = self.layout == "Corner"
            if not covered and (old is None or not -0.3 < old < 1.5):
                return f"{source}'s picture is {'unreadable' if old is None else f'{old:.1f} s old'}"
        return self.preview_black(rgb) if window else ""

    def preview_black(self, camera) -> str:
        """The preview takes up a third of its column on the screen, and is dark only when the camera is."""
        lit = lambda rgb: (rgb.max(axis=2) > 50).mean()
        dark = lambda: lit(camera) > 0.5 and lit(self.rig.lab.screen()[::4, 500:1000:4]) < 0.05
        if dark():
            self.tall()  # KWin moves the window back now and then
            return "the preview is black" if dark() else ""
        return ""

    @staticmethod
    def phone_in(frame, x=0, y=0, across=1, down=1):
        _, (w, h, _, _), data = frame
        rgb = picture.i420_to_rgb(data, w, h, 2)
        seen = picture.find(rgb[int(y * h / 2):int((y + down) * h / 2), int(x * w / 2):int((x + across) * w / 2)])
        return seen if seen and seen.number is not None else None

    def sources_in(self, frame, only_readable: bool = False) -> str:
        """The first source that can be told in this picture."""
        at, (w, h, _, _), data = frame
        rgb = picture.i420_to_rgb(data, w, h, 2)
        if self.phone_in(frame):
            return "the phone"
        for source, x, y, across, down in self.shown():
            if source != "phone":
                part = rgb[int(y * h / 2):int((y + down) * h / 2), int(x * w / 2):int((x + across) * w / 2)]
                old = test_cameras.age(part, at)
                if old is not None and -0.3 < old < 60 if only_readable else test_cameras.colour_off(part, source) < 30:
                    return source
        return ""

    # A step and what is looked at after it

    def step(self, name: str, does) -> bool:
        """Does it and judges the picture, the banners and the log. False when something was wrong."""
        self.at += 1
        began, problem = time.monotonic(), ""
        try:
            if said := does():
                name = f"{name}: {said}"
            settled = time.monotonic()
            until = settled + 15
            while ((problem := self.wrong()) or self.banner()) and time.monotonic() < until:
                time.sleep(0.25)
            took = time.monotonic() - settled
            if not problem:
                time.sleep(0.6)
                problem = self.wrong()
                if problem:
                    time.sleep(2)
                    again = self.wrong()
                    problem = f"right at first, then {problem}{'' if again else ', for a moment'}"
        except Trouble as e:
            took, problem = time.monotonic() - began, str(e)
        if black := [s for s in self.watch.since(began) if s[2] < 17.5 and s[3] < 2]:
            self.tell(name, f"{len(black)} black pictures")
        said = self.new_log()
        banner = self.banner()
        for line in [*([problem] if problem else []), *said, *([f"the banner '{banner}' stays"] if banner else [])]:
            self.tell(name, line)
        print(f"{self.at:4} {'FAIL' if problem or said or banner else 'ok  '} {took:4.1f} s  {name}{f' -> {problem}' if problem else ''}", flush=True)
        if problem:
            self.recover()
        return not problem

    def tell(self, step: str, what: str) -> None:
        self.found.append(f"step {self.at}, {step}: {what}")
        folder = self.rig.out / "day"
        folder.mkdir(exist_ok=True)
        with open(folder / "found.txt", "a") as out:
            out.write(f"{time.strftime('%H:%M:%S')} {self.found[-1]}   [{'streaming ' + (self.layout or self.main) if self.streaming else 'stopped'}, hidden {self.hidden}, {self.changed}]\n")
        self.rig.lab.screenshot(folder / f"{self.at}-preview.png")
        self.tall(above=0)
        self.rig.lab.screenshot(folder / f"{self.at}-window.png")
        self.tall()
        if frames := self.rig.camera.since(0):
            _, (w, h, _, _), data = frames[-1]
            Image.fromarray(picture.i420_to_rgb(data, w, h, 2)).save(folder / f"{self.at}-camera.png")

    def new_log(self) -> list:
        """Errors and panics since the last look, and the banners that came up."""
        text = self.desktop.log.read_text(errors="replace")
        fresh, self.read = text[self.read:], len(text)
        self.told += re.findall(r"NOTE Banner: (.*)", fresh)
        return [line[20:] for line in fresh.splitlines() if " ERROR " in line or "CRASH" in line][:3]

    def banner(self) -> str:
        """A banner on the window although everything works."""
        names = [name for role, name, _ in self.desktop.nodes() if role == "panel"]
        return next((n for n in names if n in self.told), "")

    def recover(self) -> None:
        """Back to something that works, so one fault isn't counted in every step after it."""
        try:
            for title in ("Settings", "Cameras"):
                self.rig.lab.close_windows(title)
            self.reset_effects()
            if self.sound:
                # Its card is the phone's, which another camera may have taken the place of
                self.act("phone.pick", op="set", option=self.ids["phone"])
                self.act("microphone.on", mode="off")
                self.act("phone.pick", op="set", option=self.ids[self.main])
            self.act("streaming.start_stop", mode="stop")
            time.sleep(2)
            self.streaming, self.sound = False, False
        except Trouble as e:
            self.tell("recover", str(e))
        if not self.desktop.alive:
            self.desktop.start()
            self.tall()
            self.streaming, self.layout, self.hidden, self.read = False, None, False, 0

    def someone(self) -> str:
        """One of the cameras in the picture, with the cards showing its settings."""
        source = self.dice.choice([s for s, *_ in self.shown()])
        if self.layout:
            self.act("phone.pick", op="set", option=self.ids[source])
        return source

    def reset_effects(self) -> str:
        """Everything that changes a picture off again, on each camera in it that had it."""
        for source, *_ in self.shown():
            if changes := self.changed.pop(source, None):
                if self.layout:
                    self.act("phone.pick", op="set", option=self.ids[source])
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
        return ("start" if self.streaming else "stop") + (", quickly after each other" if how else "")

    def other_camera(self) -> str:
        """Another source for Telescope, in the Cameras window."""
        self.main = self.dice.choice([s for s in self.ids if s != self.main])
        self.desktop.click("Cameras")
        self.desktop.click_in_list("Change what goes to Telescope", "sdk*" if self.main == "phone" else NAMES[self.main])
        self.layout = None
        time.sleep(0.5)
        self.desktop.click("Done")
        return self.main

    def pick_layout(self) -> str:
        self.layout = self.dice.choice([name for name in self.layouts if name != self.layout])
        self.act("composite.layout", op="set", option=self.layout)
        self.act("composite.on", mode="on")
        return self.layout

    def layout_off(self) -> str:
        self.act("composite.on", mode="off")
        self.layout = None
        return ""

    def effect(self) -> str:
        if self.changed and self.dice.random() < 0.5:
            return self.reset_effects()
        source = self.someone()
        name = self.dice.choice([e for e in EFFECTS if source == "phone" or e != "face exposure"])
        for does in EFFECTS[name][:2]:
            if does:
                self.act(does[0], **does[1])
        self.changed.setdefault(source, set()).add(name)
        return f"{name} on {source}"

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

    def hide_with(self) -> str:
        self.hide_how = "wait" if self.hide_how == "blur" else "blur"
        self.act("privacy_blur.mode", op="set", option="Show the wait screen" if self.hide_how == "wait" else "Blur the whole picture")
        return self.hide_how

    def cameras_window(self) -> str:
        self.desktop.click("Cameras")
        time.sleep(self.dice.choice([0.2, 1, 3]))
        self.desktop.click("Done")
        return ""

    def settings(self, page: str, *presses, close: bool = True) -> None:
        self.desktop.click("Settings")
        self.desktop.click(page)
        self.rig.lab.size_window("Settings", 1000, 1900)
        time.sleep(0.5)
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

    def use_preset(self) -> str:
        """Saves how a camera is while nothing on it is changed, and goes back to that later."""
        source = self.someone()
        if source in self.presets:
            self.act("presets.apply", name="Preset 1")
            self.changed.pop(source, None)
            return f"applied to {source}"
        if self.changed.get(source):
            return f"{source} has none yet"
        self.desktop.click("Presets")
        self.desktop.click("Save as new")
        self.desktop.click("Save")
        self.presets.add(source)
        return f"saved from {source}"

    def language(self) -> str:
        """Every text in another language while it streams, and back."""
        name = self.dice.choice(LANGUAGES)
        self.settings("General", "Language", name, close=False)
        time.sleep(2)
        problem = self.wrong(window=False)  # Settings is in front
        # Its name is in that language now: the third list on the page, behind contrast and motion
        nodes = self.desktop.nodes()
        combos = [node for role, _, node in nodes[next(i for i, n in enumerate(nodes) if n[0] == "entry"):] if role == "combo box"]
        combos[2].do_action(0)
        self.desktop.click("English")
        time.sleep(1.5)
        self.rig.lab.close_windows("Settings")
        if problem:
            raise Trouble(f"{problem} in {name}")
        return name

    def camera_gone(self) -> str:
        """A test camera stops answering for a while."""
        source = self.dice.choice([s for s, *_ in self.shown() if s != "phone"] or ["orange"])
        self.cameras.away.add(source)
        gone = self.dice.choice([1, 5, 12])
        time.sleep(gone)
        self.cameras.away.discard(source)
        return f"{source} for {gone} s"

    def microphone(self) -> str:
        """The phone's sound on or off. It only comes with the phone's stream."""
        self.act("phone.pick", op="set", option=self.ids["phone"])
        self.sound = not self.sound
        self.act("microphone.on", mode="on" if self.sound else "off")
        if self.sound:
            self.rig.hears()
        else:
            self.rig.wait("Silence in the virtual microphone", lambda: self.rig.pitch() == 0, 10)
        return "on" if self.sound else "off"

    def phone_camera(self) -> str:
        """The phone's camera set to something else, and a photo now and then."""
        self.act("phone.pick", op="set", option=self.ids["phone"])
        name, does = self.dice.choice([("stream.fps", {"op": "set", "option": "24 fps"}), ("stream.fps", {"op": "set", "option": "30 fps"}), ("stream.format", {"op": "next"}),
                                       ("stream.bitrate", {"op": "set", "value": 12}), ("camera.compensation", {"op": "reset"}), ("camera.exposure_mode", {"op": "next"}),
                                       ("photos.take", {}), ("stream.resolution", {"op": "next"})])
        wait("The app knowing what the phone can do", lambda: self._takes(name, does), 5)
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
            if "Not streaming" in str(e):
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
        out = [(12 if not self.streaming else 4, "stream", self.start_stop), (3, "layout", self.pick_layout), (3, "camera", self.other_camera), (2, "Cameras window", self.cameras_window),
               (1, "wait screen", self.wait_screen), (1, "start animation", self.start_animation), (2, "look", self.look), (1, "language", self.language), (2, "window", self.window),
               (1, "tray", self.tray), (1, "hide with", self.hide_with)]
        if self.streaming:
            out += [(7, "effect", self.effect), (3, "turn", self.turn), (1, "cinema", self.cinema), (2, "preset", self.use_preset), (5 if self.hidden else 2, "Blur now", self.hide),
                    (1, "preview", self.preview), (2, "camera gone", self.camera_gone)]
        if self.layout:
            out.append((3, "layout off", self.layout_off))
        if self.streaming and self.phone_shown():
            out += [(3, "phone's camera", self.phone_camera), (2, "phone gone", self.phone_gone), (1, "phone app ended", self.phone_app_ended), (2, "microphone", self.microphone)]
        return out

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
        return {**self.desktop.use(), "processor": (worked() - before) / 5 * 100}

    def use(self, seconds: int | None, steps: int, first: int = 20) -> None:
        """Goes on for this long or this many steps. What it takes up at rest is measured for the first time after `first` of them."""
        until = time.monotonic() + (seconds or 1 << 30)
        while self.at < steps and time.monotonic() < until:
            if self.at == first:
                self.before = self.rest()
                print(f"     at rest: {self.before}", flush=True)
            choices = self.steps()
            _, name, does = self.dice.choices(choices, [c[0] for c in choices])[0]
            self.step(name, does)

    def end(self) -> None:
        self.watch.ended = True
        self.cameras.close()
