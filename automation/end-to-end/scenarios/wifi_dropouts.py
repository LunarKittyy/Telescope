"""Half a minute of short dropouts, one every second or so: the picture stutters and the stream holds"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.bad_wifi("bursty-drops", fps=15, freeze=3, late=2)
