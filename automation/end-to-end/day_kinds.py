"""Days of another kind than the usual one: a long one with one app open, fast hands, bad surroundings."""

import statistics
import threading
import time
from pathlib import Path

from lab import Trouble, wait

LONG_LOOKS = 40  # steps between two looks at what a long day takes up
# How much may be added from the first fifth of a long day to its last look, and that it takes this much longer
GROWS = {"memory": (90, "MB"), "graphics memory": (110, "MB"), "files": (20, ""), "threads": (10, ""), "processor": (8, " %"), "sockets": (6, ""), "action": (120, " ms"), "window": (400, " ms"), "waiting for the processor": (1000, " %")}


class Kinds:
    """Steps of Day. kind: "" for the usual day, else long, fast or bad."""

    RESTARTS = ("restart", "plugin off", "reset all", "added plugin")

    def open_kind(self, kind: str) -> None:
        self.kind, self.looks, self.told_of_card, self.many, self.starting = kind, [], 0, False, False

    def close_kind(self) -> None:
        self.rig.lab.trick("slow", 0)
        self.rig.lab.trick("clock", 0)

    def of_its_kind(self, out: list) -> list:
        """The steps of the day, with those this kind of day adds or leaves out."""
        streams = self.streaming and bool(self.live())
        if self.kind == "long":
            return [s for s in out if s[1] not in self.RESTARTS]
        if self.kind == "fast":
            return [*out, (60, "flurry", self.flurry)]
        if self.kind == "bad":
            out += [(8, "settings folder", self.bad_folder), (6, "clock", self.clock), (6, "network", self.network), (3 if streams else 1, "start without it", self.start_without)]
            if streams:
                out += [(10, "PipeWire", self.sound_server), (10, "sleep", self.sleeps)]
            if streams and not self.stack and not self.hidden:
                out.append((12, "full disk", self.full_disk))
        return out

    # A long day

    def look_at_use(self) -> None:
        """What the app takes up at rest and how fast it answers, for growth() at the end."""
        now = self.rest()
        process = Path(f"/proc/{self.rig.lab.running['desktop'].pid}/fd")
        now["sockets"] = sum("socket:" in str(f.readlink()) for f in process.iterdir() if f.is_symlink())
        now["action"] = statistics.median(self._takes_ms(lambda: self.act("privacy_blur.mode", op="set", option="Blur the whole picture" if self.hide_how == "blur" else "Show the wait screen")) for _ in range(5))
        now["window"] = statistics.median(self._takes_ms(self.cameras_up) for _ in range(3))
        now["waiting for the processor"] = float(Path("/proc/pressure/cpu").read_text().split("avg60=")[1].split()[0])
        self.looks.append(now)
        print(f"     look {len(self.looks)}: " + ", ".join(f"{what} {value:.0f}{GROWS[what][1]}" for what, value in now.items()), flush=True)

    @staticmethod
    def _takes_ms(does) -> float:
        began = time.monotonic()
        does()
        return (time.monotonic() - began) * 1000

    def cameras_up(self) -> None:
        self.desktop.click("Cameras")
        wait("The Cameras window", lambda: self.desktop.can_press("Done"), 10, 0.02)
        self.desktop.click("Done")

    def growth(self) -> list:
        """What a long day added, from the middle of its first looks to that of the last ones."""
        steady = self.looks[1:]
        if len(steady) < 4:
            return []
        part = max(2, len(steady) // 3)
        middle = lambda looks, what: statistics.median(look[what] for look in looks)
        # How long something takes says nothing about the app once others are busier than before
        busier = middle(steady[-part:], "waiting for the processor") > middle(steady[:part], "waiting for the processor") + 10
        return [f"{what} went from {middle(steady[:part], what):.0f} to {middle(steady[-part:], what):.0f}{unit} over {len(self.looks) * LONG_LOOKS} steps"
                for what, (limit, unit) in GROWS.items() if not (busier and unit == " ms") and middle(steady[-part:], what) - middle(steady[:part], what) > limit]

    def watch_card(self) -> None:
        """Says when the app holds a lot of the graphics card's memory, with what the kernel says about it."""
        now = self.desktop.use()["graphics memory"]
        if now > 2000 and self.at - self.told_of_card > 5:
            self.told_of_card = self.at
            used = [int(p.read_text()) >> 20 for p in Path("/sys/class/drm").glob("card*/device/mem_info_vram_used")]
            print(f"     the graphics card has {now:.0f} MB for the app after step {self.at}, {used} MB for everybody", flush=True)

    # Fast hands

    def flurry(self) -> str:
        """Three hands with no pause between what they do: a Stream Deck, somebody at the window with its keys, and an AI app that asks for everything."""
        said, trouble = [], []
        self.many = True  # what goes out in between can be any of it
        deck = [self.start_stop_once, self.start_stop_once, self.pick_layout, self.pick_layout, self.no_layout, self.turn_any, self.turn_any, self.effect_any]

        def hand(does) -> None:
            try:
                does()
            except Trouble as e:
                trouble.append(str(e))

        plan = [self.dice.choice(deck) for _ in range(self.dice.randint(6, 14))]
        windows = [self.dice.choice(["Cameras", "Settings", "key"]) for _ in range(self.dice.randint(2, 5))]
        asks, pages = self.dice.randint(5, 25), [self.dice.choice(["General", "Streaming", "Video", "Audio"]) for _ in windows]

        def at_deck() -> None:
            said.extend(does() for does in plan)

        def at_window() -> None:
            for what, page in zip(windows, pages):
                if what == "key":
                    self.hand.press("f10")
                    self.hidden = not self.hidden
                    time.sleep(0.15)
                elif what == "Cameras":
                    self.desktop.click("Cameras")
                    self.desktop.click("Done")
                else:
                    self.settings(page)
                    wait("Settings closing", lambda: "Search settings" not in self.desktop.texts(), 10)

        def asking() -> None:
            app = self.its_mcp()
            for i in range(asks):
                try:
                    app.tool(("status", "stats", "get", "diagnostics", "actions")[i % 5])
                except Trouble as e:
                    if "No stream is running" not in str(e):
                        raise
        self.small()
        self.its_mcp()  # two of the hands use it
        hands = [threading.Thread(target=hand, args=(does,)) for does in (at_deck, at_window, asking)]
        for h in hands:
            h.start()
        for h in hands:
            h.join()
        self.act("privacy_blur.now", mode="on" if self.hidden else "off")  # a key pressed while a window opens can go anywhere
        self.tall()
        if not self.layout:
            self.after_layout()
        if not self.live():
            self.streaming = False
        what = f"{', '.join(said)}; window {', '.join(windows)}{' (hidden)' if self.hidden else ''}; {asks} questions"
        if trouble:
            raise Trouble(f"{'; '.join(trouble)} in {what}")
        return what

    def start_stop_once(self) -> str:
        self.streaming = not self.streaming
        said = self.act("streaming.start_stop", mode="start" if self.streaming else "stop")
        self.starting = self.streaming
        return f"{'start' if self.streaming else 'stop'} ({said})"

    def no_layout(self) -> str:
        self.act("composite.on", mode="off")
        self.layout = None
        if not self.live():
            self.streaming = False  # nothing else was out, and the next layout doesn't start by itself
        return "layout off"

    def shown_soon(self) -> bool:
        """Whether a camera can be changed: a pick during a start shows that camera once every one of them started, and a change right behind it goes to the one shown until then."""
        if self.streaming and self.live() and self.starting:
            wait("Every camera having started", lambda: not self.its_mcp().tool("status")["streaming"]["starting"], 30)
            self.starting = False
        return self.streaming and bool(self.live())

    def turn_any(self) -> str:
        return self.turn() if self.shown_soon() else self.pick_layout()

    def effect_any(self) -> str:
        return self.effect() if self.shown_soon() else self.pick_layout()

    # Bad surroundings

    def full_disk(self) -> str:
        """The drive for photos and stacks is full while a stack runs, then has room again."""
        lab, folder = self.rig.lab, self.rig.lab.home / "Pictures"
        folder.mkdir(exist_ok=True)
        room = self.dice.choice([0, 0, 10, 400])  # KB
        lab.small_drive(folder, 1200)
        try:
            (folder / "somebody's.film").write_bytes(b"\0" * (1200 - room) * 1024)
            said = self.stack_to_full()
        finally:
            lab.drive_back(folder)
        return f"{room} KB left, {said}"

    def stack_to_full(self) -> str:
        source = self.someone()
        self.all_cards()
        self.desktop.click(f"Stack: {self.dice.choice(['Live', 'Trails'])}")
        self.desktop.click("Frames from: Video")
        self.buttons_on("Stargazer")["Start"].do_action(0)
        time.sleep(0.6)
        before = set(self.desktop.texts())  # what the last run said is gone by now
        time.sleep(self.dice.choice([3, 8]))
        for button in ("Save", "Stop"):
            if node := self.buttons_on("Stargazer").get(button):
                node.do_action(0)
                time.sleep(2)
        new = [t for t in self.desktop.texts() if t not in before and any(w in t.lower() for w in ("couldn't", "can't", "full", "space", "drive", "saved"))]
        left = self.files_in("Stargazer")
        self.tall()
        for path in left:
            if path.suffix == ".part":
                raise Trouble(f"{path.name} was left behind on the full drive")
            self.opened(path)
        if not left and not new:
            raise Trouble(f"nothing was saved of {source}'s stack and nothing says why")
        return f"{len(left)} saved of {source}, it said {new[:2]}"

    def bad_folder(self) -> str:
        """The settings folder is slow, full or can't be written for a while. What was changed meanwhile is saved once it can be."""
        how, path = self.dice.choice(["slow", "slow", "full", "read-only"]), self.desktop.profile / "telescope_config.json"
        time.sleep(1.5)
        self.excused = "Failed to save" if how != "slow" else self.excused
        if how == "read-only":
            self.rig.lab.read_only(self.desktop.profile, but=self.desktop.log.parent)
        else:
            self.rig.lab.trick("slow", 1500 if how == "slow" else -1)  # the window waits for each save, and an action for 5 s at most
        problem, warned = "", False
        try:
            for _ in range(3):
                self.hide_with()
                time.sleep(self.dice.choice([0, 1, 3]))
            if self.streaming and self.live():
                self.turn()
            problem = self.settled(15)
            if how != "slow":
                until = time.monotonic() + 15
                while not (warned := any("can't be saved" in t for t in self.desktop.texts())) and time.monotonic() < until:
                    time.sleep(0.5)
        finally:
            if how == "read-only":
                self.rig.lab.writable(self.desktop.profile, self.desktop.log.parent)
            else:
                self.rig.lab.trick("slow", 0)
        if problem:
            raise Trouble(f"{problem} with a {how} settings folder")
        if how != "slow" and not warned:
            raise Trouble(f"nobody says that a {how} settings folder can't be written")
        self.hide_with()
        wait(f"The change being saved after a {how} settings folder", lambda: self.saved("privacy_blur").get("mode", "blur") == self.hide_how, 20)
        if halves := [p.name for p in path.parent.glob("*.tmp-*")]:
            raise Trouble(f"{halves} left after a {how} settings folder")
        return how

    def clock(self) -> str:
        """The computer's clock is put right, or wrong, by minutes up to a year."""
        jump = self.dice.choice([-86400 * 365, -7200, -90, 90, 7200, 86400 * 40])
        self.rig.lab.trick("clock", jump)
        return f"{jump:+} s"

    def network(self) -> str:
        """The computer leaves the network and comes back."""
        gone = self.dice.choice([1, 4, 14])
        stopped = self.page_stopped()
        self.rig.lab.computer(False)
        time.sleep(gone)
        self.rig.lab.computer(True)
        if stopped:
            self.stays_stopped()
        return f"gone for {gone} s"

    def sleeps(self) -> str:
        """The lid shut for a while: the app stands still and the network is gone."""
        for_ = self.dice.choice([3, 12, 30])
        stopped = self.page_stopped()
        self.desktop.sleep()
        time.sleep(for_)
        self.desktop.wake()
        # The accessibility service leaves an app out for a while that didn't answer it
        wait("Accessibility after sleep", self.desktop.window, 60)
        if stopped:
            self.stays_stopped()
        return f"for {for_} s"

    def sound_server(self) -> str:
        """PipeWire is restarted, as an update or somebody with a sound problem does."""
        self.excused = "the sound server let go of it"
        gone = self.dice.choice([0, 0, 3])
        self.drop_readers()
        self.rig.lab.restart_sound(gone)
        return f"gone for {gone} s" if gone else "restarted"

    def start_without(self) -> str:
        """Start is pressed while a camera isn't there, which comes a moment later."""
        self.act("streaming.start_stop", mode="stop")
        self.streaming = False
        time.sleep(1)
        source = self.dice.choice([s for s in self.live() if s != "phone"] or ["orange"])
        self.go_away(source)
        time.sleep(0.5)
        self.act("streaming.start_stop", mode="start")
        time.sleep(self.dice.choice([1, 6, 12]))
        self.streaming = bool(self.live())
        others = [s for s in self.live() if s != source]
        pictures = self.streaming and len(self.desktop.camera.since(time.monotonic() - 2))
        self.come_back(source)
        return f"{source}, {pictures} pictures in 2 s with {', '.join(others) or 'nobody'} there"
