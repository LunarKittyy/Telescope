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
covers = ["docs/troubleshooting.md", "rust/crates/system/src", "rust/crates/shell/src/plugins_tab.rs", "rust/crates/vision/src/pack.rs"]
checked = "8ca8eafdf"
+++

{% <first> %}
## A card or setting is gone {#gone}

Its plugin is switched off. Click the settings button next to **Start streaming** and open **Plugins** (the tab reads **Plugins (2 off)** or similar when something is off). Switch it on, or click **Reset to defaults**, then **Restart now**.
{% </first> %}

## A shortcut does nothing {#nothing}

Its control is greyed out or hidden right now: no phone, a manual slider while Auto is on, or **Mute** with the mic off. Running its command with `--action` in a terminal prints why.

## "Another app already uses this key" (Windows) {#key-taken}

Windows gives the key to the other program, even with Telescope in front. Pick another one under **Keyboard shortcuts** in Settings.

## Shortcuts only work inside Telescope (Linux) {#global}

Your desktop has no global shortcuts support (Plasma 5.27 or later, GNOME 48 or later and Hyprland do), or you declined it when the desktop asked. On Plasma, **Open** next to **Desktop shortcut settings** sets the key. On other desktops, right-click the shortcut, pick **Copy command line** and bind that in your desktop's keyboard settings. See [keyboard shortcuts](@/reference/desktop-app.md#keyboard-shortcuts).

## A plugin asks for a download, or the download fails {#download}

Plugins that find people (Background, Auto framing and Expose for my face) need a one-time download, and a new Telescope can need a newer one. Click **Download** on the card. If it fails, check this computer can reach GitHub, or take the vision pack zip from the [release page](https://github.com/LunarKittyy/Telescope/releases) and add it with **Install** on the **Plugins** tab.

## "MediaPipe didn't load on this computer." {#mediapipe}

It only runs on 64-bit Intel and AMD processors. On Linux it also needs two graphics libraries, which your graphics drivers usually bring. If **Copy diagnostics** shows `libEGL.so.1 missing` or `libGLESv2.so.2 missing`, install `libegl1` and `libgles2` (Debian, Ubuntu) or `libglvnd-egl` and `libglvnd-gles` (Fedora), then restart Telescope.

## A plugin you added won't switch on {#added}

Its tile says why. See [plugins](@/reference/plugins.md).

Still stuck? [Report it](@/troubleshooting/report-a-bug.md).
