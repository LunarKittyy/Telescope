"""The closed room both apps run in: a network, a screen, sound and a virtual camera of their own, in Linux namespaces that need no root.

Nothing in here can reach this computer's desktop, sound, cameras or adb, and all of it ends with the process that opened it."""

import fcntl
import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.append(str(HERE.parent / "smoothness"))  # last, it has a phone.py too
from profiles import PROFILES  # noqa: E402

COMPUTER, ROUTER = "10.99.0.1", "10.99.0.2"
# What makes the apps draw on the processor
SOFTWARE = {"VK_DRIVER_FILES": "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json", "LIBGL_ALWAYS_SOFTWARE": "1", "SLINT_WGPU_CPU": "1"}
LINK, AIR = "phone0", "wifi0"  # the emulator's network device and the computer's, with wifi.py in between
SCREEN = (1500, 1000)
INSIDE = "TELESCOPE_LAB_INSIDE"

DBUS_CONFIG = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path={bus}</listen><auth>EXTERNAL</auth><servicedir>{services}</servicedir>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"""

# A /dev with this computer's devices but its cameras, sound cards and USB ports, where the lab can add cameras of its own
OWN_DEV = """mkdir {real}
mount --rbind /dev {real}
mount -t tmpfs -o mode=755 tmpfs /dev
for node in {real}/*; do
  there=/dev/${{node##*/}}
  case $there in {camera}) ;; /dev/video*|/dev/v4l*|/dev/snd|/dev/bus{hidden}) continue ;; esac
  if [ -L "$node" ]; then cp -P "$node" "$there"
  elif [ -d "$node" ]; then mkdir "$there"; mount --rbind "$node" "$there"
  else touch "$there"; mount --bind "$node" "$there"; fi
done
umount -l {real}
rmdir {real}"""


class Trouble(Exception):
    """What went wrong, in one line. Inside a scenario it fails that scenario, outside one it ends the run."""


def wait(what: str, check, seconds: float = 30, pause: float = 0.2):
    """check()'s first true answer; Trouble names what never came."""
    until = time.monotonic() + seconds
    while True:
        answer = check()
        if answer:
            return answer
        if time.monotonic() > until:
            raise Trouble(f"{what} didn't happen in {seconds:g} s")
        time.sleep(pause)


def run(*words, seconds: float = 30, **more) -> subprocess.CompletedProcess:
    try:
        return subprocess.run([str(w) for w in words], capture_output=True, **({} if "input" in more or "stdin" in more else {"stdin": subprocess.DEVNULL}), text=more.pop("text", True), timeout=seconds, **more)
    except subprocess.TimeoutExpired:
        raise Trouble(f"'{' '.join(map(str, words))}' took over {seconds:g} s") from None


def enter(command: list, camera: str | None, software: bool = False) -> int:
    """Runs command in the closed room and gives its exit code. camera: the one real /dev/video node left visible. software: hides the graphics card."""
    # Emptied for the lab, so no phone on a cable, sound card, window or camera settings of this computer can be reached
    empty = [f for f in (f"/run/user/{os.getuid()}", "/sys/bus/usb/devices", "/sys/class/video4linux", "/tmp/.X11-unix", "/etc/modprobe.d", "/etc/modules-load.d") if Path(f).is_dir()]
    script = "\n".join(["set -e", *(f"mount -t tmpfs tmpfs {f}" for f in empty), OWN_DEV.format(real=f"/run/user/{os.getuid()}/dev", camera=camera or "none", hidden="|/dev/dri|/dev/kfd|/dev/nvidia*" if software else ""),
                        "hostname lab-computer", "ip link set lo up", 'exec "$@"'])
    # A clean environment, or what this terminal was started from reaches the apps
    env = {k: v for k, v in os.environ.items() if k in ("PATH", "HOME", "USER", "TERM", "TMPDIR", "PYTHONPATH", "ANDROID_HOME", "ANDROID_SDK_ROOT", "TELESCOPE_RIG_FOLDER")}
    env |= SOFTWARE if software else {}
    # The room ends when this pipe does, so also when this process is killed
    alive, held = os.pipe()
    env[INSIDE] = str(alive)
    room = subprocess.Popen(["unshare", "--user", "--map-current-user", "--keep-caps", "--net", "--mount", "--uts", "--pid", "--fork", "--kill-child", "--mount-proc",
                             "bash", "-c", script, "lab", *command], env=env, pass_fds=[alive])
    os.close(alive)
    try:
        while room.poll() is None:
            if camera and (who := others_using(camera, room.pid)):
                print(f"{who} opened {camera}, so the run stops here", flush=True)
                break
            time.sleep(0.5)
    except KeyboardInterrupt:
        pass
    os.close(held)
    return room.wait()


