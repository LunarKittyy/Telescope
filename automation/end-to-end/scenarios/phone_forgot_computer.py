"""The phone removes the computer: the desktop finds the phone again and pairing it replaces the old entry"""

import json


def phones(rig):
    """The desktop's saved phones, as it wrote them down."""
    return json.loads((rig.desktop.profile / "telescope_config.json").read_text())["plugin_configs"]["connection"]["phones"]


def run(rig):
    rig.pair(cable=False)
    # A phone that is still paired is asked now and then, and never listed
    rig.desktop.click("Your sources")
    rig.pause(15)
    rig.not_on_desktop("Add sdk")
    before = phones(rig)
    rig.phone.tap("Manage")
    rig.phone.tap("Remove lab-computer?")
    rig.phone.tap("Remove")
    rig.on_phone("No computers paired")
    rig.on_desktop("Add sdk")
    rig.pause(15)
    if phones(rig) != before:
        raise rig.failed("the desktop changed the saved phone before anybody pressed Add")
    rig.phone.tap("Back")
    rig.pair_from_found(rig.desktop.click)
    rig.on_desktop("Ready")
    after = phones(rig)
    if [p["id"] for p in after] != [p["id"] for p in before] or after[0]["token"] == before[0]["token"]:
        raise rig.failed(f"the old entry wasn't replaced: {len(before)} phone(s) before, {len(after)} after")
    rig.not_on_desktop("Add sdk")
    rig.start()
