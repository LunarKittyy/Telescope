#!/usr/bin/env python3
"""Go through the Linux parts of the release checklist on a throwaway desktop VM and print pass or fail for each.

Usage: linux_pass.py downloads/n5623 --previous downloads/n5436 --vm fedora [--vm ubuntu]
                     [--only NAME ...] [--keep] [--out FOLDER] [--list]

The folders are what fetch_nightly.sh downloads. Each VM is put back to its `clean` snapshot (see linux/machine.py), one at a
time. The phone is rust/tools/fake_phone.py inside the VM, which leaves pairing by QR code and a real network uncovered.
Needs ffmpeg on this computer.
"""

import argparse
import json
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path[:0] = [str(HERE / "linux"), str(REPO / "rust" / "tools")]

from fake_phone import make_clip  # noqa: E402
from machine import Linvm  # noqa: E402

APP = "~/Applications/Telescope-x86_64.AppImage"
CAMERA = "/dev/video11"
TOKEN = "linux-pass-token"
SESSION = "export XDG_RUNTIME_DIR=/run/user/$(id -u) DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$(id -u)/bus; "
BOOT_FILES = "/etc/modprobe.d/*telescope* /etc/modules-load.d/*telescope* /etc/dracut.conf.d/*telescope* /etc/udev/rules.d/*telescope*"

CHECKS = {"clean": [], "update": []}


class Fail(Exception):
    pass


class Skip(Exception):
    pass


def check(phase, minutes):
    def add(fn):
        CHECKS[phase].append((fn.__name__, minutes, fn))
        return fn
    return add


def need(cond, msg):
    if not cond:
        raise Fail(msg)


# ── Helpers ───────────────────────────────────────────────────────────────────

