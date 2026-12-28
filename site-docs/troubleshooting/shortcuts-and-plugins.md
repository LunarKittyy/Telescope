+++
title = "Shortcuts or plugins don't work: Telescope"
description = "Keyboard shortcuts that do nothing, plugins that won't switch on and downloads that fail."
weight = 12

[extra]
nav = "Shortcuts and plugins"
group = "Features"
hint = "Keys that do nothing, plugins that won't switch on"
h1 = "Shortcuts or plugins don't work"
lede = "Keys that do nothing, cards that vanished and downloads that fail."
covers = ["rust/crates/system/src", "rust/crates/shell/src/plugins_tab.rs", "rust/crates/vision/src/pack.rs"]
checked = "48c6c1683"
+++

{% <first> %}
## A card or setting is gone {#gone}

Its plugin is switched off. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming**, open **Plugins**{{ <button_icon name="plug" /> }}, switch it on and click **Restart now**. The **Off** filter shows only the ones that are off.

{% <pictures> %}
{{ <picture src="steps/plugin-switch.webp" alt="The Plugins page with the switch of a plugin that's off outlined" caption="Switch it on" /> }}
{{ <picture src="steps/plugin-restart.webp" alt="The orange bar at the bottom of the page with Restart now outlined" caption="Then restart" /> }}
{% </pictures> %}
{% </first> %}

## A shortcut does nothing {#nothing}

Its control is greyed out or hidden right now. That happens without a phone, with a manual slider while Auto is on, or with **Mute**{{ <button_icon name="mic" /> }} while the mic is off.

{% <upcoming version="5.5.0"> %}
**Mute** and **Blur now** also work while the mic is off, the camera is starting or the phone is reconnecting. The mic then comes on muted and the picture blurred.

The camera button and the **Phone camera** shortcut also work for a webcam, with several cameras and while the mic is off. Apps then see the wait screen from every camera and the sound carries on.
{% </upcoming> %}

Hover a greyed out control on the **Camera** card to see why.

{% <upcoming version="5.5.0"> %}
The status bar at the bottom shows the reason, like "Torch: This lens has no flash to use as a torch". With another app in front you get a notification too, unless something is full screen. On Linux that notification needs Plasma or GNOME.
{% </upcoming> %}

## "Another app already uses this key" (Windows) {#key-taken}

Windows gives the key to the other program, even with Telescope in front. Pick another one under **Keyboard shortcuts**{{ <button_icon name="keyboard" /> }} in Settings.

## Shortcuts only work inside Telescope (Linux) {#global}

Keys that work everywhere go through your desktop. Not every desktop has that.

Plasma, GNOME or Hyprland
: It works on Plasma 5.27, GNOME 48 and Hyprland or newer. The desktop shows its prompt once and you may have declined it. On Plasma click **Open** next to **Desktop shortcut settings** to set the key.

{% <pictures> %}
{{ <picture src="steps/shortcut-open.webp" alt="The Keyboard shortcuts page with the Open button outlined" /> }}
{% </pictures> %}

Other desktops
: Right-click the shortcut, pick **Copy command line** and bind that command to a key in your desktop's keyboard settings.

[Keyboard shortcuts](@/reference/desktop-app.md#keyboard-shortcuts) has the rest.

## A plugin shows a download prompt or the download fails {#download}

Plugins that find people, like Background and Auto framing, need a one-time download from GitHub. Click **Download** on the card. A new Telescope can need it again.

{% <upcoming version="5.5.0"> %}
Background doesn't need the download any more.
{% </upcoming> %}

If that fails, get the vision pack zip for your system from the [releases page](https://github.com/LunarKittyy/Telescope/releases) and add it with **Install** on the **Plugins**{{ <button_icon name="plug" /> }} tab.

## "This doesn't work on this computer's processor." {#processor}

Plugins that find people need a 64-bit Intel or AMD processor. On Linux it also needs AVX and AES, which many Celeron, Pentium and Atom ones and most from before 2011 don't have. If `grep avx /proc/cpuinfo | grep aes` prints nothing, yours doesn't. Background still works there with **High quality cutout** on.

{% <upcoming version="5.5.0"> %}
Background works on any processor.
{% </upcoming> %}

## "MediaPipe didn't load on this computer." {#mediapipe}

On Linux a graphics library can be missing too. If the diagnostics (**Copy** in **Updates & About**{{ <button_icon name="download" /> }}) show `libEGL.so.1 missing` or `libGLESv2.so.2 missing`, install `libegl1` and `libgles2` (Debian, Ubuntu) or `libglvnd-egl` and `libglvnd-gles` (Fedora), then restart Telescope.

## A plugin you added won't switch on {#added}

Its tile on the **Plugins**{{ <button_icon name="plug" /> }} tab shows the reason. [Plugins](@/reference/plugins.md#when-an-added-plugin-wont-switch-on) explains each one.

## None of this helped {#ask}

[Report it](@/troubleshooting/report-a-bug.md) with the name of the shortcut or plugin.
