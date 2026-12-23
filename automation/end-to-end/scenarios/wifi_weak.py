"""Half a minute far from the router: a thin link, and the stream hardly suffers"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.bad_wifi("thin-link", fps=20, freeze=1.5, late=1)
