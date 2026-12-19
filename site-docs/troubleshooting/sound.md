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
checked = "8ca8eafdf"
+++

{% <first> %}
## Pick the right microphone {#pick}

{% <tabs group="os" label="Your system"> %}
{% <tab key="linux" name="Linux"> %}
In your call app choose **Telescope Microphone**. It's only there while the mic is on in Telescope.
{% </tab> %}
{% <tab key="windows" name="Windows"> %}
In your call app choose **CABLE Output**.

Not in the list? Windows needs the free [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) for it. Click **Install VB-Cable** on the **Microphone** card, confirm the admin prompt and restart the computer. Then switch the mic off and on again in Telescope.
{% </tab> %}
{% </tabs> %}

Quit the call app fully and open it again if it was already open.
{% </first> %}

## Nothing moves on the level meter {#meter}

- Turn the mic on in the **Microphone** card.
- Allow the microphone for Telescope on the phone.
- Switch **Mute**{{ <button_icon name="mic" /> }} off. It's on the card and in the tray menu.

## Too quiet {#quiet}

Raise **Gain**{{ <button_icon name="volume" /> }}, or turn on **Auto level**{{ <button_icon name="waveform" /> }} to even out quiet and loud speech. **Max gain** under **Audio**{{ <button_icon name="mic" /> }} in Settings raises the top of the slider.

## The meter turns red {#loud}

The sound is too loud and distorts. Lower **Gain**{{ <button_icon name="volume" /> }}. Yellow is fine and only means loud moments are being held down.

## Thin, robotic or cutting out {#thin}

Two noise removers are often working on the same sound. Use either **Noise reduction**{{ <button_icon name="denoise" /> }} in Telescope or the noise suppression in your call app and switch the other one off.

## Echo {#echo}

Your speakers are reaching the phone's mic. Use headphones, or turn on echo cancellation in your call app.

## The log mentions "os error 4551" (Windows) {#sac}

Smart App Control blocked the library that plays the phone's sound. See [the install is blocked](@/troubleshooting/install-blocked.md#windows).

## None of this helped {#ask}

[The phone as a microphone](@/guides/phone-microphone.md) goes through the setup from the start. You can also [report it](@/troubleshooting/report-a-bug.md).
