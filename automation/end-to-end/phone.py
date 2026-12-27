"""The phone: the dev app in a headless emulator on the lab's Wi-Fi, driven like a person would, by the texts on its screen."""

import re
import subprocess
import time
import xml.etree.ElementTree as ET
from pathlib import Path

from lab import LINK, Lab, Trouble, run, wait

PACKAGE = "com.telescope.dev"
MAIN = f"{PACKAGE}/com.telescope.MainActivity"
PERMISSIONS = ["CAMERA", "RECORD_AUDIO", "POST_NOTIFICATIONS", "ACCESS_LOCAL_NETWORK"]
SERIAL = "emulator-5554"
TONE = 220  # Hz, what the phone's microphone hears all the time

SCREEN = ":77"  # a screen of the lab's own, which the emulator needs to draw with the graphics card

AVD = """PlayStore.enabled=no
abi.type=x86_64
hw.cpu.arch=x86_64
hw.cpu.ncore=4
hw.ramSize={memory}
hw.camera.back=emulated
hw.camera.front=emulated
hw.lcd.density=320
hw.lcd.height=1600
hw.lcd.width=720
hw.keyboard=yes
hw.audioInput=yes
hw.gpu.enabled=yes
hw.accelerometer=yes
hw.sensors.orientation=yes
disk.dataPartition.size=4G
image.sysdir.1={image}/
tag.id=google_apis
"""


