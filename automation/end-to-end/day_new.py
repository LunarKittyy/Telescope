"""The first day of somebody new: an empty home, nothing set up and no phone. They look into everything, add a camera at some point and press whatever is there."""

import re
import time

import test_cameras
from day import Day, Watch
from day_setup import PAGES
from extra_cameras import ExtraCameras
from lab import Trouble, run, wait
from test_cameras import TestCameras

PAGES_THERE = [*PAGES, "Sources", "Plugins", "Virtual camera & phone"]
# Buttons a walk through the window leaves alone: they end the app, which other steps do
NOT_PRESSED = ("Quit", "Restart", "Reset all settings", "Close the window", "Minimise", "Minimize", "Maximise", "Maximize")
KINDS = ["Android", "iPhone and iPad", "Browser camera", "Network stream", "Another program"]


class NewDay(Day):
    """The steps a new person does. Once they pressed things at random nobody knows what there should be to see, so it's only judged that the app lives, answers and logs no error."""

    def begin(self) -> None:
        self.cameras, self.walked, self.places, self.ids, self.names = TestCameras(), False, {}, {}, {}
        # Without it the password question of the computer the rig runs on would come up
        self.extra, self.watches, self.program_watches = ExtraCameras(self.rig.lab, self.rig.camera.library), {}, {}
        self.extra.password(False)
        self.open_outputs()
        self.open_setup()
        self.desktop.env["WGPU_VALIDATION"] = "0"
        self.fresh()

    def fresh(self) -> None:
        """As on the day it was installed."""
        self.desktop.fresh(cable=False)
        self.streaming, self.layout, self.hidden, self.walked = False, None, False, False
        self.places, self.ids, self.names, self.changed, self.read, self.told, self.started = {}, {}, {}, {}, 0, [], self.at
        self.watches.setdefault(0, Watch(self.rig.camera))
        self.tall()

    def wrong(self, window: bool = True) -> str:
        if not self.desktop.alive:
            return "Telescope is gone"
        if not self.walked:
            return super().wrong(window)
        last = self.watches[0].since(time.monotonic() - 1.2)
        streams = self.desktop.can_press("Stop streaming")
        return "a black picture" if last and streams and last[-1].black else ""

    def banner(self) -> str:
        return ""  # what is missing is said for as long as it is

    def recover(self) -> None:
        self.shut_all()
        if not self.desktop.alive:
            self.desktop.start()
        self.fresh()

    def rest(self) -> dict:
        self.shut_all()
        time.sleep(4)
        return {**self.desktop.use(), "processor": 0}

    def shut_all(self) -> None:
        """Every dialog and window but the main one."""
        if not self.desktop.alive:
            return
        self.small()
        for _ in range(4):
            self.hand.press("escape")
            time.sleep(0.15)
        for title in ("Settings", "Telescope - ", "Name", "Cameras"):
            self.rig.lab.close_windows(title)
        self.tall()

    def answers(self) -> None:
        """The window still does what it's told."""
        self.desktop.click("Cameras", 10)
        # With a picture on its way there it's the editor that opens, which has a way back
        if wait("The Cameras window", lambda: "Done" if self.desktop.can_press("Done") else "Back" if self.desktop.can_press("Back") else "", 10) == "Back":
            self.desktop.still_there(lambda: [button.do_action(0) for button in self.desktop._buttons("Back")[-1:]])
        self.desktop.click("Done", 10)

    # Steps

    def start_with_nothing(self) -> str:
        self.act("streaming.start_stop", mode="start")
        time.sleep(self.dice.choice([0.3, 3]))
        self.shut_all()
        self.act("streaming.start_stop", mode="stop")
        self.shut_all()
        return ""

    def look_at_sources(self) -> str:
        """Add a source, into one of its kinds and out again."""
        kind = self.dice.choice(KINDS)
        self.desktop.click("Add a source")
        self.desktop.click(f"{kind}*")
        time.sleep(self.dice.choice([0.1, 0.6, 3]))
        if self.dice.random() < 0.5 and self.desktop.can_press("Back"):
            self.desktop.click("Back")
        self.shut_all()
        return kind

    def look_at_settings(self) -> str:
        pages = [self.dice.choice(PAGES_THERE) for _ in range(self.dice.choice([1, 2, 5]))]
        for page in pages:
            self.settings(page)
            wait("Settings closing", lambda: "Search settings" not in self.desktop.texts(), 10)
        return ", ".join(pages)

    def look_at_pictures(self) -> str:
        """One picture's editor with no camera to put in it."""
        self.desktop.click("Cameras")
        time.sleep(0.3)
        its = "Change what goes to Telescope"  # what the button is called once a source was looked at
        self.desktop.open_list(its if self.desktop.can_press(its) else "Telescope", "Several cameras in one picture*")
        self.desktop.click("Several cameras in one picture*")
        time.sleep(1)
        self.shut_all()
        return self.if_on(lambda: self.act("composite.on", mode="off"))

    def any_action(self) -> str:
        """Things on a Stream Deck that was set up before there is a camera."""
        said = run(self.desktop.program, "--list-actions", env={**self.rig.lab.env, **self.desktop.env}).stdout
        there = [name for name in re.findall(r"^([a-z_]+\.[a-z_]+) ", said, re.M) if not name.startswith("window.")]
        names = self.dice.sample(there, min(5, len(there)))
        for name in names:
            try:
                self.act(name)
            except Trouble as e:
                if not str(e).removeprefix(f"--action {name}:").strip():
                    raise Trouble(f"{name} failed and doesn't say why") from None
        self.walked = True
        return ", ".join(names)

    def first_camera(self) -> str:
        """The address of a camera in the house typed in, and its picture."""
        self.desktop.click("Add a source")
        self.desktop.click("Network stream*")
        self.desktop.click("Protocol: HTTP")
        self.small()
        self.write("HTTP address", f"http://127.0.0.1:{test_cameras.PORT}/orange")
        self.desktop.click("Add")
        time.sleep(1.5)
        self.shut_all()
        self.ids["orange"] = self.saved("network_stream")["streams"][0]["id"]
        self.names["orange"], self.places[0] = "Stream from this computer", "orange"
        self.act("streaming.start_stop", mode="start")
        self.streaming = True
        return "orange"

    def if_on(self, does) -> str:
        """Most effects of a new home are off in Plugins, and say so."""
        try:
            return does()
        except Trouble as e:
            if "is turned off" not in str(e):
                raise
            return str(e).removeprefix("--action ")

    def effect(self) -> str:
        return self.if_on(super().effect)

    def hide(self) -> str:
        was = self.hidden
        said = self.if_on(super().hide)
        self.hidden = was if "turned off" in said else self.hidden
        return said

    def walk(self) -> str:
        """Presses whatever is there, on one page after the other."""
        self.walked, pressed = True, []
        for _ in range(self.dice.choice([5, 12, 25])):
            found = [(name, node) for role, name, node in self.desktop.nodes() if role in ("button", "list item", "radio button", "toggle button", "combo box") and not name.startswith(NOT_PRESSED)]
            if not found:
                break
            # What came up last is at hand: half of the presses go there
            name, node = self.dice.choice(found[-12:] if self.dice.random() < 0.5 else found)
            pressed.append(name[:40])
            self.desktop.still_there(lambda: node.do_action(0))
            time.sleep(self.dice.choice([0, 0.05, 0.5]))
            if not self.desktop.alive:
                raise Trouble(f"Telescope was gone after {' > '.join(pressed)}")
        self.shut_all()
        try:
            self.answers()
        except Trouble as e:
            raise Trouble(f"{e} after {' > '.join(pressed)}") from None
        return " > ".join(pressed)

    def open_again_new(self) -> str:
        self.desktop.quit()
        self.desktop.start()
        self.told, self.streaming = [], False
        self.tall()
        return ""

    def start_over(self) -> str:
        self.fresh()
        return "an empty home again"

    def steps(self) -> list:
        out = [(3, "start with nothing", self.start_with_nothing), (4, "sources", self.look_at_sources), (4, "settings", self.look_at_settings), (2, "look", self.look), (1, "language", self.language),
               (2, "window", self.window), (1, "tray", self.tray), (2, "opened again", self.open_again_new), (3, "any action", self.any_action), (4, "press anything", self.walk)]
        if self.walked:
            return [(12, "press anything", self.walk), (4, "any action", self.any_action), (3, "settings", self.look_at_settings), (2, "opened again", self.open_again_new), (4, "start over", self.start_over)]
        if not self.ids:
            return [*out, (3, "pictures", self.look_at_pictures), (5, "first camera", self.first_camera)]
        if self.streaming:
            out += [(5, "effect", self.effect), (3, "turn", self.turn), (3, "Blur now", self.hide), (3, "camera gone", self.camera_gone)]
        return [s for s in out if s[1] != "start with nothing"] + [(6, "stream", self.start_stop)]
