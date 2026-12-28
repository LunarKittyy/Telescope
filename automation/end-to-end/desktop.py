"""The computer: the dev desktop on the lab's virtual screen, driven through its accessibility tree and its --action commands."""

import os
import re
import shutil
import signal
import subprocess
import threading
import time
from pathlib import Path

from lab import Lab, Trouble, run, wait


class Restarted:
    """An app that started itself. Its parent is gone, so it's this process's child: the first one in the lab."""

    def __init__(self, pid: int):
        self.pid, self.returncode = pid, None

    @classmethod
    def find(cls, program: Path, old: int):
        for folder in Path("/proc").iterdir():
            try:
                if folder.name.isdigit() and int(folder.name) != old and Path(os.readlink(folder / "exe")) == program and b"--restarted" in (folder / "cmdline").read_bytes():
                    return cls(int(folder.name))
            except OSError:
                continue
        return None

    def poll(self) -> int | None:
        if self.returncode is None:
            try:
                pid, status = os.waitpid(self.pid, os.WNOHANG)
            except ChildProcessError:
                if not Path(f"/proc/{self.pid}").exists():
                    self.returncode = 0
            else:
                if pid:
                    self.returncode = os.waitstatus_to_exitcode(status)
        return self.returncode

    def wait(self, seconds: float | None = None) -> int:
        until = time.monotonic() + (seconds or 1 << 30)
        while self.poll() is None:
            if time.monotonic() > until:
                raise subprocess.TimeoutExpired("the restarted app", seconds)
            time.sleep(0.05)
        return self.returncode

    def send_signal(self, number: int) -> None:
        if self.poll() is None:
            os.kill(self.pid, number)

    def terminate(self) -> None:
        self.send_signal(signal.SIGTERM)

    def kill(self) -> None:
        self.send_signal(signal.SIGKILL)


