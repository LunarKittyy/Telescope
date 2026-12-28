"""Both apps together: the words the scenarios are written in, and running them."""

import importlib.util
import json
import re
import shutil
import subprocess
import threading
import time
import traceback
from pathlib import Path

import numpy as np

import picture
from desktop import Desktop
from lab import CameraDevice, CameraFile, Lab, Trouble, wait
from phone import TONE, Phone

HERE = Path(__file__).resolve().parent
BACK, FRONT = "~13mm", "Auto F/~26mm"  # what the emulator's cameras are called on the desktop. Only the back one plays the video


def scenarios() -> dict:
    return {p.stem: p.read_text().split('"""')[1].strip() for p in sorted((HERE / "scenarios").glob("*.py"))}


def load(name: str):
    path = HERE / "scenarios" / f"{name}.py"
    if not path.exists():
        raise Trouble(f"there's no scenario called {name}, see rig.py list")
    spec = importlib.util.spec_from_file_location(name, path)
    scenario = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(scenario)
    return scenario


def memory_waits() -> float:
    """How many seconds the rig has waited for memory, 0 where Linux doesn't count that."""
    group = Path("/sys/fs/cgroup") / Path("/proc/self/cgroup").read_text().split("::")[-1].strip().lstrip("/") / "memory.pressure"
    return int(group.read_text().split("total=")[1].split()[0]) / 1e6 if group.exists() else 0


