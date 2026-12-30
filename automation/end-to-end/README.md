# End to end

One command runs the dev phone app in a headless Android emulator and the dev desktop app on a virtual screen, pairs them, streams and checks the picture that comes out of the virtual camera. No window opens on your screen.

```sh
(cd android && ./gradlew assembleDev)
(cd rust && cargo build -p telescope-app)
python3 automation/end-to-end/rig.py run                  # every scenario, about 25 minutes
python3 automation/end-to-end/rig.py run stream torch --times 2
python3 automation/end-to-end/rig.py list
python3 automation/end-to-end/rig.py run a_day --seed 7 --steps 500   # a longer day with other steps
python3 automation/end-to-end/rig.py run a_day first_download --vision Telescope-vision-linux-*.zip   # with the effects that find people
python3 automation/end-to-end/rig.py run a_day --home 5.4.1   # the first day after an update
python3 automation/end-to-end/rig.py run a_day --no-phone     # a day without the emulator, which needs 2 GB less memory
python3 automation/end-to-end/rig.py run a_day --no-phone --kind bad     # sleep, a full drive and PipeWire restarted, see below for the other kinds
python3 automation/end-to-end/rig.py long --for 2h        # one long stream, and what grew
python3 automation/end-to-end/rig.py cable --vm "ssh tester@fedora-vm" --desktop Telescope-x86_64.AppImage   # a pretend USB phone, about 2 minutes
```

It prints a pass or fail line for each scenario and exits with 1 if one failed. A folder for each scenario has a screenshot of the phone and of the desktop, the virtual camera's last picture and both logs. `--out` picks where they go. `--desktop` and `--apk` take other builds, such as a nightly's. `--software` leaves the graphics card alone and draws on the processor, which is slower. A `known` line is a bug that was reported and not fixed yet. When the rig itself breaks it prints the reason and exits with 2.

## What it needs

Linux with `/dev/kvm` and unprivileged user namespaces, 5 GB of free memory, and:

- the Android SDK with `emulator`, `platform-tools` and `system-images;android-36;google_apis;x86_64` (`--image` takes another one)
- `kwin_wayland`, `pipewire`, `wireplumber`, `pactl`, `parec`, `dnsmasq`, `dbus-daemon`, `gdbus`, at-spi2 and a C compiler
- Python 3.12 or newer with av, numpy, Pillow and PyGObject
- for `a_day` also `ffmpeg` with SRT, GStreamer with its PipeWire plugin, `pw-dump`, libei and Chromium or Chrome

## Bad networks

The `wifi_*` scenarios stream for half a minute over an emulated network from [`../smoothness/profiles.py`](../smoothness/profiles.py) and print the frames a second, the longest freeze and the added delay. They fail when the stream drops, when a number is past the scenario's limit or when the picture isn't back to normal within 20 s of the network getting better. `phone_new_address` gives the phone another IP address during a stream and `computer_slept` freezes the desktop app for 20 and 75 seconds. `mobile_data` takes the internet from the phone's Wi-Fi while mobile data is on.

A scenario can use any profile: `rig.lab.wifi("thin-link")`, then `rig.lab.wifi("good")` to end it.

## A day of use

`a_day` keeps one desktop app open and does what a person does in a day, in a random order. That's start and stop, layouts with up to four cameras, effects, presets, wait screens, Blur now, settings, window sizes, sound, a phone that goes away. Telescope #2 to #4 are set up, given to other cameras, taken away and removed while they are read. After every step it checks that the virtual camera shows the right cameras in the right places, live and not black, that no banner is left over and that the log has no error. The phone is one camera. The others are in `test_cameras.py`: each has its own colour and the time in its picture, which is how an old picture shows. A single picture of another camera is an error too, on any of the virtual cameras.

Two more cameras are added during the day like a person would, in the **Cameras** window. One is an app that sends picture and sound over SRT or RTMP, the other a Chromium with the browser camera's link open. They drop out for a while.

The other ways out are checked for what arrives. A program takes the picture through PipeWire, the sound is listened to, photos and stacks have to open and show the right camera and nothing may be left half written. The On Air sign is read in a browser, a pretend smart home hub is told and a headset's page has to show both eyes. Layouts are put together with the mouse in the editor and have to look the same on the virtual camera, also after an undo. Presets are saved, renamed, copied, deleted and applied, also while their camera is away. Shortcuts, `--action` and the MCP server work at the same moment as somebody in the window.

`--vision` takes the download that finds people, a file of the releases. Background, Auto framing, Privacy blur and Expose for my face are then part of the day, on a fourth camera with one or two people in front of a striped wall. Once a wall is blurred or replaced, no picture may show its stripes. `--home 5.4.1` starts the day with the settings in `rust/fixtures/homes/5.4.1.json`.

`--kind` makes it another kind of day (`day_kinds.py`, `day_new.py`):

- `long` keeps one app open for all steps and looks every 40 of them at memory, graphics memory, files, threads, sockets and how fast it answers. Give it 300 steps or more.
- `fast` has moments where shortcuts and `--action`, somebody at the window and an AI app do things at the same time, with no pause.
- `bad` fills the drive for pictures, makes the settings folder slow, full or read-only, takes the network away, restarts PipeWire, puts the clock wrong, freezes the app as a sleeping computer does and starts with a camera missing. All of that stays inside the rig.
- `new` is somebody's first day with an empty home and no phone. They look around, add a camera by its address and press whatever is there.

