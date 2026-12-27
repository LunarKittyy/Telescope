"""Switches Local only on during a stream at 24 fps: the camera opens once more, right away at that rate. Off again without camera access: the sound goes on and the picture returns"""

import re


def run(rig):
    rig.pair()
    rig.start()
    rig.desktop.action("stream.fps", op="set", option="24 fps")
    rig.settle()
    rig.phone.shell("logcat -c")
    rig.phone.tap("Local only - USB")
    rig.pause(8)
    rig.picture()
    log = rig.phone.adb("logcat", "-d", "-s", "CameraStreamService", "CameraSessionController").stdout
    sessions = len(re.findall(r"-> Streaming \(op=startRepeating", log))
    rates = set(re.findall(r"target=(\d+)", log))
    if sessions != 1 or rates != {"24"}:
        raise rig.failed(f"the camera was set up {sessions} times, at {', '.join(sorted(rates))} fps")
    rig.desktop.action("microphone.on", mode="on")
    rig.hears()
    rig.phone.camera_access(False)
    try:
        rig.pause(3)
        rig.phone.tap("Local only - USB")
        rig.pause(5)
        rig.hears()
    finally:
        rig.phone.camera_access(True)
    rig.picture()
