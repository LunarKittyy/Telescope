"""A mouse and a keyboard for the lab's screen: KWin takes them from libei, as it does from a remote desktop."""

import ctypes
import select
import time

from lab import Trouble

CONNECT, DISCONNECT, SEAT, DEVICE, RESUMED = 1, 2, 3, 5, 8  # libei's event types
POINTER, KEYBOARD, ABSOLUTE, SCROLL, BUTTON = 1, 4, 2, 16, 32  # and its capabilities
LEFT = 0x110
# evdev's numbers for the keys of a US keyboard, which is what KWin has in the lab
KEYS = {c: n for start, row in ((2, "1234567890-="), (16, "qwertyuiop[]"), (30, "asdfghjkl;'"), (44, "zxcvbnm,./")) for n, c in enumerate(row, start)}
KEYS |= {" ": 57, "enter": 28, "escape": 1, "backspace": 14, "ctrl": 29, "shift": 42, "alt": 56, "delete": 111, "left": 105, "right": 106, "up": 103, "down": 108, "f9": 67, "f10": 68}


class Hand:
    def __init__(self):
        import gi
        gi.require_version("Gio", "2.0")
        from gi.repository import Gio, GLib
        self.ei, self.devices = ctypes.CDLL("libei.so.1"), {}
        for name in ("ei_new_sender", "ei_get_event", "ei_event_get_seat", "ei_event_get_device", "ei_device_ref", "ei_device_get_context"):
            getattr(self.ei, name).restype = ctypes.c_void_p
        self.ei.ei_now.restype = ctypes.c_uint64
        # KWin lets go once this connection to the bus is gone
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        answer, fds = self.bus.call_with_unix_fd_list_sync("org.kde.KWin", "/org/kde/KWin/EIS/RemoteDesktop", "org.kde.KWin.EIS.RemoteDesktop", "connectToEIS",
                                                           GLib.Variant("(i)", (3,)), None, Gio.DBusCallFlags.NONE, 5000, None, None)
        self.context = ctypes.c_void_p(self.ei.ei_new_sender(None))
        self.ei.ei_configure_name(self.context, b"lab")
        if self.ei.ei_setup_backend_fd(self.context, fds.get(answer.unpack()[0])):
            raise Trouble("KWin gave no mouse and keyboard")
        until = time.monotonic() + 5
        while not {ABSOLUTE, KEYBOARD} <= set(self.devices):
            if time.monotonic() > until:
                raise Trouble("KWin gave no mouse and keyboard in 5 s")
            select.select([self.ei.ei_get_fd(self.context)], [], [], 0.2)
            self._events()

    def _events(self) -> None:
        self.ei.ei_dispatch(self.context)
        while event := self.ei.ei_get_event(self.context):
            event = ctypes.c_void_p(event)
            kind = self.ei.ei_event_get_type(event)
            if kind == SEAT:
                self.ei.ei_seat_bind_capabilities(ctypes.c_void_p(self.ei.ei_event_get_seat(event)), *(ctypes.c_int(c) for c in (POINTER, ABSOLUTE, KEYBOARD, SCROLL, BUTTON)), None)
            elif kind == RESUMED:
                device = ctypes.c_void_p(self.ei.ei_device_ref(ctypes.c_void_p(self.ei.ei_event_get_device(event))))
                self.ei.ei_device_start_emulating(device, 1)
                for can in (ABSOLUTE, KEYBOARD):
                    if self.ei.ei_device_has_capability(device, can):
                        self.devices[can] = device
            self.ei.ei_event_unref(event)

    def _sent(self, device) -> None:
        self.ei.ei_device_frame(device, ctypes.c_uint64(self.ei.ei_now(self.context)))
        self._events()
        time.sleep(0.015)

    def move(self, x: float, y: float) -> None:
        mouse = self.devices[ABSOLUTE]
        self.ei.ei_device_pointer_motion_absolute(mouse, ctypes.c_double(x), ctypes.c_double(y))
        self._sent(mouse)
        self.at = x, y

    def button(self, down: bool) -> None:
        self.ei.ei_device_button_button(self.devices[ABSOLUTE], LEFT, down)
        self._sent(self.devices[ABSOLUTE])

    def click(self, x: float, y: float) -> None:
        self.move(x, y)
        self.button(True)
        self.button(False)

    def scroll(self, notches: int) -> None:
        """Turns the wheel where the mouse is, down when it's more than 0."""
        for _ in range(abs(notches)):
            self.ei.ei_device_scroll_discrete(self.devices[ABSOLUTE], 0, 120 if notches > 0 else -120)
            self._sent(self.devices[ABSOLUTE])

    def drag(self, start: tuple, end: tuple, steps: int = 12, held: tuple = ()) -> None:
        """Presses at start, goes to end and lets go there. held: keys that are down meanwhile."""
        self.move(*start)
        self.button(True)
        for name in held:
            self.key(name, True)
        for i in range(1, steps + 1):
            self.move(*(a + (b - a) * i / steps for a, b in zip(start, end)))
        time.sleep(0.05)
        self.button(False)
        for name in held:
            self.key(name, False)

    def key(self, name: str, down: bool) -> None:
        self.ei.ei_device_keyboard_key(self.devices[KEYBOARD], KEYS[name], down)
        self._sent(self.devices[KEYBOARD])

    def press(self, *names) -> None:
        """Keys pressed together, as in press("ctrl", "a")."""
        for name in names:
            self.key(name, True)
        for name in reversed(names):
            self.key(name, False)

    def type(self, text: str) -> None:
        for c in text:
            self.press(*(["shift", ";" if c == ":" else c.lower()] if c.isupper() or c == ":" else [c]))
