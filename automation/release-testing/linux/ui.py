#!/usr/bin/env python3
"""Runs in the test machine: find Telescope's controls (and the password prompt) by their accessible names and press them.

Needs python3-gobject and the Atspi typelib, which GNOME desktops have. linux_pass.py copies it over and calls it over SSH.
"""

import argparse
import subprocess
import sys
import time
import warnings

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

warnings.filterwarnings("ignore", category=DeprecationWarning)


def enable():
    # Toolkits only publish their tree once something says assistive technology is on
    subprocess.run(["busctl", "--user", "set-property", "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Status",
                    "IsEnabled", "b", "true"], check=True, capture_output=True, timeout=10)


def walk(node):
    """Every showing node under this one, itself included."""
    if node is None:
        return
    try:
        if node.get_state_set().contains(Atspi.StateType.SHOWING) or node.get_role() == Atspi.Role.APPLICATION:
            yield node
        children = [node.get_child_at_index(i) for i in range(node.get_child_count())]
    except Exception:  # a node can go away while it's read
        return
    for child in children:
        yield from walk(child)


def apps(match):
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        try:
            if app and match in (app.get_name() or ""):
                app.clear_cache()
                yield app
        except Exception:
            continue


def nodes(app):
    for found in apps(app):
        yield from walk(found)


def describe(node):
    try:
        return node.get_role_name(), node.get_name() or ""
    except Exception:
        return "", ""


def find(args, name):
    """The first showing node with exactly this name."""
    return next((node for node in nodes(args.app) if describe(node)[1] == name), None)


def wait(args, names):
    end = time.monotonic() + args.timeout
    while True:
        for name in names:
            node = find(args, name)
            if node is not None:
                return name, node
        if time.monotonic() >= end:
            sys.exit(f"nothing called {' or '.join(map(repr, names))} showed up in {args.timeout:g}s")
        time.sleep(0.3)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["click", "wait", "checked", "dump", "password"])
    parser.add_argument("names", nargs="*", help="accessible names, the first that shows up counts")
    parser.add_argument("--app", default="telescope")
    parser.add_argument("--timeout", type=float, default=15)
    args = parser.parse_args()
    enable()

    if args.command == "click":
        name, node = wait(args, args.names)
        if not node.get_action_iface() or not node.do_action(0):
            sys.exit(f"{name!r} can't be pressed")
    elif args.command == "wait":
        print(wait(args, args.names)[0])
    elif args.command == "checked":
        _, node = wait(args, args.names)
        states = node.get_state_set()  # a toggle button says pressed, a check box says checked
        print("yes" if states.contains(Atspi.StateType.CHECKED) or states.contains(Atspi.StateType.PRESSED) else "no")
    elif args.command == "dump":
        for node in nodes(args.app):
            role, name = describe(node)
            if name:
                print(f"{role}\t{name}")
    elif args.command == "password":
        # The desktop's password prompt has one password field, whatever the desktop calls its own app
        end = time.monotonic() + args.timeout
        while time.monotonic() < end:
            if any(node.get_role() == Atspi.Role.PASSWORD_TEXT for node in nodes("")):
                print("asked")
                return
            time.sleep(0.3)
        sys.exit(f"no password prompt in {args.timeout:g}s")


if __name__ == "__main__":
    main()
