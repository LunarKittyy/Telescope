+++
title = "Use your Android phone as a microphone on your PC: Telescope"
description = "Use the phone's mic on your computer, with or without the camera. VB-Audio Virtual Cable on Windows."
weight = 11

[extra]
nav = "Phone as a microphone"
group = "Picture and sound"
hint = "With or without its camera"
h1 = "Your phone as a microphone on Linux and Windows"
lede = "Telescope sends the phone's mic to your computer, where Discord, Zoom, OBS and other apps can pick it. The camera can be on or off."
next = ["guides/pick-telescope-in-your-app.md", "guides/keep-the-phone-streaming.md", "reference/sound.md"]
covers = ["rust/crates/audio/src", "android/app/src/main/kotlin/com/telescope/AudioStreamer.kt"]
checked = "48c6c1683"
+++

{% <needs> %}
**You need**

- Telescope on your computer, with your phone paired. [Linux](@/guides/phone-webcam-linux.md) and [Windows](@/guides/phone-webcam-windows.md) show how.
- On Windows, [VB-Audio Virtual Cable](https://vb-audio.com/Cable/), which is free
{% </needs> %}

## Set up your computer {#setup .step}

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
Most desktops need nothing extra. Telescope makes its own microphone called **Telescope Microphone**.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
Windows needs a virtual cable to carry the sound. On the Microphone card press **Install VB-Cable**. Telescope downloads VB-Audio's own setup and opens it. Windows shows an admin prompt and VB-Audio's setup prompts you to restart. Restart, then switch the microphone off and on again in Telescope.

{% <upcoming version="5.5.0"> %}
The admin prompt names **Windows PowerShell**, which opens the setup. Click **Yes**, then **Install Driver** in VB-Audio's setup and wait a few seconds for the microphone to start. You don't have to restart, unless the card still shows **VB-Cable required** after that.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/mic-install-cable.webp" alt="The Microphone card saying VB-Cable required, with the Install VB-Cable button outlined" /> }}
{% </pictures> %}
{% </tab> %}
{% </tabs> %}

## Switch the microphone on {#switch-on .step}

Switch on the **Microphone** card, then start streaming. The first time, the phone shows a permission prompt for recording.

{% <pictures> %}
{{ <picture src="steps/mic-on.webp" alt="The Microphone card with its switch outlined and on" /> }}
{% </pictures> %}

## Pick it in your app {#pick .step}

In Discord, Zoom or whichever app you use, choose the microphone. Quit and reopen the app if it was already running.

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
Pick **Telescope Microphone**.

{% <pictures> %}
{{ <picture src="steps/mic-linux.webp" alt="A call app's microphone menu with Telescope Microphone picked" /> }}
{% </pictures> %}
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
Pick **CABLE Output**.

{% <pictures> %}
{{ <picture src="steps/mic-windows.webp" alt="A call app's microphone menu with CABLE Output picked" /> }}
{% </pictures> %}
{% </tab> %}
{% </tabs> %}

## Get the sound right {#sound .step}

Speak and watch the meter on the card. Move **Gain**{{ <button_icon name="volume" /> }} until it moves well without turning red. **Auto level**{{ <button_icon name="waveform" /> }} evens out quiet and loud speech. **Noise reduction**{{ <button_icon name="denoise" /> }} takes out typing, fan noise and hiss. If you switch it on, turn off the noise suppression in your call app, since both at once can make voices thin.

{% <pictures> %}
{{ <picture src="steps/mic-meter.webp" alt="The Microphone card with a green level meter" caption="A good level" /> }}
{{ <picture src="steps/mic-too-loud.webp" alt="The Microphone card with a level meter that reaches into the red" caption="Too loud, lower Gain" /> }}
{% </pictures> %}

{% <trouble> %}
Nothing moves on the meter
: Check the card for a warning and make sure **Mute**{{ <button_icon name="mic" /> }} is off. [Sound problems](@/troubleshooting/sound.md) has more.

The app doesn't list the microphone
: Quit it fully (from the tray too) then open it again.
{% </trouble> %}

## Want only the mic? {#mic-only .step}

Click the camera button{{ <button_icon name="camera" /> }} under the preview to turn the phone's camera off. The sound carries on and apps see a waiting screen. If you press it before starting, the big button reads **Start mic only**. That's saved for the phone until you turn the camera back on. If an app opening the camera starts the stream, the camera is on.
