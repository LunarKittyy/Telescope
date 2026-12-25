"""Streams over Wi-Fi, by UDP without anyone switching it on, and shows every frame"""

import time
from pathlib import Path


def datagrams() -> int:
    """How many the computer got so far. Next to nothing but the video comes by UDP in the lab."""
    names, numbers = (line.split() for line in Path("/proc/net/snmp").read_text().splitlines() if line.startswith("Udp:"))
    return int(dict(zip(names, numbers))["InDatagrams"])


def run(rig):
    rig.pair(cable=False)
    rig.start()
    rig.on_phone("over Wi-Fi")
    before = datagrams()
    time.sleep(3)
    got = datagrams() - before
    if got < 90:
        raise AssertionError(f"{got} datagrams in 3 s, so the video doesn't come by UDP")
    numbers = {s.number for s in rig.seen(2) if s and s.number is not None}
    if len(numbers) < 40:
        raise AssertionError(f"{len(numbers)} different frames in 2 s")
