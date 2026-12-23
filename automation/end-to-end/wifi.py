"""The Wi-Fi between the phone and the computer: passes packets on as one of the profiles in ../smoothness/profiles.py says.

lab.py starts it as a process of its own and writes a profile's name, or "good" for a perfect link, to its input to switch."""

import fcntl
import os
import socket
import struct
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "smoothness"))
from linkemu import IFF_NO_PI, TUNSETIFF, Link  # noqa: E402
from profiles import PROFILES  # noqa: E402

IFF_TAP, ETH_P_ALL, SOL_PACKET, PACKET_IGNORE_OUTGOING = 0x0002, 3, 263, 23
HOURS = 24  # how far ahead the stalls are drawn


def computer_end(name: str) -> int:
    fd = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
    fcntl.ioctl(fd, TUNSETIFF, struct.pack("16sH", name.encode(), IFF_TAP | IFF_NO_PI))
    return fd


def phone_end(name: str) -> socket.socket:
    """The other side of the network device the emulator holds."""
    end = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, 0)
    end.setsockopt(SOL_PACKET, PACKET_IGNORE_OUTGOING, 1)
    end.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
    end.bind((name, ETH_P_ALL))
    end.setblocking(False)
    return end


def as_here(name: str) -> dict:
    """The profile, with bursts of lost packets that end in time. Counted in packets only, one lasts for seconds when TCP is down to a single try at a time, and the stream drops at random."""
    ways = PROFILES.get(name, {})
    return {way: spec | {"burst": spec["burst"] | {"longest_ms": 300}} if way in ("up", "down") and "burst" in spec else spec for way, spec in ways.items()}


def main() -> None:
    computer, phone = sys.argv[1:]
    desk_fd, end = computer_end(computer), phone_end(phone)
    subprocess.run(["ip", "link", "set", computer, "up"], check=True)
    commands = os.fdopen(sys.stdin.fileno(), "rb", buffering=0)
    name, link = "good", Link({}, 1, 0, desk_fd, end.fileno())
    print("ready", flush=True)
    while True:
        if link.pass_on(commands.fileno()):
            line = commands.readline().decode().strip()
            if not line:
                return
            # What is still on its way arrives before anything sent over the new link
            link.let_out(float("inf"))
            print(f"{name}: up {link.up.stats}, down {link.down.stats}", flush=True)
            name = line
            link = Link(as_here(name), 1, HOURS * 3600, desk_fd, end.fileno())


if __name__ == "__main__":
    main()
