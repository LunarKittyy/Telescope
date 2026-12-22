"""Zooms in to 2x and back out"""


def run(rig):
    rig.pair()
    rig.start()
    before = rig.picture().scale
    rig.desktop.action("transforms.zoom", op="set", value=2)
    rig.settle()
    rig.close_to("The zoom in the picture", rig.picture().scale / before, 2, 0.05)
    rig.desktop.action("transforms.zoom", op="reset")
    rig.settle()
    rig.close_to("The zoom in the picture", rig.picture().scale / before, 1, 0.03)
