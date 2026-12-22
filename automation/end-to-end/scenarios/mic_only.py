"""Camera off, microphone on: the sound still arrives and both sides say so"""


def run(rig):
    rig.pair()
    rig.start()
    rig.desktop.action("microphone.on", mode="on")
    rig.hears()
    rig.desktop.action("streaming.camera", mode="off")
    rig.on_desktop("Streaming the mic, camera off")
    rig.on_phone("Streaming the mic, camera off")
    rig.no_picture()
    rig.hears()
    rig.desktop.action("streaming.camera", mode="on")
    rig.picture()
    rig.not_on_phone("camera off")
