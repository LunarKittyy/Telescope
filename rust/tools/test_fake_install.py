#!/usr/bin/env python3
"""tools/install.sh --install and --uninstall with a pretend download, in a home folder of its own."""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

APP = "Telescope-x86_64.AppImage"
SCRIPT = Path(__file__).resolve().parents[2] / "tools" / "install.sh"
CURL = '#!/bin/sh\nwhile [ $# -gt 0 ]; do [ "$1" = -o ] && out=$2; shift; done\ncp "$FAKE_APP" "$out"\n'
# The script waits 3 s to see whether a start lasts
SLEEP = "#!/bin/sh\nexec /bin/sleep 0.4\n"
# Without FUSE the runtime can't mount the file and says so; unpacked it starts
NO_FUSE = '[ -n "$APPIMAGE_EXTRACT_AND_RUN" ] || { echo "Cannot mount AppImage" >&2; exit 127; }\n'


class InstallTest(unittest.TestCase):
    def install(self, app, home=None):
        home = home or Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home, True)
        (home / "bin").mkdir()
        for name, text in (("bin/curl", CURL), ("bin/sleep", SLEEP), ("app", "#!/bin/sh\n" + app)):
            (home / name).write_text(text)
            (home / name).chmod(0o755)
        env = dict(os.environ, HOME=str(home), FAKE_APP=str(home / "app"), PATH=f"{home / 'bin'}:{os.environ['PATH']}")
        result = subprocess.run(["bash", str(SCRIPT), "--install"], capture_output=True, text=True, timeout=30, env=env)
        self.assertTrue((home / "Applications" / "Telescope-x86_64.AppImage").is_file())
        return result.returncode, result.stdout

    def test_another_open_copy_isnt_called_a_failed_start(self):
        for app in ("exit 0\n", NO_FUSE + "exit 0\n"):
            with self.subTest(app=app):
                code, said = self.install(app)
                self.assertEqual(code, 0, said)
                self.assertIn("already open", said)
                self.assertNotIn("didn't start. Its error", said)

    def test_a_start_that_fails_still_shows_its_error(self):
        code, said = self.install("echo libfoo is missing >&2; exit 1\n")
        self.assertEqual(code, 1)
        self.assertIn("libfoo is missing", said)
        self.assertNotIn("already open", said)

    def test_a_start_that_keeps_running_says_nothing_more(self):
        code, said = self.install("exec /bin/sleep 3 >/dev/null 2>&1\n")
        self.assertEqual((code, said.splitlines()[-1]), (0, "Telescope installed. Launching..."))

    def test_an_unfinished_update_cant_put_the_old_version_back(self):
        home = Path(tempfile.mkdtemp())
        folder = home / "Applications"
        self.put_update(folder, APP)
        self.install("exit 0\n", home)
        self.assertEqual([p.name for p in folder.iterdir()], [APP])

    def test_another_appimages_update_stays(self):
        home = Path(tempfile.mkdtemp())
        folder = home / "Applications"
        self.put_update(folder, "Telescope-5.0.AppImage")
        self.install("exit 0\n", home)
        self.assertEqual(sorted(p.name for p in folder.iterdir()), [".previous", ".update-failed", ".update.json", APP])

    def put_update(self, folder, name):
        (folder / ".previous").mkdir(parents=True)
        (folder / ".previous" / name).write_text("the version before")
        (folder / ".update.json").write_text('{"appimage":"%s","entries":["%s"],"platform":"linux","started":true,"state":"trial"}' % (name, name))
        (folder / ".update-failed").write_text('{"build":7}')


class UninstallTest(unittest.TestCase):
    def setUp(self):
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home, True)
        (self.home / "bin").mkdir()
        # Nothing here may ask for a password or touch this computer's own system files
        for name in ("pkexec", "sudo"):
            (self.home / "bin" / name).write_text("#!/bin/sh\n")
            (self.home / "bin" / name).chmod(0o755)
        (self.home / "Applications").mkdir()
        self.data = self.home / ".local" / "share"
        self.entries = self.data / "applications"
        self.entries.mkdir(parents=True)
        for name in ("telescope", "io.github.LunarKittyy.telescope"):
            (self.entries / f"{name}.desktop").write_text(f"Exec={self.home}/Applications/{APP}\n")
        for pack in ("vision", "matting"):
            (self.data / "telescope" / pack).mkdir(parents=True)

    def uninstall(self, home=None):
        env = {k: v for k, v in os.environ.items() if not k.startswith("XDG_")}
        env.update(HOME=str(home or self.home), PATH=f"{self.home / 'bin'}:{env['PATH']}")
        said = subprocess.run(["bash", str(SCRIPT), "--uninstall"], capture_output=True, text=True, timeout=30, env=env)
        self.assertEqual(said.returncode, 0, said.stdout + said.stderr)
        return said.stdout

    def test_its_menu_entries_go_and_a_copy_under_another_name_is_named_and_kept(self):
        other = self.home / "Applications" / "Telescope-5.0.AppImage"
        other.write_text("")
        self.assertIn(f"  {other}", self.uninstall())
        self.assertTrue(other.exists())
        self.assertEqual(list(self.entries.iterdir()), [])
        self.assertTrue((self.data / "telescope" / "vision").exists(), "the other copy uses the downloads too")

    def test_nothing_big_is_left_behind(self):
        previous = self.home / "Applications" / ".previous"
        previous.mkdir()
        (previous / APP).write_text("the version before")
        # Other tests and the real app can run on this computer, which counts as another copy
        if "didn't put these there" not in self.uninstall():
            self.assertFalse((self.data / "telescope").exists())
        self.assertEqual(list((self.home / "Applications").iterdir()), [])

    def test_a_home_behind_a_link_is_cleaned_like_any_other(self):
        link = self.home.with_name(self.home.name + "-link")
        link.symlink_to(self.home)
        self.addCleanup(link.unlink)
        app = self.home / "Applications" / APP
        shutil.copy(shutil.which("sleep"), app)
        running = subprocess.Popen([str(app), "30"])
        self.addCleanup(running.wait)
        self.addCleanup(running.kill)
        self.uninstall(link)
        self.assertIsNotNone(running.poll(), "the running copy wasn't stopped")
        self.assertEqual(list(self.entries.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