class Desktop:
    def __init__(self, lab: Lab, program: Path, camera):
        self.lab, self.program, self.camera = lab, program, camera
        self.profile = lab.folder / "profile"
        self.log = self.profile / "logs" / "telescope.log"
        self.env = {"TELESCOPE_DEV_PROFILE": str(self.profile)}
        self.asleep = False

    def fresh(self, cable: bool = True) -> None:
        """Quits, forgets everything and starts again. cable: whether it may use adb, as with USB debugging on."""
        self.quit()
        self.env["TELESCOPE_ADB"] = str(self.lab.sdk / "platform-tools" / "adb") if cable else "/nonexistent"
        if self.profile.exists():
            subprocess.run(["rm", "-r", "--", str(self.profile)], check=True)
        self.profile.mkdir(parents=True)
        self.start()

    def start(self) -> None:
        self.lab.start("desktop", self.program, "--device", self.camera.device, env={**self.env, **self.camera.env})
        wait("The desktop's window", self.window, 60)

    def quit(self) -> bool:
        """Closes the window, as a person does. With no tray in the lab that quits the app, after a question while it streams. Gives whether it asked."""
        asked = False
        if self.alive:
            asked = wait("The desktop app quitting or asking about it", self._close, 20, pause=0) == "yes"
            if asked:
                self.click("Quit")
                wait("The desktop app quitting after Quit was pressed", lambda: not self.alive, 20)
        self._gone()
        return asked

    def _close(self) -> str:
        """Presses the close button, and gives what came of it: "yes" for a question, "no" for an app that quit, nothing for a window that wasn't on screen yet."""
        self.lab.close_windows()
        until = time.monotonic() + 5
        while time.monotonic() < until:
            if not self.alive:
                return "no"
            if self._asks_to_quit():
                return "yes"
            time.sleep(0.2)
        return ""

    def _asks_to_quit(self) -> bool:
        try:
            return "Quit Telescope?" in self.texts()
        except Exception:
            # The app ended while its window was being read
            return False

    def _gone(self) -> None:
        self.lab.stop("desktop")
        self.camera.restart()

    def terminate(self) -> None:
        """Ends it with a terminate signal, as a logout or shutdown does."""
        if process := self.lab.running.get("desktop"):
            process.terminate()
            try:
                process.wait(20)
            except subprocess.TimeoutExpired:
                raise Trouble("the desktop didn't end on a terminate signal") from None
        self._gone()

    def kill(self) -> None:
        if process := self.lab.running.get("desktop"):
            process.kill()
            process.wait()
        self._gone()

    def follow_restart(self, press, seconds: float = 30) -> None:
        """Does what makes the app start itself again, and goes on with the new one."""
        old = self.lab.running["desktop"]
        press()
        wait("The desktop app ending for its restart", lambda: old.poll() is not None, seconds)
        self.camera.restart()
        self.lab.running["desktop"] = wait("The desktop app starting itself again", lambda: Restarted.find(self.program, old.pid), seconds)
        wait("The restarted desktop's window", self.window, 60)

    def sleep(self) -> None:
        """Freezes the app and takes the computer off the network, as when its lid is shut. The phone isn't told."""
        self.asleep = True
        self.lab.computer(False)
        self.lab.running["desktop"].send_signal(signal.SIGSTOP)

    def wake(self) -> None:
        """The app goes on right away and the network follows a moment later."""
        if self.asleep:
            self.asleep = False
            self.lab.running["desktop"].send_signal(signal.SIGCONT)
            time.sleep(3)
            self.lab.computer(True)

    @property
    def alive(self) -> bool:
        process = self.lab.running.get("desktop")
        return bool(process) and process.poll() is None

    def use(self) -> dict:
        """What the app takes up right now: memory and graphics memory in MB, open files and threads."""
        if not self.alive:
            raise Trouble("the desktop app quit")
        process = Path(f"/proc/{self.lab.running['desktop'].pid}")

        def megabytes(text: str, *names) -> float:
            size = {"kB": 1 / 1024, "KiB": 1 / 1024, "MiB": 1, "GiB": 1024}
            return sum(int(line.split()[1]) * size.get(line.split()[-1], 1 / 1048576) for line in text.splitlines() if line.split(":")[0] in names)
        # Each open of the graphics card is a client with memory of its own, and one client can have several files
        cards = {}
        for file in (process / "fdinfo").iterdir():
            try:
                text = file.read_text()
            except OSError:
                continue
            if client := re.search(r"drm-client-id:\s*(\d+)", text):
                cards[client[1]] = megabytes(text, "drm-resident-vram", "drm-resident-gtt", "drm-resident-system0", "drm-resident-vram0")
                if cards[client[1]] > 2000:
                    print(f"     {file.name}: " + ", ".join(" ".join(line.split()) for line in text.splitlines() if "drm-" in line), flush=True)
        return {"memory": megabytes((process / "smaps_rollup").read_text(), "Pss_Anon", "SwapPss"), "graphics memory": sum(cards.values()),
                "files": len(list((process / "fd").iterdir())), "threads": len(list((process / "task").iterdir()))}

    def action(self, name: str, /, **settings) -> str:
        late = threading.Timer(3, self.write_stacks)
        late.start()
        try:
            done = run(self.program, "--action", name, *(f"{k}={v}" for k, v in settings.items()), env={**self.lab.env, **self.env})
        finally:
            late.cancel()
        if done.returncode:
            raise Trouble(f"--action {name}: {done.stderr.strip()}")
        return done.stdout.strip()

    def write_stacks(self) -> None:
        """What every thread of an app that's slow to answer is at, next to its log. Needs gdb."""
        path = self.lab.logs / f"stacks-{time.strftime('%H%M%S')}.txt"
        if self.alive and shutil.which("gdb"):
            with open(path, "w") as out:
                subprocess.run(["gdb", "-p", str(self.lab.running["desktop"].pid), "-batch", "-ex", "thread apply all bt 25"], stdout=out, stderr=subprocess.DEVNULL, timeout=60, check=False)
            print(f"     no answer for 3 s, what the app is at is in {path.name}", flush=True)

    # The accessibility tree, as a screen reader sees it

    def _root(self):
        import gi
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi, GLib
        # It complains about every change in the window
        GLib.log_set_handler("dbind", GLib.LogLevelFlags.LEVEL_MASK, lambda *_: None)
        desk = Atspi.get_desktop(0)
        for i in range(desk.get_child_count()):
            app = desk.get_child_at_index(i)
            if app is not None and app.get_process_id() == self.lab.running["desktop"].pid:
                return app
        return None

    def window(self) -> bool:
        if not self.alive:
            raise Trouble(f"The desktop app quit at its start, see {self.lab.logs / 'desktop.log'}")
        try:
            return len(self.nodes()) > 20
        except Exception:
            return False

    def nodes(self) -> list:
        """(role, name, node) of everything that has a name."""
        from gi.repository import GLib
        for tries_left in reversed(range(5)):
            try:
                return self._walk(self._root(), 0)
            except GLib.GError:
                # Something left the window while it was being read
                if not tries_left:
                    raise
        return []

    def _walk(self, node, depth: int) -> list:
        if node is None or depth > 60:
            return []
        found = [(node.get_role_name(), name, node)] if (name := node.get_name()) else []
        for i in range(node.get_child_count()):
            found += self._walk(node.get_child_at_index(i), depth + 1)
        return found

    def texts(self) -> list:
        return [name for _, name, _ in self.nodes()]

    def find(self, what: str) -> str:
        """The first text in the window that has what in it, from the start of a word: "Already" isn't "Ready"."""
        return next((name for name in self.texts() if re.search(r"\b" + re.escape(what), name, re.I)), "")

    def place(self, what: str) -> tuple:
        """Where on the screen the first thing with what in its name is: (x, y, width, height)."""
        from gi.repository import Atspi
        for _, name, node in self.nodes():
            if what.lower() in name.lower():
                box = node.get_extents(Atspi.CoordType.WINDOW)
                return box.x, box.y, box.width, box.height
        raise Trouble(f"there's no '{what}' on the desktop")

    def click(self, what: str, seconds: float = 30) -> None:
        """Presses the newest button, switch or list entry with this name, or one that starts with it when it ends in *."""
        wait(f"The '{what}' button on the desktop", lambda: self.still_there(lambda: (found := self._buttons(what)) and found[-1].do_action(0)), seconds)

    def open_list(self, opens: str, what: str) -> None:
        """Presses the button that opens a list and waits for an entry of it, also when the window behind has a button with that name."""
        wait(f"The '{opens}' button on the desktop", lambda: self._buttons(opens), 30)
        before = len(self._buttons(what))
        self.click(opens)
        wait(f"'{what}' in the list behind '{opens}'", lambda: len(self._buttons(what)) > before, 30)

    def click_in_list(self, opens: str, what: str) -> None:
        """Opens a list and presses an entry of it. With a * at the end the one with just that name goes first."""
        exact = what.removesuffix("*")
        before = len(self._buttons(exact))
        self.open_list(opens, what)
        self.click(exact if len(self._buttons(exact)) > before else what)

    def can_press(self, what: str) -> bool:
        """Whether the button click() would press is there and not dimmed."""
        from gi.repository import Atspi
        return bool(self.still_there(lambda: (found := self._buttons(what)) and found[-1].get_state_set().contains(Atspi.StateType.SENSITIVE)))

    @staticmethod
    def still_there(does):
        """What does() gives, or nothing when the part of the window it was about just went."""
        from gi.repository import GLib
        try:
            return does()
        except GLib.GError:
            return None

    def _buttons(self, what: str) -> list:
        return [node for role, name, node in self.nodes()
                if role in ("button", "list item", "radio button", "toggle button", "combo box") and (name.startswith(what[:-1]) if what.endswith("*") else name == what)]
