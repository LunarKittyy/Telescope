#!/usr/bin/env python3
"""Telescope with a pretend phone on a pretend USB port, inside a virtual machine: found on the cable, streaming, the cable pulled halfway and put back.

rig.py cable copies everything into the machine and starts this there, as the person logged in at its screen."""

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path[:0] = [str(HERE), str(REPO / "rust" / "tools")]
import fake_phone  # noqa: E402
import picture  # noqa: E402
from cable_phone import SERIAL  # noqa: E402
from desktop import Desktop  # noqa: E402
from lab import CameraFile, Lab, Trouble, run, wait  # noqa: E402
from session import Session  # noqa: E402

HOST = "127.0.0.2"
RULE = Path("/etc/udev/rules.d/70-telescope-aoa.rules")
# The rule the app's own setup installs
RULE_TEXT = 'SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", ATTR{idProduct}=="2d0[0145]", TAG+="uaccess"\n'
NEEDS = ("python3-numpy", "python3-pillow", "python3-gobject", "openssl")
# What goes into the machine, next to the desktop app
FILES = ("automation/end-to-end", "automation/smoothness/profiles.py", "automation/smoothness/linkemu.py", "rust/tools/fake_phone.py", "rust/tools/fake_phone_still.jpg", "docs/state.json", "VERSION")


class Machine(Lab):
    """The virtual machine's own desktop instead of a closed room: its screen, bus and sound are real."""

    def __init__(self, folder: Path):
        super().__init__(folder, Path("/nonexistent"))
        screen = next((p.name for p in sorted(self.runtime.glob("wayland-?"))), None)
        if not screen:
            raise Trouble("nobody is logged in at the machine's screen")
        own = {"WAYLAND_DISPLAY": screen}
        self.env.update(own)
        os.environ.update(own)

    def open(self) -> None:
        run("gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>", check=True)

    def close_windows(self) -> None:
        self.running["desktop"].terminate()


class CablePhone:
    """The phone's ports, and the cable they're on."""

    def __init__(self, lab: Lab, clip: Path):
        self.lab = lab
        self.phone, self.entry, _ = fake_phone.serve(clip, HOST, size=(720, 1280), presence=False)
        # Only the cable leads to it
        self.entry.update(ips=[], active_ip="")
        self.usb = lab.start("usb", "sudo", "-n", sys.executable, HERE / "cable_phone.py", HOST, stdin=subprocess.PIPE)
        self.log = lab.logs / "usb.log"
        wait("The pretend USB port", lambda: self.usb.poll() is not None or "ready" in self.log.read_text(), 30)
        if self.usb.poll() is not None:
            raise Trouble(f"no pretend USB port: {self.log.read_text().strip().splitlines()[-1]}")

    def tell(self, what: str) -> None:
        self.usb.stdin.write(f"{what}\n".encode())
        self.usb.stdin.flush()

    @property
    def mode(self) -> str:
        """The last thing that happened to it on the USB port."""
        return self.log.read_text().strip().splitlines()[-1].split(" ", 1)[1]


class Cable(Session):
    def __init__(self, desktop: Path, out: Path):
        self.out = out
        self.lab = Machine(out / "lab")
        self.lab.open()
        self.camera = CameraFile(self.lab.folder / "camera", HERE / "camera_file.so")
        self.phone = CablePhone(self.lab, REPO / "clip.h264")
        self.desktop = Desktop(self.lab, desktop, self.camera)

    def fresh(self) -> None:
        """The cable out, and the desktop started with a phone that was on its cable before."""
        self.phone.tell("pull")
        self.desktop.quit()
        self.desktop.env["TELESCOPE_ADB"] = "/nonexistent"
        subprocess.run(["rm", "-rf", "--", self.desktop.profile], check=True)
        self.desktop.profile.mkdir(parents=True)
        phone = self.phone.entry
        connection = {"phones": [phone], "selected_phone": phone["id"], "usb_serials": {phone["id"]: SERIAL}}
        (self.desktop.profile / "telescope_config.json").write_text(json.dumps({"version": 3, "selected_device": phone["id"], "plugin_configs": {"connection": connection}}))
        self.phone.phone.streaming = False
        self.desktop.start()

    def plug(self) -> None:
        self.phone.tell("plug")

    def pull(self) -> None:
        self.phone.tell("pull")

    def linked(self, seconds: float = 30) -> None:
        wait("The phone going into accessory mode", lambda: self.phone.mode == "in accessory mode", seconds)

    def start(self) -> None:
        self.desktop.action("streaming.start_stop", mode="start")
        self.on_desktop("Streaming over USB")
        self.picture()


def plugged_in(rig: Cable) -> None:
    """A phone is plugged in while the app runs: it's found on the cable and streams, at full speed"""
    rig.fresh()
    rig.pause(5)
    rig.not_on_desktop("Ready", 1)
    rig.plug()
    rig.linked()
    rig.on_desktop("Ready")
    rig.start()
    flow = rig.watch(10)
    rig.notes.append(f"{flow.fps:.0f} fps, longest freeze {flow.freeze:.1f} s")
    if flow.fps < 25 or flow.freeze > 1:
        raise rig.failed("the picture isn't smooth over the cable")


def pulled_halfway(rig: Cable) -> None:
    """The cable is pulled while streaming and put back 10 s later: the desktop says so and the picture comes back by itself"""
    rig.fresh()
    rig.plug()
    rig.on_desktop("Ready")
    rig.start()
    rig.pull()
    rig.on_desktop("reconnecting")
    rig.pause(10)
    rig.plug()
    began = time.monotonic()
    rig.picture(60)
    rig.notes.append(f"picture back {time.monotonic() - began:.0f} s after the cable")
    rig.on_desktop("Streaming over USB")
    rig.not_on_desktop("reconnecting")


