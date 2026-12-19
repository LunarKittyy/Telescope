+++
title = "The stream worked, then stopped: Telescope"
description = "“Can't reach the phone”, the screen turned off, battery settings, another app took the camera, pairing required."
weight = 5

[extra]
nav = "It worked, then stopped"
group = "While streaming"
hint = "The phone went away or another app took the camera"
h1 = "It worked, then stopped"
lede = "Find the message you see on the computer, or what happened to the phone."
covers = ["docs/troubleshooting.md", "rust/crates/link/src", "android/app/src/main/kotlin/com/telescope"]
checked = "8ca8eafdf"
+++

{% <first> %}
## It stops when the phone's screen turns off {#screen-off}

Android's battery saving closed Telescope. Open Telescope on the phone and tap **Allow** next to **Battery** in the **Get set up** card. Some phones close apps anyway: on those, leave Telescope on screen and tap **Black screen** next to **Preview** instead of turning the screen off.

[Keep the phone streaming](@/guides/keep-the-phone-streaming.md) has the rest.
{% </first> %}

## "Can't reach the phone" {#cant-reach}

Telescope isn't open on the phone, or the phone is on another network and isn't plugged in. Open Telescope on the phone and leave it on screen.

The banner **Can't reach** with your phone's name in it is the same problem. It appears after about half a minute without the phone. A stream that's still running picks the picture up again once the phone is reachable. If it stopped, click **Start streaming**.

## "Can't reach the phone" after reinstalling the phone app {#reinstalled}

A reinstall (or **Clear data**) gives the phone a new identity. Click **Add device** and pair again. A banner asks whether it's the same phone. **Yes** moves your settings and presets over to it. If you say **No**, or remove the old entry first, the old settings are lost.

{% <upcoming version="5.4.0"> %}
The button is **Add a source**, then **Phone with Telescope**.
{% </upcoming> %}

## "Pairing required" {#pairing-required}

The phone removed this computer. Its settings are still here. Pair it again, the same as above.

## "Another app on the phone is using the camera" {#camera-taken}

Android gives the camera to the app on screen, like the Camera app or a video call. Close it or switch away and the stream picks up again.

## "The phone is streaming to" another computer {#other-computer}

Another computer started the phone's camera first. Stop it there or on the phone, then click **Start streaming** again.

## It stops a few seconds after you start, with a battery or temperature banner {#battery}

**Stop the stream** is on in the **Phone** card and the phone is past its limit. Click **Start anyway**, or change the limit on that card.

## Paired devices keep needing another pairing over Wi-Fi {#presence}

The phone and computer use a small signal on **UDP 7483** to find each other again. Open Telescope on both, or plug the phone in once so it learns the computer's addresses. A firewall or a network that keeps devices apart can block it. See [ports](@/reference/connection.md#ports).

If both devices have lost each other's addresses and the network won't let them find each other, only a cable or pairing again helps.

## A webcam says "Can't open" {#webcam-busy}

On Linux only one app can use a webcam at a time. Close the camera in the app named on the **Connection** card (a browser tab with a call or a camera test counts too). Telescope retries and starts the moment it's free. On Windows the card can't name the app, so check what has the camera open.

## Over Wi-Fi it drops or stutters {#wifi}

See [lag and freezes](@/troubleshooting/lag-and-low-fps.md). Plugging the phone in works whatever the Wi-Fi does.

Still stuck? [Report it](@/troubleshooting/report-a-bug.md).
