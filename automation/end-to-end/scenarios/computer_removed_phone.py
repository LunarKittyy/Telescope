"""The desktop removes the phone: the phone forgets the computer too, and pairing again works"""


def run(rig):
    rig.pair(cable=False)
    rig.desktop.click("Your sources")
    rig.desktop.click("Remove sdk*")
    rig.desktop.click("Yes")
    rig.on_desktop("No source yet")
    rig.not_on_phone("1 computer paired")
    rig.pair_by_code()
    rig.on_desktop("Ready")
    rig.start()
