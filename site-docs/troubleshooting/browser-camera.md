+++
title = "The browser camera doesn't work: Telescope"
description = "The page won't load, “Connecting the video...”, Safari warnings, iPhone."
weight = 11

[extra]
nav = "Browser camera"
group = "Features"
hint = "The page won't load or the video won't start"
h1 = "The browser camera doesn't work"
lede = "For an iPhone, an iPad or anything else that streams from its browser."
covers = ["rust/crates/link/web", "rust/crates/link/src/browser"]
checked = "48c6c1683"
+++

{% <first> %}
## The page won't load {#load}

The card shows "Nothing has reached this computer yet."

- **Same network:** connect the phone and the computer to the same Wi-Fi. The card lists an address for each network the computer is on.
- **Windows:** open **Windows Security**, **Firewall & network protection**, **Allow an app through firewall**. Click **Change settings**, then tick **telescopedesktop.exe** and **Private** next to it.
- **Linux:** let port **7481** (TCP) through the firewall. The link on the card shows another number if that port was taken.

{% <pictures> %}
{{ <picture src="steps/wifi-same.webp" alt="A phone and a computer inside one Wi-Fi network, connected" caption="Both on the same Wi-Fi" /> }}
{{ <picture src="steps/win-firewall-apps.webp" alt="Windows' list of allowed apps with telescopedesktop.exe ticked under Private" caption="The row to tick on Windows" /> }}
{% </pictures> %}
{% </first> %}

## "The connection isn't private" {#warning}

That's expected. The connection is encrypted, but your computer made the security certificate itself. On Safari tap **Show Details**, then **visit this website**:

{% <pictures> %}
{{ <picture src="steps/safari-details.webp" alt="A drawing of Safari's warning with Show Details outlined" caption="First" /> }}
{{ <picture src="steps/safari-visit.webp" alt="A drawing of the details with the link visit this website outlined" caption="Then" /> }}
{% </pictures> %}

On Chrome tap **Advanced** and then **Proceed**:

{% <pictures> %}
{{ <picture src="steps/chrome-advanced.webp" alt="Chrome's warning on a phone with the Advanced button outlined" caption="First" /> }}
{{ <picture src="steps/chrome-proceed.webp" alt="The text below the warning with the Proceed link outlined" caption="Then, under the text" /> }}
{% </pictures> %}

## "This code was replaced on the computer." {#replaced}

Scan the code on the card again. It changes when Telescope restarts or you click **New link**. "Can't reach the computer" can have the same cause.

It also happens after the computer joins another network, such as a hotspot. The security certificate is made again for the new address. Reload the page on the phone and accept the warning once more, or scan the code again. The page shows "This code is old" when the code changed and names the security certificate when the network did.

{% <upcoming version="5.5.0"> %}
A restart of Telescope no longer changes the link. The page shows "This link doesn't work any more." when someone pressed **New link** for that camera or removed it. Scan the code on the card again, or copy the new link and bookmark that one.

**"Waiting for Telescope on the computer."** The page connects when Telescope starts. Reload it if Telescope is running already. A link with an IP address in it stops working when the computer gets another address.

**The link with the computer's name doesn't open.** Some networks and devices can't find a `.local` name. A Windows computer on a network set to **Public** is one case. Set yours to **Private**. You can also reserve an address for the computer in your router and bookmark the **IP address** link under **Other links**.
{% </upcoming> %}

## Stuck on "Connecting the video…" or keeps reconnecting {#connecting}

A strict firewall can block the video even with port 7481 open, because it uses other UDP ports each time.

- **Windows:** allow Telescope itself as above, not only the port.
- **Linux:** allow incoming UDP from your local network. Turn the firewall off for a moment to check that it's the cause.

## It stops when the phone locks or you switch apps {#locked}

Phones pause the camera for pages in the background. Open the page again. If it shows that capture is paused, tap **Resume**. Leave the page in front with the screen on.

If the picture keeps stopping, check two settings on the iPhone. Set **Auto-Lock** to a long time or **Never** under **Settings**, **Display & Brightness**. Turn off **Low Power Mode**, which dims and locks the screen sooner.

{% <upcoming version="5.5.0"> %}
## The page says the camera is stopped on the computer {#stopped}

Start it in Telescope, or tap **Stop** and then **Start** on the page. A camera that only lost its connection goes live again without that.
{% </upcoming> %}

## Firefox changes size or frame rate {#firefox}

Pick a smaller resolution or a lower frame rate on the card. Firefox does this when the phone or the Wi-Fi is too slow.

## None of this helped {#ask}

[Your iPhone as a webcam](@/guides/iphone-webcam.md) goes through the setup from the start. You can also [report it](@/troubleshooting/report-a-bug.md) with the name of the phone and its browser.
