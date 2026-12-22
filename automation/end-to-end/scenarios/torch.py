"""Switches the torch on and off, and asks Android whether it's lit"""

from lab import wait
from session import FRONT


def run(rig):
    rig.pair()
    rig.start()
    # Only the emulator's front camera has a torch
    rig.lens(FRONT)
    rig.no_picture()
    rig.desktop.action("camera.torch", mode="on")
    wait("The phone's torch lighting up", rig.phone.torch)
    rig.desktop.action("camera.torch", mode="off")
    wait("The phone's torch going out", lambda: not rig.phone.torch())
