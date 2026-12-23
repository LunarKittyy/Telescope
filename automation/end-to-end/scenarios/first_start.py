"""A new person's way to the first picture: opens both apps, scans the code on the screen and touches nothing else. Says how long the apps took"""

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
    rig.on_desktop("Streaming over")
    live = time.monotonic()
    rig.on_desktop("Now pick Telescope")
    rig.show_phone(None)
    print(f"      computer ready after {ready - began:.1f} s, scan to live {live - scan:.1f} s", flush=True)
    # The next camera start plays the usual video again
    rig.stop()
    rig.on_desktop("Pick Telescope in your app")
    rig.start()
