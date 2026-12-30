#!/usr/bin/env python3
"""The real phone app against the real desktop app, with nobody at either.

  rig.py run [SCENARIO ...] [--out FOLDER] [--times 2]
  rig.py list
  rig.py long --for 2h          one stream for that long, and whether memory, files, threads or delays grew
  rig.py cable --vm "ssh ..."   a pretend USB phone in a virtual machine, its cable pulled and put back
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
import longrun  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("what", choices=["run", "list", "long", "cable", "try"])
    parser.add_argument("scenarios", nargs="*")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--times", type=int, default=1)
    parser.add_argument("--for", dest="length", type=longrun.length, default="1h", metavar="2h", help="with long: how long to stream")
    parser.add_argument("--desktop", type=Path, default=REPO / "rust" / "target" / "debug" / "telescope-rs")
    parser.add_argument("--apk", type=Path, default=REPO / "android" / "app" / "build" / "outputs" / "apk" / "dev" / "app-dev.apk")
    parser.add_argument("--sdk", type=Path, default=Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT") or Path.home() / "Android" / "Sdk"))
    parser.add_argument("--image", default="system-images/android-36/google_apis/x86_64")
    parser.add_argument("--memory", type=int, default=2560, help="the emulator's, in MB")
    parser.add_argument("--gpu", default="swiftshader_indirect", help="what the emulator draws with: host is this computer's graphics card")
    parser.add_argument("--software", action="store_true", help="hide this computer's graphics card and draw on the processor (lavapipe), which is a lot slower")
    parser.add_argument("--camera", help="a spare v4l2loopback device to go through, instead of the stand-in")
    parser.add_argument("--vm", help="with cable: the whole ssh command that gets into a Fedora virtual machine")
    parser.add_argument("--seed", type=int, default=1, help="with a_day: which day")
    parser.add_argument("--steps", type=int, help="with a_day: how many steps instead of a few minutes")
    parser.add_argument("--often", action="append", metavar="'by hand'", help="with a_day: a step to do ten times as often, more than one with more of these")
    parser.add_argument("--kind", choices=["long", "fast", "bad", "new"], default="", help="with a_day: one app open all day and what grew, hands with no pause, a full drive, a slow settings folder, sleep and the like, or somebody new with an empty home")
    parser.add_argument("--home", metavar="5.4.1", help="with a_day: start with the settings of this release, one of rust/fixtures/homes")
    parser.add_argument("--vision", type=Path, help="Telescope-vision-linux-*.zip from a release, for the effects that find people in a_day and first_download")
    parser.add_argument("--no-phone", action="store_true", help="with try and a_day: the desktop alone, no emulator")
    args = parser.parse_args()
    from session import Session, scenarios
    if args.what == "list":
        for name, about in scenarios().items():
            print(f"{name:20} {about}")
        return 0
    if args.what == "cable":
        import cable
        if not args.vm:
            parser.error("cable needs --vm, see README.md")
        try:
            return cable.in_machine(args.vm, args.desktop, args.out or Path(tempfile.mkdtemp(prefix="telescope-cable-", dir=os.environ.get("TELESCOPE_RIG_FOLDER"))), args.scenarios)
        except (lab.Trouble, OSError, subprocess.SubprocessError) as e:
            print(f"The run stopped: {e}")
            return 2
    if lab.INSIDE not in os.environ:
        if args.camera and (who := lab.others_using(args.camera)):
            print(f"{args.camera} is in use by {who}")
            return 2
        return lab.enter([sys.executable, *sys.argv], args.camera, args.software)
    lab.end_with_parent()
    out = args.out or Path(tempfile.mkdtemp(prefix="telescope-rig-", dir=os.environ.get("TELESCOPE_RIG_FOLDER")))
    session = Session(args, out.resolve())
    try:
        session.open()
        if args.what == "try":
            import code
            code.interact(banner="", local={"rig": session, "phone": session.phone, "desktop": session.desktop, "lab": session.lab, "camera": session.camera})
            return 0
        if args.what == "long":
            return longrun.run(session, args.length, session.out)
        return session.run(args.scenarios or list(scenarios()), args.times)
    except (lab.Trouble, OSError, subprocess.SubprocessError) as e:
        print(f"The run stopped: {e}\nLogs are in {out}")
        return 2
    finally:
        session.close()


if __name__ == "__main__":
    sys.exit(main())
