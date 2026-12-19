+++
title = "No sound from the phone, or it sounds bad: Telescope"
description = "Missing microphone, no sound, echo or a thin voice from the phone's mic."
weight = 8

[extra]
nav = "No sound, or it sounds bad"
group = "While streaming"
hint = "No microphone, echo or a thin voice"
h1 = "No sound, or it sounds bad"
lede = "The phone's mic reaches other apps as a microphone on the computer. Here is where it goes missing."
covers = ["docs/features/output.md", "rust/crates/audio/src"]
checked = "8ca8eafdf"
+++

{% <first> %}
## Pick the right microphone {#pick}

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
In your call app choose **Telescope Microphone**. Telescope creates it through PulseAudio or PipeWire while the mic is on.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
Windows needs the free [VB-Audio Virtual Cable](https://vb-audio.com/Cable/). Click **Install VB-Cable** on the **Microphone** card, confirm the admin prompt and restart the computer. Then pick **CABLE Output** as the microphone in your call app, and switch the mic off and on again in Telescope.
{% </tab> %}
{% </tabs> %}

Already open apps may need quitting fully and opening again.
{% </first> %}

## Nothing moves on the level meter {#meter}

- Turn the mic on in the **Microphone** card.
- Allow the microphone for Telescope on the phone.
- Make sure **Mute** is off. It's in the card and the tray menu.

## Too quiet {#quiet}

Raise **Gain**, or turn on **Auto level** to even out quiet and loud speech. **Max gain** under **Audio** in Settings raises the top of the slider.

## The meter turns red {#loud}

The sound is clipping. Lower **Gain**. Yellow only means the limiter is holding loud moments down.

## Thin, robotic or cutting out {#thin}

Two noise removers may be fighting. If **Noise reduction** is on in Telescope, switch off the noise suppression in Discord, Zoom or your call app. Or do it the other way round.

## Echo {#echo}

Your speakers are reaching the phone's mic. Use headphones, or turn on echo cancellation in your call app.

## Smart App Control on Windows {#sac}

If only the sound is missing and the log mentions "os error 4551", see [the install is blocked](@/troubleshooting/install-blocked.md#windows).

Still stuck? [Report it](@/troubleshooting/report-a-bug.md). For setting it up from the start see [the phone as a microphone](@/guides/phone-microphone.md).
