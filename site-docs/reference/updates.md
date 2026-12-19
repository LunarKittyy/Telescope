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
describes = "5.3"
next = ["troubleshooting/start-and-update.md", "reference/privacy.md"]
covers = ["docs/features/connection.md", "rust/crates/system/src/updates.rs", "android/app/src/main/kotlin/com/telescope/Updater.kt"]
checked = "8ca8eafdf"
+++

## Stable and nightly {#channels}

Pick **Stable** or **Nightly** under **Updates & About** in Settings. Stable is tested more, nightly gets fixes sooner. The phone app has **Nightly updates** in its settings.

## On the computer {#desktop}

An **Update** button appears at the top and installs in one click, not while streaming. If an update is cut short or the new version won't start, the next launch finishes it or restores the old one.

A copy installed for the whole system, such as by a distro package, is updated the way you installed it.

{% <fold title="Updating an unzipped Windows copy"> %}
Updating installs the new version for your user (Start menu entry and uninstaller, no admin) and deletes the unzipped folder. Only Telescope's own files go. Settings, paired phones and adb come along, and a desktop shortcut is swapped for one to the installed copy. Copies on a USB stick or network drive update in place. Elsewhere, tick **Keep this copy where it is** in Updates.
{% </fold> %}

## On the phone {#phone}

The update card downloads, checks and installs the new app. If the phone is behind the computer, the computer's **Connection** card mentions it, with a button to update it over USB.

## Different versions {#versions}

The phone and computer need the same version. When they differ, the computer shows a notice naming the phone. If both are stable, or both nightly, it names the older side, otherwise it only says they differ. The phone shows the same on its home screen, for a computer it has heard from since the app started, with both version numbers. Both notices clear once they match, even while streaming.
