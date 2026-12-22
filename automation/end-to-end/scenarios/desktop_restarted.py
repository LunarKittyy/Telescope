"""The desktop is killed while streaming and started again: still paired, and it streams"""


def run(rig):
    rig.pair()
    rig.start()
    rig.desktop.kill()
    # A killed app can't take its adb forwards along, and those aren't what this is about
    rig.phone.adb("forward", "--remove-all")
    # The phone stops filming after a minute without a computer
    rig.on_phone("Not streaming", 90)
    rig.desktop.start()
    rig.on_desktop("Ready")
    rig.start()
