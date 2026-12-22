"""Stops from the desktop, starts again, stops from the phone"""


def run(rig):
    rig.pair()
    rig.start()
    rig.stop()
    rig.on_desktop("Not streaming")
    rig.on_phone("Not streaming")
    rig.no_picture()
    rig.start()
    rig.phone.tap("Stop streaming")
    rig.on_phone("Not streaming")
    rig.on_desktop("Not streaming")
    rig.no_picture()
