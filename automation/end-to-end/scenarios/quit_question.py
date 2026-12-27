"""Closes the desktop's window: it quits right away, and asks first while it streams"""


def run(rig):
    rig.pair()
    if rig.desktop.quit():
        raise rig.failed("the desktop asked before quitting without a stream")
    rig.desktop.start()
    rig.on_desktop("Ready")
    rig.start()
    if not rig.desktop.quit():
        raise rig.failed("the desktop quit without asking while it streamed")
    rig.desktop.start()
    rig.on_desktop("Ready")
