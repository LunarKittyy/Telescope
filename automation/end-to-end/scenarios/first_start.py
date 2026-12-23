"""A new person's way to the first picture: opens both apps, scans the code on the screen and presses Start streaming. Says how long the apps took"""

import time


def run(rig):
    began = time.monotonic()
    rig.desktop.fresh(cable=False)
    rig.on_desktop("QR code that connects")
    ready = time.monotonic()
    rig.phone.fresh(allowed=False)
    rig.show_phone("QR code that connects")
    scan = time.monotonic()
    rig.phone.tap("Scan the code")
    rig.phone.tap("While using the app")
    # The camera waits for the person: both say what to press
    rig.on_desktop("Top right of this window")
    connected = time.monotonic()
    rig.on_phone("Press Start streaming on the computer")
    time.sleep(3)
    if rig.desktop.find("Streaming over"):
        raise rig.failed("the camera started without anyone pressing Start streaming")
    # The next camera start plays the usual video again
    rig.show_phone(None)
    pressed = time.monotonic()
    rig.desktop.click("Start streaming")
    rig.on_desktop("Streaming over")
    live = time.monotonic()
    rig.on_desktop("Now pick Telescope")
    print(f"      computer ready after {ready - began:.1f} s, scan to connected {connected - scan:.1f} s, Start to live {live - pressed:.1f} s", flush=True)
    rig.stop()
    rig.on_desktop("Pick Telescope in your app")
    rig.start()