class Pass:
    def __init__(self, machine, build: Path, previous, work: Path):
        self.m, self.build, self.previous, self.work = machine, build, previous, work
        # A dev build (a pull request's package) keeps its settings and menu entry apart from a release's
        self.dev = json.loads((build / "manifest.json").read_text()).get("channel") == "dev"
        self.config_dir = ".config/telescope-rs" if self.dev else ".config/telescope"
        self.config = f"~/{self.config_dir}/telescope_config.json"
        self.menu = f"~/.local/share/applications/{'telescope-dev' if self.dev else 'telescope'}.desktop"
        self.before, self.updated, self.camera_set_up = set(), False, False

    def ui(self, *args, timeout=15, app="telescope") -> str:
        words = " ".join("'" + a.replace("'", "'\\''") + "'" for a in args)
        return self.m.run(f"{SESSION}python3 ~/pass/ui.py {words} --timeout {timeout} --app '{app}'", timeout=timeout + 45)

    def has(self, *names, timeout=2, app="telescope") -> bool:
        try:
            self.ui("wait", *names, timeout=timeout, app=app)
            return True
        except RuntimeError:
            return False

    def wait(self, what: str, command: str, seconds=30):
        """Until the shell command succeeds in the machine."""
        end = time.monotonic() + seconds
        while True:
            try:
                return self.m.run(command, timeout=30)
            except (RuntimeError, subprocess.TimeoutExpired):
                if time.monotonic() >= end:
                    raise Fail(f"{what} (waited {seconds}s)")
                time.sleep(1)

    def settle(self):
        """The desktop is up and out of GNOME's overview."""
        self.wait("the desktop didn't come up", "pgrep -x gnome-shell >/dev/null", 120)
        time.sleep(6)
        self.m.key("esc")
        time.sleep(1)
        self.m.run("gsettings set org.gnome.desktop.interface toolkit-accessibility true", check=False)

    def put_text(self, text: str, remote: str):
        local = self.work / Path(remote).name
        local.write_text(text)
        self.m.put(local, remote)

    def prepare(self):
        """The test's own files, under ~/pass in the machine."""
        clip = self.work / "clip.h264"
        if not clip.exists():
            make_clip(clip)
        self.m.run("mkdir -p ~/pass/rust/tools ~/pass/docs ~/pass/build ~/pass/obs")
        self.m.put(HERE / "linux" / "ui.py", "pass/ui.py")
        self.m.put(HERE / "linux" / "camera.py", "pass/camera.py")
        # The stand-in phone reads these next to itself and two folders up
        for name in ("rust/tools/fake_phone.py", "rust/tools/fake_phone_still.jpg", "docs/state.json", "VERSION"):
            self.m.put(REPO / name, f"pass/{name}")
        self.m.put(clip, "pass/clip.h264")

    def desktop(self, command: str):
        # The shell outlives the program, or the app's restart after an update would be ended along with the old copy
        self.m.desktop(f"{command}; sleep 86400")

    def start_app(self, path=APP):
        self.quit_app()
        self.desktop(f"{path} > ~/pass/telescope.log 2>&1")
        self.wait_window()

    def wait_window(self):
        if not self.has("Start streaming", "Stop streaming", timeout=60):
            log = self.m.run("tail -n 1 ~/pass/telescope.log", check=False)
            raise Fail(f"no window after 60s. Last log line: {log or 'none'}")

    def quit_app(self):
        self.m.run("pkill -x telescope-rs; for i in $(seq 50); do pgrep -x telescope-rs >/dev/null || break; sleep .2; done; true")

    def start_phone(self):
        self.m.run("pkill -f '[f]ake_phone.py'; rm -f ~/pass/phone.log; true")
        self.desktop(f"python3 ~/pass/rust/tools/fake_phone.py ~/pass/clip.h264 --token {TOKEN} > ~/pass/phone.log 2>&1")
        self.wait("the stand-in phone didn't start", "grep -q 'frames at' ~/pass/phone.log", 30)

    def add_phone(self):
        """Put the stand-in phone in the settings as if it had been paired. The app must be closed."""
        entry = json.loads(self.m.run("head -n 1 ~/pass/phone.log"))
        self.edit_config("connection", phones=[entry], selected_phone=entry["id"])

    def edit_config(self, plugin: str, **values):
        """Change a plugin's saved settings. The app must be closed."""
        text = self.m.run(f"cat {self.config} 2>/dev/null || true")
        # A start that changed nothing leaves no file
        config = json.loads(text or '{"version": 3, "plugin_configs": {}}')
        config["plugin_configs"].setdefault(plugin, {}).update(values)
        self.put_text(json.dumps(config, indent=2), f"{self.config_dir}/telescope_config.json")

    def password(self, seconds=20):
        try:
            self.ui("password", timeout=seconds, app="")
        except RuntimeError:
            banner = "Virtual camera is set up differently"
            raise Fail(f"no password prompt after {seconds}s" + (f", the app says '{banner}'" if self.has(banner) else ""))
        time.sleep(1)
        self.m.type_password()

    def stream(self, first_time: bool):
        """Press Start streaming, answer what comes up and wait for frames on the virtual camera."""
        self.ui("click", "Start streaming", timeout=30)
        if first_time:
            # Telescope's own question first, then the system's password prompt
            if self.has("OK", timeout=15):
                self.ui("click", "OK")
            self.password()
        self.frames()

    def frames(self, seconds=45):
        self.wait("no frames on the virtual camera", f"timeout 10 v4l2-ctl -d {CAMERA} --stream-mmap --stream-count=15", seconds)

    def cameras(self) -> str:
        return " ".join(self.m.run("v4l2-ctl --list-devices 2>/dev/null || true").split()) or "none"

    def inventory(self) -> set:
        """Every file in the places an app or its set-up writes to, without the test's own and other programs' files."""
        skip = " -o ".join(f"-path \"$HOME/{p}\"" for p in
                           ("pass", "snap", ".mozilla", ".config/mozilla", ".cache/mozilla", ".config/obs-studio", ".cache/obs-studio"))
        listed = self.m.run(f"sudo find /etc /usr /opt /var/lib /root \"$HOME\" /tmp \\( {skip} \\) -prune -o -print 2>/dev/null || true",
                            timeout=180)
        return set(listed.splitlines())


