+++
title = "Report a bug in Telescope"
description = "Copy the diagnostics and report a bug on GitHub."
weight = 14

[extra]
nav = "Report a bug"
group = "The app itself"
hint = "What to send and where"
h1 = "Report a bug"
lede = "Copy the diagnostics, then write down what you did and what happened."
covers = ["CONTRIBUTING.md", "rust/crates/core/src/diagnostics.rs"]
checked = "48c6c1683"
+++

## Copy the diagnostics {#copy .step}

Open Settings{{ <button_icon name="sliders" /> }} on the computer, go to **Updates & About**{{ <button_icon name="download" /> }} and click **Report a bug**. It copies the diagnostics and opens the bug form on GitHub.

{% <pictures> %}
{{ <picture src="steps/report-a-bug.webp" alt="The Updates & About page with the Report a bug button outlined" /> }}
{% </pictures> %}

Do it **while the problem is happening** if it's about the stream.

For a problem on the phone, copy the diagnostics there too. They're in the settings{{ <button_icon name="sliders" app="phone" /> }} at the top right of the phone app.

{% <pictures> %}
{{ <picture src="steps/phone-settings.webp" alt="The top of the phone app with the settings button outlined" caption="Open the settings" /> }}
{{ <picture src="steps/phone-copy-diagnostics.webp" alt="The phone app's settings with the Copy diagnostics button outlined" caption="Further down, under About" /> }}
{% </pictures> %}

Addresses, pairing tokens and your home folder are left out. Read it through before you post it anyway.

{% <trouble> %}
Telescope won't open
: Run it from a terminal and include what it prints.
{% </trouble> %}

## Post it {#post .step}

You need a GitHub account. Paste the diagnostics into the [bug form](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) and add:

- what you did, what you expected and what happened
- your phone and your computer's system
- the exact message, if there was one

## A question rather than a bug {#question}

Ask in [Q&A](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a).
