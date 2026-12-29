+++
title = "Sources: Telescope"
description = "Phones, browser camera, webcams, capture cards, DSLRs and other programs through Spout or PipeWire."
weight = 7

[extra]
nav = "Sources"
group = "Sources and outputs"
hint = "Everything Telescope can take a picture from"
h1 = "Sources"
lede = "Everything Telescope can take a picture from, and what each one can and can't do."
describes = "5.4"
meta = "Looking for steps? [Android on Linux](@/guides/phone-webcam-linux.md), [iPhone](@/guides/iphone-webcam.md) or [a webcam or DSLR](@/guides/webcam-capture-card-dslr.md)."
next = ["reference/layouts.md", "reference/camera.md", "reference/connection.md"]
covers = ["rust/crates/link/src/browser", "rust/crates/link/web", "rust/crates/outputs/src/webcam*", "rust/crates/outputs/src/spout*", "rust/crates/shell/src/sources.rs", "rust/crates/streams"]
checked = "be094aaaf"
+++

You pick what to stream in the **source picker** at the top left of the window. **Add a source**{{ <button_icon name="plus" /> }} first shows a choice of what kind of source it is, then which way to add it. The **Sources**{{ <button_icon name="devices" /> }} tab in Settings lists what you have. You can rename, hide and remove sources there.

{% <upcoming version="5.5.0"> %}
In that tab the dots{{ <button_icon name="dots" /> }} next to a source replace the pencil and the bin. **Rename**, **Colour** and **Remove** are under them. A source's icon has the colour you pick wherever it's listed. **Default** gives it the colour of its kind again.

A source you haven't named is called by what Telescope can find out about it, like "Firefox on Android" for a browser. Clear the name of one you did name to get that back.
{% </upcoming> %}

## Phone with the Telescope app {#android}

An Android 8 or newer phone, over Wi-Fi, USB or [away from home](@/guides/away-from-home.md). This is the source with the most controls: lenses, exposure, focus, zoom, the mic and photos. See [Camera and quality](@/reference/camera.md) and [pairing](@/reference/connection.md).

