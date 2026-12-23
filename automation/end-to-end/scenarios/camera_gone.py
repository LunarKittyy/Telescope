"""Camera access off for two minutes, then a crash of Android's camera service: stream and sound carry on and the picture returns"""

import time

BANNER = "Camera access is switched off on the phone"


def run(rig):
    rig.pair()
    rig.start()
    rig.desktop.action("microphone.on", mode="on")
    rig.hears()
    starts = rig.phone.starts()
    rig.phone.camera_access(False)
    try:
        rig.on_desktop(BANNER)
        rig.on_phone("Camera access is switched off")
        until = time.monotonic() + 120
        while time.monotonic() < until:
            rig.hears()
            if not rig.desktop.find(BANNER):
                raise rig.failed(f"the banner left with the camera still off, the desktop shows {rig.desktop.texts()[:40]}")
            if wrong := rig.desktop.find("Can't reach"):
                raise rig.failed(f"the desktop says '{wrong}' while the phone answers")
            rig.pause(3)
    finally:
        rig.phone.camera_access(True)
    rig.picture()
    rig.not_on_desktop(BANNER)
    rig.not_on_phone("Camera access is switched off")
    rig.phone.crash_camera()
    rig.pause(2)
    rig.picture()
    rig.hears()
    rig.not_on_desktop("camera stopped working")
    if rig.phone.starts() != starts:
        raise rig.failed("the desktop started the stream again")
