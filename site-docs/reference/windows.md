+++
title = "Virtual camera on Windows: Telescope"
description = "The virtual camera drivers on Windows 10 and 11, DirectShow and Media Foundation."
weight = 16

[extra]
nav = "Virtual camera on Windows"
group = "System"
hint = "The driver on Windows 10 and 11"
h1 = "Virtual camera on Windows"
lede = "Which driver you get, where it goes and what each Windows version can see."
describes = "5.3"
meta = "Looking for steps? [Use your phone as a webcam on Windows](@/guides/phone-webcam-windows.md)."
next = ["troubleshooting/not-in-camera-list.md", "troubleshooting/install-blocked.md", "reference/connection.md"]
covers = ["docs/setup.md", "rust/crates/outputs/src/wininstall.rs", "rust/windows"]
checked = "8ca8eafdf"
+++

## The driver {#driver}

The setup checklist installs the camera with one click. Windows asks for admin, also if you installed Telescope without it.

Windows 11
: Telescope's own camera, listed as **Telescope (Windows Virtual Camera)**. Every app sees it. It goes in `C:\Program Files\Telescope\VirtualCamera`.

Windows 10
: UnityCapture. DirectShow apps like OBS see it. Apps that only use Media Foundation, like Windows Camera, don't. It goes in `C:\Program Files\Telescope\UnityCapture`.

Only an admin can change either folder.

## Updating the driver {#update}

Upgraded to Windows 11 with the old driver, or installed it with an older Telescope? **Virtual camera & phone** in Settings shows **Update**, which puts the Windows 11 camera in and takes UnityCapture out so apps don't list Telescope twice.

A camera called **Unity Video Capture** is Telescope from an older version. Click **Rename** there.

{% <fold title="Keeping the older driver on Windows 11"> %}
Set the environment variable `TELESCOPE_VCAM` to `unitycapture` before starting Telescope (System Properties, **Environment Variables**) and click **Install driver**. Telescope then streams to UnityCapture as on Windows 10. Apps list both cameras while the Windows 11 one is still installed: Telescope uses the one without "(Windows Virtual Camera)". Remove the variable to undo it.
{% </fold> %}

## While Telescope is closed {#closed}

On Windows 11 the camera stays in every app's list. It shows the default wait screen until Telescope sends it something.

## The installer {#installer}

`TelescopeSetup.exe` isn't signed with a code signing certificate yet, so Windows warns about it. See [the install is blocked](@/troubleshooting/install-blocked.md).
