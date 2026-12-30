"""The day's changes to what Telescope is set up with: cameras added and removed, Settings, plugins, and two hands that do things at the same moment."""

import json
import shutil
import subprocess
import threading
import time
from pathlib import Path

import numpy as np

from lab import Trouble, wait
from more_cameras import BrowserCamera, Sender

EXAMPLE = Path(__file__).resolve().parents[2] / "rust" / "crates" / "plugin-host" / "example-plugins" / "black_and_white"
# How each camera of more_cameras.py comes in: (what is clicked under Add a source, its address, how it is sent, what it's called then)
KINDS = {"SRT": ("srt://10.99.0.2:9000?mode=caller", "mpegts", "SRT stream on port 9000"), "RTMP": ("rtmp://10.99.0.2:1935/live/day", "flv", "RTMP stream on port 1935")}
# Pages of Settings with what may be flipped on them while everything goes on. The rest asks for a password or restarts
PAGES = {
    "General": ["Show the next tooltip sooner", "Open Telescope when I sign in", "Corners: Round", "Corners: Default", "Density: Compact", "Density: Default", "Reset"],
    "Streaming": ["UDP on Wi-Fi", "Tell me when it stops a stream", "Overdrive", "Mirror it for apps that flip the camera"],
    "Video": ["Hardware acceleration", "Power-saving effects", "Lighter effects", "Framing by face", "Lighter effects when saving power", "Effects off a busy graphics card", "Dynamic bitrate", "Smaller stream size"],
    "Audio": ["Limiter", "Max gain: +12 dB", "Max gain: +36 dB", "Reset"],
    "Keyboard shortcuts": ["Notify when one runs"],
    "Updates & About": ["Check daily"],
}
# Plugins that can go while a stream runs, with the effects of day.py that go with them
PLUGINS = {"Colour grading": ["colour grading"], "Filters": ["filters"], "Chroma key": ["chroma key"], "Desk and document mode": ["desk"], "Name tag": ["name tag"], "Fun pack": None, "QR code reader": ["QR reader"],
           "Stats": [], "Teleprompter": [], "Photos": [], "Cinema tools": [], "Presets": []}
FUN = ("Clone party", "Light painting", "Slit-scan", "Game Boy", "1998 webcam", "VHS", "CRT", "ASCII", "Datamosh")


class Mcp:
    """An AI app that reads and changes settings, over the program's own `mcp` command."""

    def __init__(self, desktop):
        self.number, self.turn = 0, threading.Lock()
        self.app = subprocess.Popen([str(desktop.program), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env={**desktop.lab.env, **desktop.env}, text=True)
        self._ask("initialize", protocolVersion="2025-06-18", capabilities={}, clientInfo={"name": "the day", "version": "1"})
        self.app.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")

    def _ask(self, method: str, **params):
        with self.turn:
            return self._answer(method, params)

    def _answer(self, method: str, params: dict):
        self.number += 1
        self.app.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.number, "method": method, "params": params}) + "\n")
        self.app.stdin.flush()
        while line := self.app.stdout.readline():
            answer = json.loads(line)
            if answer.get("id") == self.number:
                if "error" in answer:
                    raise Trouble(f"MCP {method}: {answer['error']}")
                return answer["result"]
        raise Trouble("telescope mcp quit")

    def tool(self, name: str, **arguments) -> dict:
        result = self._ask("tools/call", name=name, arguments=arguments)
        text = result["content"][0]["text"]
        if result.get("isError"):
            raise Trouble(f"MCP {name}: {text[:200]}")
        try:
            return json.loads(text)
        except ValueError:
            return {"text": text}

    def close(self) -> None:
        self.app.kill()
        self.app.wait()


