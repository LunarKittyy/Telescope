+++
title = "Presets and shortcuts: Telescope"
description = "Save looks as presets and switch, mute or push to talk with keyboard shortcuts."
weight = 17

[extra]
nav = "Presets and shortcuts"
group = "Day to day"
hint = "Switch looks and mute from the keyboard"
h1 = "Presets and shortcuts"
lede = "Save how the picture looks, switch with one key and mute without finding the window."
next = ["reference/desktop-app.md", "guides/desk-and-whiteboard.md", "guides/several-cameras.md", "troubleshooting/shortcuts-and-plugins.md"]
covers = ["rust/crates/shell/src/plugins/presets.rs", "rust/crates/system/src/shortcuts.rs"]
checked = "48c6c1683"
+++

## Save a preset {#save .step}

Set up the picture the way you like it, click **Presets**{{ <button_icon name="bookmark" /> }} and save it under a name like "Talking".

A preset stores the camera, output and transform settings and the effects that are on. Each phone has its own.

{{ <shot src="steps/presets.webp" alt="The Presets menu with three saved presets and Save current as, Rename and Delete under them" /> }}

## Make a second one {#second .step}

Change what you want (zoom in on your hands, turn on an effect) and save it under another name. Click a preset to switch.

## Give each preset a key {#keys .step}

Open Settings{{ <button_icon name="sliders" /> }} and go to **Keyboard shortcuts**{{ <button_icon name="keyboard" /> }}. Add a shortcut for **Apply a preset**, pick the preset and press the key you want. Repeat for each preset.

**Next or previous preset** goes through them with one key.

{{ <shot src="steps/shortcuts.webp" alt="The Keyboard shortcuts tab with keys for two presets, push to talk and the torch" /> }}

## Push to talk {#push-to-talk .step}

Add a shortcut for **Mute**{{ <button_icon name="mic" /> }} and set **Does** to **Push to talk or push to mute**. With the mic muted, holding the key unmutes it.

## Set other controls {#more .step}

Almost anything can have a key. Right-click a control in the main window and pick **Add keyboard shortcut…**. A key can raise exposure by 1 while another lowers it by 0.3, or toggle a switch.

{% <trouble> %}
Keys only work while Telescope is in front (Linux)
: Your desktop needs global shortcuts support. See [shortcuts don't work](@/troubleshooting/shortcuts-and-plugins.md#global).

A key does nothing
: Its control is greyed out right now, like a manual slider while Auto is on.
{% </trouble> %}
