<!-- covers: rust/crates/link/src/net.rs rust/crates/link/src/pairing.rs rust/crates/link/src/connection.rs rust/crates/link/src/discovery.rs rust/crates/link/src/phones.rs rust/crates/link/src/https.rs rust/crates/link/src/session_client.rs rust/crates/system/src/updates* android/app/src/main/kotlin/com/telescope/Pairing.kt android/app/src/main/kotlin/com/telescope/PairedComputers.kt android/app/src/main/kotlin/com/telescope/PhoneTls.kt android/app/src/main/kotlin/com/telescope/TlsIdentity.kt android/app/src/main/kotlin/com/telescope/Updater.kt android/app/src/main/kotlin/com/telescope/UpdateLogic.kt; checked: c2558d614 -->
# Connection and privacy

Pairing phones, what the apps send where, and updates.

## Pairing phones and how they connect

- **Add a source** in the Sources tab of Settings (the button next to the picker opens it, and the picker ends with the same entry) asks what you have: **Android**, **iPhone and iPad**, **Browser camera** or **Network stream**. The first two then list the ways to connect it and the arrow at the top returns to the step before. **Android**, **Telescope app** pairs by QR code or by plugging the phone in over USB and clicking its **Pair** button (USB needs adb, which Windows downloads from Google after asking, plus [Developer options](https://developer.android.com/studio/debug/dev-options#enable) with [USB debugging](https://developer.android.com/studio/debug/dev-options#Enable-debugging) turned on in the phone). A plugged-in phone pairs without a click while Telescope is open on it, also without Add a source open. One with the app closed shows under **Plugged in** in the Sources tab with a note to open it. One with an older Telescope gets a note to update it instead. Removing a phone that is plugged in doesn't add it straight back. That waits until it is plugged in again. You can scan the code with a different phone while one is on the cable. Pairing while the shown card streams leaves that stream running. The new phone appears in the picker, ready to pick or add as another stream
- The **?** next to it shows the setup checklist again. Click it again to close it
- Phones with Telescope open on the same network show under **Found on your network** in the Sources tab, also when they're paired to other computers. **Add** sends the phone a request. The phone shows **Accept** and **Decline** with a six-digit code that the computer shows too. When they match, click **Codes match** on the computer and tap **Accept** on the phone. The pairing is saved once both happened. For a computer the phone already knows, the prompt is to pair again, replacing the pairing from before. After a Decline or a request nobody answers, that computer has to wait 10 seconds before asking again. Three in a row make that 2 minutes. The QR code and the **Pair** button keep working as before
- You can pair several phones to one computer and one phone to several computers
- A phone's settings last as long as the phone is in the list on the computer, also after the phone dropped the pairing or was reinstalled (pairing again goes over the old entry). The bin button next to a phone in the Sources tab asks first, then deletes its settings too. It leaves other phones, Browser cameras and webcams alone. Settings left by a phone removed in an earlier version are cleaned up when Telescope starts
- The Connection card follows the kind of source picked. For a phone it is the card described here. For a webcam it is one status line (Streaming, Ready or what is wrong, like another app using the camera)
- Telescope uses USB when the phone is plugged in and answering and Wi-Fi otherwise. If a cable is plugged in but isn't used the Connection panel explains why. **Connect via** can force either one
- On Linux a phone that's on the cable and answering over adb is switched to a direct USB link, which beats adb's forwarding on delay. It needs a one-time rule (**USB link** in Settings, [details](../setup.md#the-usb-link-without-adb-optional)). Android shows a one-time prompt to open Telescope for it. A phone that's been on the link since Telescope started no longer needs USB debugging. Without the rule, or if you decline on the phone, adb is used as before
- Paired devices exchange authenticated presence packets to refresh their addresses. Existing pairings learn the computer's addresses on their next successful connection, including USB. If both devices' remembered addresses are stale and network discovery is blocked, connect over USB or pair again
- On a slow Wi-Fi stream the note shows when a weak signal or 2.4 GHz is the cause, since moving closer, a 5 GHz network or a cable fixes that better than lowering quality
- The phone's screen is always on while the app is open because Android only runs Wi-Fi at full speed with the screen on. You can press the power button and the stream continues
- **Black screen** next to Preview in the phone app turns the screen black, with or without a stream, and turns the brightness all the way down once its status text has faded. It saves battery on an OLED screen and some phones are less likely to close Telescope while it's on screen than with the screen off. It stays black until you double tap or press Back, even when a stream starts or stops, and through the power and Home buttons. A single tap shows the stream's status for a few seconds, at normal brightness so it's readable
- Camera, output, transform and alert settings are saved per phone and so are picture effects like Background or the Fun pack, and the settings of Photos, Phototrap and Stargazer. Connection settings and the canvas are shared
- A Browser camera or webcam you picked is remembered when Telescope starts, even if it isn't there yet. Until it turns up a phone shows instead. Picking something else forgets the pick

## Sources

The picker lists your sources first (phones and the Browser camera, which everyone gets to start with), then what is plugged in (webcams, capture cards and DSLRs are added the moment you plug them in), then **Add a source**. The button next to the picker opens the Sources tab of Settings:

- **Found on your network** lists sources Telescope can see but you haven't added, with an **Add** button each. It only shows when something is found
- **Your sources** lists everything you added, with its status (Streaming, Ready or Offline where Telescope knows it). The pencil renames it, the bin removes it and the eye hides it from the picker. A hidden source is dimmed and stays in this list. Press the eye again to show it. The one you're streaming from stays in the picker until you pick another
- **Plugged in** lists hardware with the pencil and the eye. It has no bin, because unplugging it is how it goes
- **This computer** holds the name phones show for this computer. Type a new one and it saves when you leave the field

Updating changes nothing for phones, which stay where they were. The Browser camera is added for everyone, and the bin takes it off again.

## Over Tailscale

[Tailscale](https://tailscale.com) puts your devices on one private network (a tailnet) with an address like `100.x.y.z` each, wherever they are. Telescope needs no setting switched on for it.

How it works with Telescope:

- The QR code lists the computer's addresses, LAN ones first and the Tailscale one after. The LAN ones are tried first over Wi-Fi, then every address on whatever network the phone has. Away from home that ends on the Tailscale address. Each attempt gets 2 seconds and the whole run 12.
- All of the phone's addresses are stored on the computer. Later the phone's address found on the local network is tried first, then the last one that worked, then the rest with Tailscale first.
- Pairing by QR code starts with **Pair a computer** in the phone app and needs **Add a source**, **Android**, **Telescope app** open on the computer, because that's the only time its pairing server (port 7479 by default) runs. The phone has to reach the computer for this and a **Firewall** line shows up under the code if something on the computer is in the way ([what it does](../troubleshooting.md#pairing-and-connecting)). Pairing with **Add** under **Found on your network** goes the other way. The computer reaches the phone on 7480, like every connection after pairing. After that both devices exchange presence packets and the computer checks the phone over HTTPS.
- If you use Tailscale access rules, the phone needs to reach the computer on 7479 while pairing. The computer needs to reach the phone on 7480 and 8080. [Browser camera](sources.md#browser-camera) uses 7481 on the computer. Both devices also need UDP 7483 for presence. Tailscale's default rules allow all of this.
- Telescope on the phone and the computer have to be the same version. Older versions used ports 8765 to 8768. If one side is older the other one shows a message with the one to update: "Update the Telescope app on <phone name> to connect" on the computer or "Update Telescope on your computer to keep using this phone with it" on the phone. If you open ports by hand, open all the ones in the bullet above (more in [troubleshooting](../troubleshooting.md#pairing-and-connecting)).

### Which path Tailscale uses

Tailscale connects two devices directly when it can and goes through a relay server (DERP) when it can't. A relay adds delay and has less bandwidth. This shows which one you're on:

```bash
tailscale ping <name of the other device>
```

A direct connection answers with `via <address>:<port>`. A relayed one reports `via DERP(<region>)`. The first answers can go through the relay while Tailscale is still working out a direct path. Look at a few. `tailscale status` also lists each device as `direct` or `relay`.

If it remains on DERP a stricter router on either side is usually why. Tailscale's documentation on connection types covers what helps.

## Privacy

- Session requests and streams are encrypted. The desktop stores your phone's certificate at pairing and refuses a connection that shows up with a different one. Presence packets carry authenticated identities, app versions and address hints without encryption
- The pairing token is only sent in the QR code (or over adb) and inside the encrypted connection
- The phone's network announcement carries its name and a random id, nothing more. Pairing over the network takes Accept on the phone with the app in front and Codes match on the computer. The six-digit code covers the certificate the computer saw. With a device in between, the two screens would show different codes. A phone added over USB or the network without a click doesn't replace a saved phone's certificate. Changing that takes Remove and pairing again
- Someone on the network can still see that a stream is running and roughly how much data it moves. **Local only - USB** in the Android app takes the stream, controls and presence off the network entirely
- **Wait for my computer** (off by default) lets you start the camera from your PC with the phone's screen off or the app closed. Tap **Stop waiting** in its notification to end it
- Browser camera only listens on its port (7481 by default) while it is picked or a browser is streaming. The page can be loaded without a token but sending video needs the token in the code, which changes on every start and on **New link**. Its certificate isn't pinned like a phone's. Use a phone on a network you don't trust
- The On Air sign listens on port 7482 while it's switched on. It serves only the sign page and whether you're on air (that part only to its link's token)
- The 3D headset viewer listens on TCP port 7484 by default (the link shows the port if another one was needed) while **Headset** and 3D are on. Its page can be loaded without a token but the picture needs the link's token, which **New link** replaces
- The apps only go online to check GitHub for updates. On Windows the desktop also fetches adb from Google and VB-Cable from VB-Audio but only after you click to get them
- On Linux only your user can read the config folder with the pairing tokens. On Windows the camera driver sits in Program Files where other programs can't swap it

## Updates

- Both apps check at launch and once a day, on **Stable** or **Nightly**
- **Desktop:** an **Update** button appears in the header and installs in one click (not while streaming). If an update gets cut short or the new version won't start the next launch finishes it or restores the old one. A system-wide install (like a distro package) points you back to the way you installed it for updates
- **Phone:** the update card downloads, checks and installs the new APK. If the phone app is older than the desktop the Connection panel mentions it and can update it over USB
- **Different versions:** when the phone and the desktop run different app versions, the desktop shows a notice naming the phone. When both run releases or both run nightlies, the notice names the older side. Otherwise it notes that the versions differ. The phone shows the same on its home screen for a computer it has heard from since the app started, with both version numbers and no side named (no notice shows for a desktop that doesn't report a version). Both clear when the versions match, even while streaming. Your own dev builds do not trigger it

<details>
<summary><b>Updating an unzipped Windows copy</b></summary>

Updating installs the new version for your user instead (Start menu entry and uninstaller, no admin) and then deletes the unzipped folder. Only Telescope's own files go. Settings, paired phones and adb come along and a desktop shortcut gets swapped for one to the installed copy. Copies on a USB stick or network drive update in place. Anywhere else you can tick **Keep this copy where it is** in Updates to do the same.
</details>