def end_with_parent() -> None:
    """Inside: ends this process, and with it everything in the room, once the one outside is gone."""
    def watch():
        os.read(int(os.environ[INSIDE]), 1)
        os._exit(130)
    threading.Thread(target=watch, daemon=True).start()


def others_using(device: str, own: int = 0) -> str:
    """Programs outside this run that have device open, which a running Telescope always does with its own."""
    names = []
    rdev = os.stat(device).st_rdev
    for folder in Path("/proc").iterdir():
        if not folder.name.isdigit() or own and _descends(int(folder.name), own):
            continue
        try:
            if any(os.stat(fd).st_rdev == rdev for fd in (folder / "fd").iterdir()):
                names.append((folder / "comm").read_text().strip())
        except OSError:
            continue
    return ", ".join(sorted(set(names)))


def _descends(pid: int, parent: int) -> bool:
    while pid > 1:
        if pid == parent:
            return True
        try:
            pid = int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError):
            return False
    return False


class Lab:
    def __init__(self, folder: Path, sdk: Path):
        self.folder, self.sdk = folder, sdk
        self.home = folder / "home"
        self.runtime = Path(f"/run/user/{os.getuid()}")
        self.logs = folder / "lab-logs"
        for f in (self.home, self.logs):
            f.mkdir(parents=True, exist_ok=True)
        self.env = {**os.environ, "HOME": str(self.home), "XDG_RUNTIME_DIR": str(self.runtime), "XDG_CONFIG_HOME": str(self.home / "config"),
                    "XDG_DATA_HOME": str(self.home / "data"), "XDG_CACHE_HOME": str(self.home / "cache"), "XDG_STATE_HOME": str(self.home / "state"),
                    "DBUS_SESSION_BUS_ADDRESS": f"unix:path={self.runtime}/bus", "WAYLAND_DISPLAY": "lab-screen", "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8",
                    "TELESCOPE_LANG": "en", "ANDROID_SDK_ROOT": str(sdk), "ANDROID_HOME": str(sdk), "ANDROID_USER_HOME": str(self.home / "android"),
                    "PATH": f"{sdk}/platform-tools:{os.environ['PATH']}"}
        self.tricks = self.runtime / "tricks"
        self.tricks.write_bytes(bytes(16))
        self.env["LAB_TRICKS"] = str(self.tricks)
        # This process talks to the same bus and sound server
        os.environ.update(self.env)
        self.running = {}

    def start(self, name: str, *words, **more) -> subprocess.Popen:
        log = open(self.logs / f"{name}.log", "ab")
        process = subprocess.Popen([str(w) for w in words], stdin=more.pop("stdin", subprocess.DEVNULL), stdout=log, stderr=log, env={**self.env, **more.pop("env", {})}, **more)
        log.close()
        self.running[name] = process
        return process

    def stop(self, name: str, seconds: float = 10) -> int | None:
        process = self.running.pop(name, None)
        if process is None:
            return None
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(seconds)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        return process.returncode

    def open(self) -> None:
        self._network()
        self._bus()
        self._sound()
        self._screen()

    def close(self) -> None:
        for name in reversed(list(self.running)):
            self.stop(name)

    # The phone's Wi-Fi ends in a network device here, so both apps see each other as on a home network
    def _network(self) -> None:
        self._ip("tuntap", "add", "dev", LINK, "mode", "tap")
        # Only wifi.py may answer on the phone's side of the air
        Path(f"/proc/sys/net/ipv6/conf/{LINK}/disable_ipv6").write_text("1")
        Path(f"/proc/sys/net/ipv4/conf/{LINK}/arp_ignore").write_text("8")
        self._ip("link", "set", LINK, "up")
        self.start("wifi", sys.executable, HERE / "wifi.py", AIR, LINK, stdin=subprocess.PIPE)
        wait("The Wi-Fi's start", lambda: self.running["wifi"].poll() is not None or "ready" in (self.logs / "wifi.log").read_text(), 10)
        if self.running["wifi"].poll() is not None:
            raise Trouble(f"The Wi-Fi didn't start, see {self.logs / 'wifi.log'}")
        # The router stays when the computer sleeps, or Android would leave the network
        self._ip("addr", "add", f"{ROUTER}/32", "dev", AIR)
        # The computer's own address has the better route, or the apps' connections would come from the router and outlive the sleep
        self._ip("route", "add", COMPUTER.rsplit(".", 1)[0] + ".0/24", "dev", AIR, "src", ROUTER, "metric", 500)
        self.computer(True)
        self.addresses = 40
        self.next_addresses()

    def _ip(self, *words) -> None:
        done = run("ip", *words)
        if done.returncode:
            raise Trouble(f"ip {' '.join(words)}: {done.stderr.strip()}")

    def next_addresses(self) -> None:
        """Starts the router's part that gives out addresses, with ten it hasn't used before."""
        self.stop("dnsmasq")
        self.addresses = self.addresses + 10 if self.addresses < 240 else 50
        first = COMPUTER.rsplit(".", 1)[0] + f".{self.addresses}"
        self.start("dnsmasq", "dnsmasq", "--no-daemon", "--conf-file=/dev/null", f"--interface={AIR}", "--bind-interfaces", "--leasefile-ro", "--log-dhcp", "--dhcp-authoritative",
                   f"--dhcp-range={first},{first[:-1]}9,1h", f"--dhcp-option=3,{ROUTER}", f"--dhcp-option=6,{ROUTER}", "--no-resolv", "--no-hosts",
                   f"--address=/#/{ROUTER}", f"--user={os.environ.get('USER', 'nobody')}", "--pid-file=")

    def link(self, up: bool) -> None:
        """Pulls the network's plug or puts it back: packets stop, and neither side is told."""
        run("ip", "link", "set", LINK, "up" if up else "down", check=True)

    def computer(self, there: bool) -> None:
        """Takes the computer off the network or puts it back, with the Wi-Fi and its router still there."""
        self._ip("addr", "add" if there else "del", f"{COMPUTER}/24", "dev", AIR)

    def wifi(self, profile: str) -> None:
        """Makes the Wi-Fi as bad as a profile of ../smoothness/profiles.py, or "good"."""
        if profile != "good" and profile not in PROFILES:
            raise Trouble(f"there's no network profile called {profile}, see automation/smoothness/profiles.py")
        air = self.running["wifi"]
        if air.poll() is not None:
            raise Trouble(f"The Wi-Fi stopped, see {self.logs / 'wifi.log'}")
        air.stdin.write(f"{profile}\n".encode())
        air.stdin.flush()

    def _bus(self) -> None:
        services = self.folder / "services"
        services.mkdir(exist_ok=True)
        # Only accessibility: no portal and no notifications service may start in here
        shutil.copy("/usr/share/dbus-1/services/org.a11y.Bus.service", services)
        config = self.folder / "bus.conf"
        config.write_text(DBUS_CONFIG.format(bus=self.runtime / "bus", services=services))
        self.start("dbus", "dbus-daemon", f"--config-file={config}", "--nofork", "--nopidfile", env={"ATSPI_DBUS_IMPLEMENTATION": "dbus-daemon", "GSETTINGS_BACKEND": "memory"})
        wait("The message bus", (self.runtime / "bus").exists)
        status = ("gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method")
        run(*status, "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>", check=True)
        if "true" not in run(*status, "org.freedesktop.DBus.Properties.Get", "org.a11y.Status", "IsEnabled").stdout:
            raise Trouble("Accessibility didn't switch on, so the desktop's window can't be read")

    def _sound(self) -> None:
        settings = self.home / "config" / "wireplumber" / "wireplumber.conf.d"
        settings.mkdir(parents=True, exist_ok=True)
        (settings / "lab.conf").write_text("wireplumber.profiles = { main = { hardware.audio = disabled, hardware.bluetooth = disabled, hardware.video-capture = disabled } }\n")
        self.start("pipewire", "pipewire")
        wait("The sound server", (self.runtime / "pipewire-0").exists)
        self.start("wireplumber", "wireplumber")
        self.start("pipewire-pulse", "pipewire-pulse")
        wait("The sound server", lambda: run("pactl", "info").returncode == 0)

    def restart_sound(self, gone: float) -> None:
        """PipeWire and what belongs to it end and start again, away for this many seconds in between."""
        for name in ("pipewire-pulse", "wireplumber", "pipewire"):
            self.stop(name)
        time.sleep(gone)
        self._sound()

    # What can be wrong with the computer

    def trick(self, what: str, value: int) -> None:
        """slow: how many milliseconds a file takes to be written for good, -1 for a full drive. clock: how many seconds the app's clock is off. See camera_file.c."""
        with open(self.tricks, "r+b") as file:
            file.seek(8 * ("slow", "clock").index(what))
            file.write(value.to_bytes(8, "little", signed=True))

    def _mount(self, *words) -> None:
        done = run("mount", *words)
        if done.returncode:
            raise Trouble(f"mount {' '.join(map(str, words))}: {done.stderr.strip()}")

    def small_drive(self, folder: Path, size: int) -> None:
        """Puts an empty drive of this many KB where the folder is, until drive_back()."""
        self._mount("-t", "tmpfs", "-o", f"size={size}k", "tmpfs", folder)

    def drive_back(self, folder: Path) -> None:
        run("umount", "-l", folder)

    def read_only(self, folder: Path, but: Path) -> None:
        """Nobody can write into the folder until writable(), but for one in it."""
        self._mount("--bind", folder, folder)
        self._mount("--bind", but, but)
        self._mount("-o", "remount,bind,ro", folder)

    def writable(self, folder: Path, but: Path) -> None:
        for each in (but, folder):
            run("umount", "-l", each)

    def _screen(self) -> None:
        self.start("kwin", "kwin_wayland", "--virtual", "--no-lockscreen", "--no-global-shortcuts", "--socket", "lab-screen", "--width", SCREEN[0], "--height", SCREEN[1],
                   env={"KWIN_SCREENSHOT_NO_PERMISSION_CHECKS": "1", "WAYLAND_DISPLAY": ""})
        wait("The virtual screen", (self.runtime / "lab-screen").exists)

    def close_windows(self, title: str = "") -> None:
        """Clicks the close button of every window whose title starts like this, as far as the apps can tell."""
        self._windows(title, "w.closeWindow();")

    def size_window(self, title: str, width: int, height: int, above: int = 0) -> None:
        """Gives a window this size, also a bigger one than the screen: accessibility only has what's scrolled into view. above: how much of it is over the screen's top."""
        self._windows(title, f"w.minimized = false; w.setMaximize(false, false); w.frameGeometry = {{x: 0, y: {-above}, width: {width}, height: {height}}};")

    def _windows(self, title: str, does: str) -> None:
        script = self.folder / "windows.js"
        script.write_text(f"workspace.windowList().forEach(w => {{ if (w.normalWindow && w.caption.startsWith({json.dumps(title)})) {{ {does} }} }});")
        kwin = ("gdbus", "call", "--session", "--dest", "org.kde.KWin", "--object-path", "/Scripting", "--method")
        name = f"windows-{time.monotonic_ns()}"
        run(*kwin, "org.kde.kwin.Scripting.loadScript", script, name)
        run(*kwin, "org.kde.kwin.Scripting.start")
        run(*kwin, "org.kde.kwin.Scripting.unloadScript", name)

    def screenshot(self, path: Path) -> None:
        from PIL import Image
        Image.fromarray(self.screen()).save(path)

    def screen(self):
        """The whole virtual screen as RGB, through KWin's own interface."""
        import gi
        gi.require_version("Gio", "2.0")
        from gi.repository import Gio, GLib
        import numpy as np
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        read, write = os.pipe()
        fds = Gio.UnixFDList.new_from_array([write])
        chunks = []
        reader = threading.Thread(target=lambda: chunks.extend(iter(lambda: os.read(read, 1 << 20), b"")))
        reader.start()
        try:
            answer, _ = bus.call_with_unix_fd_list_sync("org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2", "CaptureWorkspace",
                                                        GLib.Variant("(a{sv}h)", ({}, 0)), None, Gio.DBusCallFlags.NONE, 10000, fds, None)
        finally:
            del fds
            reader.join(10)
            os.close(read)
        about = answer.unpack()[0]
        pixels = np.frombuffer(b"".join(chunks), np.uint8)[:about["stride"] * about["height"]].reshape(about["height"], about["stride"])
        pixels = pixels[:, :about["width"] * 4].reshape(about["height"], about["width"], 4)[..., :3]
        # QImage's 16 to 18 are red first, 4 to 6 blue first
        return pixels if about["format"] >= 16 else pixels[..., ::-1]