def shows_a_picture(video: Path) -> bool:
    """Whether a frame a few seconds into the recording has more than one flat colour (the test pattern does)."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-ss", "4", "-i", str(video), "-frames:v", "1", "-vf", "scale=64:36",
                          "-f", "rawvideo", "-pix_fmt", "gray", "-"], capture_output=True, timeout=60).stdout
    if not raw:
        return False
    mean = sum(raw) / len(raw)
    return (sum((x - mean) ** 2 for x in raw) / len(raw)) ** 0.5 > 20


# ── Clean install ─────────────────────────────────────────────────────────────

@check("clean", 4)
def command_install(t: Pass):
    """The README's one command, pointed at this build instead of the latest release."""
    t.m.put(t.build / "Telescope-x86_64.AppImage", "pass/build/Telescope-x86_64.AppImage")
    script = (REPO / "tools" / "install.sh").read_text()
    local = script.replace('url="https://', 'url="file://$HOME/pass/build/Telescope-x86_64.AppImage" # https://', 1)
    need(local != script, "tools/install.sh no longer sets its download in a url= line")
    t.put_text(local, "pass/install.sh")
    t.before = t.inventory()
    home = t.m.run("echo $HOME")
    stale = sorted(p for p in t.before if "/telescope" in p.lower() and p.startswith((home + "/", "/etc/")))
    need(not stale, f"the clean snapshot already has Telescope on it: {', '.join(stale[:3])}")
    t.desktop("bash ~/pass/install.sh --install > ~/pass/install.log 2>&1")
    t.wait("the command didn't finish with a running app", "grep -q 'Launching' ~/pass/install.log && pgrep -x telescope-rs >/dev/null", 60)


@check("clean", 3)
def first_start(t: Pass):
    t.wait_window()
    need(t.has("Get set up", timeout=20), "no Get set up checklist")
    t.wait("no menu entry was written", f"test -f {t.menu}", 20)
    need(APP.split("/")[-1] in t.m.run(f"cat {t.menu}"), "the menu entry doesn't start the installed AppImage")
    log = t.m.run("cat ~/pass/install.log ~/pass/telescope.log 2>/dev/null || true")
    need("panicked" not in log and "didn't start" not in log, "the app's output has a crash in it")


@check("clean", 5)
def set_up_camera(t: Pass):
    t.quit_app()
    t.start_phone()
    t.add_phone()
    t.start_app()
    t.stream(first_time=True)
    found = t.cameras()
    need("Telescope" in found, f"no camera called Telescope, only: {found}")


@check("clean", 5)
def camera_in_obs(t: Pass):
    t.frames(10)
    t.m.run("rm -rf ~/.config/obs-studio ~/pass/obs/*; mkdir -p ~/.config/obs-studio/basic/profiles/pass ~/.config/obs-studio/basic/scenes")
    home = t.m.run("echo $HOME")
    basic = ("[General]\nFirstRun=true\nConfirmOnExit=false\n[Basic]\nProfile=pass\nProfileDir=pass\n"
             "SceneCollection=pass\nSceneCollectionFile=pass\n")
    profile = ("[General]\nName=pass\n[Video]\nBaseCX=640\nBaseCY=360\nOutputCX=640\nOutputCY=360\nFPSCommon=30\n"
               f"[Output]\nMode=Simple\n[SimpleOutput]\nFilePath={home}/pass/obs\nRecFormat2=mkv\nRecQuality=Stream\n")
    item = {"name": "cam", "id": 1, "visible": True, "align": 5, "pos": {"x": 0, "y": 0}, "bounds_type": 2, "bounds": {"x": 640, "y": 360}}
    sources = [{"id": "v4l2_input", "versioned_id": "v4l2_input", "name": "cam", "settings": {"device_id": CAMERA}},
               {"id": "scene", "versioned_id": "scene", "name": "Scene", "settings": {"id_counter": 1, "items": [item]}}]
    scene = {"name": "pass", "current_scene": "Scene", "current_program_scene": "Scene", "scene_order": [{"name": "Scene"}], "sources": sources}
    for text, remote in ((basic, "global.ini"), (basic, "user.ini"), (profile, "basic/profiles/pass/basic.ini"),
                         (json.dumps(scene), "basic/scenes/pass.json")):
        t.put_text(text, f".config/obs-studio/{remote}")
    t.desktop("obs --profile pass --collection pass --startrecording --disable-shutdown-check > ~/pass/obs.log 2>&1")
    try:
        t.wait("OBS didn't start recording", "ls ~/pass/obs/*.mkv >/dev/null", 60)
        time.sleep(10)
    finally:
        t.m.run("pkill -INT -x obs; sleep 3; pkill -x obs; true", check=False)
    video = t.work / "obs.mkv"
    t.m.run("cp \"$(ls -t ~/pass/obs/*.mkv | head -n 1)\" ~/pass/obs.mkv")
    t.m.get("pass/obs.mkv", video)
    need(shows_a_picture(video), "OBS recorded no picture from the camera (see obs.mkv)")


