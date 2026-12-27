+++
title = "No sound from the phone, or it sounds bad: Telescope"
description = "Missing microphone, no sound, echo or a thin voice from the phone's mic."
weight = 8

[extra]
nav = "No sound, or it sounds bad"
group = "While streaming"
hint = "No microphone, echo or a thin voice"
h1 = "No sound, or it sounds bad"
lede = "Start with the microphone you picked in the other app. The phone's mic has its own name there."
covers = ["rust/crates/audio/src"]
checked = "48c6c1683"
+++

{% <first> %}
## Pick the right microphone {#pick}

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
In your call app choose **Telescope Microphone**. It's only there while the mic is on in Telescope.

{% <pictures> %}
{{ <picture src="steps/mic-linux.webp" alt="A call app's microphone menu with Telescope Microphone picked" /> }}
{% </pictures> %}
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
In your call app choose **CABLE Output**.

Not in the list? Windows needs the free [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) for it. Click **Install VB-Cable** on the **Microphone** card, confirm the admin prompt and restart the computer. Then switch the mic off and on again in Telescope.

{% <upcoming version="5.5.0"> %}
After the admin prompt, click **Install Driver** in the setup. Restart the computer only if the card still shows **VB-Cable required** a few seconds later.
{% </upcoming> %}

{% <pictures> %}
{{ <picture src="steps/mic-windows.webp" alt="A call app's microphone menu with CABLE Output picked" caption="In the call app" /> }}
{{ <picture src="steps/mic-install-cable.webp" alt="The Microphone card saying VB-Cable required, with the Install VB-Cable button outlined" caption="If CABLE Output is missing" /> }}
{% </pictures> %}
{% </tab> %}
{% </tabs> %}

Quit the call app fully and open it again if it was already open.
{% </first> %}

## Nothing moves on the level meter {#meter}

- Turn the mic on in the **Microphone** card.
- Allow the microphone for Telescope on the phone.
- End a call on the phone, close other apps that use its microphone and check that **Microphone access** is on in its quick settings.
- Switch **Mute**{{ <button_icon name="mic" /> }} off. It's on the card and in the tray menu.

{% <pictures> %}
{{ <picture src="steps/mic-meter.webp" alt="The Microphone card with a green level meter" caption="Sound is coming in" /> }}
{{ <picture src="steps/mic-mute.webp" alt="The Microphone card with a red crossed-out microphone button and a grey meter" caption="Muted. Click the red button" /> }}
{% </pictures> %}

## Too quiet {#quiet}

Raise **Gain**{{ <button_icon name="volume" /> }}, or turn on **Auto level**{{ <button_icon name="waveform" /> }} to even out quiet and loud speech. **Max gain** under **Audio**{{ <button_icon name="mic" /> }} in Settings raises the top of the slider.

{% <pictures> %}
{{ <picture src="steps/mic-gain.webp" alt="The Microphone card with the Gain slider outlined" /> }}
{% </pictures> %}

## The meter turns red {#loud}

The sound is too loud and distorts. Lower **Gain**{{ <button_icon name="volume" /> }}. Yellow is fine and only means loud moments are being held down.

{% <pictures> %}
{{ <picture src="steps/mic-too-loud.webp" alt="The Microphone card with a level meter that reaches into the red" caption="Too loud" /> }}
{{ <picture src="steps/mic-meter.webp" alt="The Microphone card with a green level meter" caption="Right" /> }}
{% </pictures> %}

## Thin, robotic or cutting out {#thin}

Two noise removers are often working on the same sound. Use either **Noise reduction**{{ <button_icon name="denoise" /> }} in Telescope or the noise suppression in your call app and switch the other one off.

{% <pictures> %}
{{ <picture src="steps/mic-noise.webp" alt="The Microphone card with the Noise reduction switch outlined" /> }}
{% </pictures> %}

## Echo {#echo}

Your speakers are reaching the phone's mic. Use headphones, or turn on echo cancellation in your call app.

## The log mentions "os error 4551" (Windows) {#sac}

Smart App Control blocked the library that plays the phone's sound. See [the install is blocked](@/troubleshooting/install-blocked.md#windows).

## None of this helped {#ask}

[The phone as a microphone](@/guides/phone-microphone.md) goes through the setup from the start. You can also [report it](@/troubleshooting/report-a-bug.md).