class Setup:
    """Steps of Day."""

    def open_setup(self) -> None:
        self.more, self.mcp_app = {}, None

    def close_setup(self) -> None:
        for camera in self.more.values():
            camera.close()
        if self.mcp_app:
            self.mcp_app.close()

    def config(self) -> dict:
        return json.loads((self.desktop.profile / "telescope_config.json").read_text())

    def saved(self, plugin: str) -> dict:
        return self.config()["plugin_configs"].get(plugin, {})

    # Cameras that come and go

    def cameras_away(self) -> set:
        return self.cameras.away | {source for source, camera in self.more.items() if camera.away}

    def cameras_that_leave(self) -> list:
        return [s for s in self.live() if s != "phone"]

    def go_away(self, source: str) -> None:
        if source in self.more:
            self.more[source].away = True
        else:
            self.cameras.away.add(source)

    def come_back(self, source: str) -> None:
        if source in self.more:
            self.more[source].away = False
            self.joins()
        else:
            self.cameras.away.discard(source)

    def page_stopped(self) -> bool:
        """Whether the browser camera's page is open while its stream is stopped."""
        carries = self.layout and self.main == "red"  # a layout can go out with the camera picked for Telescope
        return "red" in self.more and not self.more["red"].away and not (self.streaming and ("red" in self.live() or carries))

    def stays_stopped(self) -> None:
        """A page that connects again by itself doesn't start a camera that was stopped, and says so."""
        wait("The page of the stopped browser camera saying so", lambda: "stopped on the computer" in self.more["red"].says(), 45)
        time.sleep(2)
        if "stopped on the computer" not in (said := self.more["red"].says()):
            raise Trouble(f"the page of the stopped browser camera says '{said}'")

    def joins(self) -> None:
        """A browser camera starts streaming as soon as somebody taps Start on its page. It's stopped again when nothing is meant to stream."""
        if self.streaming or "red" not in self.more or self.more["red"].away:
            return
        wait("The browser camera starting to stream by itself", lambda: self.desktop.can_press("Stop streaming"), 15)
        self.joined_alone = time.monotonic()
        time.sleep(1)
        self.act("streaming.start_stop", mode="stop")
        time.sleep(1.5)
        # It takes over from a camera picked alone, a set of several stays
        saved, names = self.config(), {id: source for source, id in self.ids.items()}
        cameras = saved.get("cameras") or [{"source": saved.get("selected_device"), "output": 0}]
        if {"red"} == {names.get(c["source"]) for c in cameras if c["output"] == 0}:
            self.places = {c["output"]: names[c["source"]] for c in cameras if c["output"] is not None and c["source"] in names}

    def add_camera(self) -> str:
        """A source that wasn't there, added from the Cameras window for one of the virtual cameras."""
        source = self.dice.choice([s for s in ("olive", "red") if s not in self.ids])
        slot = self.dice.choice([n for n in range(4) if self.extra_there(n) and (n or not self.layout)])
        before = {s["id"] for s in self.saved("network_stream")["streams"]}
        kind = self.dice.choice(list(KINDS))

        def add() -> None:
            if source == "red":
                self.desktop.click("Browser camera*")
                return
            for button in ("Network stream*", f"Protocol: {kind}", "Add"):
                time.sleep(0.4)
                self.desktop.click(button)
        self.names[source] = "Browser camera" if source == "red" else KINDS[kind][2]
        self.ids[source] = "browser"
        try:
            said = self.other_camera(slot, source, add)
        finally:
            if source == "olive":
                new = wait("The new source in the settings", lambda: {s["id"] for s in self.saved("network_stream")["streams"]} - before, 5)
                self.ids[source] = new.pop()
        self.more[source] = Sender(source, *KINDS[kind][:2]) if source == "olive" else BrowserCamera(self.its_browser(), self.link_shown(7481), "red")
        if source == "red":
            self.more[source].away = False
            self.joins()
        self.name_it(source, "Balcony" if source == "red" else "From the van")
        return f"{said}, added as {kind if source == 'olive' else 'browser camera'}"

    def name_it(self, source: str, name: str) -> None:
        """Gives an added camera a name of its own under Sources. Until then it's called what it says it is, once it's there."""
        time.sleep(4)
        self.small()
        self.settings("Sources", close=False)
        more = [t for role, t, _ in self.desktop.nodes() if role == "button" and t.startswith("More for ")]
        known = {n for s, n in self.names.items() if s != source} | ({"Browser camera"} if source != "red" else set())  # one that waits for a browser is always there
        known |= {phone["name"] for plugin in ("connection", "lenslink") for phone in self.config()["plugin_configs"].get(plugin, {}).get("phones", [])}  # an old home's
        its = [t for t in more if t[9:] not in known and not t[9:].startswith("sdk")]
        if len(its) != 1:
            raise Trouble(f"the added {source} is one of {its}")
        self.grown("Settings", 1000, 990)
        self.desktop.click(its[0])
        self.desktop.click("Rename")
        time.sleep(0.4)
        self.hand.press("ctrl", "a")
        self.hand.type(name)
        self.hand.press("enter")
        time.sleep(0.4)
        self.rig.lab.close_windows("Settings")
        self.tall()
        self.names[source] = name

    def link_shown(self, port: int) -> str:
        """The link a card shows as a QR code."""
        self.all_cards()
        return wait("The link on the card", lambda: next((t for t in self.desktop.texts() if t.startswith("https://") and f":{port}/#" in t), None), 10)

    def remove_source(self) -> str:
        """An added camera removed for good under Sources, while it isn't used."""
        source = self.dice.choice(self.unused_sources())
        self.settings("Sources", f"More for {self.names[source]}", "Remove", "Remove")
        self.more.pop(source).close()
        gone = self.ids.pop(source)
        self.names.pop(source)
        self.changed.pop(source, None)
        self.presets.pop(source, None)
        time.sleep(1.5)
        if left := self.config()["devices"].get(gone):
            raise Trouble(f"{source} is removed, and its settings are still there: {str(left)[:200]}")
        self.shared.discard(source)
        self.drop_reader(source)
        return source

    def unused_sources(self) -> list:
        return [s for s in self.more if s not in self.live() and s not in self.places.values() and not any(s == t[0] for tiles in self.saved_layouts.values() for t in tiles)]

    # Settings

    def flip_settings(self) -> str:
        """A page's switches, each there and back while everything goes on."""
        page = self.dice.choice(list(PAGES))
        presses = [p for p in PAGES[page] for _ in range(1 if ":" in p or p == "Reset" else 2)]
        self.settings(page, *presses, close=False)
        problem = self.settled(10)
        self.rig.lab.close_windows("Settings")
        if problem:
            raise Trouble(f"{problem} after the switches of {page}")
        return page

    def new_links(self) -> str:
        """New link for the sign: the page with the old one says so."""
        self.settings("On Air", "New link")
        time.sleep(1)
        said = wait("The old page saying its link is over", lambda: "doesn't work any more" in self.sign.ask("document.getElementById('note').textContent"), 30)
        self.sign.close()
        self.sign = None
        return "the old one ended" if said else ""

    # Plugins

    def open_again(self) -> None:
        """Telescope is opened again after it was quit. A browser camera that was stopped stays stopped."""
        stopped = self.page_stopped()
        self.desktop.start()
        self.told, self.streaming, self.started = [], False, self.at
        self.tall()
        if stopped:
            self.stays_stopped()
        else:
            self.joins()

    def starts(self, streams: bool) -> None:
        if streams:
            self.act("streaming.start_stop", mode="start")
            self.streaming = True

    def restarted(self, press: str) -> None:
        """Presses what restarts Telescope, and quits the new one: it wasn't told about the lab's camera."""
        def presses() -> None:
            self.desktop.click(press)
            self.says_yes("Restart")
        self.desktop.follow_restart(presses)
        self.drop_readers()
        self.check_files()
        time.sleep(2)
        self.rig.lab.close_windows("Settings")
        self.desktop.quit()

    def says_yes(self, button: str) -> None:
        """Answers a question in Settings, when one comes up."""
        time.sleep(0.5)
        if self.desktop.can_press(button):
            self.desktop.click(button)
            time.sleep(0.5)

    def flip_plugin(self, name: str) -> None:
        self.settings("Plugins", name, close=False, height=6000)
        self.says_yes("Switch off")
        streams = self.streaming
        self.restarted("Restart now")
        self.open_again()
        self.starts(streams)

    def reset_all(self) -> str:
        """Reset all settings: what somebody made or paired stays. The day then goes on with its own settings."""
        mine = lambda c: {"sources": sorted(s["id"] for s in c["plugin_configs"]["network_stream"]["streams"]), "layouts": sorted(x["name"] for x in c["plugin_configs"]["composite"]["layouts"]),
                          "presets": {i: [p["name"] for p in d["plugin_configs"]["presets"]["presets"]] for i, d in c["devices"].items() if d.get("plugin_configs", {}).get("presets", {}).get("presets")}}
        path = self.desktop.profile / "telescope_config.json"
        time.sleep(1.5)
        before = path.read_text()
        self.settings("General", close=False, height=2400)
        self.desktop.click("Reset all settings")
        self.restarted("Reset")
        after = self.config()
        path.write_text(before)
        self.open_again()
        for what, there in mine(json.loads(before)).items():
            if (now := mine({**after, "plugin_configs": {"composite": {"layouts": []}, "network_stream": {"streams": []}, **after["plugin_configs"]}, "devices": after.get("devices", {})})[what]) != there:
                raise Trouble(f"the {what} are {now} after Reset, not {there}")
        return "kept what was made"

    def plugin_off(self) -> str:
        """A plugin switched off while it may be in use, and on again. What it did stops, and is back afterwards."""
        name = self.dice.choice([p for p in PLUGINS if p != "Presets" or not self.presets])
        gone = set(FUN if PLUGINS[name] is None else PLUGINS[name])
        before = {source: set(effects) for source, effects in self.changed.items()}
        self.flip_plugin(name)
        self.changed = {source: left for source, effects in before.items() if (left := effects - gone)}
        problem = self.settled(25)
        self.flip_plugin(name)
        self.changed = before
        if problem:
            raise Trouble(f"{problem} without {name}")
        return name

    def added_plugin(self) -> str:
        """A plugin of somebody else's put in, which makes the picture grey, and taken out."""
        streams = self.streaming
        self.desktop.quit()
        self.drop_readers()
        self.check_files()
        folder = self.desktop.profile / "plugins" / EXAMPLE.name
        shutil.copytree(EXAMPLE, folder, dirs_exist_ok=True)
        self.open_again()
        self.settings("Plugins", "Black and white 1*", close=False, height=6000)
        self.says_yes("Switch on")
        self.restarted("Restart now")
        self.open_again()
        self.starts(streams)
        looks = self.streaming and self.main and not self.layout and not self.hidden and not self.hides_crowds
        if looks:
            self.settled(25)  # the cards go to the camera that starts last
            self.show_cards(self.main)
            self.all_cards()
            for on in ("on", "off"):
                self.desktop.click("Black and white picture")
                wait(f"The picture with Black and white {on}", lambda: self.coloured() == (on == "off"), 20)
        self.settings("Plugins", "Remove Black and white*", close=False, height=6000)
        self.says_yes("Remove")
        wait("The plugin's folder being gone", lambda: not folder.exists(), 5)
        self.restarted("Restart now")
        self.open_again()
        self.starts(streams)
        return "used and taken out" if looks else "put in and taken out"

    def coloured(self) -> bool | None:
        """Whether Telescope's camera has any colour in its picture now."""
        full = self.desktop.camera.since(time.monotonic() - 0.6)
        if not full:
            return None
        _, (w, h, _, _), data = full[-1]
        chroma = np.frombuffer(data, np.uint8)[w * h:w * h * 3 // 2].astype(int)
        return bool((abs(chroma - 128) > 12).mean() > 0.02)

    # Two hands

    def shortcut(self) -> str:
        """A key pressed in the window: Mirror goes on, and off again with the next press."""
        source = self.someone()
        self.small()
        self.hand.press("f9")
        time.sleep(0.4)
        self.all_cards()
        its = self.changed.setdefault(source, set())
        its ^= {"mirror"}
        if not its:
            self.changed.pop(source)
        on = self.is_on("Mirror")
        self.tall()
        if on != ("mirror" in its):
            raise Trouble(f"Mirror is {'on' if on else 'off'} on {source} after F9")
        return f"mirror {'on' if on else 'off'} on {source}"

    def is_on(self, switch: str) -> bool:
        from gi.repository import Atspi
        node = wait(f"The {switch} switch", lambda: next((n for role, name, n in self.desktop.nodes() if role == "toggle button" and name == switch), None), 10)
        return self.desktop.still_there(lambda: node.get_state_set().contains(Atspi.StateType.PRESSED))

    def its_mcp(self) -> Mcp:
        self.mcp_app = self.mcp_app or Mcp(self.desktop)
        return self.mcp_app

    def mcp(self) -> str:
        """An AI app turns the picture over and takes that back."""
        self.its_mcp()
        source = self.someone()
        had = set(self.changed.get(source, ()))
        self.mcp_app.tool("set", changes={"transforms.flip_v": True, "transforms.zoom": 1.5})
        self.changed[source] = had | {"upside down"}
        time.sleep(1)
        problem = self.settled(5)
        back = self.mcp_app.tool("revert")
        self.changed.pop(source)
        self.changed.update({source: had} if had else {})
        if problem:
            raise Trouble(f"{problem} while MCP had turned {source}")
        return f"on {source}, {len(back.get('reverted', []))} taken back"

    def two_hands(self) -> str:
        """Somebody goes through the windows while keys on a Stream Deck do other things."""
        keys = [self.turn, self.effect_on, self.pick_layout, self.hide, self.start_stop]
        does, said, trouble = [self.dice.choice(keys) for _ in range(self.dice.choice([1, 2, 3]))], [], []

        def other() -> None:
            try:
                said.extend(f"{do.__name__} {do()}" for do in does)
            except Trouble as e:
                trouble.append(str(e))
        page = self.dice.choice(["Cameras", *PAGES])
        hand = threading.Thread(target=other)
        hand.start()
        if page == "Cameras":
            for _ in range(2):
                self.desktop.click("Cameras")
                time.sleep(0.2)
                self.desktop.click("Done")
        else:
            self.settings(page, *[p for p in PAGES[page] if ":" not in p and p != "Reset"][:2] * 2)
        hand.join()
        if trouble:
            raise Trouble(f"{trouble[0]} while {page} was open")
        return f"{page} and {', '.join(said)}"
