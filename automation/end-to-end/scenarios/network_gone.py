"""The Wi-Fi goes for 10 seconds and comes back: so does the picture"""

import time


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.lab.link(False)
    rig.on_desktop("reconnecting")
    time.sleep(10)
    rig.lab.link(True)
    rig.picture(60)
    rig.not_on_desktop("reconnecting")
