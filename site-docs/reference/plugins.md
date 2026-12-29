+++
title = "Plugins: Telescope"
description = "Switch plugins on and off and install ones other people made."
weight = 12

[extra]
nav = "Plugins"
group = "The app"
hint = "Switch parts on and off or add your own"
h1 = "Plugins"
lede = "Most of Telescope is plugins. Switch off what you don't use, switch on the extras or add ones other people made."
describes = "5.4"
next = ["guides/things-to-try.md", "reference/desktop-app.md"]
covers = ["rust/crates/shell/src/plugins_tab.rs", "rust/crates/core/src/plugin_admin.rs", "rust/crates/plugin-host/src"]
checked = "48c6c1683"
+++

## Switching plugins on and off {#switching-plugins-on-and-off}

1. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}.
2. Flip the switch on a plugin's tile.
3. Click **Restart now** at the bottom. A running stream stops for a few seconds.

{{ <shot src="steps/settings-plugins.webp" alt="The Plugins tab in settings, with a switch for each plugin and a Restart now button at the bottom" /> }}

Groups
: **Sources**, **Camera**, **Look**, **People**, **Preview tools**, **On screen**, **Sound**, **Streaming** and **Extras**.

Finding one
: **Search plugins** looks through names and descriptions. **All**, **On** and **Off** filter the list.

Your settings
: Switching a plugin off keeps its settings.

Reset to defaults
: Returns the built-in plugins to the standard set, optional ones off and the rest on.

Restarting
: Flip as many switches as you like and restart once. **Revert** sets the switches to match the running app. Removals and updates still wait for a restart.

A button or setting is gone
: Look here. The tab reads **Plugins (2 off)** and a banner names them after a restart. The **Off** filter lists them.

### Badges {#badges}

Vision download required
: On plugins that need a separate download the first time, like Auto framing, Expose for my face and Privacy blur. **Remove download** next to the **People** heading deletes it. Privacy blur's **Blur now** works without it.

Required
: Devices and connection, Advanced settings and Updates can't be switched off.

Added
: A plugin you installed yourself.

Lab
: An early version that works but may change or behave oddly.

Limited
: Has technical limits that aren't expected to go away. A plugin can be both Lab and Limited.

Restart required
: Its switch has changed since Telescope started.

## Installing a plugin someone made {#installing-a-plugin-someone-made}

Shared plugins come as a `.zip` file.

1. Open **Plugins**{{ <button_icon name="plug" /> }} in settings.
2. Click **Install** next to **Added plugins** at the bottom and pick the file, or drag it onto the tab.
3. Find its tile (under **Extras** unless it picked another group) and switch it on. New plugins start out off.
4. Click **Restart now**.

**A plugin is a script that runs inside Telescope.** It can't open files, start programs or use the network, but it can change what your camera shows, control your phone and show notifications. Only install ones from someone you trust.

{% <upcoming version="5.5.0"> %}
The Plugins tab lists what an added plugin is allowed to do, like taking photos or stopping a stream. The list is under its name while the plugin is off and in its tooltip once it's on.

A plugin's card can't open web pages or read your clipboard. Links from a plugin are buttons in a banner that you press.
{% </upcoming> %}

Updating
: Install the new `.zip` the same way. Telescope shows a prompt before replacing the old one, keeps its settings and leaves the new version off until you decide to trust it.

Changed files
: If a plugin's files change after you switched it on, Telescope won't run it until you switch it on again.

A plugin that won't start
: Telescope starts without it and shows a banner. Its tile shows what went wrong. It's in the diagnostics too, under **Updates & About** in settings.

  {% <upcoming version="5.5.0"> %}
  If the plugin hides part of the picture, every camera is off until you click **Turn cameras on**. That happens at each start until the plugin works again, or you switch it off or remove it.
  {% </upcoming> %}

Vision pack files
: **Install** also takes the vision download's `.zip` files (`Telescope-vision-…` or `Telescope-matting-…`). They aren't plugins and get installed in the background.

Where they live
: `~/.config/telescope/plugins` on Linux and `%APPDATA%\Telescope\plugins` on Windows. **Open plugins folder** takes you there, and copying a plugin's folder in works too.

## Updates {#updates}

A plugin that gives a link to its source shows it next to its author. For plugins on GitHub that publish releases, Telescope checks once a day and notes a newer version on the tile. Nothing downloads until you get the new `.zip` and install it yourself. **Check for updates** under **Added plugins** turns this off.

{% <fold title="Installing plugin updates without asking"> %}
**Install updates without asking**, under **Added plugins**, installs new versions of the plugins you've switched on and switches them on again before you've seen them. Whoever controls a plugin's repository, including anyone who gets into the author's account, can then run new code on your computer. It's off by default and Telescope asks before turning it on. Leave it off unless you trust everyone behind your plugins.

The new version runs from the next start, and the bar at the bottom counts it. Each release gets one try. If it fails or turns out to be a different plugin, Telescope doesn't try it again until the next release.

{% <upcoming version="5.5.0"> %}
A new version that needs permissions the old one didn't have waits for you, and the old one stays on. Click **Review update** next to the plugin to see the new permissions.
{% </upcoming> %}
{% </fold> %}

## When a plugin crashes {#when-a-plugin-crashes}

It's switched off until you next start Telescope and a banner names it. Its tile reads **Stopped after an error**. The diagnostics under **Updates & About** in settings have the details. If the plugin was hiding part of the picture, such as Privacy blur or the wait screen, Telescope closes instead so nothing hidden shows.

## When an added plugin won't switch on {#when-an-added-plugin-wont-switch-on}

The reason is on its tile. A plugin may need a built-in one, such as "Needs Photos, which is switched off. Switch it on too." Switching off a built-in that an added plugin needs shows a confirmation first.

| Message | What to do |
|---|---|
| It needs a newer Telescope | Update Telescope |
| It was made for an older Telescope | Ask its author for an update |
| A plugin that comes with Telescope already has that name | It needs renaming |
| Other users on this computer could change it | Fix the folder's permissions or install it again |
| It contains a link to somewhere else | Plugins have to be plain files and folders |
| It contains compiled code | Plugins have to be source code |
| Two files have names that differ only in capitals or accents | Rename one and zip it again |
| The `.zip` doesn't hold one folder named as the plugin | Zip the plugin's folder itself |

## Writing your own {#writing}

Start with [Writing a plugin](https://github.com/LunarKittyy/Telescope/blob/master/docs/development/writing-plugins.md).
