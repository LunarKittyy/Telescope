#!/usr/bin/env python3
"""A pretend Android phone on a pretend USB port: it goes into accessory mode when asked to and then carries a phone's two network ports over the cable, as AccessorySession.kt does.

Only for a virtual machine, as root: it loads the kernel's dummy_hcd. cable.py starts it and writes plug, pull or quit to its input, and it says what happens to it."""

import errno
import os
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

SERIAL = "CABLE0001"
CONFIGFS = Path("/sys/kernel/config/usb_gadget")
MAGIC, HEADER, BATCH = 0xA5, 8, 16384
PING, PONG, OPEN, DATA, CLOSE, RESET = 1, 2, 9, 10, 11, 14
GET_PROTOCOL, SEND_STRING, START = 51, 52, 53
# functionfs.h: its two header magics, the flags for both speeds and for requests to the whole device, and its events
STRINGS, DESCRIPTORS, FLAGS = 2, 3, 1 | 2 | 64
ENABLE, DISABLE, SETUP = 2, 3, 4
IN, OUT, BULK, INTERRUPT = 0x80, 0, 2, 3


def say(what: str) -> None:
    print(f"{time.monotonic():.2f} {what}", flush=True)


class Gadget:
    """One way the phone shows itself on USB: one interface, made of FunctionFS files."""

    def __init__(self, name: str, product: int, interface: tuple, label: str, endpoints: list):
        self.folder, self.files = CONFIGFS / f"telescope-{name}", Path(f"/run/telescope-{name}")
        # What a killed run left
        if self.folder.exists():
            self.show(False)
        subprocess.run(["umount", self.files], stderr=subprocess.DEVNULL)
        for f in ("strings/0x409", "configs/c.1", f"functions/ffs.{name}"):
            (self.folder / f).mkdir(parents=True, exist_ok=True)
        for file, text in {"idVendor": "0x18d1", "idProduct": hex(product), "strings/0x409/serialnumber": SERIAL,
                           "strings/0x409/manufacturer": "Pretend", "strings/0x409/product": "Cable phone"}.items():
            (self.folder / file).write_text(text)
        link = self.folder / "configs/c.1" / f"ffs.{name}"
        if not link.is_symlink():
            link.symlink_to(self.folder / f"functions/ffs.{name}")
        self.files.mkdir(exist_ok=True)
        subprocess.run(["mount", "-t", "functionfs", name, self.files], check=True)
        self.control = os.open(self.files / "ep0", os.O_RDWR)

        def descriptors(size: int) -> bytes:
            out = struct.pack("<BBBBBBBBB", 9, 4, 0, 0, len(endpoints), *interface, 1)
            for number, (way, kind) in enumerate(endpoints, 1):
                out += struct.pack("<BBBBHB", 7, 5, way | number, kind, size if kind == BULK else 64, 0 if kind == BULK else 6)
            return out
        body = struct.pack("<II", *[1 + len(endpoints)] * 2) + descriptors(64) + descriptors(512)
        os.write(self.control, struct.pack("<III", DESCRIPTORS, 12 + len(body), FLAGS) + body)
        text = struct.pack("<H", 0x409) + label.encode() + b"\0"
        os.write(self.control, struct.pack("<IIII", STRINGS, 16 + len(text), 1, 1) + text)

    def show(self, on: bool) -> None:
        """Puts it on the USB port or takes it off."""
        try:
            (self.folder / "UDC").write_text("dummy_udc.0" if on else "\n")
        except OSError as e:
            if on or e.errno != errno.ENODEV:  # it wasn't on the port
                raise

    def events(self):
        """(event, request) one by one, for as long as the file is open."""
        while data := os.read(self.control, 12):
            yield data[8], struct.unpack("<BBHHH", data[:8])