def loose_cable(rig: Cable) -> None:
    """A loose plug, out and in again three times within seconds: the stream survives it"""
    rig.fresh()
    rig.plug()
    rig.on_desktop("Ready")
    rig.start()
    for _ in range(3):
        rig.pull()
        rig.plug()
        rig.pause(3)
    began = time.monotonic()
    rig.picture(90)
    rig.notes.append(f"picture back after {time.monotonic() - began:.0f} s")
    rig.on_desktop("Streaming over USB")


def closed(rig: Cable) -> None:
    """The app is closed with the phone plugged in: the phone goes back to its usual USB mode, for files"""
    rig.fresh()
    rig.plug()
    rig.linked()
    rig.on_desktop("Ready")
    rig.desktop.quit()
    wait("The phone leaving accessory mode", lambda: rig.phone.mode == "in its usual mode", 30)
    rig.desktop.start()


SCENARIOS = {f.__name__: f for f in (plugged_in, pulled_halfway, loose_cable, closed)}


def in_machine(ssh: str, desktop: Path, out: Path, names: list) -> int:
    """Outside: copies what's needed into the machine that ssh, a whole command, leads to. Runs it there and fetches the results."""
    far = shlex.split(ssh)
    if unknown := [n for n in names if n not in SCENARIOS]:
        raise Trouble(f"there's no cable scenario called {unknown[0]}, only {', '.join(SCENARIOS)}")
    if run(*far, "systemd-detect-virt --quiet --vm").returncode:
        raise Trouble(f"'{ssh}' doesn't lead to a virtual machine, or can't be reached")
    if missing := run(*far, f"rpm -q {' '.join(NEEDS)} | grep 'not installed' | cut -d' ' -f2").stdout.split():
        raise Trouble(f"the machine needs: sudo dnf install {' '.join(missing)}")
    with tempfile.TemporaryDirectory() as folder:
        near = Path(folder)
        picture.write_video(near / "whole.mp4", 300)
        # Only the part with the code, as big as a phone's picture, in the stream a phone sends
        done = run("ffmpeg", "-v", "error", "-i", near / "whole.mp4", "-vf", "crop=304:540:0:370,scale=720:1280", "-c:v", "libx264", "-bf", "0", "-g", "30", "-b:v", "3M",
                   "-x264-params", "aud=1:repeat-headers=1", "-f", "h264", near / "clip.h264", seconds=60)
        if done.returncode:
            raise Trouble(f"ffmpeg didn't make the phone's video: {done.stderr.strip()}")
        CameraFile.compile(near / "camera_file.so")
        shutil.copy(desktop, near / "desktop")
        (near / "desktop").chmod(0o755)  # an AppImage straight from a download isn't
        tar = subprocess.Popen(["tar", "-c", "--exclude=__pycache__", "-C", REPO, *FILES, "-C", near, "clip.h264", "desktop", "--transform=s,^camera_file.so,automation/end-to-end/&,", "camera_file.so"], stdout=subprocess.PIPE)
        subprocess.run([*far, "rm -rf telescope-rig && mkdir telescope-rig && tar -x -C telescope-rig"], stdin=tar.stdout, check=True)
    code = subprocess.run([*far, "cd telescope-rig && python3 automation/end-to-end/cable.py desktop out " + " ".join(names)], stdin=subprocess.DEVNULL).returncode
    out.mkdir(parents=True, exist_ok=True)
    back = subprocess.Popen([*far, "tar -c -C telescope-rig/out --exclude=camera --exclude=home ."], stdout=subprocess.PIPE)
    subprocess.run(["tar", "-x", "-C", out], stdin=back.stdout)
    print(f"Logs are in {out}")
    return code


def main() -> int:
    """In the machine: cable.py DESKTOP OUT [SCENARIO ...]"""
    desktop, out, names = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3:] or list(SCENARIOS)
    out.mkdir(parents=True)
    # The accessibility library and the pretend phone's server complain about every pulled cable
    os.dup2(os.open(out / "complaints.log", os.O_WRONLY | os.O_CREAT), 2)
    subprocess.run(["sudo", "-n", "tee", RULE], input=RULE_TEXT.encode(), stdout=subprocess.DEVNULL, check=True)
    subprocess.run(["sudo", "-n", "udevadm", "control", "--reload"], check=True)
    bad = 0
    rig = None
    try:
        rig = Cable(desktop, out)
        for name in names:
            began, problem, rig.notes = time.monotonic(), "", []
            folder = out / name
            folder.mkdir()
            try:
                SCENARIOS[name](rig)
            except Trouble as e:
                problem = str(e)
            except Exception as e:
                problem = f"{type(e).__name__}: {e}"
                (folder / "error.txt").write_text(traceback.format_exc())
            (folder / "desktop.txt").write_text("\n".join(rig.desktop.texts()) if rig.desktop.alive else "not running")
            if rig.desktop.log.exists():
                (folder / "desktop.log").write_text(log := rig.desktop.log.read_text(errors="replace"))
                problem = problem or next((f"the desktop panicked: {line}" for line in log.splitlines() if "CRASH panic" in line), "")
            bad += bool(problem)
            print(f"{'FAIL' if problem else 'pass':5} {name:16} {time.monotonic() - began:5.1f} s  {'; '.join(filter(None, [problem, *rig.notes]))}", flush=True)
        rig.desktop.quit()
    except (Trouble, OSError, subprocess.SubprocessError) as e:
        print(f"The run stopped: {e}")
        return 2
    finally:
        if rig:
            rig.phone.tell("quit")
            rig.phone.usb.wait(10)
            rig.lab.close()
    print(f"{len(names) - bad} passed, {bad} failed")
    return int(bad > 0)


if __name__ == "__main__":
    sys.exit(main())
