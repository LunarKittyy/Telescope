+++
title = "The phone or computer gets hot, loud or low on battery: Telescope"
description = "The phone gets hot, the battery drains, or the computer's fans are loud."
weight = 9

[extra]
nav = "Hot, loud or low on battery"
group = "While streaming"
hint = "Less heat, fan noise and battery use"
h1 = "Hot, loud or low on battery"
lede = "Give the phone and the computer less to do. Start with the effects."
covers = ["rust/crates/effects/src"]
checked = "6beabcc61"
+++

{% <first> %}
## Switch off what you don't need {#effects}

Background and Auto framing cost the most. Turn off the ones you're not using, or turn on **Power-saving effects** under **Video**{{ <button_icon name="video" /> }} in Settings.

{% <pictures> %}
{{ <picture src="steps/power-saving.webp" alt="The Video settings with the Power-saving effects switch outlined" /> }}
{% </pictures> %}
{% </first> %}

## The computer {#computer}

- Lower the resolution or the frame rate.
- Use the **Light** format with **Hardware acceleration** on.
- On a laptop with two graphics cards, set Windows' graphics setting for Telescope to **Power saving**, or pick a card under **Video**{{ <button_icon name="video" /> }} in Settings.
- On battery, use Wi-Fi and charge the phone from the wall. A phone on the cable charges from the laptop.

Minimise the window when no app is using the camera. Telescope pauses the effects after about 8 seconds. This works on Windows 11 and on Linux with v4l2loopback 0.13 or newer.

{% <fold title="What it cost on a test laptop"> %}
A 720p stream without effects added about 0.2 W of processor power, and about 1.5 W with Background and Auto framing on. A phone plugged in over USB drew about 2.4 W even while nothing was streaming.
{% </fold> %}

## The phone {#phone}

- Tap **the moon button**{{ <button_icon name="moon" app="phone" /> }} to the left of **Preview**{{ <button_icon name="eye" app="phone" /> }}. It makes the screen black, which helps most on OLED screens.
- Take off a thick case and move the phone out of the sun.
- Lower the resolution or frame rate.

{% <pictures> %}
{{ <picture src="steps/phone-moon.webp" alt="The top of the phone app with the moon button outlined" caption="The moon button" /> }}
{{ <picture src="steps/phone-black.webp" alt="A black screen with the dim words Double tap to wake" caption="Double tap to get the screen back" /> }}
{% </pictures> %}

On Android 10 and newer a hot phone lowers its frame rate, then its picture size, and pauses the camera when it gets very hot. The **Phone** card can warn you or stop the stream before that.

{% <pictures> %}
{{ <picture src="steps/phone-limits.webp" alt="The Phone card with a battery and a temperature limit, Stop the stream outlined" /> }}
{% </pictures> %}

## It uses a lot of memory {#memory}

Auto framing and other plugins that need the [vision download](@/reference/framing.md#the-vision-download) use about 150 MB while they're on. The window and the video libraries need about 130 MB. The frames being worked on take about 100 MB at 1080p and less at a lower resolution.

{% <fold title="Measured on a Linux laptop at 1080p and 30 fps"> %}
| While Telescope is | Memory |
|---|---|
| Open, not streaming | 240 MB |
| Streaming | 360 MB |
| Streaming with Background and Auto framing | 470 MB |

Turning the effects off gives most of the model memory back after about 10 seconds. A restart frees the rest. Task managers count memory in different ways and yours can show another number.
{% </fold> %}

## None of this helped {#ask}

[Report it](@/troubleshooting/report-a-bug.md) with the diagnostics, copied while it's hot or loud.
