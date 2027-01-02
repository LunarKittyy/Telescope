+++
title = "Telescope won't start or update"
description = "Nothing opens, “Cannot mount AppImage”, or an update fails."
weight = 13

[extra]
nav = "Won't start or update"
group = "The app itself"
hint = "Nothing opens, or the update fails"
h1 = "Telescope won't start or update"
lede = "Find the message you see."
covers = ["rust/crates/system/src", "rust/crates/core/src/config.rs"]
checked = "cd7dcb73c"
+++

{% <first> %}
## "Telescope can't start" {#cant-start}

An earlier Telescope is usually still running without a window. Restart the computer, or end **TelescopeDesktop** in Task Manager (Windows) or `telescope-rs` (Linux), then open it again.

{% <pictures> %}
{{ <picture src="steps/end-task.webp" alt="A list of running programs with TelescopeDesktop picked and End task outlined" caption="Task Manager on Windows" /> }}
{% </pictures> %}

If you see the message again, another program is using port 47823. Close that program. Telescope uses the port to make sure only one copy of it runs.

On Linux, opening Telescope again closes the stuck one after 90 seconds. Until then you see a "Telescope is still starting" notification.
{% </first> %}

## "Telescope is already running" (Windows) {#running}

Another account on this PC has it open. Close it there.

## "Telescope can't start from inside the zip." (Windows) {#zip}

Right-click the zip, choose **Extract All** and open Telescope from the folder you get.

{% <pictures> %}
{{ <picture src="steps/extract-all.webp" alt="A zip file's menu with Extract All outlined" /> }}
{% </pictures> %}

## Nothing happens at all (Linux) {#nothing}

The AppImage needs Ubuntu 22.04, Debian 12, Fedora 36 or something newer. Make sure it's allowed to run: `chmod +x Telescope-x86_64.AppImage`.

## "Cannot mount AppImage" (Linux) {#appimage}

It needs `fusermount` or `fusermount3`, which nearly every desktop has. Install `fuse3` from your distro. Without it you can still run it unpacked, which starts slower:

```sh
./Telescope-x86_64.AppImage --appimage-extract-and-run
```

## "Your settings couldn't be read" {#settings}

Telescope started with the default settings because the settings file was damaged. If the banner mentions a copy from an earlier start, your phones are still paired and only the changes made since that start are gone. Otherwise pair your phones again to carry on.

Your old settings are still there. The banner shows where the file was copied (`telescope_config.json.invalid-...`), in case you want to repair it.

## "Your settings can't be saved" {#settings-save}

What you change now is lost when Telescope closes. Check that the drive isn't full and that Telescope may write to the folder the banner names.

## "…didn't start after updating and is held back" {#held-back}

The new version crashed before its window opened and Telescope went back to the old one. Click **Try again**. [Report it](@/troubleshooting/report-a-bug.md) if it happens twice.

## Telescope can't update itself {#cant-update}

You can't write to the folder it runs from. Move the app to one where you can, like `~/Applications`, or download the new version from the [download page](@/download.md).

A copy that came from a package manager is updated there.

## The Windows firewall prompt shows again after an update {#firewall-again}

The update turned your unzipped copy into an installed one. Windows treats that as a new app. Click **Allow**, like the first time.

{% <pictures> %}
{{ <picture src="steps/win-firewall-allow.webp" alt="Windows asking whether Telescope may use the network, with Allow outlined" /> }}
{% </pictures> %}

## "Virtual camera error" (Windows) {#driver-open}

Open Settings{{ <button_icon name="sliders" /> }}, go to **Virtual camera & phone**{{ <button_icon name="phone" /> }} and click **Reinstall** or **Install driver** next to **Driver**.

{% <pictures> %}
{{ <picture src="steps/driver-install.webp" alt="The Virtual camera & phone settings with the Install driver button outlined" /> }}
{% </pictures> %}

## A Windows driver install fails {#driver}

"Program Files\Telescope has links in it or other users can change it"
: Something else made that folder or changed who can edit it. Delete `C:\Program Files\Telescope` and click **Install driver** again.

"The driver install hit an error while running as admin"
: Click **Try again**. [Report it](@/troubleshooting/report-a-bug.md) if it fails twice.

"Registration failed (cancelled or denied?)"
: The admin prompt was closed or answered with No. Click **Try again** and then **Yes**.

## None of this helped {#ask}

Start Telescope from a terminal and add what it prints when you [report it](@/troubleshooting/report-a-bug.md). How updating works is on [Updates](@/reference/updates.md).