@check("clean", 4)
def camera_in_browser(t: Pass):
    t.frames(10)
    snap = t.m.run("command -v snap >/dev/null && snap list firefox >/dev/null 2>&1 && echo yes || true") == "yes"
    profile = "snap/firefox/common/pass-profile" if snap else "pass/pass-profile"
    prefs = "".join(f'user_pref("{k}", {v});\n' for k, v in (
        ("media.navigator.permission.disabled", "true"), ("browser.aboutwelcome.enabled", "false"),
        ("browser.shell.checkDefaultBrowser", "false"), ("datareporting.policy.dataSubmissionEnabled", "false"),
        ("termsofuse.bypassNotification", "true")))
    t.m.run(f"rm -rf ~/{profile} ~/pass/browser.txt; mkdir -p ~/{profile}")
    t.put_text(prefs, f"{profile}/user.js")
    t.desktop("python3 ~/pass/camera.py ~/pass/browser.txt > ~/pass/camera.log 2>&1")
    try:
        t.desktop(f"firefox --no-remote --profile ~/{profile} http://127.0.0.1:8765/ > ~/pass/firefox.log 2>&1")
        for _ in range(45):
            if t.has("Allow", app="gnome-shell", timeout=0):  # Fedora's Firefox asks through the desktop
                t.m.key("tab")  # from Deny to Allow, the dialog's buttons can't be pressed through accessibility
                t.m.key("ret")
                time.sleep(2)
            if t.m.run("test -s ~/pass/browser.txt && echo yes || true"):
                break
        else:
            raise Fail("the page in Firefox never answered")
    finally:
        t.m.run("pkill -f '[p]ass-profile'; pkill -f '[c]amera.py'; true", check=False)
    answer = t.m.run("cat ~/pass/browser.txt")
    if not answer.startswith("OK"):
        sources = t.m.run(f"{SESSION}command -v wpctl >/dev/null && wpctl status | sed -n '/^Video/,/Filters:/p' | sed -n '/Sources:/,$p' || true")
        if sources and "Telescope" not in sources:
            answer += " (PipeWire has no video source for the camera)"
    need(answer.startswith("OK"), f"Firefox: {answer}")


@check("clean", 5)
def after_restart(t: Pass):
    """The camera is back by itself and streams without asking for anything."""
    t.wait("an initramfs rebuild was still running", "! pgrep -f '[d]racut --force' >/dev/null", 180)
    t.m.reboot()
    t.settle()
    found = t.cameras()
    need("Telescope" in found, f"no Telescope camera after the restart, only: {found}")
    t.start_phone()
    t.start_app()
    t.stream(first_time=False)


@check("clean", 5)
def uninstall(t: Pass):
    """The README's way out, with the app running. With no terminal to ask on it keeps the settings."""
    t.desktop("bash ~/pass/install.sh --uninstall > ~/pass/uninstall.log 2>&1")
    if t.m.run(f"ls {BOOT_FILES} 2>/dev/null || true"):
        t.password()
    t.wait("the uninstaller didn't finish", "grep -q 'Telescope uninstalled' ~/pass/uninstall.log", 90)
    need(not t.m.run("pgrep -x telescope-rs || true"), "Telescope is still running")


