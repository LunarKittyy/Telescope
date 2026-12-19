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
describes = "5.3"
meta = "Stuck? [Pairing fails](@/troubleshooting/pairing-fails.md)."
next = ["guides/away-from-home.md", "reference/privacy.md", "troubleshooting/pairing-fails.md"]
covers = ["docs/features/connection.md", "rust/crates/link/src"]
checked = "8ca8eafdf"
+++

## Pairing {#pairing}

On the computer click **Add device**. Then either:

- **QR code:** tap **Pair a computer** in the phone app and scan it. Telescope listens for this only while the window is open, on port 7479 by default.
- **Cable:** plug the phone in and click its **Pair** button. A plugged-in phone isn't paired until you click it.

You can pair several phones to one computer and one phone to several computers. You can scan the code with another phone while one is on the cable. Pairing while a camera streams leaves it running.

A phone's settings last while the phone is in the list on the computer, also after it dropped the pairing or was reinstalled. **Remove** deletes them, after asking. Camera, output, transform, alert and effect settings are saved per phone.

The **?** next to **Add device** reopens the setup checklist.

Connection settings and the canvas are shared between phones. A browser camera or webcam you picked is remembered when Telescope starts. Until it turns up, a phone shows instead, and picking something else forgets it.

{% <upcoming version="5.4.0"> %}
Use **Add a source** in the **Sources** tab of Settings and pick **Phone with Telescope** to pair by QR code or cable. A plugged-in phone pairs without a click while Telescope is open on it. Phones with Telescope open on your network show under **Found on your network**: click **Add**, check the six-digit code matches on both, then click **Codes match** on the computer and tap **Accept** on the phone. A declined or unanswered request has to wait 10 seconds, and 2 minutes after three in a row. The QR code still works. Removed phones that are still plugged in aren't added back until you plug them in again.
{% </upcoming> %}

## USB {#usb}

Telescope uses USB when the phone is plugged in and answering, and Wi-Fi otherwise. **Connect via** on the **Connection** card forces one (USB only never uses Wi-Fi). If a cable is plugged in but unused, hover the status line to see why.

USB needs:

- `adb` on the computer (on Windows Telescope downloads it from Google after asking)
- [Developer options](https://developer.android.com/studio/debug/dev-options#enable) and [USB debugging](https://developer.android.com/studio/debug/dev-options#Enable-debugging) on the phone, and accepting the prompt it shows

{% <upcoming version="5.4.0"> %}
On Linux a phone on the cable can switch to a direct USB link with a lower delay, see [the USB link](@/reference/linux.md#usb-link).
{% </upcoming> %}

## Ports {#ports}

| Port | Who listens | For | When |
|---|---|---|---|
| 7479 TCP | Computer | Pairing with the QR code | While the pairing window is open |
| 7480 TCP | Phone | Control connection | Always |
| 8080 TCP | Phone | Video | While streaming |
| 7481 TCP | Computer | Browser camera | While it's picked or streaming |
| 7482 TCP | Computer | On Air sign page | While the sign is on |
| 7483 UDP | Both | Finding each other again | Always |
| 7484 TCP | Computer | 3D headset viewer | While **Headset** and 3D are on |

Browser camera takes another free port if 7481 is taken, and its link shows which. Pairing does too, but the port is only in the QR code. With 7479 taken, allow Telescope itself in the firewall instead of the port.

Browser camera video also uses random UDP ports.

## Open the firewall {#firewall}

{% <tabs group="os" label="Your system"> %}
{% <tab key="windows" name="Windows"> %}
Allow **Telescope** itself in **Windows Security**, **Firewall & network protection**, **Allow an app through firewall**, and set your network to **Private**. The first time, Windows asks about Telescope and that rule covers every port.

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

To allow only your own network with ufw: `sudo ufw allow from 192.168.1.0/24 to any port 7483 proto udp` (use your own subnet). The phone has to permit UDP 7483 too.
{% </tab> %}
{% </tabs> %}

If you opened 8765 to 8768 for an older Telescope, swap them for 7479 to 7482. For a few releases the "please update" messages between an old and a new version go over the old ports (8765 on the computer while pairing, 8766 on the phone). With only the new ports open you don't get told which side to update.

{% <upcoming version="5.4.0"> %}
Telescope checks for a firewall in the way and shows a **Firewall** line under the pairing code, with an **Allow** button on Windows or a command to copy on Linux. Windows' **Allow** adds a rule for Telescope's program and ports for your local network only, and removes rules that block this copy of Telescope.
{% </upcoming> %}

## Versions {#versions}

The phone and computer apps need to be the same version. Otherwise one of them asks you to update.

## Tailscale {#tailscale}

No setting needed. See [using a phone from far away](@/guides/away-from-home.md).

{% <fold title="How an address is chosen"> %}
The QR code lists the computer's local addresses first, then the Tailscale one, and the phone tries them in that order. The computer saves all of the phone's addresses and tries the one found on the local network first, then the last that worked, then Tailscale.
{% </fold> %}

## Wi-Fi {#wifi}

A note appears when a weak signal or 2.4 GHz is slowing the stream. Moving closer, 5 GHz or a cable fixes that better than lowering quality.
