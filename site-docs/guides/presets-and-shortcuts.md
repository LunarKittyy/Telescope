+++
title = "Presets and shortcuts: Telescope"
description = "Save looks as presets and switch, mute or push to talk with keyboard shortcuts or a Stream Deck."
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

{% <upcoming version="5.5.0"> %}
Privacy blur isn't part of a preset. Applying one leaves it as it is, on or off.
{% </upcoming> %}

{{ <shot src="steps/presets.webp" alt="The Presets menu with three saved presets and Save current as, Rename and Delete under them" /> }}

## Make a second one {#second .step}

Change what you want (zoom in on your hands, turn on an effect) and save it under another name. Click a preset to switch.

{% <upcoming version="5.5.0"> %}
The button has the name of the preset in use, followed by **changed** when something is different from it. **Update** in the menu saves the change in the preset.

**Edit presets** opens a window where you rename, copy, delete and drag them into another order, and pick which cards each one changes.
{% </upcoming> %}

## Give each preset a key {#keys .step}

Open Settings{{ <button_icon name="sliders" /> }} and go to **Keyboard shortcuts**{{ <button_icon name="keyboard" /> }}. Add a shortcut for **Apply a preset**, pick the preset and press the key you want. Repeat for each preset.

{% <upcoming version="5.5.0"> %}
The keyboard button in the **Edit presets** window does the same for the preset you picked there.
{% </upcoming> %}

**Next or previous preset** goes through them with one key.

{{ <shot src="steps/shortcuts.webp" alt="The Keyboard shortcuts tab with keys for two presets, push to talk and the torch" /> }}

## Push to talk {#push-to-talk .step}

Add a shortcut for **Mute**{{ <button_icon name="mic" /> }} and set **Does** to **Push to talk or push to mute**. With the mic muted, holding the key unmutes it.

## Set other controls {#more .step}

Almost anything can have a key. Right-click a control in the main window and pick **Add keyboard shortcut…**. A key can raise exposure by 1 while another lowers it by 0.3, or toggle a switch.

{% <upcoming version="5.5.0"> %}
With several cameras, a shortcut can be for one of them. Pick it under **Camera** in the shortcut and the key works on that one, whichever camera is in the preview. **Mute** and **Privacy blur** don't have the list because they cover every camera.
{% </upcoming> %}

## Use a Stream Deck {#stream-deck .step}

Everything you can put on a key works from a Stream Deck button too.

On Windows
: Drag a **Hotkey** action onto a button and give it the same keys as the shortcut in Telescope. The shortcut has to work while another app is in front, which is how new ones start out.

On Linux
: Right-click the shortcut in Telescope and pick **Copy command line**. Paste it into a button that runs a command, like **Run Command** in StreamController. This way works on any desktop.

Push to talk needs a real key or a hotkey button. A command can't be held down.

{% <trouble> %}
Keys only work while Telescope is in front (Linux)
: Your desktop needs global shortcuts support. See [shortcuts don't work](@/troubleshooting/shortcuts-and-plugins.md#global).

A key does nothing
: Its control is greyed out right now, like a manual slider while Auto is on.
{% </trouble> %}
