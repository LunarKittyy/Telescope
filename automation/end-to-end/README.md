# End to end

One command runs the dev phone app in a headless Android emulator and the dev desktop app on a virtual screen, pairs them, streams and checks the picture that comes out of the virtual camera. No window opens on your screen.

```sh
(cd android && ./gradlew assembleDev)
(cd rust && cargo build -p telescope-app)
python3 automation/end-to-end/rig.py run                  # every scenario, about 7 minutes
python3 automation/end-to-end/rig.py run stream torch --times 2
python3 automation/end-to-end/rig.py list
```

It prints a pass or fail line for each scenario and exits with 1 if one failed. A folder for each scenario has a screenshot of the phone and of the desktop, the virtual camera's last picture and both logs. `--out` picks where they go. `--desktop` and `--apk` take other builds, such as a nightly's. A `known` line is a bug that was reported and not fixed yet. When the rig itself breaks it prints the reason and exits with 2.

## What it needs

Linux with `/dev/kvm` and unprivileged user namespaces, 5 GB of free memory, and:

- the Android SDK with `emulator`, `platform-tools` and `system-images;android-36;google_apis;x86_64` (`--image` takes another one)
- `kwin_wayland`, `pipewire`, `wireplumber`, `pactl`, `parec`, `dnsmasq`, `dbus-daemon`, `gdbus`, at-spi2, `curl` and a C compiler
- Python 3.12 or newer with av, numpy, Pillow and PyGObject

## How it works

- `lab.py` sets up a separate network, screen, message bus and sound server with Linux namespaces. The computer's own cameras, sound cards, USB ports and running Telescope are out of reach in there. It all closes with the command.
- `phone.py` starts the emulator. Its Wi-Fi is that network and both apps find each other on it like on a home network. Its back camera plays a video that `picture.py` draws. It reads and taps the screen through `uiautomator`.
- `desktop.py` presses buttons and reads texts through accessibility, like a screen reader, and uses `--action` for the rest.
- `picture.py` finds the code in the pictures at the other end. It gives the frame's number, how the picture is turned, how far it's zoomed and its colours.
- `camera_file.c` replaces v4l2loopback and needs no driver. To go through a real one, give a spare device with `--camera /dev/video20`. That has to be added once as root (`v4l2loopback-ctl add -n "End to end" -x 1 /dev/video20`). The rig won't start while something uses the device and stops if a Telescope outside it starts.

## Adding a scenario

Put a file in `scenarios/`. Its first line describes it and `run(rig)` has the steps, built from the methods of `rig`. Every scenario starts with two freshly installed apps. It also fails when an app crashed or left adb forwards behind. For a bug that's reported but not fixed, set `KNOWN` to the exact failure line. Once the bug is fixed the rig fails the scenario until `KNOWN` is removed.

`rig.py try` starts both apps and gives a Python prompt with `rig`, `phone` and `desktop`, to find out what the buttons are called.

## When it breaks

- **"... button on the desktop" or "on the phone" didn't happen:** look at the screenshot. A renamed button or text has to be changed in the scenario too.
- **No moving picture, but the phone's screenshot looks fine:** an emulator update changed which part of the video the camera shows. Look at `virtual-camera.png` and move `MIDDLE` in `picture.py`.
- **The emulator didn't start:** its log is in `lab/lab-logs` in the output folder.

## What it can't show

Real lenses, focus, hardware encoders, heat, real Wi-Fi, USB without adb and the v4l2loopback driver (unless you give it a device).
