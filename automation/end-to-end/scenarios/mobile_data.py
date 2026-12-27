"""The Wi-Fi loses its internet and Android moves to mobile data: the stream over the Wi-Fi goes on, still over UDP"""


def run(rig):
    rig.pair(cable=False)
    rig.phone.mobile_data(True)
    try:
        rig.start()
        rig.pause(3)
        flow = rig.watch(8)
        rig.notes.append(str(flow))
        if rig.drops() or "fell back to TCP" in rig.desktop.log.read_text(errors="replace"):
            raise rig.failed("the phone's datagrams didn't go over the Wi-Fi")
    finally:
        rig.phone.mobile_data(False)
