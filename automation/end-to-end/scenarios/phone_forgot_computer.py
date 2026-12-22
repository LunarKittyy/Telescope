"""The phone removes the computer: the desktop says so, and pairing again works"""

# The desktop still lists the phone, so it doesn't show it under Found on your network again
KNOWN = "The 'Add sdk*' button on the desktop didn't happen in 30 s"


def run(rig):
    rig.pair(cable=False)
    rig.phone.tap("Manage")
    rig.phone.tap("Remove lab-computer?")
    rig.phone.tap("Remove")
    rig.on_phone("No computers paired")
    rig.on_desktop("Pairing required")
    rig.phone.tap("Back")
    rig.pair_by_code()
    rig.on_desktop("Ready")
    rig.start()