class Session:
    def __init__(self, args, out: Path):
        self.args, self.out = args, out
        out.mkdir(parents=True, exist_ok=True)
        self.notes = []

    def open(self) -> None:
        for name in self.args.scenarios:
            load(name)
        phone = [] if self.args.no_phone else [("phone app", self.args.apk), ("emulator", self.args.sdk / "emulator" / "emulator"), ("Android image", self.args.sdk / self.args.image)]
        for what, path in [("desktop app", self.args.desktop), *phone]:
            if not path.exists():
                raise Trouble(f"there's no {what} at {path}, see README.md")
        work = self.out / "lab"
        # What an earlier run into the same folder left
        shutil.rmtree(work, ignore_errors=True)
        work.mkdir()
        self.lab = Lab(work, self.args.sdk)
        video = threading.Thread(target=picture.write_video, args=(work / "camera.mp4",))
        video.start()
        self.lab.open()
        self.camera = CameraDevice(self.args.camera) if self.args.camera else CameraFile(Path("/dev/video11"), work / "camera_file.so")
        self.phone = Phone(self.lab, self.args.apk.resolve(), work / "camera.mp4", self.args.image, self.args.memory, self.args.gpu)
        self.desktop = Desktop(self.lab, self.args.desktop.resolve(), self.camera)
        video.join()
        if not self.args.no_phone:
            self.phone.boot()

    def close(self) -> None:
        if hasattr(self, "lab"):
            self.lab.close()
            # The emulator's disk is over a gigabyte and nobody reads it afterwards
            shutil.rmtree(self.out / "lab" / "avd", ignore_errors=True)

    # What a scenario does

    def show_phone(self, what: str | None, across: int = 700) -> None:
        """Holds the phone in front of what has this name on the computer's screen, from the next time its camera opens. None: the usual video again."""
        video = self.out / "lab" / "camera.mp4"
        if what is None:
            picture.write_video(video)
            return
        shot = self.out / "lab" / "screen.png"
        self.lab.screenshot(shot)
        picture.write_still(video, shot, self.desktop.place(what), across)

    def pair(self, cable: bool = True) -> None:
        """Two freshly installed apps, paired. Without the cable the desktop has no adb and the six digits do it."""
        self.phone.fresh()
        self.desktop.fresh(cable)
        if not cable:
            self.pair_by_code()
        self.on_desktop("Ready")
        self.on_phone("1 computer paired")

    def pair_by_code(self) -> None:
        for step in ("Add a source", "Android", "Telescope app"):
            self.desktop.click(step)
        self.pair_from_found(self.desktop.click, first=True)

    def pair_from_found(self, click, first: bool = False) -> None:
        """Presses Add on the phone found on the network and confirms the code on both."""
        click("Add sdk*")
        digits = re.compile(r"\d{3} \d{3}")
        code = wait("A code on the desktop", lambda: next((t for t in self.desktop.texts() if digits.fullmatch(t)), None))
        self.on_phone(code)
        self.phone.tap("Accept")
        self.desktop.click("Codes match")
        if not first:
            self.desktop.click("Done", 20)

    def remove_phone(self) -> None:
        """Removes the phone on the desktop, under Sources."""
        self.desktop.click("Sources")
        for step in ("More for sdk*", "Remove", "Remove"):
            self.desktop.click(step)
            self.pause(1)
        self.on_desktop("No source yet")

    def start(self) -> None:
        """Streams from the camera that plays the video."""
        self.desktop.action("streaming.start_stop", mode="start")
        self.on_desktop("Streaming over")
        self.lens(BACK)
        self.picture()

    def stop(self) -> None:
        self.desktop.action("streaming.start_stop", mode="stop")

    def lens(self, name: str) -> None:
        wait("The lenses on the desktop", lambda: self.desktop.find("Lens: " + BACK))
        self.desktop.action("camera.lens", op="set", option=name)

    # What it checks

    failed = Trouble
    wait = staticmethod(wait)
    now = staticmethod(time.monotonic)

    def pause(self, seconds: float) -> None:
        """Gives something that must not happen the time to."""
        time.sleep(seconds)

    def on_desktop(self, text: str, seconds: float = 30) -> None:
        wait(f"'{text}' on the desktop", lambda: self.desktop.find(text), seconds)

    def on_phone(self, text: str, seconds: float = 30) -> None:
        wait(f"'{text}' on the phone", lambda: self.phone.find(text), seconds)

    def not_on_desktop(self, text: str, seconds: float = 30) -> None:
        wait(f"'{text}' leaving the desktop", lambda: not self.desktop.find(text), seconds)

    def not_on_phone(self, text: str, seconds: float = 30) -> None:
        wait(f"'{text}' leaving the phone", lambda: not self.phone.find(text), seconds)

    def seen(self, seconds: float = 1) -> list:
        """The codes the virtual camera got in the last seconds, None for a picture without one."""
        return [picture.find(picture.i420_to_rgb(data, w, h)) for _, (w, h, _, _), data in self.camera.since(time.monotonic() - seconds)]

    def picture(self, seconds: float = 30) -> picture.Seen:
        """The phone's camera comes out of the virtual camera and moves. Gives the newest code."""
        def moving():
            codes = [s for s in self.seen(1) if s and s.number is not None]
            return len({s.number for s in codes}) >= 10 and codes[-1]
        return wait("The phone's moving picture in the virtual camera", moving, seconds)

    def watch(self, seconds: float, usual: picture.Flow | None = None) -> picture.Flow:
        """How smoothly the phone's pictures come out for the next seconds, and how much later than in usual."""
        shown, last = [], time.monotonic()
        until = last + seconds
        while time.monotonic() < until:
            time.sleep(0.3)
            for at, (w, h, _, _), data in self.camera.since(last):
                if at > last and (number := picture.number(data, w, h)) is not None:
                    shown.append((at, int(number)))
                last = at
        if len(shown) < 2:
            raise Trouble(f"no moving picture for {seconds:g} s")
        return picture.flow(shown, usual, last)

    def drops(self) -> int:
        """How often the desktop lost the stream since it started."""
        return self.desktop.log.read_text(errors="replace").count("Status: Stream dropped")

    def bad_wifi(self, profile: str, fps: float, freeze: float, late: float) -> None:
        """Half a minute on one of ../smoothness/profiles.py's networks. The stream holds, stays within these limits and is back to normal soon after."""
        usual, drops, starts = self.watch(6), self.drops(), self.phone.camera_starts()
        self.lab.wifi(profile)
        bad = self.watch(30, usual)
        self.lab.wifi("good")
        self.notes.append(str(bad))
        if self.drops() > drops:
            raise Trouble(f"the stream dropped on {profile}")
        if bad.fps < fps or bad.freeze > freeze or bad.late > late:
            raise Trouble(f"too bad on {profile}, where at least {fps:g} fps, a freeze of {freeze:g} s and {late:g} s of delay are fine")
        def normal():
            now = self.watch(2, usual)
            # The delay can't be told any more once the video started over
            return now.fps > 24 and now.freeze < 0.5 and (now.late < 0.3 or self.phone.camera_starts() > starts)
        # The bitrate goes up a careful step at a time, and the frames come back once they fit in it
        wait("The usual picture coming back on a good network", normal, 45)

    def settle(self) -> None:
        """Lets a change that eases in finish, and the frames from before it leave."""
        time.sleep(2.5)

    def no_picture(self, seconds: float = 30) -> None:
        wait("The phone's picture leaving the virtual camera", lambda: not any(self.seen(1)), seconds)

    def close_to(self, what: str, got: float, want: float, off: float) -> None:
        if abs(got - want) > off:
            raise Trouble(f"{what} is {got:.3g}, not about {want:.3g}")

    def hears(self) -> None:
        """The tone in the phone's microphone comes out of the virtual one."""
        wait("The phone's microphone starting", self.phone.recording)
        wait(f"A {TONE} Hz tone in the virtual microphone", lambda: abs(self.pitch() - TONE) < 15)

    def pitch(self) -> float:
        """The loudest frequency in the virtual microphone, 0 when it's silent."""
        recorder = subprocess.Popen(["parec", "--latency-msec=40", "--device=telescope_dev_mic", "--rate=48000", "--channels=1", "--format=s16le"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        timer = threading.Timer(3, recorder.kill)
        timer.start()
        data = recorder.stdout.read(48000)
        timer.cancel()
        recorder.kill()
        recorder.wait()
        sound = np.frombuffer(data[:len(data) // 2 * 2], np.int16).astype(float)
        if len(sound) < 12000 or sound.std() < 50:
            return 0
        return float(np.abs(np.fft.rfft(sound * np.hanning(len(sound)))).argmax() * 48000 / len(sound))

    # Running them

    def run(self, names: list, times: int) -> int:
        results = []
        width = max(map(len, names))
        for turn in range(times):
            for name in names:
                began, stood_still = time.monotonic(), memory_waits()
                scenario = load(name)
                self.notes = []
                problem = self.one(scenario, self.out / f"{name}-{turn + 1}")
                if (waits := (memory_waits() - stood_still) / (time.monotonic() - began)) > 0.02:
                    self.notes.append(f"waiting for memory {waits:.0%} of the time, which looks like a bad network")
                verdict = "FAIL" if problem else "pass"
                # A bug that's reported already, told apart by what goes wrong
                if known := getattr(scenario, "KNOWN", None):
                    if not problem:
                        verdict, problem = "FAIL", f"it works now, so take KNOWN out of {name}.py"
                    elif problem == known:
                        verdict = "known"
                results.append({"scenario": name, "turn": turn + 1, "verdict": verdict, "seconds": round(time.monotonic() - began, 1), "problem": problem, "notes": self.notes})
                print(f"{verdict:5} {name:{width}}  {results[-1]['seconds']:5.1f} s  {'; '.join(filter(None, [problem, *self.notes]))}", flush=True)
                (self.out / "results.json").write_text(json.dumps(results, indent=1))
                if not self.args.no_phone and self.lab.running["emulator"].poll() is not None:
                    raise Trouble(f"the emulator quit during {name}")
        count = {v: sum(r["verdict"] == v for r in results) for v in ("pass", "known", "FAIL")}
        print(f"{count['pass']} passed, {count['known']} known, {count['FAIL']} failed. Screenshots and logs are in {self.out}")
        return int(count["FAIL"] > 0)

    def one(self, scenario, folder: Path) -> str:
        """Runs a scenario and gives what went wrong in one line, or nothing."""
        folder.mkdir(exist_ok=True)
        problems = []
        try:
            scenario.run(self)
        except Trouble as e:
            problems.append(str(e))
        except Exception as e:
            problems.append(f"{type(e).__name__}: {e}")
            (folder / "error.txt").write_text(traceback.format_exc())
        return "; ".join(problems + self.finish(folder)).replace("\n", " ")

    def finish(self, folder: Path) -> list:
        """Saves what both sides show and said, ends both apps and gives what was wrong with either."""
        problems = []
        for step in (self._evidence, self._clean_up):
            try:
                problems += step(folder)
            except Exception as e:
                problems.append(f"{type(e).__name__} after the scenario: {e}")
        return problems

    def _evidence(self, folder: Path) -> list:
        self.lab.screenshot(folder / "desktop.png")
        if frames := self.camera.since(0):
            from PIL import Image
            _, (w, h, _, _), data = frames[-1]
            Image.fromarray(picture.i420_to_rgb(data, w, h)).save(folder / "virtual-camera.png")
        if self.args.no_phone:
            return []
        self.phone.screenshot(folder / "phone.png")
        self.phone.save_log(folder / "phone.log")
        return [f"the phone app crashed: {line}" for line in self.phone.crashes()[:1]]

    def _clean_up(self, folder: Path) -> list:
        """Leaves nothing for the next scenario, and says what the apps themselves left."""
        self.lab.link(True)
        self.lab.wifi("good")
        self.desktop.wake()
        problems = [] if self.desktop.alive else ["the desktop app had quit"]
        self.desktop.quit()
        if self.desktop.log.exists():
            log = self.desktop.log.read_text(errors="replace")
            (folder / "desktop.log").write_text(log)
            problems += [f"the desktop panicked: {line}" for line in log.splitlines() if "CRASH panic" in line][:1]
        if self.args.no_phone:
            return problems
        if left := self.phone.forwards():
            problems.append(f"{len(left)} adb forwards left after the desktop quit: {left[0]}")
        self.phone.kill()
        return problems
