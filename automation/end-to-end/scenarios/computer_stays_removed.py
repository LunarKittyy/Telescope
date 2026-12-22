"""A computer removed on the phone stays removed with the cable in, until somebody pairs it again"""


def stays_removed(rig, when):
    # The desktop asks the phone every 10 s whether it still knows this computer and offers every 4 s
    for _ in range(5):
        rig.pause(5)
        if rig.phone.find("1 computer paired"):
            raise rig.failed(f"the phone paired again by itself {when}")


def run(rig):
    rig.pair()
    rig.phone.tap("Manage")
    rig.phone.tap("Remove lab-computer?")
    rig.phone.tap("Remove")
    rig.on_phone("No computers paired")
    rig.phone.tap("Back")
    stays_removed(rig, "after the computer was removed on it")
    # Removed on the desktop too, which then takes it for a new phone
    rig.desktop.click("Your sources")
    rig.desktop.click("Remove sdk*")
    rig.desktop.click("Yes")
    rig.on_desktop("No source yet")
    rig.desktop.quit()
    rig.desktop.start()
    stays_removed(rig, "after the desktop removed it too")
    for step in ("Add a source", "Android", "Telescope app"):
        rig.desktop.click(step)
    rig.desktop.click("Pair sdk*")
    rig.on_phone("1 computer paired")
