+++
title = "Sound: Telescope"
description = "Microphone, noise reduction, mic only and VB-Cable settings."
weight = 9

[extra]
nav = "Sound"
group = "Sources and outputs"
hint = "The phone's microphone on the computer"
h1 = "Sound"
lede = "The phone's microphone, or a browser's, as a microphone on your computer."
describes = "5.4"
meta = "Looking for steps? [Your phone as a microphone](@/guides/phone-microphone.md) has them."
next = ["guides/phone-microphone.md", "reference/monitoring.md", "troubleshooting/sound.md"]
covers = ["rust/crates/audio/src", "android/app/src/main/kotlin/com/telescope/AudioStream.kt", "android/app/src/main/kotlin/com/telescope/AudioStreamer.kt"]
checked = "48c6c1683"
+++

## Microphone {#microphone}

{{ <shot src="steps/mic.webp" alt="The Microphone card with its level meter, Gain, Auto level and Noise reduction" /> }}

Linux
: Telescope creates **Telescope Microphone** through PulseAudio or PipeWire. Most desktops need nothing extra.

Windows
: Needs the free [VB-Audio Virtual Cable](https://vb-audio.com/Cable/). **Install VB-Cable** on the card downloads and opens its setup. Restart afterwards, pick **CABLE Output** in your apps and switch the mic off and on in Telescope.

  {% <upcoming version="5.5.0"> %}
  Click **Install Driver** in the setup, then pick **CABLE Output** in your apps.
  {% </upcoming> %}

Gain{{ <button_icon name="volume" /> }}
: From -24 to +12 dB. **Max gain** under Audio in Settings raises the top. The meter turns yellow while the limiter holds peaks down and red when the sound clips. The limiter is on by default.

Auto level{{ <button_icon name="waveform" /> }}
: Off by default. Evens out quiet and loud speech and stops adjusting while nobody talks.

Noise reduction{{ <button_icon name="denoise" /> }}
: Off by default. Takes typing, fans and hiss out, on your computer. It helps most with phones that do a poor job of it themselves. Turn off your call app's noise suppression while it's on. It adds about 20 ms of delay.

  {% <fold title="When noise reduction switches in"> %}
  It takes effect at the next pause in speech. The level meter shows the mic before noise reduction.
  {% </fold> %}

Mute{{ <button_icon name="mic" /> }}
: Sends silence without disconnecting. It's on the card and in the tray menu, and resets when Telescope restarts.

  {% <upcoming version="5.5.0"> %}
  **Mute** stays on after a restart, and works while the mic is off or the phone is reconnecting. The mic then comes on muted.
  {% </upcoming> %}

Mic only
: The camera button{{ <button_icon name="camera" /> }} under the preview turns the camera off and keeps the mic. Apps see a waiting screen. Press it before starting and the button reads **Start mic only**. That's saved for the phone until you turn the camera back on. If an app opening the camera starts the stream, the camera is on.

  {% <upcoming version="5.5.0"> %}
  It works for every kind of camera. With several cameras, a webcam or the mic off, every picture turns into the wait screen until you turn the camera back on. That includes cameras you start later, also after a restart.

  With every picture off like that, an app that opens the camera sees the wait screen too. **Start mic only** is different: when an app starts that stream, the phone's camera comes on.
  {% </upcoming> %}

Tray icon
: A red dot means the camera is live, a mic means the mic is, crossed out when muted.

A webcam's own microphone doesn't go through Telescope. Pick it in your call app.
