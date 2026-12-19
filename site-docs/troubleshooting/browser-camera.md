+++
title = "The browser camera doesn't work: Telescope"
description = "The page won't load, “Connecting the video...”, Safari warnings, iPhone."
weight = 11

[extra]
nav = "Browser camera"
group = "Features"
hint = "The page won't load or the video won't start"
h1 = "The browser camera doesn't work"
lede = "For an iPhone, iPad or anything else streaming from its browser."
covers = ["docs/troubleshooting.md", "rust/crates/link/web", "rust/crates/link/src/browser"]
checked = "8ca8eafdf"
+++

{% <first> %}
## The page won't load {#load}

- Both on the same network. The card lists an address for each one, so use the one that matches.
- Let port **7481** through the computer's firewall. If that port was taken the link shows the one in use. On Windows, if you clicked **Cancel** on the firewall question, tick Telescope in **Windows Security**, **Firewall & network protection**, **Allow an app through firewall**.

You may see "Nothing has reached this computer yet" on the card while no device has connected.
{% </first> %}

## "The connection isn't private" {#warning}

That's expected. Your computer made the security certificate itself. On Safari tap **Show Details**, then **visit this website**. On Chrome tap **Advanced**, then **Proceed**.

## "This code was replaced on the computer." {#replaced}

The code changed (**New link**, or Telescope restarted). Scan the code on the card again. The same goes for "Can't reach the computer. If its code changed, scan it again."

## Stuck on "Connecting the video…" or keeps reconnecting {#connecting}

The video uses UDP ports chosen each time, which a strict firewall can block even with 7481 open. On Windows allow Telescope itself, not only the port. On Linux allow incoming UDP from your local network, or turn the firewall off for a moment to check that's the cause.

## It stops when the phone locks or you switch apps {#locked}

Phones pause the camera for pages in the background. Leave the page open with the screen on. Going back to it starts it again.

## Firefox changes size or frame rate {#firefox}

Firefox can still drop frames or change size a little when the phone or the Wi-Fi struggles. The card shows what it really sends. A smaller resolution or lower frame rate usually helps.

## Back to the guide {#back}

[Your iPhone as a webcam](@/guides/iphone-webcam.md) starts from the beginning. Still stuck? [Report it](@/troubleshooting/report-a-bug.md).
