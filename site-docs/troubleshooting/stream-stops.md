+++
title = "The stream worked, then stopped: Telescope"
description = "“Can't reach the phone”, the screen turned off, battery settings, another app took the camera, pairing required."
weight = 5

[extra]
nav = "It worked, then stopped"
group = "While streaming"
hint = "The phone went away or another app took the camera"
h1 = "It worked, then stopped"
lede = "Find the message you see, or what happened right before it stopped."
covers = ["rust/crates/link/src", "android/app/src/main/kotlin/com/telescope"]
checked = "6beabcc61"
+++

{% <first> %}
## It stops when the phone's screen turns off {#screen-off}

Android's battery saving closed Telescope. Open it on the phone and tap **Allow** next to **Battery** in the **Get set up** card.

{% <pictures> %}
{{ <picture src="steps/phone-battery-allow.webp" alt="The Get set up card on the phone with Allow next to Battery outlined" caption="First here" /> }}
{{ <picture src="steps/phone-battery-dialog.webp" alt="Android asking to let the app always run in the background, with Allow outlined" caption="Then here" /> }}
{% </pictures> %}

Some phones close apps anyway. On those, leave Telescope open and tap **the moon button**{{ <button_icon name="moon" app="phone" /> }} to the left of **Preview**{{ <button_icon name="eye" app="phone" /> }} instead of turning the screen off. It makes the screen black.

{% <pictures> %}
{{ <picture src="steps/phone-moon.webp" alt="The top of the phone app with the moon button outlined" caption="The moon button" /> }}
{{ <picture src="steps/phone-black.webp" alt="A black screen with the dim words Double tap to wake" caption="Double tap to get the screen back" /> }}
{% </pictures> %}

[Keep the phone streaming](@/guides/keep-the-phone-streaming.md) has the rest.
{% </first> %}

## "Can't reach the phone" {#cant-reach}

Open Telescope on the phone and leave it on screen. Check that the phone is on the same network as the computer, or plug it in.

{% <pictures> %}
{{ <picture src="steps/cant-reach.webp" alt="The Connection card saying Can't reach the phone" /> }}
{% </pictures> %}

A stream that's still running picks up again once the phone is back. Click **Start streaming**{{ <button_icon name="play" /> }} if it stopped. The banner can show your phone's name in place of "the phone".

## You reinstalled the phone app {#reinstalled}

A reinstall (or **Clear data**) gives the phone a new identity. Click **Add a source**{{ <button_icon name="plus" /> }}, then **Android** and **Telescope app**. Pair again. A banner asks whether it's the same phone. Click **Yes** to move your settings and presets over. They're lost if you click **No** or remove the old entry first.

## "Pairing required" {#pairing-required}

This computer was removed on the phone. Click **Add a source**{{ <button_icon name="plus" /> }}, then **Android** and **Telescope app**. Pair again. With Telescope open on the phone and both on the same Wi-Fi it's listed at the top under **Found on your network**, where **Add** does it without the QR code. The phone's settings are still on the computer.

{% <pictures> %}
{{ <picture src="steps/pairing-required.webp" alt="The Connection card saying Pairing required, with the plus button outlined" /> }}
{% </pictures> %}

## "Another app on the phone is using the camera" {#camera-taken}

Android gives the camera to the app on screen, like the Camera app or a video call. Close that app and the stream picks up again.

{% <pictures> %}
{{ <picture src="steps/banner-camera-taken.webp" alt="Telescope's banner saying another app on the phone is using the camera" /> }}
{% </pictures> %}

## "The phone is streaming to another computer." {#other-computer}

Another computer started the phone's camera first. Stop it there or on the phone, then click **Start streaming**{{ <button_icon name="play" /> }} again.

## A battery or temperature banner stops it {#battery}

The phone is past a limit you set with **Stop the stream** on the **Phone** card. Click **Start anyway**, or change the limit there.

{% <pictures> %}
{{ <picture src="steps/banner-battery.webp" alt="A banner saying the phone's battery is at 14%, with Start anyway outlined" caption="Stream anyway" /> }}
{{ <picture src="steps/phone-limits.webp" alt="The Phone card with Stop the stream outlined" caption="Or switch the limit off" /> }}
{% </pictures> %}

## You have to pair again every time over Wi-Fi {#presence}

Their addresses changed and they can't find each other. Open Telescope on both for a moment, or plug the phone in once.

Let **UDP 7483** through the computer's firewall if it happens often. The phone and computer use it to find each other again. See [ports](@/reference/connection.md#ports). A guest network that keeps devices apart can block it too.

## A webcam says "... is using it" {#webcam-busy}

Another app has the webcam. A browser tab with a call or a camera test counts too. Close the camera there and Telescope starts as soon as it's free.

On Linux the **Connection** card names the app. Windows doesn't tell Telescope which one it is.

{% <pictures> %}
{{ <picture src="steps/webcam-busy.webp" alt="The Connection card saying Firefox is using it" /> }}
{% </pictures> %}

## Over Wi-Fi it drops or stutters {#wifi}

Plug the phone in if you can. [Lag and freezes](@/troubleshooting/lag-and-low-fps.md) has more to try on Wi-Fi.

## None of this helped {#ask}

[Report it](@/troubleshooting/report-a-bug.md) with the message you saw and what the phone was doing.
