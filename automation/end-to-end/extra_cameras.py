"""Telescope #2 to #4 without a driver: what the app calls to add and remove them (pkexec and v4l2loopback-ctl) is played by scripts, and every camera they add is read here."""

import threading
import time
from pathlib import Path

from lab import CameraFile, Lab

NODES = Path("/sys/class/video4linux")
PKEXEC = """#!/bin/sh
# Says yes for the person, unless no-password is there
[ -e "$LAB_CAMERAS/no-password" ] && exit 126
sleep 0.5
exec "$@"
"""
CTL = """#!/bin/sh
case $1 in
--help)
  echo "  or:  v4l2loopback-ctl add [OPTIONS]" ;;
add)
  n=20
  while [ -e /dev/video$n ]; do n=$((n + 1)); done
  mkfifo /dev/video$n
  mkdir "$NODES/video$n"
  echo "$3" > "$NODES/video$n/name" ;;
delete)
  # As the driver: nothing that is open goes
  if [ -e "$LAB_CAMERAS/read-${2#/dev/}" ] || ls -l /proc/[0-9]*/fd 2>/dev/null | grep -v "^/proc" | grep -c -- "-> $2$" | grep -qvx "[01]"; then
    echo "delete: Device or resource busy" >&2
    exit 1
  fi
  rm "$2"
  rm -r "$NODES/${2#/dev/}" ;;
esac
"""


# Links would open a browser on the lab's screen
OPEN = "#!/bin/sh\nexit 0\n"


class ExtraCameras:
    def __init__(self, lab: Lab, library: Path):
        self.lab, self.library, self.cameras, self.ended = lab, library, {}, False
        self.folder = lab.folder / "extra-cameras"
        self.folder.mkdir(exist_ok=True)
        self.remove_all()
        Path("/dev/v4l2loopback").touch()  # the driver can add cameras while it runs
        for name, text in (("pkexec", PKEXEC), ("v4l2loopback-ctl", CTL), ("xdg-open", OPEN)):
            tool = self.folder / name
            tool.write_text(text)
            tool.chmod(0o755)
        lab.env.update(PATH=f"{self.folder}:{lab.env['PATH']}", LAB_CAMERAS=str(self.folder), NODES=str(NODES))
        threading.Thread(target=self._look, daemon=True).start()

    def _look(self) -> None:
        while not self.ended:
            there = {(node / "name").read_text().strip(): Path("/dev") / node.name for node in NODES.iterdir() if (node / "name").exists()}
            for name, device in there.items():
                if name.startswith("Telescope #") and name not in self.cameras:
                    self.cameras[name] = camera = CameraFile(device, self.library)
                    camera.KEEP = 45
            for name in set(self.cameras) - set(there):
                self.cameras.pop(name).close()
            time.sleep(0.05)

    def at(self, slot: int) -> CameraFile | None:
        """What goes to a virtual camera, 1 for Telescope #2. None when it isn't set up."""
        return self.cameras.get(f"Telescope #{slot + 1}")

    def password(self, known: bool) -> None:
        """Whether the person types their password or presses Cancel."""
        (self.folder / "no-password").unlink(missing_ok=True) if known else (self.folder / "no-password").touch()

    def read_by_app(self, slot: int, on: bool) -> None:
        """An app has the camera open, so it can't be removed."""
        mark = self.folder / f"read-{self.at(slot).device.name}"
        mark.touch() if on else mark.unlink(missing_ok=True)

    def remove_all(self) -> None:
        """As on a computer that never had them."""
        for node in list(NODES.iterdir()):
            Path("/dev", node.name).unlink(missing_ok=True)
            (node / "name").unlink(missing_ok=True)
            node.rmdir()
        for mark in self.folder.glob("read-*"):
            mark.unlink()
        self.password(True)
