"""The router gives the phone another address while it streams: the desktop finds it there and the stream goes on"""


def run(rig):
    rig.pair(cable=False)
    rig.start()
    old = rig.phone.address
    rig.on_desktop(old)
    rig.phone.new_address()
    rig.on_desktop(rig.phone.address, 40)
    rig.picture(40)
    rig.not_on_desktop("reconnecting")
    # The new one was kept: the next stream starts there too
    rig.stop()
    rig.no_picture()
    rig.start()
