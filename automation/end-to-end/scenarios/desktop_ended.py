"""The desktop is ended by a terminate signal while streaming, as at a logout: its adb forwards go with it"""


def run(rig):
    rig.pair()
    rig.start()
    if not rig.phone.forwards():
        raise rig.failed("streaming over the cable opened no adb forward")
    rig.desktop.terminate()
    if left := rig.phone.forwards():
        raise rig.failed(f"{len(left)} adb forwards left after the terminate signal: {left[0]}")
    rig.desktop.start()
    rig.on_desktop("Ready")
