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
describes = "5.4"
meta = "Looking for steps? [Presets and shortcuts](@/guides/presets-and-shortcuts.md)."
next = ["guides/presets-and-shortcuts.md", "reference/plugins.md", "reference/mcp.md"]
covers = ["rust/crates/system/src", "rust/crates/shell/src"]
checked = "48c6c1683"
+++

## Starting and hiding {#system}

Automatic streaming
: Off by default, under **Streaming**{{ <button_icon name="bolt" /> }} in Settings. It starts when the phone is ready or when an app opens the camera. A stream it started stops once no app has used the camera for **Wait before stopping** (15 seconds by default). One you started yourself goes on, unless you change that under **Stop**. With the phone's mic on, it only turns the camera off.

  After you press **Stop**{{ <button_icon name="stop" /> }} it waits until the phone or app goes away and returns.

Open Telescope when I sign in
: Under **General**{{ <button_icon name="sliders" /> }}. Starts quietly in the tray.

Closing the window
: While streaming, or with an automatic start picked, Telescope hides to the tray. Otherwise it quits. In the tray with nothing streaming it leaves the phone alone, unless **Start** is on **When the device is ready**.

{% <upcoming version="5.5.0"> %}
Closing the window without a tray
: On macOS, and on GNOME without a tray extension, Telescope has no tray to hide in. It asks before quitting while it's streaming or an automatic start is picked.
{% </upcoming> %}

Wait screen
: What apps see while the phone isn't streaming. Use the default or your own image or GIF. **Mirror** is for apps that flip the camera.

{% <upcoming version="5.5.0"> %}
Wait screens to pick from
: **Choose image** has eight drawn ones next to Telescope's logo, like **Camp**, **Tonight's moon** and **Test card**. They move a little while an app uses the camera. Type a line such as "Back in 5 minutes" under the pictures to show it on the one you use. Images and GIFs you open stay in the list, up to 15. Click the cross on one to take it off.

Wait screen images that don't open
: You're told what's wrong with the image and the wait screen you had is still used.
{% </upcoming> %}

When Start can't go ahead
: A banner explains the reason and has a button that fixes it.

Preview
: Stops drawing while the window is minimised, in the tray or (on Windows) fully hidden behind another window, such as a game. Apps reading the camera still get every frame.

  {% <upcoming version="5.5.0"> %}
  Shows every frame. While the computer falls behind it shows every second one, and only if that isn't enough do the effects get lighter.
  {% </upcoming> %}

{% <upcoming version="5.5.0"> %}
Active cards
: The status bar shows which effects are on. Click one to go to its card. The button in front of them, like **3 on**, opens a list with a switch for each. What you switch off there can be switched back on until you close the list. To keep the bar for your pinned stats, right-click the button or an effect and pick **Hide active cards**. **Edit buttons** shows them again.
{% </upcoming> %}

## Resetting {#reset}

Most cards and Settings sections have a Reset button{{ <button_icon name="reset" /> }} in their header. It lights up once something differs from the default. Things you made or paired, like notes and layouts, are left alone.

**Reset all settings** under **General**{{ <button_icon name="sliders" /> }} resets everything and restarts Telescope. That includes the plugin switches and your keyboard shortcuts. You don't lose paired phones, sources you added, presets, notes, saved layouts, files you picked or plugins you installed. A copy of the old settings file is saved next to the new one.

## Cards and look {#look}

The **Look** section of **General**{{ <button_icon name="sliders" /> }} has:

Look and card colours
: **Dark**, **Classic**, **OLED** or **Light**. **Monochrome** gives every card the app's purple.

Corners, text size and density
: **Sharp**, **Default** or **Round**; **Small**, **Default** or **Large**; **Compact**, **Default** or **Comfortable**.

Higher contrast
: Brighter text and lines in all four looks. Follows the system, or **On** or **Off**.

Motion
: Follows the system, or **Full**, **Reduced** or **Off**.

Tooltips
: **Tooltip delay** from instant to 1.5 seconds.

{% <upcoming version="5.5.0"> %}
Start animation
: What plays in the preview from pressing **Start** to the first picture. Pick **Simple** (a line of text and a progress bar), **Warp**, **First light**, **Iris**, **Star trails**, **Constellation**, **Wait screen** or **Off**. **Wait screen** turns **Camp**, **Note on the lens**, **Over the roofs** or **Moth to the light** into the animation when you use one of them. The others get **Simple**. Apps that use the camera show it over your wait screen. It doesn't play when a dropped stream reconnects and recordings don't include it.

