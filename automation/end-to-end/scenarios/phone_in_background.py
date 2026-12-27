"""Notifications allowed during a stream: it shows one right away. Stop and Start with the phone app out of sight: the desktop says to bring it to the front"""


def run(rig):
    rig.pair()
    rig.phone.notifications(False)
    rig.phone.open()
    rig.start()
    rig.phone.tap("Allow: Notifications")
    rig.phone.tap("Allow")
    rig.wait("The stream's notification", rig.phone.notified, 10)
    rig.phone.shell("input keyevent KEYCODE_HOME")
    rig.pause(1)
    rig.stop()
    # Android still counts the app as just left before that, and after 10 seconds the phone doesn't answer at all
    rig.pause(4)
    rig.desktop.action("streaming.start_stop", mode="start")
    rig.on_desktop("Couldn't start the phone's camera. Android didn't let the camera start in the background")
    rig.phone.open()
    rig.start()