@check("clean", 5)
def leftovers(t: Pass):
    need(t.before, "nothing to compare with, command_install didn't run")
    t.m.run("pkill -f '[f]ake_phone.py'; true")
    new = sorted(t.inventory() - t.before)
    (t.work / "leftovers.txt").write_text("\n".join(new) + "\n")
    ours = [p for p in new if ("telescope" in p.lower() or "v4l2loopback" in p.lower()) and not p.startswith(("/tmp/", "/var/lib/systemd/"))]
    settings = [p for p in ours if "/.config/telescope" in p]
    # The uninstaller only knows a release's menu entry and icon, a dev build's stay
    ours = [p for p in ours if p not in settings and not (t.dev and p.endswith(("/telescope-dev.desktop", "/apps/telescope.png")))]
    need(settings, "the settings are gone, the uninstaller should keep them when it can't ask")
    tops = [p for p in ours if not any(p.startswith(q + "/") for q in ours)]
    need(not ours, f"left behind: {', '.join(tops[:6])}{' and more' if len(tops) > 6 else ''}")


@check("clean", 3)
def tarball_start(t: Pass):
    archive = t.build / "Telescope-linux.tar.gz"
    if not archive.exists():
        raise Skip("no tarball in the build folder")
    t.m.put(archive, "pass/build/Telescope-linux.tar.gz")
    t.m.run("rm -rf ~/pass/tar; mkdir ~/pass/tar && tar -C ~/pass/tar -xzf ~/pass/build/Telescope-linux.tar.gz")
    start = t.m.run("find ~/pass/tar -maxdepth 2 -name start.sh | head -n 1")
    need(start, "no start.sh in the tarball")
    try:
        t.start_app(start)
    finally:
        t.quit_app()


# ── Update from the release before ────────────────────────────────────────────

@check("update", 8)
def previous_set_up(t: Pass):
    """The release before, installed by hand, with a phone, the camera set up and one setting changed."""
    t.m.put(t.previous / "Telescope-x86_64.AppImage", "pass/build/previous.AppImage")
    t.m.run(f"mkdir -p ~/Applications && cp ~/pass/build/previous.AppImage {APP} && chmod +x {APP}")
    t.start_app()
    t.quit_app()
    t.start_phone()
    t.add_phone()
    t.start_app()
    t.ui("click", "Mirror")
    t.stream(first_time=True)
    t.camera_set_up = True
    # Only streams if that release can talk to this checkout's stand-in phone
    if t.has("Stop streaming"):
        t.ui("click", "Stop streaming")


@check("update", 6)
def update_in_app(t: Pass):
    """Updates & About, Check now, Update and restart. The app has to end up as the build being tested, or a newer one that came out since."""
    want = json.loads((t.build / "manifest.json").read_text())
    before = json.loads((t.previous / "manifest.json").read_text())["build"]
    need(want["build"] > before, "the previous build isn't older than the one being tested")
    t.quit_app()
    if want.get("channel") == "nightly":
        t.edit_config("updates", channel="nightly")  # the Channel dropdown, which can't be opened through accessibility
    t.start_app()
    t.ui("click", "Settings", timeout=30)
    t.ui("click", "Updates & About")
    t.ui("click", "Check now")
    need(t.has("Update and restart", timeout=60), "no update was offered")
    t.ui("click", "Update and restart")
    t.wait(f"the AppImage wasn't replaced by build {want['build']} or a newer one",
           f"test $({APP} build-info | python3 -c 'import json, sys; print(json.load(sys.stdin)[\"build\"])') -ge {want['build']}", 240)
    time.sleep(5)
    t.wait("the app didn't come back after the update", "pgrep -x telescope-rs >/dev/null", 60)
    t.wait_window()
    t.updated = True


@check("update", 5)
def update_kept_everything(t: Pass):
    if not t.updated:
        raise Skip("the update didn't happen")
    t.start_app()
    config = json.loads(t.m.run(f"cat {t.config}"))
    need(config["plugin_configs"].get("connection", {}).get("phones"), "the paired phone is gone")
    need(t.ui("checked", "Mirror") == "yes", "Mirror isn't on any more")
    t.stream(first_time=not t.camera_set_up)  # asks for the password only if the old version never got that far


# ── Running ───────────────────────────────────────────────────────────────────

class TooLong(BaseException):
    """BaseException keeps a check's own `except Exception` from swallowing it."""


def alarm(*_):
    raise TooLong


