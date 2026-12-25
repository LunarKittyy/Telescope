+++
title = "Updates: Telescope"
description = "How Telescope updates itself on Linux, Windows and Android, and nightly builds."
weight = 14

[extra]
nav = "Updates"
group = "The app"
hint = "How both apps update"
h1 = "Updates"
lede = "Both apps check for a new version at launch and once a day."
describes = "5.4"
next = ["troubleshooting/start-and-update.md", "reference/privacy.md"]
covers = ["rust/crates/system/src/updates.rs", "android/app/src/main/kotlin/com/telescope/Updater.kt"]
checked = "48c6c1683"
+++

## Stable and nightly {#channels}

Pick **Stable** or **Nightly** under **Updates & About**{{ <button_icon name="download" /> }} in Settings. Stable is tested more, nightly gets fixes sooner. The phone app has **Nightly updates** in its settings{{ <button_icon name="sliders" app="phone" /> }} at the top right.

## On the computer {#desktop}

An **Update** button appears in the header bar and installs in one click. Stop streaming before you click it.

If an update is cut short or the new version won't start, the next launch finishes it or restores the old one.

You update a copy installed for the whole system, like one from a distro package, the way you installed it.

{% <fold title="Updating an unzipped Windows copy"> %}
Updating installs the new version for your user, with a Start menu entry and an uninstaller, and deletes the unzipped folder. It doesn't need admin and only deletes Telescope's own files. Settings, paired phones and adb move along. A desktop shortcut then points to the installed copy.

Copies on a USB stick or network drive update in place. Anywhere else, tick **Keep this copy where it is** in Updates to get that too.
{% </fold> %}

## On the phone {#phone}

The update card downloads, checks and installs the new app.

If the phone is behind the computer, the **Connection** card on the computer shows it with a button to update it over USB.

## Different versions {#versions}

The phone and the computer need the same version. Both show a notice when they differ. It clears once they match, even while streaming.

{% <upcoming version="5.5.0"> %}
5.5.0 can't connect to an older version. After updating one app, update the other one too and streaming works again. You don't have to pair again.
{% </upcoming> %}

The notice names the older side if both are stable or both nightly. With one of each it can't tell which is older and only shows that they differ.
