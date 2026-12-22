"""The desktop is killed while streaming: its next start removes the adb forwards it left and no others"""


def run(rig):
    rig.pair()
    rig.start()
    ours = set(rig.phone.forwards())
    # Another program's forward, which has to stay
    other = rig.phone.adb("forward", "tcp:0", "tcp:9999").stdout.strip()
    theirs = set(rig.phone.forwards()) - ours
    rig.desktop.kill()
    left = set(rig.phone.forwards()) - theirs
    if not left:
        raise rig.failed("a killed desktop left no forward, so this shows nothing")
    rig.desktop.start()
    rig.wait("The forwards from before the kill going away", lambda: not left & set(rig.phone.forwards()))
    if not theirs <= set(rig.phone.forwards()):
        raise rig.failed("another program's forward was removed")
    rig.on_desktop("Ready")
    rig.phone.adb("forward", "--remove", f"tcp:{other}")
