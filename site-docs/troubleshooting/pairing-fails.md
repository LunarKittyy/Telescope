+++
title = "Pairing fails: Telescope"
description = "“Couldn't reach your computer.” QR code scan, firewall, port 7479, public network, VPN or guest Wi-Fi."
weight = 2

[extra]
nav = "Pairing fails"
group = "Getting started"
hint = "The phone can't reach the computer"
h1 = "Pairing fails"
lede = "The phone says “Couldn't reach your computer.” after you scan the pairing code, or nothing happens."
covers = ["docs/troubleshooting.md", "rust/crates/link/src/firewall.rs", "rust/crates/link/src/pairing.rs"]
checked = "8ca8eafdf"
+++

{% <first> %}
## Let the phone through the firewall {#firewall}

Start with the computer's firewall. Phones connect to it on port **7479** (TCP) while you pair.

{% <tabs group="os" label="Your system"> %}
{% <tab key="windows" name="Windows"> %}
1. Open **Settings**, **Network & internet**, click your network and set it to **Private**. Windows treats a new Wi-Fi as **Public**.
2. Open **Windows Security**, **Firewall & network protection**, **Allow an app through firewall**, and tick **Telescope** there. If you cancelled Windows' firewall question the first time, it may be blocking Telescope until you do this.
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

More ports are used after pairing, see [ports](@/reference/connection.md#ports).
{% </tab> %}
{% </tabs> %}

{% <upcoming version="5.4.0"> %}
Telescope shows a **Firewall** line under the pairing code when it finds one in the way. On Windows click **Allow** and confirm the admin prompt. On Linux copy the command it shows and run it in a terminal. It can't read ufw's rules, so the ufw line appears after 15 seconds without a pairing even if the ports are already open.

- **Admin access was refused:** the prompt was answered with No or timed out. Click **Allow** again.
- **Couldn't change Windows Firewall:** allow Telescope through the list under **Allow an app through firewall**, as above.

Adding a phone under **Found on your network** goes from the computer to the phone, so it works with these ports closed. So does streaming.
{% </upcoming> %}
{% </first> %}

## Check the basics {#basics}

- Phone and computer are on the same Wi-Fi.
- The pairing window is still open on the computer. Telescope only listens while it is.
- You scanned with **Pair a computer** in the Telescope phone app. The phone's own camera app can't read the pairing code, and the code under **Scan to download** is only for getting the app.

The phone lists every address it tried and how each one failed. That's worth including if you ask for help.

## "That's not a Telescope pairing code." {#wrong-code}

You scanned a different code. Open the pairing window on the computer with **Add device** and scan that one.

{% <upcoming version="5.4.0"> %}
The button is **Add a source**, then **Phone with Telescope**.
{% </upcoming> %}

## "This code is from a different Telescope version." {#versions}

The computer and the phone have different versions. Update both to the latest one.

"Update Telescope on your computer to keep using this phone with it", or "Update the Telescope app on your phone to connect", means the same thing: update the side it names.

## A VPN is on {#vpn}

It can block traffic inside your own network. Turn on its "allow local network access" option, pause it while pairing, or use USB. Streaming over Wi-Fi needs the same. Tailscale can stay on, see [using a phone from far away](@/guides/away-from-home.md).

## Guest or public Wi-Fi {#guest}

Those networks usually stop devices from talking to each other. Use a network you control, or pair over USB.

## Pair over a cable instead {#usb}

Plug the phone in and click its **Pair** button in the pairing window. It needs `adb` on the computer and USB debugging on the phone. A plugged-in phone isn't paired until you click the button. [USB](@/reference/connection.md#usb) has the details, and what the USB line is telling you.

"Google refused the download"
: Google blocks the adb download in some countries. Get Google's platform-tools some other way, then click **Pick an adb you already have** and choose `adb.exe` or the zip. Wi-Fi works without adb.

## It's paired now {#after}

Carry on with [starting the stream on Windows](@/guides/phone-webcam-windows.md#start) or [on Linux](@/guides/phone-webcam-linux.md#start). Still stuck? [Report it](@/troubleshooting/report-a-bug.md) with your diagnostics.
