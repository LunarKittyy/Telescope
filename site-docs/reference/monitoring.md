+++
title = "On Air sign and monitoring: Telescope"
description = "On Air sign, stream statistics, frame rate and latency."
weight = 10

[extra]
nav = "On Air sign and monitoring"
group = "Sources and outputs"
hint = "See that you're live and how the stream is doing"
h1 = "On Air sign and monitoring"
lede = "Let the people around you know you're on camera and check how the stream is doing."
describes = "5.4"
next = ["troubleshooting/lag-and-low-fps.md", "troubleshooting/report-a-bug.md", "reference/sound.md"]
covers = ["rust/crates/effects/src/on_air*", "rust/crates/outputs/src/wait_screen*", "rust/crates/setup/src/adjustments.rs"]
checked = "48c6c1683"
+++

## On Air sign {#on-air-sign}

Switch it on in Settings, under **Plugins**{{ <button_icon name="plug" /> }} (**On screen**), then press **Restart now**. It gets its own **On Air**{{ <button_icon name="bell" /> }} tab.

On air when
: By default, when an app is using the camera, even if it only sees the waiting screen. It can also count the mic being live, only the mic, or any stream.

  {% <fold title="Why the sign waits a moment"> %}
  It comes on after a second and goes off after six, because apps like to close and reopen the camera when you change their settings.
  {% </fold> %}

Sign on another device
: A big On air or Off air page for an old tablet or phone on your network. Scan the code and tap to make it full screen. The link stays the same after a restart until you press **New link**. The browser warns about the certificate the first time. After updating from an old version, scan the code again.

Webhook
: Sends a request when you go on or off air, for Home Assistant, a smart plug and the like. POST sends what you put in **Going on air** or **Going off air** (`{"on_air": true}` if empty), GET adds it to the address. **Send a test** tries it at once.

  {% <fold title="Turn a light on with Home Assistant"> %}
  Make a new automation in Home Assistant, pick **Edit in YAML** from its menu and paste this. Change `light.desk` to your light and the webhook's name to something nobody would guess.

  ```yaml
  alias: On air light
  triggers:
    - trigger: webhook
      webhook_id: on-air-4f9c2e71
  actions:
    - action: "light.turn_{% raw %}{{ 'on' if trigger.json.on_air else 'off' }}{% endraw %}"
      target:
        entity_id: light.desk
  ```

  In Telescope, set the webhook's address to `http://homeassistant.local:8123/api/webhook/on-air-4f9c2e71` with your own name at the end. Leave the method on POST and the two texts empty, then press **Send a test**.
  {% </fold> %}

  {% <fold title="If the webhook stops answering"> %}
  You get one banner until it works again. Telescope retries after 5 seconds, 15 seconds and a minute, then every 5 minutes. It also sends the current state when it starts, and shortly after you change the address. Quitting while on air sends the off request first, also when you log out or shut the computer down.
  {% </fold> %}

While you're on air an **On air** button shows in the header bar, near **Settings**{{ <button_icon name="sliders" /> }}.

{{ <shot src="steps/onair.webp" alt="The sign page in red with ON AIR in large letters" /> }}

## Monitoring {#monitoring}

Frame rate
: Frames per second and throughput are in the status bar at the bottom. A stream that's falling behind gets a note that suggests what to try.

{% <upcoming version="5.5.0"> %}
Load
: A percentage in the status bar for all your cameras together. It's how full the fullest part is: the connection, the graphics card, the processor or memory. Point at it to see each one. Above 100% some pictures come late or not at all. At 125% a fifth of them are missing. To hide it, right-click it and pick **Unpin**. The **Stats** card has a star that brings it back.
{% </upcoming> %}

Dropped connection
: It reconnects over any connection it has, such as Wi-Fi once the cable is out. After 10 seconds apps get a waiting screen instead of a frozen frame, and after 30 a banner reports that the phone can't be reached.

Battery and heat
: Alerts for the phone's battery and temperature can notify you, stop the stream or both, with **Start anyway** if you want to carry on. A hot phone lowers its frame rate, then its picture size, and pauses the camera when very hot (Android 10 and newer).

Stats
: A card you switch on in Settings, under **Plugins**{{ <button_icon name="plug" /> }} (**Extras**), with **Restart now** afterwards. It shows frames in, out, repeated and dropped with reasons, the link, and the bitrate against what was asked for. **Nerd** adds timings, costs per plugin and the app's processor and memory use.

Adjustments
: Telescope makes small changes for a smoother stream. The header bar shows **Adjusting** with a count. Click it to see why. Most changes can be undone there, or switched off under **Automatic adjustments** on the Video tab in Settings.

  {% <upcoming version="5.5.0"> %}
  With Light over Wi-Fi, **Auto** lowers the bitrate or frame rate too when the connection is slow. The switch for it is **Dynamic bitrate** under **Automatic adjustments**.

  When the computer can't keep up with the size and frame rate you picked, the phone sends a lighter stream. Your pick stays saved and the stream returns to it step by step when there is room.

  With several cameras the list shows what changed on each one under its name. The buttons next to a camera's rows only affect that camera, except **Turn this off**, which is for every camera. **Use a fixed bitrate** and **Use what I picked** apply until you close Telescope, including after you switch cameras or restart the stream.

  When the computer or the network can't carry all your cameras, the least important ones get a lighter stream first. Those are the cameras that no app reads and after them the small ones in a layout. The main camera comes last and only when the computer is still too slow. You see a short pause in a camera each time its size changes.

  When the computer can't keep up with Filters, Colour grading or most Fun pack effects, the phone draws them before it sends the picture. A warm phone, or one under 20% battery without a charger, gives them back to the computer. With Background on the computer draws them itself.
  {% </upcoming> %}

  {% <fold title="What it may change"> %}
  - Heavy effects work less often while frames run late or the computer is saving power.
  - Auto framing follows your face instead of your body.
  - Effects move to the processor while the graphics card is busy.
  - **Dynamic** lowers the bitrate or frame rate.
  - A hot phone lowers its frame rate.
  - Video decoding moves back to the processor.
  - The phone sends a smaller picture than the camera can use anyway, such as 4K into a 1080p camera. Your choice stays saved.
  {% </fold> %}

  {% <fold title="The falling behind banner"> %}
  If the stream still loses more than a tenth of its frames with effects as light as they go, a banner names the likely cause, such as another program, battery saver or a costly effect. These readings aren't saved, logged or sent anywhere.

  The banner also shows when decoding the video is the slow part. If a graphics card could do that and **Hardware acceleration** is off, **Switch on** turns it on and reconnects the stream.
  {% </fold> %}

  {% <upcoming version="5.5.0"> %}
  The falling behind banner leaves out the first 10 seconds of a stream and the 10 after its picture changes size.
  {% </upcoming> %}

## Reporting a problem {#report}

**Log**, **Diagnostics** and **Bug reports** are under Updates & About in Settings. Addresses, tokens and your home folder are stripped out.
