+++
title = "Keep the phone streaming with its screen off: Telescope"
description = "Keep the stream going with the phone's screen off. Battery settings, black screen, heat."
weight = 13

[extra]
nav = "Keep the phone streaming"
group = "Day to day"
hint = "Stop Android from closing it when the screen turns off"
h1 = "Keep the phone streaming"
lede = "Android likes to close apps that run for a long time. These steps stop it from cutting your stream."
next = ["troubleshooting/stream-stops.md", "troubleshooting/power-and-heat.md", "guides/away-from-home.md", "reference/connection.md"]
covers = ["docs/features/connection.md", "android/app/src/main/kotlin/com/telescope"]
checked = "8ca8eafdf"
+++

## Let Telescope run in the background {#battery .step}

Open Telescope on the phone. If the **Get set up** card is there, tap **Allow** next to **Battery**. That turns battery saving off for Telescope.

{% <trouble> %}
It still stops
: Some phone makers close apps anyway. Leave Telescope on screen with **Black screen** (next step) instead of turning the screen off.
{% </trouble> %}

## Turn the screen dark, or off {#screen .step}

While Telescope is open the screen stays on, because Android only runs Wi-Fi at full speed with the screen on. Pick one:

- **Black screen** (next to **Preview**) turns the screen black and dim. Double tap or press Back to wake it, a single tap shows the status for a few seconds. It saves battery on OLED screens.
- **Power button:** the stream carries on with the screen off.

## Give it power and air {#power .step}

A long stream drains the battery and warms the phone. Plug it into a charger, take off a thick case and keep it out of the sun. The **Phone** card on the computer warns you when the charger can't keep up.

## Set alerts {#alerts .step}

On the computer, the **Phone** card can warn you, or stop the stream, at a battery level or temperature you pick.

## Start it without touching the phone {#wait .step}

Turn on **Wait for my computer** in the phone app. You can then start the camera from your desk with the screen off or the app closed. **Stop waiting** in the phone's notification ends it.

## Use a cable {#cable}

Over USB there's no Wi-Fi to drop. See [USB](@/reference/connection.md#usb). If the cable is in but Telescope still uses Wi-Fi, hover the status line in the **Connection** card to see why.
