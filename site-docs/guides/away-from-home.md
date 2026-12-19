+++
title = "Use a phone camera from far away: Telescope"
description = "Use a phone that isn't at home as a camera, through Tailscale."
weight = 15

[extra]
nav = "Use a phone from far away"
group = "Day to day"
hint = "Over Tailscale, without opening ports"
h1 = "Use a phone from far away"
lede = "A phone at a friend's place, or at the cottage, can be your camera. Tailscale joins your devices into one private network. Telescope uses it without any setting."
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

## Pair {#pair .step}

Open Telescope on both. On the computer click **Add device**. On the phone tap **Pair a computer** and scan the code.

{% <upcoming version="5.4.0"> %}
Click **Add a source**, then **Phone with Telescope**.
{% </upcoming> %}

The code holds all your computer's addresses. That's how the phone reaches it from wherever you pair.

{% <trouble> %}
It can't connect
: If you use Tailscale access rules, the phone needs to reach the computer on port 7479 while pairing. The computer needs to reach the phone on 7480 and 8080. Both need UDP 7483. The default rules allow this. See [ports](@/reference/connection.md#ports).
{% </trouble> %}

## Start streaming {#start .step}

Click **Start streaming**. The stream, effects and virtual camera work as at home.

## Check the path {#path .step}

Tailscale links devices directly when it can and through a relay when it can't. A relay adds delay and has less bandwidth.

```sh
tailscale ping <name of the other device>
```

`via <address>:<port>` is direct, `via DERP(<region>)` is relayed. The first few answers can be relayed while a direct path is being found. Look at several. If it stays relayed, a strict router on one side is usually why. `tailscale status` also lists each device as `direct` or `relay`. Tailscale's page on [connection types](https://tailscale.com/docs/reference/connection-types) helps.

## Things to do with it {#ideas}

- **A friend as a guest.** Their phone shows up as a direct camera in your OBS, sharper than a screen-captured call. Share one machine with them to leave your other devices private. The pairing code works like a password. Show it only to the person who should scan it.
- **A phone at the cottage.** Plug it into power and turn on **Wait for my computer**, then start the camera from your desk.
- **Showing someone something.** Pair your phone with their Telescope and use your camera.
