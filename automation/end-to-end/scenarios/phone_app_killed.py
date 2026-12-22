"""The phone app is killed while streaming and opened again: the desktop says so, and its Start button brings the stream back"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.phone.kill()
    rig.on_desktop("reconnecting")
    rig.phone.open()
    rig.on_desktop("The phone stopped streaming", 60)
    rig.desktop.click("Start")
    rig.picture()
    rig.not_on_desktop("The phone stopped streaming")