class CameraFile:
    """The virtual camera without a driver: the app writes into a fifo (camera_file.c makes that work) and this keeps the last pictures."""

    KEEP = 90

    def __init__(self, device: Path, library: Path):
        """library: camera_file.c when it's compiled already, or where to put it."""
        self.device, self.library = device, library if library.exists() else self.compile(library)
        if not device.exists():
            os.mkfifo(device)
        # Every camera whose path starts like this one's
        self.env = {"LD_PRELOAD": str(self.library), "CAMERA_FILE": str(device).rstrip("0123456789")}
        self.frames, self.count, self.sizes, self.broken = [], 0, [], False
        self.lock = threading.Lock()
        # Open for writing too, so the pipe never ends when the app closes it
        self.pipe = os.open(self.device, os.O_RDWR)
        fcntl.fcntl(self.pipe, fcntl.F_SETPIPE_SZ, 1 << 20)
        self.closed = False
        threading.Thread(target=self._read, daemon=True).start()

    @staticmethod
    def compile(library: Path) -> Path:
        done = run("cc", "-shared", "-fPIC", "-O1", HERE / "camera_file.c", "-o", library, "-ldl")
        if done.returncode:
            raise Trouble(f"camera_file.c didn't compile: {done.stderr}")
        return library

    def _read(self) -> None:
        size, buffer = None, b""
        with os.fdopen(self.pipe, "rb", buffering=0) as pipe:
            while not self.closed:
                fresh = pipe.read(1 << 20)
                if self.broken:
                    size, buffer, self.broken = None, b"", False
                buffer += fresh
                while True:
                    if buffer.startswith(b"TELESCOPE-CAMERA ") and len(buffer) >= 64:
                        width, height, pixels, length = buffer[:64].rstrip(b"\0").split()[1:]
                        size, buffer = (int(width), int(height), pixels.decode(), int(length)), buffer[64:]
                        with self.lock:
                            self.sizes.append(size[:2])
                    elif size and len(buffer) >= size[3] and not b"TELESCOPE-CAMERA ".startswith(buffer[:17]):
                        # A stop in the middle of a write leaves part of a picture in front of the next header, where the driver takes all of it or nothing
                        if (cut := buffer.find(b"TELESCOPE-CAMERA ", 1, size[3])) > 0:
                            buffer = buffer[cut:]
                            continue
                        with self.lock:
                            self.count += 1
                            self.frames = [*self.frames[-self.KEEP:], (time.monotonic(), size, buffer[:size[3]])]
                        buffer = buffer[size[3]:]
                    else:
                        break

    def close(self) -> None:
        self.closed = True
        os.write(self.pipe, b"\0")  # wakes the reader

    def restart(self) -> None:
        """The app is gone: half a picture it left mustn't be counted with the next one's."""
        self.broken = True

    def since(self, moment: float) -> list:
        with self.lock:
            return [f for f in self.frames if f[0] >= moment]


class CameraDevice(CameraFile):
    """A real v4l2loopback device, read through ffmpeg the way a video call reads it."""

    def __init__(self, device: str):
        self.device, self.env = device, {}
        self.frames, self.count, self.sizes, self.broken = [], 0, [], False
        self.lock = threading.Lock()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        node = Path("/sys/devices/virtual/video4linux") / Path(self.device).name / "format"
        while True:
            try:
                width, height = (int(v) for v in node.read_text().split(":")[1].split("@")[0].split("x"))
            except (OSError, ValueError, IndexError):
                time.sleep(0.3)
                continue
            size = (width, height, "YU12", width * height * 3 // 2)
            reader = subprocess.Popen(["ffmpeg", "-v", "error", "-f", "v4l2", "-i", self.device, "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            while len(data := reader.stdout.read(size[3])) == size[3]:
                with self.lock:
                    self.count += 1
                    self.frames = [*self.frames[-self.KEEP:], (time.monotonic(), size, data)]
            reader.kill()
            reader.wait()
            time.sleep(0.3)