It prints a line for each step. What went wrong is in `day/found.txt` in the output folder, with a screenshot and the camera's picture. The same `--seed` does the same steps. `--often "by hand"` does the step with that name ten times as often. A new control in the app gets a method and a line in `steps` of `day.py`. Outputs are in `day_outputs.py`, layouts and presets in `day_picture.py`, sources, Settings and plugins in `day_setup.py`.

## The first download

`first_download` gets the vision download from a pretend GitHub on this computer. It tries that without a network, cut off halfway, from two cards at once and slowly during a stream. The effects have to work right after it. It needs `--vision`.

## Long runs

`rig.py long --for 2h` streams picture and sound over Wi-Fi. Every 30 s it measures the memory, open files and threads of both apps, the desktop's graphics memory and the delay of picture and sound. The table at the end leaves out the first fifth of the run. A number is marked `GREW` when it kept rising and by more than its limit in `longrun.py`. A single jump doesn't count. The exit code is then 1, as it is after a dropped stream. The sound's delay is the time from switching Android's microphone block off to the tone in the virtual microphone. The shortest run is ten minutes. A slow leak needs a long run: at 5 MB an hour it takes about 6 hours to reach the limit.

## A pretend USB phone

`rig.py cable` runs in a Fedora virtual machine with a user logged in on its screen, SSH access and `sudo` without a password. It loads kernel modules and adds a udev rule there, and stops with an error on a computer that isn't a virtual machine. `--desktop` has to be an AppImage.

The files it needs are copied over SSH. `cable_phone.py` connects a phone to the kernel's virtual USB port (`dummy_hcd`), answers Telescope's switch to accessory mode and connects the cable to the ports of `rust/tools/fake_phone.py`. Telescope, udev and the USB drivers are the real ones. The scenarios are in `cable.py`.

## How it works

- `lab.py` sets up a separate network, screen, message bus and sound server with Linux namespaces. The computer's own cameras, sound cards, USB ports and running Telescope are out of reach in there. It all closes with the command.
- `phone.py` starts the emulator. Its Wi-Fi is that network and both apps find each other on it like on a home network. Its back camera plays a video that `picture.py` draws. It reads and taps the screen through `uiautomator`.
- `desktop.py` presses buttons and reads texts through accessibility, like a screen reader, and uses `--action` for the rest.
- `hand.py` moves the mouse and types, through the same way into KWin a remote desktop uses.
- `more_cameras.py` has the app that sends its picture and the browser.
- `wifi.py` connects the emulator's network device to the computer's and delays or drops packets, using the link in `../smoothness/linkemu.py`.
- `--gpu host` gives the emulator this computer's graphics card. With it, `phone_draws` checks the switches between phone and computer. Without it, the scenario checks that effects too heavy for the phone are refused.
- `picture.py` finds the code in the pictures at the other end. It gives the frame's number, how the picture is turned, how far it's zoomed and its colours. The delay is worked out from the number and the time.
- `extra_cameras.py` stands in for `pkexec` and `v4l2loopback-ctl`. With it the app adds and removes Telescope #2 to #4 without a driver. A scenario can refuse the password too.
- `release.py` is the pretend GitHub, with a certificate only the app in the lab trusts.
- `camera_file.c` replaces v4l2loopback and needs no driver. To go through a real one, give a spare device with `--camera /dev/video20`. That has to be added once as root (`v4l2loopback-ctl add -n "End to end" -x 1 /dev/video20`). The rig won't start while something uses the device and stops if another program opens it.

## Adding a scenario

Put a file in `scenarios/`. Its first line describes it and `run(rig)` has the steps, built from the methods of `rig`. Every scenario starts with two freshly installed apps. It also fails when an app crashed or left adb forwards behind. For a bug that's reported but not fixed, set `KNOWN` to the exact failure line. Once the bug is fixed the rig fails the scenario until `KNOWN` is removed.

`rig.py try` starts both apps and gives a Python prompt with `rig`, `phone` and `desktop`, to find out what the buttons are called.

## When it breaks

- **"... button on the desktop" or "on the phone" didn't happen:** look at the screenshot. A renamed button or text has to be changed in the scenario too.
- **No moving picture, but the phone's screenshot looks fine:** an emulator update changed which part of the video the camera shows. Look at `virtual-camera.png` and move `MIDDLE` in `picture.py`.
- **"The tone in the virtual microphone" didn't happen:** the emulator runs without a sound card and Android's sound code makes up a 220 Hz tone. Another Android image may do that differently, see `TONE` in `phone.py`.
- **"this kernel has no dummy_hcd":** only Fedora's kernel was tried. `dnf provides '*/dummy_hcd.ko*'` lists the package with the module.
- **The emulator didn't start:** its log is in `lab/lab-logs` in the output folder.

## What it can't show

Real lenses, focus, hardware encoders, heat, real Wi-Fi and the v4l2loopback driver (unless you give it a device, which is Telescope's first camera only).

The sleeping computer is a frozen app without a network. In a real sleep the app's timers and the graphics card stop too. The pretend USB phone doesn't run the phone app and has no adb. Android's question about the cable, phone makers' USB menus, damaged cables and Windows aren't covered.
