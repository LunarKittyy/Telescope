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
covers = ["docs/troubleshooting.md", "rust/crates/system/src", "rust/crates/core/src/config.rs"]
checked = "8ca8eafdf"
+++

{% <first> %}
## "Telescope can't start" {#cant-start}

Another program has the port Telescope uses to run only once (47823), or an earlier Telescope is still hanging around. Close that program, or end **TelescopeDesktop** in Task Manager (Windows) or `telescope-rs` (Linux), and open it again.
{% </first> %}

## "Telescope is already running" (Windows) {#running}

Another account on this PC has it open. Close it there.

## "Telescope can't start from inside the zip." (Windows) {#zip}

Right-click the zip, choose **Extract All** and open Telescope from the folder you get.

## Nothing happens at all (Linux) {#nothing}

The AppImage needs Ubuntu 22.04, Debian 12, Fedora 36 or something newer. Make sure it's allowed to run: `chmod +x Telescope-x86_64.AppImage`.

## "Cannot mount AppImage" (Linux) {#appimage}

It needs `fusermount` or `fusermount3`, which nearly every desktop has. Install `fuse3` from your distro. Without it you can still run it unpacked, which starts slower:

```sh
./Telescope-x86_64.AppImage --appimage-extract-and-run
```

## "Your settings couldn't be read" {#settings}

The settings file was damaged or edited by mistake. Telescope started with defaults and paired phones need pairing again. The banner shows where the old file was copied (`telescope_config.json.invalid-...`). Repair it and use it again, or pair again.

## "…didn't start after updating and is held back" {#held-back}

The new version crashed before its window opened and Telescope went back to the old one. For an unzipped copy moving to the installed one, it means the installed copy didn't open. Click **Try again**. If it happens twice, [report it](@/troubleshooting/report-a-bug.md).

## Telescope can't update itself {#cant-update}

The folder it runs from isn't writable. Move the app somewhere you can write to (like `~/Applications`), or use **Update** to open the download page. A copy installed for the whole system, such as through a package manager, is updated the way you installed it.

## Windows asks about the firewall again after an update {#firewall-again}

The update moved an unzipped copy to an installed one, which Windows treats as new. Click **Allow** on private networks, like the first time.

## "The virtual camera won't open" (Windows) {#driver-open}

The driver isn't registered. Open **Virtual camera & phone** in Settings and install it again.

## A Windows driver install fails {#driver}

"`Program Files\Telescope has links in it or other users can change it`"
: Something else made that folder or changed who can edit it, and Telescope won't install into it. Delete `C:\Program Files\Telescope` and click **Install driver** again.

"hit an error while running as admin"
: Click **Retry**. If it fails again, [report it](@/troubleshooting/report-a-bug.md).

Still stuck? [Report it](@/troubleshooting/report-a-bug.md). More about updating is on [updates](@/reference/updates.md).
