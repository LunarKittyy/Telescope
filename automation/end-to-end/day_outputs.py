"""The day's other ways out: pictures for other programs through PipeWire, stacks and photos saved as files, the sign for the door, a headset and a hub that is told."""

import json
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

import numpy as np
from PIL import Image

import picture
import test_cameras
from lab import Trouble, run, wait
from more_cameras import TONES, Browser
from phone import TONE

SMALL = (640, 360)  # what a program that takes a picture through PipeWire asks for here
HUB_PORT, SIGN_PORT, HEADSET_PORT = 8098, 7482, 7484


class PipeWireReader:
    """A program like OBS that shows what a camera shares through PipeWire. since() is that of the virtual cameras."""

    def __init__(self, lab, node: str):
        self.frames, self.ended, self.lock = [], False, threading.Lock()
        caps = f"video/x-raw,format=I420,width={SMALL[0]},height={SMALL[1]}"
        # On PipeWire's clock GStreamer holds the pictures after each new size twice as long as the last time
        self.program = subprocess.Popen(["gst-launch-1.0", "-q", "pipewiresrc", f"target-object={node}", "provide-clock=false", "!", "videoconvertscale", "!", caps, "!", "fdsink", "fd=1", "sync=false"],
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=lab.env)
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        size = (*SMALL, "YU12", SMALL[0] * SMALL[1] * 3 // 2)
        while len(data := self.program.stdout.read(size[3])) == size[3]:
            with self.lock:
                self.frames = [*self.frames[-60:], (time.monotonic(), size, data)]

    def since(self, moment: float) -> list:
        with self.lock:
            return [f for f in self.frames if f[0] >= moment]

    def close(self) -> None:
        self.program.kill()
        self.program.wait()


class Hub(BaseHTTPRequestHandler):
    """The smart home hub On Air calls: it only remembers what it was told last."""
    told = []

    def do_POST(self):
        Hub.told.append(json.loads(self.rfile.read(int(self.headers["Content-Length"])))["on"])
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


class Outputs:
    """Steps of Day. shared: the cameras other programs can take through PipeWire, with who reads each. stack: a Stargazer run that goes on while other things happen."""

    def open_outputs(self) -> None:
        self.shared, self.readers, self.stack, self.browser, self.sign = set(), {}, None, None, None
        Hub.told.clear()
        self.hub = HTTPServer(("127.0.0.1", HUB_PORT), Hub)
        threading.Thread(target=self.hub.serve_forever, daemon=True).start()

    def close_outputs(self) -> None:
        for reader in self.readers.values():
            reader.close()
        if self.browser:
            self.browser.close()
        self.hub.shutdown()
        self.hub.server_close()

    def its_browser(self) -> Browser:
        self.browser = self.browser or Browser(self.rig.lab)
        return self.browser

    # Other programs, through PipeWire

    def node_of(self, source: str) -> str:
        """What PipeWire calls the picture a camera shares, "" when there is none."""
        for node in json.loads(run("pw-dump", env=self.rig.lab.env).stdout or "[]"):
            about = (node.get("info") or {}).get("props") or {}
            called = about.get("node.description") or ""
            if about.get("media.class") == "Video/Source" and (called == f"Telescope - {self.shown_name(source)}" or source == self.main and self.layout and self.is_joined(called)):
                return about["node.name"]
        return ""

    def is_joined(self, called: str) -> bool:
        """A layout's picture goes by "One picture" in the language of the day, whichever camera carries it."""
        return called.startswith("Telescope - ") and called not in {f"Telescope - {name}" for name in self.names.values()}

    def drop_reader(self, source: str) -> None:
        """The program that showed this camera is closed."""
        if reader := self.readers.pop(source, None):
            self.program_watches.pop(source).ended = True
            reader.close()

    def share(self) -> str:
        """The switch that lets other programs have a camera's picture."""
        source = self.someone()
        on = source not in self.shared
        self.all_cards()
        self.desktop.click("Share this stream", 5)
        self.tall()
        (self.shared.add if on else self.shared.discard)(source)
        if on:
            wait(f"{source}'s picture in PipeWire", lambda: self.node_of(source), 10)
        else:
            self.drop_reader(source)  # its picture left PipeWire, which ends this one
        return f"{source} {'on' if on else 'off'}"

    def reader(self, source: str) -> PipeWireReader | None:
        """The program that shows this camera's picture, started once there is one. It keeps the one it has."""
        if source not in self.readers and (node := self.node_of(source)):
            self.readers[source] = PipeWireReader(self.rig.lab, node)
            self.program_watches[source] = self.new_watch(self.readers[source])
        return self.readers.get(source)

    def about_programs(self) -> str:
        """For a picture that doesn't arrive: how each reader is doing, and whether a new one gets it."""
        about = []
        for source, reader in self.readers.items():
            fresh = PipeWireReader(self.rig.lab, self.node_of(source) or "none")
            time.sleep(4)
            about.append(f"{source}: reader {'ended' if reader.program.poll() is not None else 'runs'} with {len(reader.since(time.monotonic() - 2))} in 2 s, a new one has {len(fresh.since(0))} in 4 s")
            fresh.close()
        return "; ".join(about)

    def drop_readers(self) -> None:
        """Telescope quit, and its pictures in PipeWire went with it."""
        for source in list(self.readers):
            self.drop_reader(source)

    def goes_to_programs(self, source: str) -> list:
        """What a shared camera's picture has in it, as shown() gives it."""
        if source == self.main and self.layout:
            return self.shown(0)
        return [(source, 0, 0, 1, 1)]

    def wrong_for_programs(self) -> str:
        away = self.cameras_away()
        for source in sorted(self.shared):
            if not self.streaming or source in away or not any(source == s and self.extra_there(slot) for slot, s in self.places.items()):
                continue
            reader = self.reader(source)
            if not reader:
                return f"{source} isn't there for other programs"
            if problem := self.wrong_in(reader, self.program_watches[source], self.goes_to_programs(source), {SMALL}, joined=source == self.main and bool(self.layout)):
                return f"{source} in another program: {problem}"
        return ""

    # Files

    def new_files(self, folder: str, before: set) -> list:
        return sorted(set(self.files_in(folder)) - before)

    def files_in(self, folder: str) -> list:
        """Everything in one of the folders under Pictures, also what isn't finished."""
        place = self.rig.lab.home / "Pictures" / "Telescope" / folder
        return [p for p in place.rglob("*") if p.is_file()] if place.is_dir() else []

    def buttons_on(self, card: str) -> dict:
        """The buttons on one card, by name."""
        nodes = self.desktop.nodes()
        first = next((i for i, (role, name, _) in enumerate(nodes) if role == "panel" and name == card), len(nodes)) + 1
        last = next((i for i in range(first, len(nodes)) if nodes[i][0] in ("panel", "frame")), len(nodes))
        return {name: node for role, name, node in nodes[first:last] if role == "button"}

    @staticmethod
    def opened(path) -> np.ndarray:
        """The whole picture in a file. Half a one is an error."""
        try:
            with Image.open(path) as image:
                image.load()
                return np.asarray(image.convert("RGB"))
        except (OSError, SyntaxError) as e:
            raise Trouble(f"{path.name} with {path.stat().st_size} bytes doesn't open: {e}") from None

    def check_files(self) -> None:
        """Every file Telescope has written is whole, with nothing left of one that isn't."""
        for path in self.files_in(""):
            if path.suffix == ".part":
                raise Trouble(f"{path.name} was left behind")
            self.opened(path)
        self.stack = None

    def watch_stack(self) -> None:
        """Remembers what happened to the camera while its pictures were stacked."""
        if self.stack:
            source = self.stack["source"]
            self.stack["calm"] &= self.streaming and not self.hidden and source in self.live() and not self.hides_crowds
            self.stack["changed"] |= bool(self.changed.get(source)) or source == self.main and bool(self.layout)

    def stargazer(self) -> str:
        """Starts stacking the pictures of a camera, or ends that and looks at what was saved."""
        if self.stack:
            return self.stack_done()
        source = self.someone()
        mode = self.dice.choice(["Live", "Trails"])
        self.all_cards()
        self.desktop.click(f"Stack: {mode}")
        self.desktop.click("Frames from: Video")
        before = set(self.files_in("Stargazer"))
        self.buttons_on("Stargazer")["Start"].do_action(0)
        self.stack = {"source": source, "mode": mode, "before": before, "began": time.monotonic(), "calm": True, "changed": False}
        self.tall()
        time.sleep(self.dice.choice([1, 6]))
        return f"{mode} of {source}"

    def stack_done(self) -> str:
        stack, self.stack = self.stack, None
        source, mode = stack["source"], stack["mode"]
        if source not in self.live():
            return f"{source} is gone"  # its cards can't be shown
        self.show_cards(source)
        self.all_cards()
        ran = time.monotonic() - stack["began"]
        said = [b for b in ("Save", "Stop") if b in self.buttons_on("Stargazer")]
        for button in said:
            self.buttons_on("Stargazer")[button].do_action(0)
            time.sleep(1.5)
        self.tall()
        wait("The stack being written", lambda: not any(p.suffix == ".part" for p in self.files_in("Stargazer")), 20)
        made = self.new_files("Stargazer", stack["before"])
        if stack["calm"] and ran > 7 and not made:
            raise Trouble(f"nothing was saved of a {mode} stack of {source} that ran for {ran:.0f} s")
        for path in made:
            its = self.opened(path)
            if not stack["changed"] and source != "phone" and (off := test_cameras.colour_off(its, source)) > 45:
                raise Trouble(f"{path.name} isn't {source}'s, {off:.0f} off")
        return f"{len(made)} saved, {mode} of {source} for {ran:.0f} s, {' and '.join(said) or 'over by itself'}"

    def photos(self) -> str:
        """The phone's own photos, up to three asked for at once."""
        before, count = set(self.files_in("")), self.dice.choice([1, 1, 2, 3])
        self.act("phone.pick", op="set", option=self.ids["phone"])
        wait("The app knowing what the phone can do", lambda: self._takes("photos.take", {}), 5)
        for _ in range(count - 1):
            time.sleep(0.2)
            self.act("photos.take")
        # A slow phone still at the one before says so and takes no other
        until = time.monotonic() + 1.5
        while count > 1 and time.monotonic() < until:
            if self.desktop.find("The phone is already taking a photo"):
                count = 0
        said, count = count == 0, count or 1
        done = lambda: len(made := self.new_files("", before)) >= count and not any(p.suffix == ".part" or not p.stat().st_size for p in made)
        wait(f"{count} photos on the computer", done, 40)
        time.sleep(3)  # the frame of the video that was there first makes way for the photo
        made = self.new_files("", before)
        sizes = []
        for path in made:
            its = self.opened(path)
            sizes.append(f"{its.shape[1]} x {its.shape[0]}")
            if its.shape[1] * 3 != its.shape[0] * 4:
                raise Trouble(f"{path.name} is {sizes[-1]}: a frame of the video, not a photo")
            if picture.find(its) is None:
                raise Trouble(f"{path.name} doesn't show what the phone filmed")
        if len(made) != count and not said:
            raise Trouble(f"{len(made)} files after {count} photos: {', '.join(p.name for p in made)}")
        return f"{count}, {', '.join(sizes)}"

    # The sign, the hub and the headset

    def on_air(self) -> str:
        """The page with the sign, opened on a tablet by the door."""
        if self.sign:
            self.sign.close()
            self.sign = None
            return "sign closed"
        token = self.saved("on_air")["token"]
        self.sign = self.its_browser().page(f"https://10.99.0.2:{SIGN_PORT}/#{token}")
        return "sign opened"

    def wrong_sign(self) -> str:
        """The sign and the hub follow the stream, off after six seconds."""
        streams = self.streaming and bool(self.live())
        if not streams and self.shared:
            return ""  # one that only goes to other programs streams as well
        if Hub.told and Hub.told[-1] != streams:
            return f"the hub was told {'on' if Hub.told[-1] else 'off'} air last"
        if self.sign:
            kind = self.sign.ask("document.body.className + ' ' + document.getElementById('sign').textContent")
            if ("off" in kind.lower()) == streams:
                return f"the sign says {kind.strip()}"
        return ""

    def headset(self) -> str:
        """Two cameras side by side as 3D, on Telescope and in a headset's browser."""
        if len(self.live()) < 2:
            other = next(s for s in ("teal", "pink", "orange") if s != self.main)
            self.other_camera(1, other, how="OK")
            if problem := self.settled(15):
                raise Trouble(f"{problem} with {other} on Telescope #2")
        self.act("stereo.on", mode="on")
        try:
            eyes = wait("Two cameras side by side", self._eyes, 10)
            self.all_cards()
            self.desktop.click("Headset", 5)
            page = self.its_browser().page(self.link_shown(HEADSET_PORT))
            try:
                corner = "(() => { const c = document.getElementById('flat'); return c.width && Array.from(c.getContext('2d').getImageData(c.width * X, c.height / 12, 1, 1).data).slice(0, 3) })()"
                its = lambda x: (rgb := page.ask(corner.replace("X", str(x)))) and next((c for c, w in test_cameras.COLOURS.items() if max(abs(a - b) for a, b in zip(rgb, w)) < 50), None)
                wait(f"{eyes} in the headset", lambda: {its(0.025), its(0.525)} == set(eyes), 15)
            finally:
                page.close()
                self.desktop.click("Headset", 5)
                self.tall()
        finally:
            self.act("stereo.on", mode="off")
        return " and ".join(eyes)

    def _eyes(self) -> list:
        _, (w, h, _, _), data = self.rig.camera.since(0)[-1]
        rgb = picture.i420_to_rgb(data, w, h, 2)
        halves = [rgb[:, :rgb.shape[1] // 2], rgb[:, rgb.shape[1] // 2:]]
        seen = [next((c for c in test_cameras.COLOURS if test_cameras.colour_off(half, c) < 45), None) for half in halves]
        return seen if all(seen) and seen[0] != seen[1] else []

    # Sound

    def tones(self) -> dict:
        """The cameras that bring sound, and the tone of each."""
        return {source: tone for source, tone in {"phone": TONE, **TONES}.items() if source in self.live()}

    def microphone(self) -> str:
        """A camera's sound into the virtual microphone, on or off. One has it at a time."""
        if self.sound and self.sound in self.live():
            self.show_cards(self.sound)
            self.act("microphone.on", mode="off")
            self.sound = None
            wait("Silence in the virtual microphone", lambda: self.rig.pitch() == 0, 10)
            return "off"
        source = self.dice.choice(list(self.tones()))
        self.show_cards(source)
        wait(f"The Microphone card taking {source}'s sound", lambda: self._takes("microphone.on", {"mode": "on"}), 10)
        self.sound = source
        return f"on, {source}'s"

    def wrong_sound(self) -> str:
        """Whether the virtual microphone has the tone it should."""
        if not self.streaming or self.sound not in self.tones() or self.sound in self.cameras_away():
            return ""
        want = self.tones()[self.sound]
        return "" if abs((heard := self.rig.pitch()) - want) < 15 else f"the virtual microphone has {heard:.0f} Hz, not {self.sound}'s {want}"
