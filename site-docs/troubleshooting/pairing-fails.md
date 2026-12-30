+++
title = "Pairing fails: Telescope"
description = "“Couldn't reach your computer.” The phone can't pair, QR code scan, firewall, port 7479, public network, VPN or guest Wi-Fi."
weight = 2

[extra]
nav = "Pairing fails"
group = "Getting started"
hint = "The phone can't reach the computer"
h1 = "Pairing fails"
lede = "You scan the code and the phone shows “Couldn't reach your computer.”, or nothing happens."
covers = ["rust/crates/link/src/firewall.rs", "rust/crates/link/src/pairing.rs"]
checked = "cd7dcb73c"
+++

{% <first> %}
## Let the phone through the firewall {#firewall}

Check two quick things first. The phone and computer have to be on the same Wi-Fi, and the pairing window has to be open on the computer.

{% <pictures> %}
{{ <picture src="steps/phone-pairing-failed.webp" alt="The phone app's Pairing failed message, with Couldn't reach your computer and the addresses it tried" caption="What the phone shows" /> }}
{{ <picture src="steps/wifi-same.webp" alt="Drawing of a phone and a computer connected on one Wi-Fi" caption="Both on the same Wi-Fi" /> }}
{% </pictures> %}

After that the usual cause is the computer's firewall. Phones connect on port **7479** (TCP) while you pair.

{% <tabs group="os" label="Your system"> %}
{% <tab key="windows" name="Windows"> %}
1. Open **Settings**, **Network & internet**, click your network and set it to **Private**. Windows treats a new Wi-Fi as **Public**.
2. Open **Windows Security**, **Firewall & network protection**, **Allow an app through firewall**. Click **Change settings** and tick **telescopedesktop.exe** with its **Private** box. Windows blocks Telescope until you do this if you cancelled its firewall question the first time.

{% <pictures> %}
{{ <picture src="steps/win-network-private.webp" alt="The network's page in Windows Settings with Private network marked" caption="In the network's settings" /> }}
{{ <picture src="steps/win-firewall-apps.webp" alt="The Allowed apps list with the telescopedesktop.exe row marked and ticked for Private" caption="In Allowed apps, after Change settings" /> }}
{% </pictures> %}
{% </tab> %}
{% <tab key="linux" name="Linux"> %}
With ufw:

```sh
sudo ufw allow 7479/tcp
```

With firewalld:

```sh
sudo firewall-cmd --add-port=7479/tcp
sudo firewall-cmd --permanent --add-port=7479/tcp
```

Telescope uses more ports after pairing. See [ports](@/reference/connection.md#ports).
{% </tab> %}
{% </tabs> %}

Telescope checks for a firewall in the way. If it finds one, a **Firewall** line under the pairing code shows the fix.

- **Windows:** click **Allow** and confirm the admin prompt. If you answered No or it timed out, click **Allow** again. If it still can't change the firewall, use the list above.
- **Linux:** copy the command it shows and run it in a terminal. Telescope can't always read the firewall's rules without your password. A line with **may block** shows up after 15 seconds without a pairing, even if the ports are open already.

{% <pictures> %}
{{ <picture src="steps/pair-firewall-windows.webp" alt="The line Windows Firewall blocks phones here with its Allow button marked" caption="On Windows" /> }}
{{ <picture src="steps/pair-firewall-linux.webp" alt="The line ufw may block the phone with a command and its copy button marked" caption="On Linux" /> }}
{% </pictures> %}

Adding a phone under **Found on your network** works with these ports closed, and streaming does too.
{% </first> %}

## The code won't scan, or "That's not a Telescope pairing code." {#wrong-code}

Scan it from inside the Telescope phone app, with **Scan the code**{{ <button_icon name="qr_scan" app="phone" /> }} (**Pair a computer** once a computer is paired). The phone's own camera app can't read the pairing code.

Telescope's setup checklist has another code under **Scan to download**. That one only gets you the app. The pairing code is under **Connect your phone** while no phone is paired, and also shows up when you click **Add a source**{{ <button_icon name="plus" /> }} and pick **Android**, then **Telescope app**.

{% <pictures> %}
{{ <picture src="steps/code-download.webp" alt="The Get set up checklist with the Scan to download code and the Add a source button under it" caption="This code only downloads the app" /> }}
{{ <picture src="steps/code-pairing.webp" alt="The pairing window with a large code and the words Scan this in the phone app" caption="This is the one to scan" /> }}
{% </pictures> %}

## "This code is from a different Telescope version." {#versions}

Update Telescope on both the computer and the phone to the latest version. A message like "Update Telescope on your computer to keep using this phone with it" names the one that's behind.

## A VPN is on {#vpn}

A VPN on either device can block traffic inside your own network. Turn on its option for local network access, pause it or use USB. This goes for streaming over Wi-Fi too. You can leave Tailscale on. See [using a phone from far away](@/guides/away-from-home.md).

## Guest or public Wi-Fi {#guest}

Those networks usually stop devices from talking to each other. Use a network you control, or pair over USB.

{% <pictures> %}
{{ <picture src="steps/wifi-guest.webp" alt="Drawing of a phone on a guest Wi-Fi and a computer on another, with the line between them cut" /> }}
{% </pictures> %}

## Pair over a cable instead {#usb}

Plug the phone in and click the **Pair** button with its name in the pairing window. It needs `adb` on the computer and [USB debugging](@/guides/usb-debugging.md) on the phone. [USB](@/reference/connection.md#usb) has the details.

On Linux you can also click **Add a source**{{ <button_icon name="plus" /> }}, **Android**, then **Telescope app over USB**, which needs neither. You enter a password once. Open Telescope on the phone when prompted.

{% <pictures> %}
{{ <picture src="steps/pair-usb.webp" alt="The pairing window with a Pair button for the phone that's plugged in" /> }}
{% </pictures> %}

"Google refused the download"
: Google blocks the `adb` download in some countries. Get its platform-tools some other way, click **pick an adb you already have** and choose `adb.exe` or the zip. Pairing over Wi-Fi works without `adb`.

## It's paired now {#after}

Carry on with [starting the stream on Windows](@/guides/phone-webcam-windows.md#start) or [on Linux](@/guides/phone-webcam-linux.md#start).

## None of this helped {#ask}

The phone lists every address it tried and how each one failed. Add that list when you [report it](@/troubleshooting/report-a-bug.md).
