+++
title = "Desktop app and shortcuts: Telescope"
description = "System tray, start at login, keyboard shortcuts and push to talk."
weight = 11

[extra]
nav = "Desktop app and shortcuts"
group = "The app"
hint = "Tray, starting with the computer and keyboard shortcuts"
h1 = "Desktop app"
lede = "How the app starts and hides, how it looks and the keys that drive it."
describes = "5.3"
meta = "Looking for steps? [Presets and shortcuts](@/guides/presets-and-shortcuts.md)."
next = ["guides/presets-and-shortcuts.md", "reference/plugins.md", "reference/mcp.md"]
covers = ["docs/features/app.md", "rust/crates/system/src", "rust/crates/shell/src"]
checked = "8ca8eafdf"
+++

## Starting and hiding {#system}

Automatic streaming
: Off by default, under **Streaming** in Settings. Starts when the phone is ready or when an app opens the camera, and stops once no app has used it for **Wait before stopping** (15 seconds by default). With the phone's mic on, it only turns the camera off. After you press **Stop** it waits for the phone or app to go away and return.

Open Telescope when I sign in
: Under **General**. Starts quietly in the tray.

Closing the window
: While streaming, Telescope hides to the tray. In the tray it checks the phone less often to save its battery.

Wait screen
: What apps see while the phone isn't streaming. Use the default or your own image or GIF. **Mirror** is for apps that flip the camera.

When Start can't go ahead
: A banner explains the reason and has a button that fixes it.

Preview
: Stops drawing while the window is minimised, in the tray or (on Windows) fully hidden behind another window, such as a game. Apps reading the camera still get every frame.

## Resetting {#reset}

Every card has a Reset button in its header, as do the Settings sections. It lights up once something differs from the default. Things you made or paired, like notes and layouts, are left alone.

**Reset all settings** under **General** resets everything and restarts Telescope, including the plugin switches. Paired phones, presets, notes, saved layouts, files you picked and plugins you installed stay, and a copy of the old settings file is saved next to it.

## Cards and look {#look}

{% <fold title="Folding and reordering cards"> %}
Click a card's title to fold it, and again to open. Section titles inside a card work too. Folds are remembered and are the same for every phone. Shortcuts still work on folded controls. Tab reaches the titles, Space or Enter folds them.

Right-click a card's header and pick **Reorder cards**, or open **Layout** under **General**. Drag cards up, down or into the other side. With a row focused, Alt+Up and Alt+Down move it and Alt+Left and Alt+Right change sides. **Reset order** restores the default. The new order applies after a restart, with **Revert** and **Restart now** at the bottom.
{% </fold> %}

The **Look** section of **General** has:

Look and card colours
: **Dark**, **Classic**, **OLED** or **Light**. **Monochrome** gives every card the app's purple.

Corners, text size and density
: **Sharp**, **Default** or **Round**; **Small**, **Default** or **Large**; **Compact**, **Default** or **Comfortable**.

Higher contrast
: Brighter text and lines in all four looks.

Motion
: Follows the system, or **Full**, **Reduced** or **Off**.

Tooltips
: **Tooltip delay** from instant to 1.5 seconds. **Show the next tooltip sooner** cuts the wait for the one after.

## Keyboard shortcuts {#keyboard-shortcuts}

The **Keyboard shortcuts** tab in Settings binds a key to almost any control. Right-clicking a control adds one for it. Each shortcut has its own settings: one key can raise exposure by 1 while another lowers it by 0.3, and a switch can toggle or work only while held (**Mute** as push to talk).

**Notify when one runs** shows a quick confirmation while Telescope is in the background. It's off by default.

Shortcuts also work while another app is in front:

| System | How |
|---|---|
| Windows | Telescope claims the key. If another app already has it, Windows gives it to that app. Pick another key |
| Linux | Through the desktop's global shortcuts support (Plasma 5.27 or later, GNOME 48 or later, Hyprland). The desktop asks you to confirm and may pick different keys. **Open** next to **Desktop shortcut settings** changes them |
| Other desktops | Only inside Telescope. For keys that work everywhere, bind a command in the desktop's keyboard settings |

{% <fold title="Running actions from the command line"> %}
Right-click a shortcut and pick **Copy command line**, or use `telescope --action ID name=value`, for example `telescope --action microphone.mute mode=toggle`. `--list-actions` lists every action.
{% </fold> %}

## Finding settings {#search}

**Search settings** is focused when Settings opens and finds things by what they do ("gpu" leads to **Hardware acceleration**).

## Plugins and MCP {#plugins}

Most of the app is plugins: see [plugins](@/reference/plugins.md). An AI app can read and change settings through the [MCP server](@/reference/mcp.md).