def run_check(t, minutes, fn):
    """One check under its time limit: (status, one line)."""
    signal.signal(signal.SIGALRM, alarm)
    signal.alarm(int(minutes * 60))
    try:
        fn(t)
        return "PASS", ""
    except Skip as e:
        return "SKIP", str(e)
    except Fail as e:
        return "FAIL", str(e)
    except TooLong:
        return "FAIL", f"took more than {minutes} minutes"
    except Exception as e:  # anything else is one line too, not a traceback
        return "FAIL", " ".join(f"{type(e).__name__}: {e}".split())[:300]
    finally:
        signal.alarm(0)


def run_machine(t: Pass, args, report):
    for phase, checks in CHECKS.items():
        checks = [c for c in checks if not args.only or c[0] in args.only]
        if not checks:
            continue
        if phase == "update" and not t.previous:
            for name, _, _ in checks:
                report(name, "SKIP", "no --previous")
            continue
        try:
            if not args.keep:
                t.m.fresh()
            t.settle()
            t.prepare()
        except Exception as e:
            for name, _, _ in checks:
                report(name, "FAIL", f"the machine didn't get ready: {e}")
            continue
        for name, minutes, fn in checks:
            status, why = run_check(t, minutes, fn)
            if status == "FAIL":
                try:
                    t.m.screenshot(t.work / f"{name}.png")
                    why += f"  [{t.work / f'{name}.png'}]"
                except Exception:
                    pass
            report(name, status, why)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("build", type=Path, nargs="?", help="folder from fetch_nightly.sh with the build to check")
    parser.add_argument("--previous", type=Path, help="folder with the release before it, for the update checks")
    parser.add_argument("--vm", action="append", default=[], help="a machine to run on, can be given more than once")
    parser.add_argument("--only", nargs="+", metavar="NAME", help="run just these checks, in their usual order")
    parser.add_argument("--keep", action="store_true", help="leave the machine as it is before and after")
    parser.add_argument("--out", type=Path, help="where results and screenshots go (default: downloads/linux-pass-<time>)")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()
    if args.list:
        for phase, checks in CHECKS.items():
            for name, minutes, _ in checks:
                print(f"{phase:7} {name} ({minutes} min at most)")
        return
    if not args.build or not args.vm:
        parser.error("a build folder and at least one --vm are needed")
    unknown = set(args.only or []) - {name for checks in CHECKS.values() for name, _, _ in checks}
    if unknown:
        parser.error(f"no check called {', '.join(sorted(unknown))} (see --list)")
    for folder in filter(None, (args.build, args.previous)):
        if not (folder / "Telescope-x86_64.AppImage").is_file():
            parser.error(f"{folder} has no Telescope-x86_64.AppImage")
    if not shutil.which("ffmpeg"):
        parser.error("ffmpeg isn't installed here")
    out = (args.out or HERE / "downloads" / time.strftime("linux-pass-%m%d-%H%M")).resolve()

    manifest = json.loads((args.build / "manifest.json").read_text())
    lines = [f"Build {manifest['version']} ({manifest['build']}, {manifest.get('channel')})"]
    statuses = []
    for vm in args.vm:
        work = out / vm
        work.mkdir(parents=True, exist_ok=True)

        def report(name, status, why, vm=vm):
            line = f"{status}  {vm}  {name}" + (f": {why}" if why else "")
            print(line, flush=True)
            lines.append(line)
            statuses.append(status)
            (out / "results.txt").write_text("\n".join(lines) + "\n")  # written as it goes, for a run that gets interrupted

        machine = Linvm(vm)
        try:
            run_machine(Pass(machine, args.build.resolve(), args.previous and args.previous.resolve(), work), args, report)
        finally:
            if not args.keep:
                machine.stop()

    lines.append(f"{statuses.count('PASS')} passed, {statuses.count('FAIL')} failed, {statuses.count('SKIP')} skipped")
    (out / "results.txt").write_text("\n".join(lines) + "\n")
    print("\n" + "\n".join(lines) + f"\n{out / 'results.txt'}")
    sys.exit(1 if "FAIL" in statuses else 0)


if __name__ == "__main__":
    main()
