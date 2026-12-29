+++
title = "Connection, network and ports: Telescope"
description = "USB, Wi-Fi, firewall ports 7479 to 7483 and 8080, ufw, firewalld and Tailscale."
weight = 17

[extra]
nav = "Connection, network and ports"
group = "System"
hint = "USB, Wi-Fi and what a firewall has to allow"
h1 = "Connection, network and ports"
lede = "How phones connect, what the computer listens on and how to open a firewall."
describes = "5.4"
meta = "Stuck? [Pairing fails](@/troubleshooting/pairing-fails.md)."
next = ["guides/away-from-home.md", "reference/privacy.md", "troubleshooting/pairing-fails.md"]
covers = ["rust/crates/link/src"]
checked = "48c6c1683"
+++

## Pairing {#pairing}

On the computer click **Add a source**{{ <button_icon name="plus" /> }}, pick **Android** and then **Telescope app**. Then either:

- **QR code:** tap **Pair a computer**{{ <button_icon name="qr_scan" app="phone" /> }} in the phone app and scan it. Telescope listens for this only while the window is open, on port 7479 by default.
- **Cable:** plug the phone in. A plugged-in phone pairs without a click while Telescope is open on it. You can also click the **Pair** button with its name.
- **No code:** open Telescope on the phone and it shows up at the top under **Found on your network**, above the QR code. Click **Add** and check that both show the same six digits. Then click **Codes match** on the computer and tap **Accept** on the phone. You can ask again 10 seconds after a declined or missed request, or 2 minutes after three in a row.

{% <upcoming version="5.5.0"> %}
The button in the phone app is called **Scan the code** while it has no computer paired. While the computer has no phone paired, the setup checklist shows the code too and port 7479 is open for it.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/code-pairing.webp" alt="The pairing code on the computer" caption="The code on the computer" /> }}
{{ <picture src="steps/phone-pair-a-computer.webp" alt="The phone app's Pairing card with Pair a computer outlined" caption="Tap this on the phone, then scan" /> }}
{% </pictures> %}

Several phones or computers
: One computer can have several phones and one phone can have several computers. You can pair another one while a camera streams.

What's saved for each phone
: Camera, output, transform, alert and effect settings. The canvas and the connection settings are the same for all of them.

Removing a phone
: **Remove** deletes the phone and its settings after asking. A phone that dropped the pairing or was reinstalled gets its old settings back when you pair it again, as long as it's still in the list. A computer you remove on the phone stays removed, also with the cable in, until you pair it again. If you remove a phone that's plugged in, it's only added again once you unplug it and plug it back in.

A browser camera or webcam you picked
: Telescope picks it again at the next start. You see a phone until it turns up. Picking something else cancels that.

The question mark button{{ <button_icon name="help" /> }} on the **Connection** card opens the setup checklist again.

You can also add a phone from **Sources**{{ <button_icon name="devices" /> }} in Settings, with **Add a source**{{ <button_icon name="plus" /> }}.

## USB {#usb}

Telescope uses USB while the phone is plugged in and answering. Otherwise it uses Wi-Fi. **Connect via** on the **Connection** card forces one of them for every phone. Hover the status line there to see why a plugged-in cable isn't used.

{% <pictures> %}
{{ <picture src="steps/connected-usb.webp" alt="The Connection card showing Ready and USB cable" caption="With the cable in use" /> }}
{% </pictures> %}

USB needs:

- `adb` on the computer (on Windows Telescope downloads it from Google after asking)
- [USB debugging](@/guides/usb-debugging.md) on the phone and accepting the prompt it shows

On Linux there's a second way over the cable for a phone with USB debugging off, which needs no `adb`: pick **Android**, then **Telescope app over USB** under **Add a source**. See [the USB link](@/reference/linux.md#usb-link).

## Ports {#ports}

| Port | Who listens | For | When |
|---|---|---|---|
| 7479 TCP | Computer | Pairing with the QR code | While the pairing window is open |
| 7480 TCP | Phone | Control connection | While the app is on screen, streaming or waiting for the computer |
| 8080 TCP | Phone | Video | While streaming |
| 7481 TCP | Computer | Browser camera | While it's picked or streaming |
| 7482 TCP | Computer | On Air sign page | While the sign is on |
| 7483 UDP | Both | Finding each other again | On the computer while Telescope runs, on the phone like 7480 |
| 7484 TCP | Computer | 3D headset viewer | While **Headset** and 3D are on |

