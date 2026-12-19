+++
title = "The phone or computer gets hot, loud or low on battery: Telescope"
description = "The phone gets hot, the battery drains, or the computer's fans are loud."
weight = 9

[extra]
nav = "Hot, loud or low on battery"
group = "While streaming"
hint = "Less heat, fan noise and battery use"
h1 = "Hot, loud or low on battery"
lede = "Less work for the phone and the computer means less heat and noise."
covers = ["docs/troubleshooting.md", "rust/crates/effects/src"]
checked = "8ca8eafdf"
+++

{% <first> %}
## Switch off what you don't need {#effects}

Background and Auto framing cost the most. Turn off the ones you're not using, or turn on **Power-saving effects** under **Video** in Settings.
{% </first> %}

## The computer {#computer}

- Lower the resolution or the frame rate.
- Use the **Light** format with **Hardware acceleration** on.
- On a laptop with two graphics cards, set Windows' graphics setting for Telescope to **Power saving**, or pick a card under **Video** in Settings.
- On battery, unplug the phone: over USB it charges from the laptop. Use Wi-Fi, or charge the phone from the wall.

{% <fold title="What it cost on a test laptop"> %}
A 720p stream without effects added about 0.2 W of processor power, and about 1.5 W with Background and Auto framing on. A phone plugged in over USB drew about 2.4 W even while nothing was streaming.
{% </fold> %}

Minimising the window or putting it in the tray saves power when no app is using the camera: after about 8 seconds Telescope pauses the effects. That needs the **Wait screen** plugin and a way to tell whether an app reads the camera (Linux with v4l2loopback 0.13 or newer, Windows 11; not Windows 10).

## The phone {#phone}

- Turn on **Black screen** next to **Preview**, which helps most on OLED screens.
- Take off a thick case and keep it out of the sun.
- Lower the resolution or frame rate.

A hot phone lowers its own frame rate, then its picture size, and pauses the camera when it gets very hot (Android 10 and newer). The **Phone** card can warn you or stop the stream at a limit you set.

## It uses a lot of memory {#memory}

Most of it isn't Telescope's own code: the window toolkit and video libraries are about 130 MB, frames in flight about 100 MB at 1080p and the people-finding models about 150 MB while they're on.

{% <fold title="Measured on a Linux laptop at 1080p and 30 fps"> %}
| What | About |
|---|---|
| Open, not streaming | 240 MB |
| Streaming | 360 MB |
| Streaming with Background and Auto framing | 470 MB |

Turning the effects off gives most of the model memory back after about 10 seconds. A restart frees the rest. Task managers count memory in different ways, so yours may read differently.
{% </fold> %}

Still stuck? [Report it](@/troubleshooting/report-a-bug.md).
