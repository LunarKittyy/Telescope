"""The desktop is killed while streaming and started again: still paired, and it streams"""


def run(rig):
    rig.pair()
    rig.start()
    rig.desktop.kill()
    # The phone stops filming after a minute without a computer
    rig.on_phone("Not streaming", 90)
    rig.desktop.start()
    rig.on_desktop("Ready")
    rig.start()
