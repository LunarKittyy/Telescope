+++
title = "Things to try with Telescope"
description = "Night sky, field monitor, watching animals, a microscope, a teleprompter and other things to do with a phone camera."
weight = 18

[extra]
nav = "Things to try"
group = "Day to day"
hint = "Night sky, field monitor, wildlife and more"
h1 = "Things to try"
lede = "Ideas that don't come to mind first, from a phone on the other side of the world to a camera pointed at the night sky. Each one is a few steps."
next = ["guides/presets-and-shortcuts.md", "guides/several-cameras.md", "reference/plugins.md"]
covers = ["rust/crates/effects/src/stargazer*", "rust/crates/effects/src/phototrap*", "rust/crates/effects/src/photos*", "rust/crates/effects/src/desk*", "rust/crates/effects/src/notes*", "rust/crates/effects/src/cinema*", "rust/crates/effects/src/qr_reader*", "rust/crates/effects/src/stereo_plugin*", "rust/crates/system/src/mcp*.rs"]
checked = "48c6c1683"
+++

{% <needs> %}
**Switching on a plugin**

Some of these need a plugin that's off at first. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming**, open **Plugins**{{ <button_icon name="plug" /> }}, flip the switch and click **Restart now**. The plugin's card appears after the restart. Plugins tagged **Lab** are early versions that work but may change.

{% <pictures> %}
{{ <picture src="steps/plugin-switch.webp" alt="The Plugins page with the switch of a plugin that's off outlined" caption="Switch it on" /> }}
{{ <picture src="steps/plugin-restart.webp" alt="The orange bar at the bottom of the page with Restart now outlined" caption="Then restart" /> }}
{% </pictures> %}
{% </needs> %}

## Outdoors {#outdoors}

### Look at the night sky {#look-at-the-night-sky}

Clip the phone to a telescope's eyepiece (an actual telescope, not this app :)) and Stargazer stacks the frames into a sharper moon or planet, a clearer faint sky or star trails. It's a Lab plugin.

1. Switch on **Stargazer** under **Camera** and click **Restart now**.
2. Start the stream with the phone on the eyepiece. Turn the focuser until the **Focus** number on the card is as high as it goes. **Low light**{{ <button_icon name="moon" /> }} on the **Camera** card helps each frame catch more.
3. Pick **Lucky** for the moon and planets, **Live** for faint things or **Trails** for star trails, then press **Start**. For a faint sky, set **Frames from** to **Photos** to stack long photos.
4. The result is saved as a PNG in Pictures/Telescope/Stargazer. **Show the stack on the camera** sends it to your apps too.

{% <pictures> %}
{{ <picture src="steps/stargazer-start.webp" alt="The Stargazer card with Lucky picked and the Start button outlined" /> }}
{% </pictures> %}

### Watch animals while you're away {#watch-animals-while-youre-away}

Point the phone at a bird feeder or a garden path and let Phototrap take a burst of photos when something moves. It's a Lab plugin.

1. Switch on **Phototrap** under **Camera** and click **Restart now**.
2. Start the stream with the phone pointing where the animals go.
3. Press **Draw zone** and mark the area on the preview. You can draw up to four. With none, the whole picture is watched.
4. Set how many **Photos** a burst takes, the **Pause**{{ <button_icon name="timer" /> }} before it can go off again and the **Sensitivity**{{ <button_icon name="gauge" /> }}. Higher catches smaller movements and more false alarms.
5. Turn on **Armed**. The photos go to the **Save in** folder.

{% <pictures> %}
{{ <picture src="steps/phototrap-zone.webp" alt="The Phototrap card with the Draw zone button outlined" /> }}
{% </pictures> %}

A phone left outside needs power and a dry spot. With **Wait for my computer** in the phone app you can start it from your desk.

### Use a phone from far away {#use-a-phone-from-far-away}