Pick **Android**, then **Telescope app**. Phones with Telescope open on your network show up at the top under **Found on your network** with an **Add** button, above the QR code. Pairing that way shows the same six-digit code on both screens. **Telescope app over USB** is for the cable without USB debugging, on Linux only. Open Telescope on the phone when it asks and accept. After that it connects every time the phone is plugged in. [The USB link](@/reference/linux.md#usb-link) has the catch. The name phones show for your computer is under **This computer** on the **Sources**{{ <button_icon name="devices" /> }} tab in Settings.

{% <pictures> %}
{{ <picture src="steps/add-source-phone.webp" alt="The Android step of Add a source with Telescope app outlined" /> }}
{% </pictures> %}

## Browser camera {#browser-camera}

The camera of any phone, tablet or laptop with an up-to-date browser. The steps are in the guides for [an iPhone](@/guides/iphone-webcam.md#browser) and [a laptop or tablet](@/guides/laptop-tablet-webcam.md).

{% <pictures> %}
{{ <picture src="steps/list-browser-camera.webp" alt="The source picker with Browser camera outlined" caption="In the source picker" /> }}
{% </pictures> %}

Code and link
: The **Browser camera** card shows both. **New link** makes a fresh code, stops the old one and drops the browsers connected with it. Apps then see the wait screen.

Resolution and frame rate
: 480p to 1080p and 15 to 30 fps, on the card. The card also shows what the browser really sends, which can be less when the device or Wi-Fi can't keep up. It warns you if the device itself is too slow.

Microphone
: Works with the **Microphone** card. It arrives without echo cancellation or noise suppression, since Discord, Zoom and the like have their own.

Several devices
: Each device that scans the code gets its own virtual camera.

Saved browsers
: They're listed under their device name. A browser only gets saved settings once you change something, and it's forgotten after 60 days without connecting. The bin button{{ <button_icon name="trash" /> }} removes it.

{% <upcoming version="5.5.0"> %}
Each camera has a separate link that works after Telescope restarts, until you press **New link** or remove the camera. Bookmark the **Link** on the card to connect again without scanning. Anyone who has it can send video to your computer.

Where it can, **Link** uses the computer's name (ending in `.local`) and keeps working when the address changes. Otherwise it uses the IP address. **Other links** can be opened for the **IP address**, with a list if the computer has several, and with Tailscale running for a **Tailscale** link that works away from home. A page that's left open connects again after a lost connection or when Telescope starts again. If you stopped the camera in Telescope, it stays stopped until you start it there or tap **Start** on the page, even if you close Telescope in between.

For another camera, pick **Browser camera** under **Add a source** again. If two devices open the same link, the camera goes to the one that opened it last. This replaces the list of saved browsers.

**Remove** deletes the camera's presets and settings and ends its link.
{% </upcoming> %}

Settings that don't apply
: Camera, output and alert settings. On Linux the virtual camera is 1920x1080 unless you change the canvas size under **Video**{{ <button_icon name="video" /> }} in settings.

## Webcams, capture cards and DSLRs {#webcams-and-capture-cards}

Anything the computer treats as a webcam: a USB webcam, a camera in its webcam mode or an HDMI capture card. Older DSLRs stream their live view over USB. They're added the moment you plug them in, work with every effect and can stream next to a phone. The [guide](@/guides/webcam-capture-card-dslr.md) has the steps.

{% <pictures> %}
{{ <picture src="steps/list-webcam.webp" alt="The source picker with a USB camera outlined" caption="In the same picker" /> }}
{% </pictures> %}

Resolution and frame rate
: On the **Webcam** card, saved for each camera. **Auto** takes the largest size up to 1080p the camera can send at your frame rate. The card shows what it really sends.

Picture settings
: Exposure, gain, white balance, focus, zoom, anti-flicker and whatever else the camera offers, each with its own range. A manual slider is greyed out while its **Auto** is on. They're saved for each camera and applied every time it opens. **Reset**{{ <button_icon name="reset" /> }} restores the camera's own defaults.

  {% <fold title="Why anti-flicker starts where it does"> %}
  Telescope guesses your mains frequency (50 or 60 Hz) from your time zone to stop lights flickering. Anti-flicker is only there on Linux for now. On Windows some cameras don't offer the frame rate setting either.
  {% </fold> %}

  {% <upcoming version="5.5.0"> %}
  Each of these also works from a [keyboard shortcut or a Stream Deck](@/guides/presets-and-shortcuts.md) and the [MCP server](@/reference/mcp.md). On Windows, cameras that let Telescope set anti-flicker have it too.
  {% </upcoming> %}

Big sizes
: Larger sizes often arrive compressed (MJPEG), because a USB 2 webcam can't usually fit raw 1080p at 30 fps through the cable.

Unplugging
: A camera unplugged while streaming stays put. Apps see the wait screen until it's back. An idle one disappears from the source picker.

In use elsewhere
: On Linux only one app can have a webcam at a time, and Windows sometimes shares it. The **Connection** card reports it, with the other app's name if it can tell, and Telescope starts as soon as it's free.

Microphone
: The webcam's own mic isn't passed through. Pick it in your call app.

Not listed
: Telescope's own virtual cameras and others like OBS Virtual Camera. You can hide a camera you don't use with the eye button{{ <button_icon name="eye" /> }} in the **Sources**{{ <button_icon name="devices" /> }} tab. To hide them all, switch off **Webcams** in Settings, under **Plugins**{{ <button_icon name="plug" /> }}.

{% <upcoming version="5.5.0"> %}
On Linux **OBS Virtual Camera** is listed while OBS sends to it.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/sources-eye-off.webp" alt="The Sources page in settings with the crossed-out eye next to a hidden webcam outlined" /> }}
{% </pictures> %}

### DSLR live view {#dslr-live-view}

Linux has everything it needs built in. Windows uses its own camera driver, for Nikon and Canon cameras in PTP mode.

Picture
: Small, about 640x426 at 30 fps on one older DSLR.

Controls
: White balance, a **Focus** button and a focus slider that moves faster the further you hold it, plus aperture and exposure compensation that you step with arrows or the mouse wheel. On a Nikon the dial has to be on **M**. Changes made on the camera show up within a couple of seconds.

Quirks
: ISO and shutter speed aren't available in live view. On some cameras a new aperture only reaches the picture after live view restarts. The picture freezes briefly and the mirror clicks about a second after you stop changing it. Cameras also end live view every few minutes and Telescope starts it again.

Photos
: [Photos](@/reference/photos.md) works, and saves to the computer and not to the camera's memory card.

## Spout capture {#spout-capture}

Takes the picture from programs that share it through Spout: games with a stream camera, OBS, VTuber programs and 3D tools. It's off at first. In Settings, under **Plugins**{{ <button_icon name="plug" /> }}, switch on **Spout capture** (under **Sources**) and click **Restart now**. Each program shows up in the list under the name it shares.

Windows
: Any program that sends through Spout.

Linux
: Spout only exists inside Proton, for Windows games and programs. [Spout2PW](https://github.com/tasokait/spout2pw) passes their pictures on to Telescope, as long as PipeWire is running. Its page lists the Proton versions it works with.

Frame rate
: Set on the **Spout capture** card (30 to start with) and saved for each sender. A paused sender has its last picture sent again about once a second.

Colours and see-through
: Ordinary 8-bit pictures only. Transparency is dropped and clear areas show what's underneath them, often black. 10-bit and floating point senders can't be read.

When a sender stops
: One that's streaming holds its place and apps see the wait screen. One that isn't disappears from the list. A stuck one on Linux is marked **Picture frozen**.

Odd names
: Senders whose name isn't plain text (some old programs) aren't listed.

{% <upcoming version="5.5.0"> %}
On Linux this is called **PipeWire input**. It takes the picture of any program that shares one through PipeWire, like gamescope or a GStreamer pipeline. On Windows it's still **Spout capture**. Pick **Another program** in **Add a source**{{ <button_icon name="plus" /> }} to switch it on.

Another app's screen share, a picture meant for one particular program and Telescope's own cameras aren't listed. Webcams are in the source picker without this.

A program has to offer an ordinary 8-bit RGB picture. One that only has compressed or YUV video isn't listed. OBS can only send its picture here on Windows, with a Spout plugin. On Linux use [its virtual camera](@/guides/obs.md#from-obs).
{% </upcoming> %}

## iPhone with LensLink {#lenslink}

[LensLink](https://github.com/MyNamesEMurray/LensLink) is a camera app for iPhone and iPad that streams over Wi-Fi or a USB cable. It's a Lab plugin and may change. You get the picture and the mic. LensLink has its own controls for the lens, zoom and exposure.

1. Get it [from the App Store](https://apps.apple.com/app/lenslink-camera/id6790673163), open it and start the camera. For Wi-Fi, both need to be on the same network.
2. In Telescope choose **Add a source**{{ <button_icon name="plus" /> }}, then **iPhone and iPad** and **LensLink**.
3. Press **Add** next to the phone under **Found on your network**, or type its IP address. On a cable, plug the iPhone in, tap **Trust** if prompted, then press **Add** next to it under **Plugged in**.
4. For sound, turn on **Send phone mic to OBS** in LensLink and the **Microphone** card in Telescope.

Over Wi-Fi, a phone you added from the list is found again if its address changes. If your network blocks that search, the phone is tried at the address it had last. One you typed in is always tried at that address. A phone on a cable reconnects when you plug it back in. Cable and Wi-Fi are added separately.

The first time you open LensLink, a prompt offers it access to your local network. Allow it, or the phone won't show up in the list. If you tapped **Don't Allow**, turn **Local Network** back on for LensLink in the iPhone's Settings. You can also type the phone's IP address, which skips the search. It's under **Settings**, **Wi-Fi** on the iPhone, in the network's details.

For a cable, unlock the iPhone and use a cable that carries data. Some cheap ones only charge. LensLink has to be open on the screen, since iOS stops an app that goes to the background.

The cable needs Apple Devices or iTunes on Windows and `usbmuxd` on Linux.

{% <upcoming version="5.5.0"> %}
The **Camera** card has the controls your phone reports. An older iPhone or LensLink version has fewer. A change made on the phone shows up in Telescope. **Pick from the preview** under White balance sets it from something white or grey in the picture.

The **Stream output** card has resolution, frame rate and a **Quality** choice of Balanced or Maximum. Telescope only sends what you pick there. A phone you haven't set up keeps the format LensLink is on. While the phone sends its sound, the **Microphone** card can also choose which of its microphones to use. What you set is saved for that phone.

If you tap **Arm Remote Start** in LensLink, Start in Telescope turns the camera on and Stop turns it off.
{% </upcoming> %}

LensLink has to send H.264 in standard colour. Turn off HEVC, HDR and Log if Telescope shows a message about the format. To hide it, switch off **LensLink Camera** in Settings, under **Plugins**{{ <button_icon name="plug" /> }}.

## iPhone with Moblin {#moblin}

For an iPhone you already stream with.

Telescope receives the Mobcam stream of [Moblin](https://github.com/eerimoq/moblin) over a USB cable. It's a Lab plugin and may change. You get the picture only, without sound or camera controls. Mobcam needs Moblin 34.2137.0 or newer.

1. Unlock the iPhone, plug it into the computer with a data cable and tap **Trust** if prompted.
2. In Moblin's settings open **Streams**, tap **Create** and pick **Mobcam**. Set its URL to `mobcam://localhost:7790`. The port has to be 7790, the one the USB link goes to.
3. In that stream's **Video** settings, set **Codec** to **H.264/AVC**. New ones start on H.265, which Telescope can't read. Then press **Go live**.
4. In Telescope choose **Add a source**{{ <button_icon name="plus" /> }}, then **iPhone and iPad** and **Moblin**. Press **Add** next to the phone under **Plugged in**.

Moblin has to be open on the screen, since iOS stops an app that goes to the background. The cable needs Apple Devices or iTunes on Windows and `usbmuxd` on Linux. The phone reconnects when you plug it back in. Without a cable, Moblin works through [Network stream](#network-stream), which needs a separate SRT or RTMP stream in Moblin. The Mobcam stream doesn't work there. To hide it, switch off **Moblin** in Settings, under **Plugins**{{ <button_icon name="plug" /> }}.

{% <upcoming version="5.5.0"> %}
Moblin's sound works with the **Microphone** card, in time with the picture. Its switch works once sound arrives. Pick the microphone in Moblin.
{% </upcoming> %}

{% <upcoming version="5.5.0"> %}
H.265 works too. Leave **Codec** the way Moblin sets it. 10-bit video doesn't work.
{% </upcoming> %}

## Network stream {#network-stream}

For video that an app or IP camera sends over the network by RTSP, SRT or RTMP, such as most IP cameras, Larix or Moblin. It's a Lab plugin. Choose **Add a source**{{ <button_icon name="plus" /> }}, **Network stream** and then the kind of stream.

{{ <howto name="add-a-network-stream" alt="Adding an RTSP camera. The plus in Connection is clicked and Network stream is picked. The camera's address is typed and Add is clicked. The camera shows up in the list." /> }}

RTSP
: Telescope connects to the camera. Start the stream there and enter its address, like `rtsp://192.168.1.20:8554/stream`. A user name and password go in the address, as `user:password@` right after `rtsp://`. They're saved in Telescope's settings and left out of the log.

SRT
: The app sends to Telescope. Keep port 9000 or pick another above 1023, then copy the address into the app. It has to connect as the caller, without a passphrase.

RTMP
: The app sends to Telescope. Keep port 1935 or pick another and copy the address into the app. Any app path and stream key work.

It accepts only 8-bit H.264 and has no sound, camera settings or photos. Encrypted streams don't work. A firewall has to let the SRT or RTMP port through, which only listens while the source is streaming. Rename, hide or remove it in the **Sources**{{ <button_icon name="devices" /> }} tab.

{% <upcoming version="5.5.0"> %}
There's also **HTTP**, for a live stream with an `http://` or `https://` address, like `http://192.168.1.20:8080/video`. HLS (`.m3u8`), MPEG-TS, FLV, MP4 and Matroska streams work, and so does MJPEG from IP Webcam, ESP32 camera boards, OctoPrint and older IP cameras. A user name and password go in the address as `user:password@` and are kept like RTSP's. `https://` works if the certificate is trusted.

HLS comes in parts and is usually a few seconds behind, or about one second with low-latency HLS. If it has several qualities, Telescope picks the one that fits your canvas size. An address that answers with one JPEG each time, like an ESP32 board's `/capture`, is asked for a new picture 5 times a second. Recordings and encrypted streams don't play.

If the address opens a web page, like `http://192.168.1.20:8080` for IP Webcam, Telescope looks for the video behind it: what the page itself shows, then `/video`, `/stream` and the usual addresses of ESP32 boards and OctoPrint. It only asks that device and saves the address that works. If it finds nothing, enter the right one with **Change address** in the banner.
{% </upcoming> %}

{% <upcoming version="5.5.0"> %}
**Change address**, under the dots{{ <button_icon name="dots" /> }} next to a network stream in the **Sources**{{ <button_icon name="devices" /> }} tab, points it at a new address or port. A name you gave it and its settings stay. A saved password shows as stars and stays unless you type a new one. An RTSP camera that turns down TCP is read over UDP.
{% </upcoming> %}

{% <upcoming version="5.5.0"> %}
Sound in a network stream works with the **Microphone** card, in time with the picture. Its switch works once sound arrives. Telescope plays AAC, Opus and G.711. With another format or no sound you only get the picture.
{% </upcoming> %}

{% <upcoming version="5.5.0"> %}
The video can be H.264 or H.265, both 8-bit, in every kind of stream. HLS with several qualities plays the H.264 ones if there are any. For 10-bit or HDR video, switch the app or camera to 8-bit. A graphics card without H.265 leaves it to the processor, at up to two and a half times the work of H.264. Pick H.264 on an older computer that falls behind.

If you build or program a camera yourself, like an ESP32 board, give it [Telescope's camera API](https://github.com/LunarKittyy/Telescope/blob/master/docs/development/camera-api.md) and the **Camera** card controls its zoom, aperture and whatever else it has. Add it as **HTTP** by its address alone, like `192.168.1.50`. A camera with a key asks for it on the Camera card.
{% </upcoming> %}

## Android through scrcpy {#android-through-scrcpy}

The camera and mic of an Android 12 or newer phone without the Telescope app on it, over USB or Wi-Fi with USB debugging on. Under **Add a source** pick **Android**, then **scrcpy**. It puts [scrcpy](https://github.com/Genymobile/scrcpy)'s small server on the phone while streaming. It isn't marked Lab, but Plugins tags it **Limited** because some things will never work.

**Over USB:**

1. Get adb on the computer. On Linux install your distro's Android platform tools. On Windows the banner shown without adb has a **Get adb** button. You can also click **Add a source**{{ <button_icon name="plus" /> }}, **Android**, **Telescope app** and **Get adb from Google**.
2. On the phone, [turn on USB debugging](@/guides/usb-debugging.md).
3. Plug it in and allow the computer when the phone prompts you.
4. Click **Add a source**{{ <button_icon name="plus" /> }}, **Android** and **scrcpy**, then press **Start streaming**{{ <button_icon name="play" /> }}. It stays in the source picker until you remove it.

**Over Wi-Fi** (both devices on the same network):

1. On the phone, turn on **Wireless debugging** in Developer options and tap **Pair device with pairing code**.
2. On the computer, click **Add a source**{{ <button_icon name="plus" /> }}, **Android** and **Pair a phone for Wireless debugging**. Type the address and the code from the phone, then click **Pair**.
3. If the phone isn't on the card after a few seconds, run `adb connect <address>` with the **IP address & Port** from the Wireless debugging screen, which isn't the pairing port.
4. Pick **Android through scrcpy** and start streaming.

If you've already ticked **Always allow from this computer** for USB debugging, go straight to `adb connect`. On Windows the adb that Telescope fetched is `%LOCALAPPDATA%\Telescope\platform-tools\adb.exe`. The phone uses a new port each time Wireless debugging is switched on, and Telescope follows it. You only pair once.

You choose the phone, camera, resolution and frame rate on the **Android through scrcpy** card. **Auto** takes 1920x1080 where the camera has it. The phone's mic works from the **Microphone** card while the camera is streaming. Mic only isn't available. You don't get zoom, exposure, focus, photos or the phone's warnings. Effects on the computer work. If the phone is unplugged, apps see the wait screen until it's back. If the Telescope app on that phone is already using the camera, this waits for it.

{% <upcoming version="5.5.0"> %}
The **Camera** card gets **Zoom** and a **Torch** switch for this source, with no picture restart. A camera without a flash shows **Zoom** only. Exposure and focus still aren't available.
{% </upcoming> %}

The picture is turned to match how you hold the phone when a stream starts. That needs the screen on. Otherwise turn it on the **Transforms** card, or stop and start after moving the phone.

## Spout send {#spout-send}

This one is an output and not a source: it shares a stream's picture with other programs on the computer. It's off at first. In Settings, under **Plugins**{{ <button_icon name="plug" /> }}, switch on **Spout send** (under **Streaming**) and click **Restart now**. Then turn on **Share this stream** on its card. The [OBS guide](@/guides/obs.md#spout-send) has the steps.

Name
: **Telescope**, a dash and the phone's name. On Windows it's a Spout sender and on Linux a PipeWire video source, which programs inside Proton can't see.

{% <upcoming version="5.5.0"> %}
Two cameras with the same name get a number, like **Telescope - Door (2)**. On Linux a new name goes out right away and OBS keeps the source. An OBS that was already open lists the new name after a restart. With several cameras in one picture, the stream going to **Telescope** is called **Telescope - One picture**. On Windows a new name comes with the next start and has to be picked again in OBS. The combined picture keeps the phone's name there.
{% </upcoming> %}

What's shared
: The same picture the virtual camera gets, after every effect. With several cameras in one picture, the stream going to **Telescope** shares the combined one.

Transparent background
: Cuts the background out for programs that can lay it over something. It uses Background or Chroma key, and switches Background to Blur while nothing else needs it. That only happens for the stream you're looking at. Turn on Background or Chroma key for any others.

{% <upcoming version="5.5.0"> %}
Background switches to Blur for those too.
{% </upcoming> %}

When it appears
: With the first picture. On Windows it goes a few seconds after the stream stops. On Linux it stays while **Share this stream** is on.

{% <upcoming version="5.5.0"> %}
On Linux this is called **PipeWire output**. On Windows it's still **Spout send**.
{% </upcoming> %}
