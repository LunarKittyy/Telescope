#!/usr/bin/env python3
"""tools/install.sh --install and --uninstall with a pretend download, in a home folder of its own."""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[2] / "tools" / "install.sh"
CURL = '#!/bin/sh\nwhile [ $# -gt 0 ]; do [ "$1" = -o ] && out=$2; shift; done\ncp "$FAKE_APP" "$out"\n'
# The script waits 3 s to see whether a start lasts
SLEEP = "#!/bin/sh\nexec /bin/sleep 0.4\n"
# Without FUSE the runtime can't mount the file and says so; unpacked it starts
NO_FUSE = '[ -n "$APPIMAGE_EXTRACT_AND_RUN" ] || { echo "Cannot mount AppImage" >&2; exit 127; }\n'


class InstallTest(unittest.TestCase):
    def install(self, app):
        home = Path(tempfile.mkdtemp())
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


class UninstallTest(unittest.TestCase):
    def test_its_menu_entries_go_and_a_copy_under_another_name_is_named_and_kept(self):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home, True)
        (home / "bin").mkdir()
        # Nothing here may ask for a password or touch this computer's own system files
        for name in ("pkexec", "sudo"):
            (home / "bin" / name).write_text("#!/bin/sh\n")
            (home / "bin" / name).chmod(0o755)
        (home / "Applications").mkdir()
        other = home / "Applications" / "Telescope-5.0.AppImage"
        other.write_text("")
        entries = home / ".local" / "share" / "applications"
        entries.mkdir(parents=True)
        for name in ("telescope", "io.github.LunarKittyy.telescope"):
            (entries / f"{name}.desktop").write_text(f"Exec={home}/Applications/Telescope-x86_64.AppImage\n")
        env = {k: v for k, v in os.environ.items() if not k.startswith("XDG_")}
        env.update(HOME=str(home), PATH=f"{home / 'bin'}:{env['PATH']}")
        said = subprocess.run(["bash", str(SCRIPT), "--uninstall"], capture_output=True, text=True, timeout=30, env=env)
        self.assertEqual(said.returncode, 0, said.stdout + said.stderr)
        self.assertIn(f"  {other}", said.stdout)
        self.assertTrue(other.exists())
        self.assertEqual(list(entries.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