[Tailscale](https://tailscale.com) gives the phone and the computer addresses that work from anywhere and Telescope can use them.

{% <pictures> %}
{{ <picture src="steps/far-away.webp" alt="A phone at the cottage and a computer at home, connected" /> }}
{% </pictures> %}

1. Install Tailscale on the phone and the computer and sign in to the same account.
2. Open Telescope on both, click **Add a source**{{ <button_icon name="plus" /> }}, pick **Android** and **Telescope app** and scan the code with the phone.
3. Stream as usual.

**A phone left at the cottage.** Plug it into power, switch on **Wait for my computer** and start its camera from your desk. [Away from home](@/guides/away-from-home.md) has the ports and checks.

**A friend as a remote guest** works the same way, see [Calls](#friend-as-guest).

## Filming {#filming}

### Use it as a field monitor for filming {#use-it-as-a-field-monitor-for-filming}

Cinema tools put a filming monitor's checks on the big preview while you set ISO, shutter and focus. Your apps never see them.

1. Switch on **Cinema tools** under **Preview tools** and click **Restart now**.
2. Start the stream and turn on **Focus peaking**, which outlines what's sharp. Turn the focus until the outline sits on your subject.
3. **Zebras** stripe what's about to turn pure white and **False colour** paints the picture by brightness. **Scope** adds a histogram, waveform, RGB parade or vectorscope.

**Guides** and **Level** help with framing and a straight horizon.

{% <pictures> %}
{{ <picture src="steps/focus-peaking.webp" alt="A plush moth on a chair with red outlines on everything that's in focus and lines for the thirds" caption="Focus peaking and guides" /> }}
{{ <picture src="steps/cinema-card.webp" alt="The Cinema tools card with Focus peaking on and outlined" caption="Where to switch them on" /> }}
{% </pictures> %}

### Take photos with a DSLR from your computer {#take-photos-with-a-dslr-from-your-computer}

Use Telescope as a big live preview and a comfortable settings panel for a DSLR. This works with Nikon and Canon cameras on Linux and Windows.

1. Plug the camera in with live view on (a Nikon needs its dial on **M**) and pick it in the source picker.
2. Switch on **Photos** under **Camera** and click **Restart now**. Start the stream.
3. The **Webcam** card changes white balance, focus, aperture and whatever else the camera allows. The **Photos** card has **ISO**, **Shutter** and **How many**.
4. Press **Take photo**. You get RAW and JPEG together if the camera does that. They go to the **Save in** folder.

{% <pictures> %}
{{ <picture src="steps/photos-take.webp" alt="The Photos card for a DSLR with the Take photo button outlined" /> }}
{% </pictures> %}

The live picture on older cameras is small. More in [the DSLR guide](@/guides/dslr-webcam.md) and [Photos](@/reference/photos.md).

### Read a script while looking at the lens {#read-a-script-while-looking-at-the-lens}

The teleprompter puts your text on the phone's screen right under the front camera. You look almost at the lens while reading.

1. Switch on **Teleprompter** under **On screen** and click **Restart now**.
2. Use the front camera with the phone facing you. Type your lines on the **Teleprompter** card and press **Send to phone**{{ <button_icon name="send_phone" /> }}.
3. Each line is a step. **Next** and **Previous** can go on keys (a presentation clicker works, since it sends keys), or press **Play**{{ <button_icon name="play" /> }} for **Auto** scrolling at the **Speed** you set.

{% <pictures> %}
{{ <picture src="steps/teleprompter-send.webp" alt="The Teleprompter card with the Send to phone button outlined" /> }}
{% </pictures> %}

### Make 3D with two phones {#make-3d-with-two-phones}

Two phones become one 3D picture, for red/cyan glasses or a headset. It's a Lab plugin, and two phones of the same model work best.

1. Switch on **3D** under **Streaming** and click **Restart now**.
2. Start one phone, then click the plus button{{ <button_icon name="plus" /> }} next to **Stop** and add the second.
3. Turn on the switch on the **3D** card and pick a **Look**. **Swap eyes** fixes a picture that looks inside out.

{% <upcoming version="5.5.0"> %}
**Cameras**{{ <button_icon name="grid" /> }} replaces the plus button. Click an empty place in it to add the second phone.
{% </upcoming> %}

The controls for lining the phones up are in [3D from two phones](@/reference/layouts.md#3d-from-two-phones).

## Calls {#calls}

### Switch between you and a whiteboard {#switch-between-you-and-a-whiteboard}

Save one scene with you talking and another with the whiteboard behind you, cut out and straightened.

1. Switch on **Desk and document mode** under **Camera** and click **Restart now**.
2. Start the stream, set up the picture for talking, click **Presets**{{ <button_icon name="bookmark" /> }} and save it as "Talking".
3. Turn on **Desk mode**, press **Mark the sheet**{{ <button_icon name="corners" /> }} and drag the four corners onto the board. Press **Done**. **Contrast** evens out the light across it.
4. Save that as "Board". Click a preset to switch.
5. To switch with a key, add a shortcut for **Apply a preset** for each one under **Keyboard shortcuts**{{ <button_icon name="keyboard" /> }} in settings.

{% <pictures> %}
{{ <picture src="steps/desk-mark.webp" alt="The Desk mode card with the Mark the sheet button outlined" /> }}
{% </pictures> %}

With two cameras, put Desk mode on the board's one and combine them in [one picture](@/guides/several-cameras.md).

### Stand in front of your game or slides {#stand-in-front-of-your-game}

Telescope can cut you out without a green screen and OBS puts you over whatever is on the screen. [Put yourself over a game or your screen](@/guides/over-a-game.md) has the steps.

### Have a friend as a remote guest {#friend-as-guest}

Their camera shows up in your OBS looking much sharper than a screen-captured video call. Pair their phone with your computer [from far away](#use-a-phone-from-far-away). Tailscale can share one machine with them without giving them your other devices. The pairing code works like a password. Only show it to them.

### Use a friend's iPhone as a second camera {#use-a-friends-iphone-as-a-second-camera}

Nothing to install on their phone. Click the plus button{{ <button_icon name="plus" /> }} next to **Stop**, pick **Browser camera**, and let them scan the code and tap **Start**. Their browser warns that the connection isn't private the first time, which is [expected](@/guides/iphone-webcam.md#open). Each device that joins gets its own virtual camera.

{% <upcoming version="5.5.0"> %}
**Cameras**{{ <button_icon name="grid" /> }} replaces the plus button. Click an empty place there and pick **Browser camera** for each friend. A second device that scans the same code takes over that camera. Press **New link** on the card when the evening's over, as their link works until then.
{% </upcoming> %}

### Let an AI app set your colours {#ask-an-ai-app-to-tune-your-look}

With the MCP server, an AI app can look at Telescope and change its settings. Describe the look you want and it sets it up.

1. Switch on **MCP server** under **Extras** and click **Restart now**.
2. Add Telescope to the AI app's MCP settings, as shown in [MCP server](@/reference/mcp.md).
3. Describe what you want. The right half of the **MCP**{{ <button_icon name="plug" /> }} button in the header bar undoes the AI's changes.

{% <upcoming version="5.5.0"> %}
The **MCP** button and its tab show a robot{{ <button_icon name="robot" /> }} instead of the plug.
{% </upcoming> %}

To let it look but not touch, set **Access** to **Read only** on the **MCP**{{ <button_icon name="plug" /> }} tab in settings.

## Odd jobs {#odd-jobs}

### Put a phone on a microscope {#put-a-phone-on-a-microscope}

The computer's window is a much bigger screen than the phone's.

1. Hold the phone over the eyepiece and start the stream.
2. Set **Focus**{{ <button_icon name="focus" /> }} to **Manual** on the **Camera** card and turn it until it's sharp.
3. If the light keeps changing, set ISO and shutter yourself, or nudge **Brightness**{{ <button_icon name="sun" /> }}.

{% <pictures> %}
{{ <picture src="steps/focus-manual.webp" alt="The Camera card with Manual outlined in the Focus row" /> }}
{% </pictures> %}

### Join a café's Wi-Fi with its code {#join-the-cafe-wi-fi-with-its-qr-code}

Hold the QR code up to the camera and Telescope copies the password for you.

1. Switch on **QR code reader** under **Preview tools** and click **Restart now**.
2. Start the stream and show it the code. A green outline marks it and a notification shows what was copied.
3. Paste the password into the Wi-Fi box on the computer.

{% <pictures> %}
{{ <picture src="steps/qr-outline.webp" alt="A QR code in the camera's picture with a green outline around it" caption="The green outline means it was read" /> }}
{% </pictures> %}

A link or any other text is copied as it is.
