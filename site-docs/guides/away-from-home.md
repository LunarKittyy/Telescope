+++
title = "Use a phone camera from far away: Telescope"
description = "Use a phone that isn't at home as a camera, through Tailscale."
weight = 14

[extra]
nav = "Use a phone from far away"
group = "More cameras"
hint = "Over Tailscale, without opening ports"
h1 = "Use a phone from far away"
lede = "A phone at a friend's place or at the cottage can be your camera. Tailscale joins your devices into one private network. Telescope uses it without any setting."
next = ["guides/keep-the-phone-streaming.md", "reference/connection.md", "guides/several-cameras.md", "guides/things-to-try.md"]
covers = ["rust/crates/link/src/net.rs", "rust/crates/link/src/pairing.rs"]
checked = "8ca8eafdf"
+++

{% <needs> %}
**You need**

- [Tailscale](https://tailscale.com) on the computer and the phone, signed into the same account (your tailnet)
- Telescope on both, the same version
{% </needs> %}

## Connect both to Tailscale {#tailscale .step}

Install Tailscale on the computer and the phone and sign in. Each gets an address like `100.x.y.z` that works from anywhere.

{% <pictures> %}
{{ <picture src="steps/far-away.webp" alt="A phone at the cottage and a computer at home, connected" /> }}
{% </pictures> %}

## Pair {#pair .step}

Open Telescope on both. On the computer click **Add device**{{ <button_icon name="plus" /> }}. On the phone tap **Pair a computer**{{ <button_icon name="qr_scan" app="phone" /> }} and scan the code.

{% <pictures> %}
{{ <picture src="steps/code-pairing.webp" alt="The pairing code on the computer" caption="The code on the computer" /> }}
{{ <picture src="steps/phone-pair-a-computer.webp" alt="The phone app's Pairing card with Pair a computer outlined" caption="Tap this on the phone, then scan" /> }}
{% </pictures> %}

If you don't see **Add device**:

{% <upcoming version="5.4.0"> %}
Click **Add a source**{{ <button_icon name="plus" /> }}, then **Phone with Telescope**.
{% </upcoming> %}

The code has all your computer's addresses in it, the Tailscale one too. The phone doesn't have to be at home to pair.

{% <trouble> %}
It can't connect
: Check that Tailscale is connected on both. Its default rules let Telescope through. With your own access rules, allow 7479 to the computer, 7480 and 8080 to the phone and UDP 7483 both ways. See [ports](@/reference/connection.md#ports).
{% </trouble> %}

## Start streaming {#start .step}

Click **Start streaming**{{ <button_icon name="play" /> }}. The stream, effects and virtual camera work as at home.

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
- **A phone at the cottage.** Plug it into power and turn on **Wait for my computer**, then start the camera from your desk.
- **Showing someone something.** Pair your phone with their Telescope and use your camera.
