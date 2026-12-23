"""The phone: the dev app in a headless emulator on the lab's Wi-Fi, driven like a person would, by the texts on its screen."""

import re
import subprocess
import time
import xml.etree.ElementTree as ET
from pathlib import Path

import numpy as np

from lab import LINK, Lab, Trouble, run, wait

PACKAGE = "com.telescope.dev"
MAIN = f"{PACKAGE}/com.telescope.MainActivity"
PERMISSIONS = ["CAMERA", "RECORD_AUDIO", "POST_NOTIFICATIONS", "ACCESS_LOCAL_NETWORK"]
SERIAL = "emulator-5554"
CONTROL_PORT = 8554
TONE = 700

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
    def __init__(self, lab: Lab, apk: Path, video: Path, image: str, memory: int):
        self.lab, self.apk, self.video, self.image, self.memory = lab, apk, video, image, memory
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
        self.lab.start("emulator", self.lab.sdk / "emulator" / "emulator", "-avd", "lab", "-no-window", "-no-snapshot", "-no-boot-anim", "-no-metrics",
                       "-gpu", "swiftshader_indirect", "-memory", self.memory, "-port", SERIAL.rsplit("-", 1)[1], "-grpc", CONTROL_PORT,
                       "-feature", "-WiFiPacketStream", "-wifi-tap", LINK, "-camera-back", f"videofile:{self.video}", "-camera-front", "emulated",
                       env={"ANDROID_AVD_HOME": str(avds)})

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
        """The first text on the screen that has what in it."""
        return next((text for text in self.texts() if what.lower() in text.lower()), "")

    def tap(self, what: str, seconds: float = 30) -> None:
        """Taps the view with exactly this text or description."""
        x, y = wait(f"The '{what}' button on the phone", lambda: next((at for text, description, at in self.nodes() if what in (text, description)), None), seconds)
        self.shell(f"input tap {x} {y}")

    def hear_tone(self, seconds: int) -> subprocess.Popen:
        """Plays a tone into the phone's microphone through the emulator's injectAudio call. The emulator crashes when it starts before an app records or is cut off."""
        def field(number: int, data: bytes) -> bytes:
            size = len(data)
            return bytes([number << 3 | 2]) + (bytes([size]) if size < 128 else bytes([size & 127 | 128, size >> 7])) + data
        # AudioPacket{format: AudioFormat{samplingRate: 48000, format: S16}, audio}, 20 ms each, in gRPC's framing
        sound = (np.sin(np.arange(960) * 2 * np.pi * TONE / 48000) * 12000).astype("<i2").tobytes()
        packet = field(1, b"\x08\x80\xf7\x02\x18\x01") + field(3, sound)
        body = self.lab.folder / "tone.grpc"
        body.write_bytes((b"\0" + len(packet).to_bytes(4, "big") + packet) * 50 * seconds)
        return self.lab.start(f"tone-{time.monotonic_ns()}", "curl", "-s", "--http2-prior-knowledge", "-H", "content-type: application/grpc", "-H", "te: trailers", "--data-binary", f"@{body}", "-o", "/dev/null",
                              f"http://127.0.0.1:{CONTROL_PORT}/android.emulation.control.EmulatorController/injectAudio")

    def recording(self) -> bool:
        """Whether Android says the app is using the microphone."""
        return bool(self.shell(f"dumpsys audio | grep 'source client=.*{PACKAGE}'"))

    def torch(self) -> bool:
        """Whether an open camera's newest result says its light is on."""
        return "FIRED" in self.shell("dumpsys media.camera | grep -A1 'flash.state '")

    def screenshot(self, path: Path) -> None:
        path.write_bytes(self.adb("exec-out", "screencap", "-p", text=False).stdout or b"")

    def forwards(self) -> list:
        """adb's forwards and reverses that are still open."""
        return [line for kind in ("forward", "reverse") for line in self.adb(kind, "--list").stdout.splitlines() if line.strip()]

    def save_log(self, path: Path) -> None:
        path.write_text(self.adb("logcat", "-d", "-v", "time", "-t", "5000").stdout)

    def crashes(self) -> list:
        return [line for line in self.adb("logcat", "-d", "-b", "crash").stdout.splitlines() if "FATAL" in line or PACKAGE in line]