class Session:
    """The phone app's end of the link: frames on the two bulk pipes, connections to the phone's own ports behind them."""

    def __init__(self, gadget: Gadget, host: str):
        self.host = host
        self.inward = os.open(gadget.files / "ep1", os.O_RDWR)
        self.outward = os.open(gadget.files / "ep2", os.O_RDWR)
        self.streams, self.lock = {}, threading.Lock()
        threading.Thread(target=self._read, daemon=True).start()

    def send(self, kind: int, stream: int, payload: bytes = b"") -> None:
        frame = struct.pack("<BBHI", MAGIC, kind, stream, len(payload)) + payload
        with self.lock:
            os.write(self.inward, frame)
            if len(frame) % 512 == 0:
                # The empty packet that ends a transfer, as Android's driver sends it
                os.write(self.inward, b"")

    def _read(self) -> None:
        have = b""
        try:
            while True:
                have += os.read(self.outward, BATCH)
                while len(have) >= HEADER:
                    magic, kind, stream, size = struct.unpack("<BBHI", have[:HEADER])
                    if magic != MAGIC or size > BATCH - HEADER:
                        return say("the computer sent something that isn't a frame")
                    if len(have) < HEADER + size:
                        break
                    payload, have = have[HEADER:HEADER + size], have[HEADER + size:]
                    self._frame(kind, stream, payload)
        except OSError:
            pass  # the cable is out
        finally:
            while self.streams:
                hang_up(self.streams.popitem()[1])
            # Only here, once: a number that's closed twice may be another file by then
            with self.lock:
                os.close(self.inward)
                os.close(self.outward)
                self.inward = self.outward = -1

    def _frame(self, kind: int, stream: int, payload: bytes) -> None:
        if kind == PING:
            self.send(PONG, stream, payload)
        elif kind == OPEN:
            try:
                connection = socket.create_connection((self.host, struct.unpack("<H", payload[:2])[0]), 3)
            except OSError:
                return self.send(CLOSE, stream)
            connection.settimeout(None)
            self.streams[stream] = connection
            threading.Thread(target=self._answer, args=(stream, connection), daemon=True).start()
        elif kind == DATA and stream in self.streams:
            try:
                self.streams[stream].sendall(payload)
            except OSError:
                pass  # _answer sees it too and tells the computer
        elif kind == CLOSE and (connection := self.streams.pop(stream, None)):
            hang_up(connection)
        elif kind == RESET:
            while self.streams:
                hang_up(self.streams.popitem()[1])

    def _answer(self, stream: int, connection: socket.socket) -> None:
        try:
            while data := connection.recv(BATCH - HEADER):
                self.send(DATA, stream, data)
        except OSError:
            pass
        if self.streams.get(stream) is connection:
            del self.streams[stream]
            try:
                self.send(CLOSE, stream)
            except OSError:
                pass
        connection.close()


def hang_up(connection: socket.socket) -> None:
    try:
        connection.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass


class Phone:
    def __init__(self, host: str):
        self.host = host
        self.usual = Gadget("usual", 0x4EE1, (6, 1, 1), "MTP", [(IN, BULK), (OUT, BULK), (IN, INTERRUPT)])
        self.accessory = Gadget("accessory", 0x2D00, (0xFF, 0xFF, 0), "Android Accessory Interface", [(IN, BULK), (OUT, BULK)])
        self.shown, self.lock = None, threading.RLock()
        threading.Thread(target=self._usual_events, daemon=True).start()
        threading.Thread(target=self._accessory_events, daemon=True).start()

    def show(self, gadget: Gadget | None) -> None:
        """Comes off the USB port and back on it as another device, or stays off."""
        with self.lock:
            if self.shown:
                before, self.shown = self.shown, None
                before.show(False)
                time.sleep(0.3)
            if gadget:
                gadget.show(True)
                self.shown = gadget
        say({None: "pulled out", self.usual: "in its usual mode", self.accessory: "in accessory mode"}[gadget])

    def _usual_events(self) -> None:
        control, names = self.usual.control, {}
        for event, (kind, request, _, index, size) in self.usual.events():
            if event != SETUP:
                continue
            if (kind, request) == (0xC0, GET_PROTOCOL):
                os.write(control, struct.pack("<H", 2))
            elif (kind, request) == (0x40, SEND_STRING):
                names[index] = os.read(control, size).rstrip(b"\0").decode()
            elif (kind, request) == (0x40, START):
                os.read(control, 0)
                say(f"asked to be an accessory for {names.get(0)} {names.get(1)}")
                threading.Thread(target=self.show, args=(self.accessory,), daemon=True).start()
            else:
                self._refuse(control, kind)

    def _accessory_events(self) -> None:
        for event, (kind, *_) in self.accessory.events():
            if event == ENABLE:
                Session(self.accessory, self.host)
            elif event == DISABLE:
                # Reset by the computer, which is how a phone leaves this mode with its cable in
                if self.shown is self.accessory:
                    threading.Thread(target=self.show, args=(self.usual,), daemon=True).start()
            elif event == SETUP:
                self._refuse(self.accessory.control, kind)

    @staticmethod
    def _refuse(control: int, kind: int) -> None:
        """Answers in the wrong direction, which is how FunctionFS is told to refuse."""
        try:
            os.read(control, 0) if kind & IN else os.write(control, b"")
        except OSError:
            pass


def main() -> None:
    if subprocess.run(["systemd-detect-virt", "--quiet", "--vm"]).returncode:
        sys.exit("this isn't a virtual machine, and the pretend USB port is only for one")
    for module in ("dummy_hcd", "libcomposite", "usb_f_fs"):
        if subprocess.run(["modprobe", module]).returncode:
            sys.exit(f"this kernel has no {module}, Fedora's has")
    phone = Phone(sys.argv[1])
    say("ready")
    for line in sys.stdin:
        if line.strip() == "quit":
            break
        phone.show(phone.usual if line.strip() == "plug" else None)
    phone.show(None)
    os._exit(0)


if __name__ == "__main__":
    main()
