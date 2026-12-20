+++
title = "Look better on video calls: Telescope"
description = "Light, exposure, white balance and where to put the phone for a better picture on calls."
weight = 8

[extra]
nav = "Look better on calls"
group = "Picture and sound"
hint = "Exposure, white balance and where to put the phone"
h1 = "Look better on video calls"
lede = "A few minutes on light and camera settings does more than any effect. Get your picture streaming first, then go through these in order."
meta = "No picture yet? Start with [Linux](@/guides/phone-webcam-linux.md), [Windows](@/guides/phone-webcam-windows.md) or [iPhone](@/guides/iphone-webcam.md)."
next = ["guides/background.md", "guides/colour-grading.md", "guides/phone-microphone.md", "reference/camera.md"]
covers = ["rust/crates/effects/src/face_exposure.rs", "rust/crates/effects/src/filters.rs", "rust/crates/shell/src/plugins/camera_control.rs"]
checked = "cf78e81a2"
+++

## Put the phone in a good place {#place .step}

- Wipe the lens. A greasy one makes everything hazy.
- Hold it at eye height, about an arm's length away, on a tripod or a clip.
- Turn so the window or lamp is in front of you or a bit to one side, never behind you.

{% <pictures> %}
{{ <picture src="steps/light-front.webp" alt="A drawing of a window behind the phone, lighting up your face" caption="Light from the front" /> }}
{{ <picture src="steps/light-behind.webp" alt="A drawing of a window behind you, shining into the phone and leaving your face dark" caption="Light from behind makes you dark" /> }}
{% </pictures> %}

The back cameras are usually much better than the front one. Point the back of the phone at yourself and watch the preview on the computer. If your phone shares its lenses with other apps, pick one under **Camera**, on the right of the window.

## Fix the brightness {#brightness .step}

Under **Camera**, leave Exposure{{ <button_icon name="exposure" /> }} on **Auto** and move **Brightness**{{ <button_icon name="sun" /> }} until your face looks right. Click your face in the picture with Focus on **Tap a point** and the phone measures the light there.

{% <pictures> %}
{{ <picture src="steps/brightness.webp" alt="The Camera card with the Brightness slider outlined" /> }}
{% </pictures> %}

With a bright window behind you, click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}. Turn on **Expose for my face** under **People** then press **Restart now** in the bar at the bottom. A running stream stops for a few seconds. The phone then measures light on your face as you move. It needs a [download](@/reference/framing.md#the-vision-download) the first time.

{% <trouble> %}
The picture is still dark or grainy
: Add light. A lamp behind your screen, bounced off the wall, helps more than any setting. **Low light**{{ <button_icon name="moon" /> }} under **Camera** lets the camera run slower to gather more light. Movement gets less smooth.

The controls are greyed out
: That lens can't do it. See [why lenses and controls go missing](@/troubleshooting/missing-lenses-and-controls.md).
{% </trouble> %}

## Fix the colour {#white-balance .step}

If you look orange or blue, set White balance{{ <button_icon name="thermometer" /> }} to **Manual** and move the temperature until something white, like a sheet of paper, looks white. Manual also stops the colour drifting during a call.

{% <pictures> %}
{{ <picture src="steps/white-balance-manual.webp" alt="The Camera card with Manual outlined in the White balance row" /> }}
{% </pictures> %}

## Lock it in {#lock .step}

Set Focus{{ <button_icon name="focus" /> }} to **Manual** or **Tap a point** if it goes on hunting. Then press **Presets**{{ <button_icon name="bookmark" /> }} and save the settings under a name. Next time it's one click.
