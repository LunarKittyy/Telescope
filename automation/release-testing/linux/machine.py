"""The test machine behind linux_pass.py. This one drives a `linvm` VM. To use something else, give linux_pass.py another
class with these methods.

The machine needs a `clean` snapshot: a GNOME desktop that logs in by itself, the v4l2loopback package installed the way
the website says (loadable, with its key enrolled where Secure Boot is on), OBS, Firefox and no Telescope.
"""

import subprocess


class Linvm:
    def __init__(self, name: str):
        self.name = name

    def _call(self, *args, timeout, check=True) -> str:
        r = subprocess.run(["linvm", *args], stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=timeout)
        if check and r.returncode:
            said = (r.stderr or r.stdout).strip().splitlines()
            raise RuntimeError(f"linvm {args[0]} failed: {said[-1] if said else r.returncode}")
        return r.stdout.strip()

    def fresh(self):
        """Back to the clean snapshot and booted."""
        self.stop()
        self._call("snapshot", self.name, "restore", "clean", timeout=600)
        self._call("up", self.name, timeout=300)

    def stop(self):
        self._call("stop", self.name, timeout=120)

    def run(self, command: str, timeout=60, check=True) -> str:
        """A shell command as the desktop's user (who can sudo). Returns what it printed."""
        return self._call("run", self.name, command, timeout=timeout, check=check)

    def desktop(self, command: str):
        """Start something in the logged-in desktop session. It returns at once and the program keeps running."""
        self._call("desk", self.name, command, timeout=30)

    def put(self, local, remote: str):
        self._call("push", self.name, str(local), remote, timeout=300)

    def get(self, remote: str, local):
        self._call("pull", self.name, remote, str(local), timeout=300)

    def reboot(self):
        self._call("reboot", self.name, timeout=200)

    def key(self, name: str):
        self._call("key", self.name, name, timeout=30)

    def type_password(self):
        """Type the user's password at whatever prompt is open and press Enter."""
        self._call("password", self.name, timeout=30)

    def screenshot(self, path):
        self._call("screenshot", self.name, str(path), timeout=60)
