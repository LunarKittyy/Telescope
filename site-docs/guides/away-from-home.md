+++
title = "Use a phone camera from far away: Telescope"
description = "Use a phone in another house or on another network as a webcam or OBS camera through Tailscale, with no server and no open ports."
weight = 15

[extra]
nav = "Use a phone from far away"
group = "More cameras"
hint = "Over Tailscale, without opening ports"
h1 = "Use a phone from far away"
lede = "A phone in another house or on mobile data can be your camera. Tailscale joins your devices into one private network. There's no server to set up and no port to open."
next = ["guides/keep-the-phone-streaming.md", "reference/connection.md", "guides/several-cameras.md", "guides/things-to-try.md"]
covers = ["rust/crates/link/src/net.rs", "rust/crates/link/src/pairing.rs"]
checked = "cd7dcb73c"
+++

{% <needs> %}
**You need**

- [Tailscale](https://tailscale.com) on the computer and the phone, signed into the same account (your tailnet)
- Telescope on both, the same version
- About 3.6 GB of data per hour at 1080p and 30 fps, if the phone is on mobile data
{% </needs> %}

{% <first> %}
## Don't open ports on your router {#no-open-ports}

Other camera apps sometimes need a forwarded port. Don't do that for Telescope. Anyone on the internet could then try to connect to your phone or computer. Tailscale works without it and only lets in devices you've added.
{% </first> %}

## Connect both to Tailscale {#tailscale .step}

Install Tailscale on the computer and the phone and sign in. Each gets an address like `100.x.y.z` that works from anywhere.

{% <pictures> %}
{{ <picture src="steps/far-away.webp" alt="A phone at the cottage and a computer at home, connected" /> }}
{% </pictures> %}

## Pair {#pair .step}

Open Telescope on both. On the computer click **Add a source**{{ <button_icon name="plus" /> }}, then **Android** and **Telescope app**. On the phone tap **Scan the code**{{ <button_icon name="qr_scan" app="phone" /> }} and point it at the code on the computer. A phone that already has a computer paired shows **Pair a computer** there.

{% <pictures> %}
{{ <picture src="steps/code-pairing.webp" alt="The pairing code on the computer" caption="The code on the computer" /> }}
{{ <picture src="steps/phone-pair-a-computer.webp" alt="The phone app's Connect to your computer card with Scan the code outlined" caption="Tap this on the phone, then scan" /> }}
{% </pictures> %}

The code has all your computer's addresses in it, the Tailscale one too. Pairing works from anywhere. For a phone you're taking somewhere, do it before you leave with Tailscale connected on both.

{% <trouble> %}
It can't connect
: Check that Tailscale is connected on both. Android only runs one VPN at a time and another VPN app switches it off.

Pairing from another network fails on Windows
: The **Allow** button under the code only lets in your own network. Pair at home, or [allow Telescope in Windows' firewall](@/reference/connection.md#firewall).

You have your own access rules in Tailscale
: Allow 7479 to the computer, 7480 and 8080 to the phone and UDP 7483 both ways. See [ports](@/reference/connection.md#ports).
{% </trouble> %}

## Start streaming {#start .step}

Click **Start streaming**{{ <button_icon name="play" /> }}. Telescope has to be open on the phone's screen for that. To start the camera with nobody there, turn on **Wait for my computer** in the phone app before you leave and plug the phone into power.

{% <pictures> %}
{{ <picture src="steps/wait-for-computer.webp" alt="The phone app with the Wait for my computer switch outlined" /> }}
{% </pictures> %}

{% <trouble> %}
"Can't reach the phone"
: Tailscale has to be connected on the phone. Android can stop it to save battery. Set its battery use to unrestricted in Android's app settings. Do the same for Telescope, as shown in [Keep the phone streaming](@/guides/keep-the-phone-streaming.md).

The picture lags or drops
: Set **Bitrate** on the **Stream output** card to **Dynamic**, then try a lower **Resolution**. The next step shows whether the connection is slow because of a relay.
{% </trouble> %}

## Check the path {#path .step}

Tailscale links devices directly when it can and through a relay when it can't. A relay adds delay and has less bandwidth.

```sh
tailscale ping <name of the other device>
```

The answer shows which one you have:

- `via <address>:<port>` is direct.
- `via DERP(<region>)` goes through a relay.

`tailscale status` also lists each device as `direct` or `relay`.

Look at several answers. The first few can be relayed while Tailscale is looking for a direct path. A strict router on one side is usually the reason if all of them are. Tailscale's page on [connection types](https://tailscale.com/docs/reference/connection-types) helps with that.

## Things to do with it {#ideas}

- **A friend as a guest.** Their phone becomes a camera in your OBS and looks sharper than a captured video call. Share your computer with them in Tailscale and have them share the phone with you. None of your other devices are shared that way. The pairing code works like a password. Only show it to the person who should scan it.
- **Your phone as their camera.** Pair your phone with Telescope on their computer and your camera shows up there.
