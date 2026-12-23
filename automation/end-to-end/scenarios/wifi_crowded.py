"""Half a minute on a crowded 2.4 GHz channel: the picture falls behind and catches up"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.bad_wifi("crowded-24ghz", fps=12, freeze=5, late=8)
