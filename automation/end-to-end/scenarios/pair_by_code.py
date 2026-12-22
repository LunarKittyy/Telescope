"""Pairs over Wi-Fi with the six digits, then streams"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.on_phone("over Wi-Fi")
