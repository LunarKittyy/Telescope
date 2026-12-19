+++
title = "Privacy and permissions: Telescope"
description = "Encryption, what the apps connect to, permissions and what diagnostics contain."
weight = 18

[extra]
nav = "Privacy and permissions"
group = "System"
hint = "What goes over the network and what each permission is for"
h1 = "Privacy and permissions"
lede = "Video goes straight from the phone to your computer, encrypted. There's no account."
describes = "5.3"
next = ["reference/connection.md", "troubleshooting/report-a-bug.md", "reference/updates.md"]
covers = ["android/app/src/main/AndroidManifest.xml", "rust/crates/core/src/diagnostics.rs", "rust/crates/link/src/https.rs", "rust/crates/link/src/discovery.rs"]
checked = "8ca8eafdf"
+++

## What the apps send where {#network}

- The stream and controls are encrypted and go directly from phone to computer.
- The apps only go online to check GitHub for updates. On Windows the computer also fetches `adb` from Google and VB-Cable from VB-Audio, and only after you click to get them.
- The apps don't track you.
- This website counts visits with Cloudflare Web Analytics.

Someone on your network can still see that a stream is running and roughly how much data it moves.

## Permissions on the phone {#permissions}

| Permission | What it's for |
|---|---|
| Camera | Streaming from the phone's cameras |
| Microphone | The phone as a microphone on your computer |
| Local network | Letting your computer find and connect to the phone over Wi-Fi (not needed for USB) |
| Notifications | Showing when the camera streams, and stopping it from there |
| Battery | Keeping Android from stopping the stream with the screen off |
| Install apps | Telescope installing its own updates |

## Keeping it off the network {#local}

**Local only - USB** in the phone app takes the stream, controls and finding each other off the network. Only a USB cable works.

**Wait for my computer** (off by default) lets a paired computer start the camera with the screen off or the app closed. **Stop waiting** in its notification ends it.

## Pairing {#pairing}

The computer saves the phone's certificate at pairing and refuses a connection that shows a different one. The pairing secret only travels in the QR code, over `adb`, and inside the encrypted connection.

{% <upcoming version="5.4.0"> %}
Adding a phone found on your network takes **Accept** on the phone and **Codes match** on the computer. The six-digit code covers the certificate the computer saw, so someone in between would make the codes differ. A phone added over USB or the network without a click doesn't replace a saved phone's certificate: remove it and pair again. The phone's announcement on the network carries its name and a random id.
{% </upcoming> %}

{% <fold title="What goes over the network unencrypted"> %}
Phone and computer send each other small "I'm here" packets to find new addresses. They're signed so they can't be faked, but they're readable: identity, app version and address hints.
{% </fold> %}

## Pages Telescope serves {#pages}

- **Browser camera** (port 7481): only while it's picked or a browser is streaming. The page loads without the code's secret, but sending video needs it. It changes on every start and with **New link**. Its certificate isn't checked like a phone's, so use a phone on a network you don't trust.
- **On Air sign** (7482): only while switched on, serving the sign page and whether you're on air (that part only to the link's secret).
- **3D headset viewer** (7484, or another port shown in the link): the page loads without the link's secret, the picture needs it. **New link** replaces it.

## On the computer {#computer}

- On Linux only your user can read the folder with the pairing secrets.
- On Windows the camera driver sits in Program Files, where other programs can't swap it.

## What the diagnostics contain {#diagnostics}

**Copy diagnostics** collects what you need for a bug report: versions, system, settings and recent log lines. Pairing tokens, addresses and your home folder are left out. It goes nowhere unless you paste it somewhere.