{% <pictures> %}
{{ <picture src="steps/ports.webp" alt="The phone with ports 7480, 8080 and 7483, and the computer with ports 7479, 7481, 7482, 7483 and 7484" caption="Both listen on 7483" /> }}
{% </pictures> %}

If 7481 is taken, Browser camera uses another free port and its link shows which. Its video also uses random UDP ports.

{% <upcoming version="5.5.0"> %}
On Wi-Fi the phone's microphone uses a random UDP port too. If a firewall blocks it, the sound comes through 8080 like the video, with more dropouts on a bad connection.

A Browser camera link no longer changes, and 7481 is also open once one is in use. If the port is taken, the code and the links on the card show another one for as long as that lasts. Your bookmarks still point to 7481 and work again when it's free. If the computer doesn't answer for its `.local` name, Telescope does that on port 5353 UDP while Browser camera is there.
{% </upcoming> %}

If 7479 is taken, pairing uses another port that's only in the QR code. Allow Telescope itself in the firewall then instead of a port.

## Open the firewall {#firewall}

{% <tabs group="os" label="Your system"> %}
{% <tab key="windows" name="Windows"> %}
Open **Windows Security**, **Firewall & network protection**, **Allow an app through firewall** and click **Change settings**. Tick **telescopedesktop.exe** for **Private**, which covers every port. Also set your Wi-Fi or cable network to **Private** in Windows' network settings.

{% <pictures> %}
{{ <picture src="steps/win-firewall-apps.webp" alt="The Allowed apps list with the telescopedesktop.exe row outlined and ticked for Private" caption="In Allowed apps, after Change settings" /> }}
{{ <picture src="steps/win-network-private.webp" alt="The network's page in Windows Settings with Private network outlined" caption="In the network's settings" /> }}
{% </pictures> %}

{% <fold title="A rule for one port, in PowerShell as administrator"> %}
```powershell
New-NetFirewallRule -DisplayName "Telescope presence" -Direction Inbound -Program "C:\path\to\TelescopeDesktop.exe" -Protocol UDP -LocalPort 7483 -Action Allow
```
{% </fold> %}
{% </tab> %}
{% <tab key="linux" name="Linux"> %}
With ufw:

```sh
sudo ufw allow 7479/tcp && sudo ufw allow 7481/tcp && sudo ufw allow 7482/tcp && sudo ufw allow 7483/udp
```

With firewalld (add `--zone=` if your network isn't in the default zone):

```sh
sudo firewall-cmd --add-port=7479/tcp --add-port=7481/tcp --add-port=7482/tcp --add-port=7483/udp
sudo firewall-cmd --permanent --add-port=7479/tcp --add-port=7481/tcp --add-port=7482/tcp --add-port=7483/udp
```

The phone's network has to let UDP 7483 through too.

{% <fold title="Allow only your own network (ufw)"> %}
Use your own subnet and repeat it for each port.

```sh
sudo ufw allow from 192.168.1.0/24 to any port 7483 proto udp
```
{% </fold> %}
{% </tab> %}
{% </tabs> %}

{% <fold title="You opened ports 8765 to 8768 for an older Telescope"> %}
Swap them for 7479 to 7482. Leave 8765 open on the computer and 8766 on the phone if you still use an old version on one side. The message that asks you to update goes over those two.
{% </fold> %}

When Telescope finds a firewall in the way itself, it shows a **Firewall** line under the pairing code, with an **Allow** button on Windows or a command to copy on Linux. **Allow** adds a rule for Telescope on your local network only and removes rules that block it.

{% <pictures> %}
{{ <picture src="steps/pair-firewall-windows.webp" alt="The line Windows Firewall blocks phones here with its Allow button outlined" caption="On Windows" /> }}
{{ <picture src="steps/pair-firewall-linux.webp" alt="The line ufw may block the phone with a command and its copy button outlined" caption="On Linux" /> }}
{% </pictures> %}

## Versions {#versions}

The phone and the computer need the same version. One of them shows a prompt to update if they differ. [Updates](@/reference/updates.md#versions) has more.

## Tailscale {#tailscale}

It works without any setting. See [using a phone from far away](@/guides/away-from-home.md).

{% <fold title="How an address is chosen"> %}
The QR code lists the computer's local addresses first, then the Tailscale one. The phone tries them in that order.

The computer saves all of the phone's addresses. It tries the one found on the local network first, then the last that worked, then Tailscale.
{% </fold> %}

## Wi-Fi {#wifi}

Telescope shows a note when a weak signal or 2.4 GHz slows the stream. Move closer to the router, switch to 5 GHz or use a cable. That helps more than lowering the quality.
