#!/usr/bin/env python3
"""The real phone app against the real desktop app, with nobody at either.

  rig.py run [SCENARIO ...] [--out FOLDER] [--times 2]
  rig.py list
  rig.py try                    both apps up and a Python prompt with rig, phone and desktop

README.md says what it needs and what it checks."""

import argparse
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(HERE))
import lab  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=["run", "list", "try"])
    parser.add_argument("scenarios", nargs="*")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--times", type=int, default=1)
    parser.add_argument("--desktop", type=Path, default=REPO / "rust" / "target" / "debug" / "telescope-rs")
    parser.add_argument("--apk", type=Path, default=REPO / "android" / "app" / "build" / "outputs" / "apk" / "dev" / "app-dev.apk")
    parser.add_argument("--sdk", type=Path, default=Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT") or Path.home() / "Android" / "Sdk"))
    parser.add_argument("--image", default="system-images/android-36/google_apis/x86_64")
    parser.add_argument("--memory", type=int, default=2560, help="the emulator's, in MB")
    parser.add_argument("--camera", help="a spare v4l2loopback device to go through, instead of the stand-in")
    parser.add_argument("--no-phone", action="store_true", help="with try: the desktop alone, no emulator")
    args = parser.parse_args()
    from session import Session, scenarios
    if args.what == "list":
        for name, about in scenarios().items():
            print(f"{name:20} {about}")
        return 0
    if lab.INSIDE not in os.environ:
        if args.camera and (who := lab.others_using(args.camera)):
            print(f"{args.camera} is in use by {who}")
            return 2
        return lab.enter([sys.executable, *sys.argv], args.camera)
    lab.end_with_parent()
    out = args.out or Path(tempfile.mkdtemp(prefix="telescope-rig-", dir=os.environ.get("TELESCOPE_RIG_FOLDER")))
    session = Session(args, out.resolve())
    try:
        session.open()
        if args.what == "try":
            import code
            code.interact(banner="", local={"rig": session, "phone": session.phone, "desktop": session.desktop, "lab": session.lab, "camera": session.camera})
            return 0
        return session.run(args.scenarios or list(scenarios()), args.times)
    except (lab.Trouble, OSError, subprocess.SubprocessError) as e:
        print(f"The run stopped: {e}\nLogs are in {out}")
        return 2
    finally:
        session.close()


if __name__ == "__main__":
    sys.exit(main())
