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
describes = "5.4"
next = ["reference/connection.md", "troubleshooting/report-a-bug.md", "reference/updates.md"]
covers = ["android/app/src/main/AndroidManifest.xml", "rust/crates/core/src/diagnostics.rs", "rust/crates/link/src/https.rs", "rust/crates/link/src/discovery.rs"]
checked = "6beabcc61"
+++

## What the apps send where {#network}

- The stream and controls are encrypted and go directly from phone to computer. That's for the phone app and Browser camera. LensLink over Wi-Fi, RTSP, SRT and RTMP aren't encrypted.
- The apps go online to check GitHub for updates. After you click to get them, Telescope also downloads the part that finds people from GitHub and, on Windows, `adb` from Google and VB-Cable from VB-Audio.
- The apps don't track you.
- This website counts visits with Cloudflare Web Analytics.

Someone on your network can still see that a stream is running and roughly how much data it moves.

## Data I can see {#data-i-see}

- Aggregate number of downloads and views reported by GitHub and Cloudflare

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

Phones can also pair without a code. Adding one found on your network takes **Accept** on the phone and **Codes match** on the computer. The six digits are made from the certificate the computer got. They differ if someone is in between.

A phone added without a click doesn't replace a saved phone's certificate. Remove the saved one and pair again. On the network the phone announces its name and a random id.

{% <fold title="What goes over the network unencrypted"> %}
Phone and computer send each other small "I'm here" packets to find new addresses. They're signed and can't be faked. Others on the network can read them. They hold an identity, the app version and address hints.
{% </fold> %}

## Pages Telescope serves {#pages}

- **Browser camera** (port 7481) is only there while it's picked or a browser is streaming. Anyone on your network can open the page. Sending video needs the secret in the code, which changes on every start and with **New link**. The phone can't check the computer's certificate here the way the Telescope app does. Use the app on a network you don't trust.
- **On Air sign** (7482) is only there while it's switched on. Anyone on your network can open the page. Whether you're on air is only shown with the secret in the link.
- **3D headset viewer** (7484, or another port shown in the link) lets anyone open the page. The picture needs the secret in the link. **New link** replaces it.

{% <upcoming version="5.5.0"> %}
Browser camera links now work until you press **New link** or remove the camera, also after a restart. Anyone who has a camera's link can send video to your computer. After one of its links has been copied or used, the page is there for as long as Telescope runs. Wrong guesses get slower answers. If the computer doesn't answer for its `.local` name, Telescope does that on your private network while the page is there.
{% </upcoming> %}

## On the computer {#computer}

- On Linux only your user can read the folder with the pairing secrets.
- On Windows the camera driver sits in Program Files, where other programs can't swap it.

## What the diagnostics contain {#diagnostics}

**Copy** next to **Diagnostics** copies what a bug report needs, which is versions, your system, settings and recent log lines. Pairing tokens, addresses and your home folder are left out. It's only copied. Nothing is sent until you paste it somewhere.
