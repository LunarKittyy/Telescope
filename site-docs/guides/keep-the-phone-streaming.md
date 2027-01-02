+++
title = "Keep the phone streaming with its screen off: Telescope"
description = "Keep the stream going with the phone's screen off. Battery settings, black screen, heat."
weight = 16

[extra]
nav = "Keep the phone streaming"
group = "Day to day"
hint = "Stop Android from closing it when the screen turns off"
h1 = "Keep the phone streaming"
lede = "Android often closes apps that run for a long time. These steps stop it from cutting your stream."
next = ["troubleshooting/stream-stops.md", "troubleshooting/power-and-heat.md", "guides/away-from-home.md", "reference/connection.md"]
covers = ["android/app/src/main/kotlin/com/telescope"]
checked = "cd7dcb73c"
+++

## Let Telescope run in the background {#battery .step}

Open Telescope on the phone. If the **Get set up** card is there, tap **Allow** next to **Battery**. That turns battery saving off for Telescope.

{% <pictures> %}
{{ <picture src="steps/phone-battery-allow.webp" alt="The Get set up card on the phone with Allow next to Battery outlined" caption="First here" /> }}
{{ <picture src="steps/phone-battery-dialog.webp" alt="Android asking to let the app always run in the background, with Allow outlined" caption="Then here" /> }}
{% </pictures> %}

{% <trouble> %}
It still stops
: Some phone makers close apps anyway. Leave Telescope on screen and turn it black with the moon button (next step) instead of turning the screen off.
{% </trouble> %}

## Turn the screen dark, or off {#screen .step}

Android only runs Wi-Fi at full speed with the screen on. That's why the screen is on all the time while Telescope is open. Pick one:

- **The moon button**{{ <button_icon name="moon" app="phone" /> }} to the left of **Preview**{{ <button_icon name="eye" app="phone" /> }} makes the screen black. A black screen saves battery on OLED phones. A single tap shows the status for a few seconds. Double tap or press Back to wake it.
- **The power button** turns the screen off. The stream carries on but Wi-Fi can be slower.

{% <pictures> %}
{{ <picture src="steps/phone-moon.webp" alt="The top of the phone app with the moon button outlined" caption="The moon button" /> }}
{{ <picture src="steps/phone-black.webp" alt="A black screen with the dim words Double tap to wake" caption="Double tap to get the screen back" /> }}
{% </pictures> %}

## Give it power and air {#power .step}

A long stream drains the battery and warms the phone. Plug it into a charger, take off a thick case and don't leave it in the sun. Telescope warns you if the battery is low and still dropping on the charger.

## Set alerts {#alerts .step}

The **Phone** card on the computer can warn you or stop the stream at a battery level or temperature you pick.

{% <pictures> %}
{{ <picture src="steps/phone-limits.webp" alt="The Phone card with a battery and a temperature limit, Stop the stream outlined" /> }}
{% </pictures> %}

## Start it without touching the phone {#wait .step}

Turn on **Wait for my computer** in the phone app. You can then start the camera from your desk with the screen off or the app closed. **Stop waiting** in the phone's notification ends it.

After you restart the phone or update the app, tap the **Tap to keep waiting for your computer** notification.

{% <pictures> %}
{{ <picture src="steps/wait-for-computer.webp" alt="The phone app's Network card with the Wait for my computer switch outlined" /> }}
{% </pictures> %}

## Use a cable {#cable}

A cable keeps the stream going when the Wi-Fi is bad. [USB](@/reference/connection.md#usb) shows how to set it up. If the cable is in and Telescope still uses Wi-Fi, hover the status line in the **Connection** card to see why.

{% <pictures> %}
{{ <picture src="steps/connected-usb.webp" alt="The Connection card saying Ready and USB cable" caption="With the cable in use" /> }}
{% </pictures> %}