class Phone:
    def __init__(self, lab: Lab, apk: Path, video: Path, image: str, memory: int, gpu: str):
        self.lab, self.apk, self.video, self.image, self.memory, self.gpu = lab, apk, video, image, memory, gpu
        self.address = ""

    def adb(self, *words, seconds: float = 30, **more) -> subprocess.CompletedProcess:
        return run("adb", "-s", SERIAL, *words, seconds=seconds, **more)

    def shell(self, command: str, seconds: float = 30) -> str:
        return self.adb("shell", command, seconds=seconds).stdout.strip()

    def boot(self) -> None:
        avds = self.lab.folder / "avd"
        (avds / "lab.avd").mkdir(parents=True, exist_ok=True)
        (avds / "lab.ini").write_text(f"path={avds / 'lab.avd'}\ntarget=android\n")
        (avds / "lab.avd" / "config.ini").write_text(AVD.format(memory=self.memory, image=self.image))
        # Before the emulator, which would start it otherwise and leave the network device open in it
        run("adb", "start-server", check=True)
        if self.gpu == "host":
            self.lab.start("xwayland", "Xwayland", SCREEN, "-rootless", "-nolisten", "tcp", env={"WAYLAND_DISPLAY": "lab-screen"})
            wait("A screen for the emulator", Path(f"/tmp/.X11-unix/X{SCREEN[1:]}").exists, 10)
        # The emulated sound card's microphone goes dead after some minutes on a busy computer. Without a card Android makes up a steady tone
        self.lab.start("emulator", self.lab.sdk / "emulator" / "emulator", "-avd", "lab", "-no-window", "-no-snapshot", "-no-boot-anim", "-no-metrics",
                       "-gpu", self.gpu, "-memory", self.memory, "-port", SERIAL.rsplit("-", 1)[1],
                       "-feature", "-WiFiPacketStream,-VirtioSndCard", "-wifi-tap", LINK, "-camera-back", f"videofile:{self.video}", "-camera-front", "emulated",
                       env={"ANDROID_AVD_HOME": str(avds), **({"DISPLAY": SCREEN} if self.gpu == "host" else {})})

        def booted():
            if self.lab.running["emulator"].poll() is not None:
                raise Trouble(f"The emulator quit, see {self.lab.logs / 'emulator.log'}")
            return self.shell("getprop sys.boot_completed") == "1"
        wait("The emulator's start", booted, 180, 1)
        # Only the Wi-Fi reaches the computer, as with a real phone
        self.shell("svc data disable; settings put global window_animation_scale 0; settings put global transition_animation_scale 0; settings put global animator_duration_scale 0; svc power stayon true; ip link set eth0 down")
        self.address = wait("The phone's Wi-Fi", self.wifi_address, 60, 0.5)
        done = self.adb("install", "-r", "-g", self.apk, seconds=120)
        if done.returncode:
            raise Trouble(f"The app didn't install: {done.stdout}{done.stderr}")

    def wifi_address(self) -> str:
        found = re.search(r"inet (10\.99\.0\.\d+)", self.shell("ip -4 addr show wlan0"))
        return found[1] if found else ""

    def new_address(self) -> None:
        """The router restarts and gives the phone another address, as after a night or on another access point."""
        old = self.address
        self.lab.next_addresses()
        self.shell("svc wifi disable; sleep 1; svc wifi enable; sleep 1; cmd wifi connect-network AndroidWifi open")
        self.address = wait("The phone's new address", lambda: (now := self.wifi_address()) != old and now, 60, 0.5)
        # The restart brought this one back too
        self.shell("ip link set eth0 down")

    def fresh(self, allowed: bool = True) -> None:
        """The app as just installed, open, with its permissions allowed or still to be asked for."""
        self.shell(f"pm clear {PACKAGE}; " + "; ".join(f"pm {'grant' if allowed else 'revoke'} {PACKAGE} android.permission.{p} 2>/dev/null" for p in PERMISSIONS)
                   + f"; dumpsys deviceidle whitelist {'+' if allowed else '-'}{PACKAGE}; logcat -c")
        self.adb("forward", "--remove-all")
        self.adb("reverse", "--remove-all")
        self.open()

    def open(self) -> None:
        self.shell(f"input keyevent KEYCODE_WAKEUP; wm dismiss-keyguard; am start -W -n {MAIN}")

    def kill(self) -> None:
        """As when Android or the person stops the app from Settings."""
        self.shell(f"am force-stop {PACKAGE}")

    def nodes(self) -> list:
        """What's on the screen: (text, description, middle) of each view that has either."""
        for _ in range(5):
            out = self.adb("exec-out", "uiautomator dump /dev/tty").stdout
            start, end = out.find("<?xml"), out.rfind("</hierarchy>")
            if start >= 0 and end > 0:
                break
            time.sleep(0.3)
        else:
            return []
        found = []
        for node in ET.fromstring(out[start:end + 12]).iter("node"):
            x0, y0, x1, y1 = (int(v) for v in re.findall(r"-?\d+", node.get("bounds")))
            if node.get("text") or node.get("content-desc"):
                found.append((node.get("text"), node.get("content-desc"), ((x0 + x1) // 2, (y0 + y1) // 2)))
        return found

    def texts(self) -> list:
        return [t for text, description, _ in self.nodes() for t in (text, description) if t]

    def find(self, what: str) -> str:
        """The first text on the screen that has what in it, from the start of a word: "Already" isn't "Ready"."""
        return next((text for text in self.texts() if re.search(r"\b" + re.escape(what), text, re.I)), "")

    def tap(self, what: str, seconds: float = 30) -> None:
        """Taps the view with exactly this text or description."""
        x, y = wait(f"The '{what}' button on the phone", lambda: next((at for text, description, at in self.nodes() if what in (text, description)), None), seconds)
        self.shell(f"input tap {x} {y}")

    def deaf(self, on: bool) -> None:
        """Android's own switch that gives every app silence instead of the microphone."""
        self.shell(f"cmd sensor_privacy {'enable' if on else 'disable'} 0 microphone")

    def camera_access(self, on: bool) -> None:
        """Android's own switch that takes the camera from every app."""
        self.shell(f"cmd sensor_privacy {'disable' if on else 'enable'} 0 camera")

    def mobile_data(self, on: bool) -> None:
        """Mobile data as Android's own network, beside a Wi-Fi without internet. It can't reach the computer, as the real one can't."""
        rule = "OUTPUT -o eth0 -d 10.99.0.0/16 -j DROP"
        if on:
            # Android asks the internet whether a network has any: off, every network counts as connected to it
            self.shell(f"su 0 iptables -I {rule}; settings put global captive_portal_mode 0; ip link set eth0 up; svc data enable")
            wait("Mobile data", lambda: "MOBILE" in self.shell("dumpsys connectivity | grep NetworkAgentInfo"), 30)
            self.shell("settings delete global captive_portal_mode; svc wifi disable; sleep 1; svc wifi enable; sleep 1; cmd wifi connect-network AndroidWifi open")
            self.address = wait("The phone's Wi-Fi", self.wifi_address, 60, 0.5)
        else:
            self.shell(f"svc data disable; ip link set eth0 down; su 0 iptables -D {rule}")

    def notifications(self, allowed: bool) -> None:
        """Takes the app's permission to show them, which ends it, or gives it."""
        permission = f"{PACKAGE} android.permission.POST_NOTIFICATIONS"
        self.shell(f"pm {'grant' if allowed else 'revoke'} {permission}; pm clear-permission-flags {permission} user-set user-fixed")

    def notified(self) -> bool:
        """Whether the app shows a notification right now."""
        return f"pkg={PACKAGE}" in self.shell("dumpsys notification | grep NotificationRecord")

    def crash_camera(self) -> None:
        """Ends Android's camera service, which starts again right away."""
        self.shell("su 0 sh -c 'kill -9 $(pidof cameraserver)'")

    def starts(self) -> int:
        """How often a stream started on the phone since the app was installed."""
        return self.adb("logcat", "-d", "-s", "CameraStreamService").stdout.count("Idle -> StartingServer")

    def camera_starts(self) -> int:
        """How often its camera started, which plays the video from the beginning."""
        return self.adb("logcat", "-d", "-s", "CameraStreamService").stdout.count("-> Streaming (op=startRepeating")

    def recording(self) -> bool:
        """Whether Android says the app is using the microphone."""
        return bool(self.shell(f"dumpsys audio | grep 'source client=.*{PACKAGE}'"))

    def torch(self) -> bool:
        """Whether an open camera's newest result says its light is on."""
        return "FIRED" in self.shell("dumpsys media.camera | grep -A1 'flash.state '")

    def use(self) -> dict:
        """What the app takes up right now: memory in MB (its own, as Android counts it), open files and threads."""
        out = self.shell(f"P=$(pidof {PACKAGE}); run-as {PACKAGE} ls /proc/$P/fd | wc -l; run-as {PACKAGE} ls /proc/$P/task | wc -l; dumpsys meminfo {PACKAGE} | grep 'TOTAL PSS'", 60)
        found = re.fullmatch(r"(\d+)\s+(\d+)\s+TOTAL PSS:\s+(\d+).*", out, re.S)
        if not found:
            raise Trouble(f"Android didn't say what the phone app uses: {out[:200]}")
        files, threads, memory = map(int, found.groups())
        return {"memory": memory / 1024, "files": files, "threads": threads}

    def screenshot(self, path: Path) -> None:
        path.write_bytes(self.adb("exec-out", "screencap", "-p", text=False).stdout or b"")

    def forwards(self) -> list:
        """adb's forwards and reverses that are still open."""
        return [line for kind in ("forward", "reverse") for line in self.adb(kind, "--list").stdout.splitlines() if line.strip()]

    def save_log(self, path: Path) -> None:
        path.write_text(self.adb("logcat", "-d", "-v", "time", "-t", "5000").stdout)

    def crashes(self) -> list:
        return [line for line in self.adb("logcat", "-d", "-b", "crash").stdout.splitlines() if "FATAL" in line or PACKAGE in line]
