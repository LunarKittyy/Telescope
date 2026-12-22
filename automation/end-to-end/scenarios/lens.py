"""Switches to the front camera and back"""


def run(rig):
    rig.pair()
    rig.start()
    rig.lens("Auto F/~26mm")
    rig.no_picture()
    rig.lens("~13mm")
    rig.picture()
