"""The computer sleeps while streaming. After 20 s the stream comes back by itself. After 75 s the phone has stopped filming, and Start brings it back"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.desktop.sleep()
    rig.pause(20)
    rig.desktop.wake()
    rig.picture(40)
    rig.not_on_desktop("reconnecting")
    rig.desktop.sleep()
    # The phone stops after a minute without a computer
    rig.pause(75)
    rig.on_phone("Not streaming")
    rig.desktop.wake()
    rig.on_desktop("The phone stopped streaming", 60)
    rig.start()
    rig.not_on_desktop("The phone stopped streaming")
