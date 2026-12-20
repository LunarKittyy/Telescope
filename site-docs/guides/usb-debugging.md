+++
title = "Turn on USB debugging on Android: Telescope"
description = "Turn on USB debugging on a Pixel, Samsung, Xiaomi, OnePlus, OPPO or realme phone in three short steps."
weight = 4

[extra]
nav = "Turn on USB debugging"
group = "Set up"
hint = "What a cable needs, on any Android phone"
h1 = "Turn on USB debugging"
lede = "This lets Telescope use a cable with your phone. It takes about a minute and you only do it once."
next = ["reference/connection.md", "guides/phone-webcam-windows.md", "guides/phone-webcam-linux.md"]
covers = ["rust/crates/link/src/adb.rs"]
checked = "6beabcc61"
+++

## Unlock Developer options {#unlock .step}

Android hides them until you tap the build number seven times. Open **Settings** on the phone and find it:

| Phone | Where it is |
|---|---|
| Pixel | **About phone**, then **Build number** at the bottom |
| Samsung | **About phone**, **Software information**, **Build number** |
| Xiaomi, Redmi, POCO | **About phone**, **OS version** (**MIUI version** on older ones) |
| OnePlus, OPPO, realme | **About device**, **Version**, **Build number** |
| Anything else | Search for "build number" in Settings |

Keep tapping until it says you're a developer. It can ask for your PIN first.

It looks like this on plain Android. Other phones are close:

{% <pictures> %}
{{ <picture src="steps/usb-about-phone.webp" alt="The end of the Settings list with About phone marked" caption="In Settings" /> }}
{{ <picture src="steps/usb-build-number.webp" alt="The end of the About phone page with Build number marked" caption="In About phone" /> }}
{% </pictures> %}

## Switch on USB debugging {#switch-on .step}

Search Settings for "developer options" and open it. Without searching, it's under **System** on a Pixel, at the very bottom of Settings on a Samsung and under **Additional settings** on a Xiaomi.

Scroll to the **Debugging** heading and turn on **USB debugging**. Leave the other options alone.

{% <pictures> %}
{{ <picture src="steps/usb-developer-options.webp" alt="The System page with Developer options marked" caption="In System" /> }}
{{ <picture src="steps/usb-debugging.webp" alt="The Debugging part of Developer options with USB debugging marked and on" caption="In Developer options" /> }}
{% </pictures> %}

{% <trouble> %}
USB debugging is greyed out on a Samsung
: Turn off **Auto Blocker** in Settings, under **Security and privacy**.
{% </trouble> %}

## Plug it in and allow the computer {#allow .step}

Unlock the phone and connect it to the computer. The phone asks **Allow USB debugging?** Tick **Always allow from this computer** and tap **Allow**.

{% <pictures> %}
{{ <picture src="steps/usb-allow.webp" alt="The Allow USB debugging question with Always allow from this computer ticked and Allow marked" caption="On the phone's screen" /> }}
{% </pictures> %}

The computer needs `adb` too. On Windows, Telescope offers to download it. On Linux, install your distro's Android platform tools.

{% <trouble> %}
The phone doesn't ask
: Try another cable first because some only charge. If that isn't it, pull down the phone's notifications, tap the one about USB and pick **File transfer**.

You tapped Cancel by accident
: Unplug the phone and plug it back in. If it still doesn't ask, tap **Revoke USB debugging authorizations** in Developer options and try again.

Telescope can't install its app on a Xiaomi
: Turn on **Install via USB** as well. It's right by USB debugging and can ask for a Xiaomi account.
{% </trouble> %}

## Turn it off again {#turn-off}

A computer you've allowed can install apps on the phone and read files from it. Only allow your own. Switch USB debugging off when you don't use the cable or if a banking app refuses to open with it on. Telescope still works over Wi-Fi.

Google has [a page about every developer option](https://developer.android.com/studio/debug/dev-options) if you want to know what the rest do.
