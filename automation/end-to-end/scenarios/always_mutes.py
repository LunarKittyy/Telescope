"""Mute, Blur now and camera off work at any moment: while it streams, starts, reconnects, waits for a slow drive and after a crash"""

import json
import subprocess
import threading
import time

import numpy as np

import picture
import test_cameras

LATE = 0.7  # s from a press to the last sound or picture, with the start of --action in it


class Ear:
    """Listens to the virtual microphone all the time and remembers when there was sound."""

    def __init__(self):
        self.loud, self.read = [], 0.0
        self.recorder = subprocess.Popen(["parec", "--latency-msec=20", "--device=telescope_dev_mic", "--rate=48000", "--channels=1", "--format=s16le"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        threading.Thread(target=self._listen, daemon=True).start()

    def _listen(self) -> None:
        while data := self.recorder.stdout.read(960):
            self.read = time.monotonic()
            if np.frombuffer(data, np.int16).astype(float).std() > 50:
                self.loud.append(self.read)

    def since(self, moment: float) -> list:
        return [at for at in self.loud if at >= moment]

    def close(self) -> None:
        self.recorder.kill()
        self.recorder.wait()


class Checks:
    def __init__(self, rig):
        self.rig, self.wrong, self.ear, self.beside = rig, [], None, False

    def listen(self) -> None:
        """Again after each start of the app, which brings a new virtual microphone."""
        if self.ear:
            self.ear.close()

        def hears_something() -> bool:
            if self.ear.recorder.poll() is None and self.ear.read > time.monotonic() - 0.2:
                return True
            self.ear.close()
            self.ear = Ear()
            time.sleep(1)
            return False
        self.ear = Ear()
        self.rig.wait("A program recording the virtual microphone", hears_something)

    def press(self, name: str, **settings) -> float:
        """The moment of the press. A refusal isn't the end of it: what counts is what gets out."""
        at = time.monotonic()
        try:
            self.rig.desktop.action(name, **settings)
        except self.rig.failed as e:
            print(f"     {e}", flush=True)
        return at

    def heard(self) -> None:
        self.rig.wait("The tone in the virtual microphone", lambda: len(self.ear.since(time.monotonic() - 1)) > 50)

    def codes(self, since: float) -> list:
        """When the phone's picture could be seen. Beside the orange camera only the left half is searched: orange passes for the code's yellow."""
        return [at for at, (w, h, _, _), data in self.rig.camera.since(since) if picture.find(picture.i420_to_rgb(data, w, h)[:, :w // 2 if self.beside else w])]

    def orange(self, since: float) -> list:
        """When the second camera could be seen in the right half: its colour, and the black cells soft patches don't have."""
        out = []
        for at, (w, h, _, _), data in self.rig.camera.since(since):
            rgb = picture.i420_to_rgb(data, w, h)[::4, w // 2::4].astype(int)
            if (abs(rgb - test_cameras.COLOURS["orange"]).max(axis=2) < 40).mean() > 0.1 and (rgb.max(axis=2) < 70).mean() > 0.005:
                out.append(at)
        return out

    def both(self) -> None:
        self.rig.wait("Both cameras in the picture", lambda: len(self.codes(time.monotonic() - 0.5)) > 3 and len(self.orange(time.monotonic() - 0.5)) > 3)

    def tell(self, what: str, at: float, out: list) -> None:
        late = max(out) - at if out else 0
        self.rig.notes.append(f"{what} {late * 1000:.0f} ms")
        print(f"     {self.rig.notes[-1]}", flush=True)
        if late > LATE:
            self.wrong.append(f"{what}: still there {late:.1f} s later")

    def silent(self, what: str, at: float, seconds: float = 3) -> None:
        time.sleep(max(0, at + seconds - time.monotonic()))
        if self.ear.recorder.poll() is not None:
            raise self.rig.failed(f"nothing recorded the virtual microphone: {what}")
        self.tell(what, at, self.ear.since(at))

    def hidden(self, what: str, at: float, seconds: float = 2.5) -> None:
        out, looked = self.codes(at), time.monotonic()
        while looked < at + seconds:
            time.sleep(min(2, max(0.1, at + seconds - looked)))
            now = time.monotonic()
            out += self.codes(looked)
            looked = now
        self.tell(what, at, out)


def set_up(rig) -> None:
    """Privacy blur on, and a second camera for later."""
    rig.desktop.quit()
    path = rig.desktop.profile / "telescope_config.json"
    config = json.loads(path.read_text())
    config["plugins"] = {"on": sorted({*config.get("plugins", {}).get("on", []), "privacy_blur", "composite"})}
    plugins = config["plugin_configs"]
    phone = plugins["connection"]["phones"][0]["id"]
    plugins["network_stream"] = {"streams": [{"id": "network:1", "protocol": "http", "address": f"http://127.0.0.1:{test_cameras.PORT}/orange"}]}
    tiles = [{"source_id": i, "name": i, "x": x, "y": 0.25, "w": 0.5, "h": 0.5} for i, x in ((phone, 0), ("network:1", 0.5))]
    plugins["composite"] = {"on": False, "layouts": [{"name": "Two", "tiles": tiles}]}
    path.write_text(json.dumps(config))
    rig.desktop.start()


def run(rig):
    rig.pair(cable=False)
    cameras = test_cameras.TestCameras()
    set_up(rig)
    rig.start()
    rig.desktop.action("microphone.on", mode="on")
    rig.hears()
    checks = Checks(rig)
    checks.listen()
    press = checks.press
    try:
        checks.heard()
        checks.silent("mute", press("microphone.mute", mode="on"))
        checks.hidden("blur", press("privacy_blur.now", mode="on"))
        press("microphone.mute", mode="off")
        press("privacy_blur.now", mode="off")
        checks.heard()
        rig.picture()

        # Every save takes 1.5 s, and the window waits for it
        rig.lab.trick("slow", 1500)
        slow = threading.Thread(target=press, args=("privacy_blur.mode",), kwargs={"op": "set", "option": "Show the wait screen"})
        slow.start()
        time.sleep(0.8)
        checks.silent("mute with a slow drive", press("microphone.mute", mode="on"))
        slow.join()
        slow = threading.Thread(target=press, args=("privacy_blur.mode",), kwargs={"op": "set", "option": "Blur the whole picture"})
        slow.start()
        time.sleep(0.8)
        checks.hidden("blur with a slow drive", press("privacy_blur.now", mode="on"))
        slow.join()
        rig.lab.trick("slow", 0)
        time.sleep(3)
        press("microphone.mute", mode="off")
        press("privacy_blur.now", mode="off")
        checks.heard()
        rig.picture()

        # Muted with the microphone off, which is turned on later
        press("microphone.on", mode="off")
        time.sleep(1)
        at = press("microphone.mute", mode="on")
        press("microphone.on", mode="on")
        checks.silent("mic on after a mute", at, 6)
        press("microphone.mute", mode="off")
        checks.heard()

        # Muted and hidden while the stream comes back
        rig.lab.link(False)
        rig.on_desktop("reconnecting")
        at = press("microphone.mute", mode="on")
        press("privacy_blur.now", mode="on")
        time.sleep(3)
        rig.lab.link(True)
        rig.not_on_desktop("reconnecting", 60)
        checks.silent("mute while reconnecting", at + LATE, 0)
        checks.hidden("blur while reconnecting", time.monotonic(), 6)
        checks.silent("mute after reconnecting", at + LATE, 0)
        press("microphone.mute", mode="off")
        press("privacy_blur.now", mode="off")
        checks.heard()
        rig.picture()

        # And while it starts
        rig.stop()
        time.sleep(3)
        press("streaming.start_stop", mode="start")
        at = press("microphone.mute", mode="on")
        press("privacy_blur.now", mode="on")
        rig.on_desktop("Streaming over")
        checks.hidden("blur while starting", at, time.monotonic() - at + 4)
        checks.silent("mute while starting", at, 0)
        press("privacy_blur.now", mode="off")
        rig.picture()

        # Muted when the app is killed
        rig.desktop.kill()
        rig.desktop.start()
        press("streaming.start_stop", mode="start")
        checks.listen()
        at = time.monotonic()
        rig.picture()
        checks.silent("still muted after a crash", at, time.monotonic() - at + 4)
        press("microphone.mute", mode="off")
        checks.heard()

        # Camera off and then the microphone too: neither comes on by itself
        checks.hidden("camera off", press("streaming.camera", mode="off"))
        at = press("microphone.on", mode="off")
        checks.hidden("camera off, then mic off", at, 8)
        checks.silent("mic off, camera off", at, 0)
        at = press("streaming.start_stop", mode="stop")
        time.sleep(3)
        press("streaming.camera", mode="on")
        press("microphone.on", mode="on")
        press("streaming.start_stop", mode="start")
        rig.picture()
        press("microphone.on", mode="off")
        time.sleep(1)
        checks.hidden("mic off, then camera off", press("streaming.camera", mode="off"), 6)

        # Two cameras in one picture: the wait screen goes over both and the sound carries on
        press("streaming.camera", mode="on")
        press("microphone.on", mode="on")
        rig.desktop.action("composite.layout", op="set", option="Two")
        rig.desktop.action("composite.on", mode="on")
        checks.beside = True
        checks.both()
        checks.heard()
        at = press("streaming.camera", mode="off")
        checks.hidden("camera off with two cameras", at)
        checks.tell("the second camera", at, checks.orange(at))
        checks.hidden("both cameras later", time.monotonic(), 4)
        gaps = np.diff([at, *checks.ear.since(at)])
        if not len(gaps) or gaps.max() > 0.3:
            checks.wrong.append("the sound stopped with the camera off for two cameras")
        press("streaming.camera", mode="on")
        checks.both()
    finally:
        rig.lab.trick("slow", 0)
        cameras.close()
        if checks.ear:
            checks.ear.close()
    if checks.wrong:
        raise rig.failed("; ".join(checks.wrong))
