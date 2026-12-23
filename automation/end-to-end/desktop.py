"""The computer: the dev desktop on the lab's virtual screen, driven through its accessibility tree and its --action commands."""

import subprocess
from pathlib import Path

from lab import Lab, Trouble, run, wait


class Desktop:
    def __init__(self, lab: Lab, program: Path, camera):
        self.lab, self.program, self.camera = lab, program, camera
        self.profile = lab.folder / "profile"
        self.log = self.profile / "logs" / "telescope.log"
        self.env = {"TELESCOPE_DEV_PROFILE": str(self.profile)}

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

    def quit(self) -> None:
        """Closes the window, as a person does. With no tray in the lab that quits the app."""
        if self.alive:
            self.lab.close_windows()
            wait("The desktop app quitting", lambda: not self.alive, 20)
        self._gone()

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

    @property
    def alive(self) -> bool:
        process = self.lab.running.get("desktop")
        return bool(process) and process.poll() is None

    def action(self, name: str, **settings) -> str:
        done = run(self.program, "--action", name, *(f"{k}={v}" for k, v in settings.items()), env={**self.lab.env, **self.env})
        if done.returncode:
            raise Trouble(f"--action {name}: {done.stderr.strip()}")
        return done.stdout.strip()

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
        found = []

        def walk(node, depth):
            if node is None or depth > 60:
                return
            try:
                name = node.get_name()
                if name:
                    found.append((node.get_role_name(), name, node))
                for i in range(node.get_child_count()):
                    walk(node.get_child_at_index(i), depth + 1)
            except GLib.Error:
                pass  # it left the window while this looked
        root = self._root()
        if root is not None:
            walk(root, 0)
        return found

    def texts(self) -> list:
        return [name for _, name, _ in self.nodes()]

    def find(self, what: str) -> str:
        """The first text in the window that has what in it."""
        return next((name for name in self.texts() if what.lower() in name.lower()), "")

    def place(self, what: str) -> tuple:
        """Where on the screen the first thing with what in its name is: (x, y, width, height)."""
        from gi.repository import Atspi
        for _, name, node in self.nodes():
            if what.lower() in name.lower():
                box = node.get_extents(Atspi.CoordType.WINDOW)
                return box.x, box.y, box.width, box.height
        raise Trouble(f"there's no '{what}' on the desktop")

    def click(self, what: str, seconds: float = 30) -> None:
        """Presses the button with this name, or one that starts with it when it ends in *."""
        def pressed():
            for role, name, node in self.nodes():
                if role == "button" and (name.startswith(what[:-1]) if what.endswith("*") else name == what):
                    return node.do_action(0)
            return False
        wait(f"The '{what}' button on the desktop", pressed, seconds)
