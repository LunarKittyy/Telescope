+++
title = "Report a bug in Telescope"
description = "Copy the diagnostics and report a bug on GitHub."
weight = 14

[extra]
nav = "Report a bug"
group = "The app itself"
hint = "What to send and where"
h1 = "Report a bug"
lede = "Copy the diagnostics, then tell me what you did and what happened."
covers = ["CONTRIBUTING.md", "rust/crates/core/src/diagnostics.rs"]
checked = "8ca8eafdf"
+++

## Copy the diagnostics {#copy .step}

Open Settings on the computer, go to **Updates & About** and click **Report a bug**. It copies the diagnostics and opens the bug form on GitHub for you to paste them into. **Copy diagnostics** and **Open log** are there too.

For a problem on the phone, the phone app's settings have **Copy diagnostics** as well.

Addresses, pairing tokens and your home folder are left out. Have a quick read before you post it anyway.

{% <trouble> %}
Telescope won't open
: Run it from a terminal and include what it prints.
{% </trouble> %}

## Post it {#post .step}

Open a [bug report](https://github.com/LunarKittyy/Telescope/issues/new?template=bug.yml) and add:

- what you did, what you expected and what happened
- your computer's system and your phone
- copy the diagnostics **while the problem is happening**, if it's about the stream

## A question rather than a bug {#question}

Ask in [Q&A](https://github.com/LunarKittyy/Telescope/discussions/categories/q-a).