Plugins button
: **Plugins** in the header bar opens the list of cards and features you can add or switch off.

Edit buttons
: Hides what you don't use in the header bar, preview bar and status bar. Right-click any button there or an empty spot and pick **Edit buttons**, or open **Layout** under **General**{{ <button_icon name="sliders" /> }}. Click a button to hide it and click its ghost to bring it back. **Done** or Escape ends it. You can do this while streaming and shortcuts for hidden buttons still work. The source picker, **Start** and **Settings** can't be hidden. The camera and preview buttons still show while the camera or the preview is off.
{% </upcoming> %}

{% <fold title="Folding and reordering cards"> %}
Click a card's title to fold it and again to open it. Section titles inside a card work too. Folds are the same for every phone and shortcuts still work on folded controls. With the keyboard, Tab reaches the titles and Space or Enter folds them.

Right-click a card's header and pick **Reorder cards**, or open **Layout** under **General**{{ <button_icon name="sliders" /> }}. Drag cards up, down or to the other side. On a focused row Alt+Up and Alt+Down move it and Alt+Left and Alt+Right change sides. **Reset order** restores the default. Click **Restart now** to use the new order or **Revert** to drop it.
{% </fold> %}

## Keyboard shortcuts {#keyboard-shortcuts}

The **Keyboard shortcuts**{{ <button_icon name="keyboard" /> }} tab in Settings binds a key to almost any control. You can also right-click a control to add one for it.

Each shortcut has its own settings. One key can raise exposure by 1 while another lowers it by 0.3. A switch can toggle or work only while the key is held, like **Mute** as push to talk.

{% <upcoming version="5.5.0"> %}
With two or more cameras, shortcuts for the camera, its picture and its effects also have a **Camera** list. **The one in the preview** works like shortcuts did before. A camera you pick there has to be streaming. If it hasn't streamed since Telescope started and only one other camera does, simple ones like the torch or exposure run on that camera and the status bar names it.
{% </upcoming> %}

**Notify when one runs** shows a quick confirmation while Telescope is in the background. It's off by default.

Shortcuts also work while another app is in front:

| System | How |
|---|---|
| Windows | Telescope claims the key. If another app already has it, Windows gives it to that app. Pick another key |
| Linux | Through the desktop's global shortcuts support (Plasma 5.27 or later, GNOME 48 or later, Hyprland). The desktop shows a confirmation and may pick different keys. **Open** next to **Desktop shortcut settings** changes them |
| Other desktops | Only inside Telescope. For keys that work everywhere, bind a command in the desktop's keyboard settings |

{% <fold title="Running actions from the command line"> %}
Right-click a shortcut and pick **Copy command line**, or use `telescope --action ID name=value`, for example `telescope --action microphone.mute mode=toggle`. `--list-actions` lists every action.
{% </fold> %}

{% <upcoming version="5.5.0"> %}
Add `camera=NAME` to run an action on one camera, like `telescope --action camera.torch mode=on camera="Desk phone"`.
{% </upcoming> %}

{% <upcoming version="5.5.0"> %}
## Using it without a mouse or with a screen reader {#without-a-mouse}

Every control in the window works from the keyboard. A screen reader reads its name, its value and what it is for. Messages like a lost phone are read when they come up.

| Keys | What they do |
|---|---|
| Tab, Shift+Tab | Next or previous control. A row of choices counts as one |
| F6, Shift+F6 | Next or previous card or message |
| Arrow keys | Pick another choice, move a slider one step or move a row in **Card order** |
| Shift with an arrow, Page Up, Page Down | Move a slider by a tenth of its range |
| Enter, Space | Press a button, open a list or fold a card by its title |
| Delete | Set a slider back to its default |
| Shift+F10 or the Menu key | The right-click menu |
| Ctrl+F | Search the settings. Enter goes to the setting it found |
| Escape | Close a dialog, list or menu, or the Settings window |

To pair a phone without scanning the QR code, use **Telescope app over USB** or a phone found on your network.

The **General**{{ <button_icon name="sliders" /> }} tab has **Higher contrast**, which comes on with your system's own contrast setting, a larger **Text size** and **Motion** to turn animations off. In the phone app, TalkBack reads the preview's buttons and sliders with their values.
{% </upcoming> %}

## Finding settings {#search}

**Search settings** is focused when Settings opens and finds things by what they do ("gpu" leads to **Hardware acceleration**).

## Plugins and MCP {#plugins}

Most of the app is plugins: see [plugins](@/reference/plugins.md). An AI app can read and change settings through the [MCP server](@/reference/mcp.md).
