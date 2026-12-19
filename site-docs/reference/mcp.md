+++
title = "MCP server: Telescope"
description = "Let an AI app like Claude Desktop read and change Telescope's settings."
weight = 13

[extra]
nav = "MCP server"
group = "The app"
hint = "Let an AI app read and change settings"
h1 = "MCP server"
lede = "An AI app like Claude Desktop can look at Telescope and change its settings. Ask why the picture lags, or describe the look you want."
describes = "5.3"
next = ["reference/desktop-app.md", "reference/colour.md", "reference/privacy.md"]
covers = ["rust/crates/system/src/mcp*.rs"]
checked = "8ca8eafdf"
+++

It's off until you switch it on, and it opens no network port. The AI app starts a small `telescope mcp` command that talks to the Telescope running on your computer. Telescope sends no data to a model. The model only sees what your AI app asks for and shows you.

## Switch it on {#on}

1. Click the settings button next to **Start streaming** and open **Plugins**.
2. Switch on **MCP server** under **Extras** and click **Restart now**.
3. Add Telescope to your AI app.

Telescope notifies you when the first AI app connects. Switching the plugin off turns every connection away.

## Add it to an AI app {#adding}

In Claude Desktop open Settings, **Developer**, **Edit Config**, and add:

```json
{
  "mcpServers": {
    "telescope": { "command": "telescope", "args": ["mcp"] }
  }
}
```

Use the program's full path if `telescope` isn't on your PATH. The **MCP** tab has the entry with a copy button. Other AI apps that run MCP servers from a command take the same command and argument. If Telescope isn't running yet, the command still starts, tells the model why the tools don't work and connects once Telescope is up.

## In Telescope {#button}

The **MCP** button in the top bar has a dot showing whether an AI app is connected, which lights up when it looks or changes something. Its left side opens the **MCP** tab. Its right side undoes what the AI changed, for every AI app.

The **MCP** tab shows:

- the AI apps connected now
- **Access:** **Read and change** (default) or **Read only**, which turns away **set**, **revert** and **run_action** (Auto colour grading too). Reading still works, and the undo button still works
- the settings entry to copy
- the last 30 things the AI did, with refused ones marked (gone when Telescope quits)

A control the AI changes gets an outline for a second and a half, and so do a few settings it reads by name. Folded sections and other tabs aren't opened.

## What it can do {#tools}

| Tool | Does |
|---|---|
| status | Whether a phone streams, the sources, plugins on and AI apps connected |
| describe, get | The settings the model can change, with range, default, meaning and value |
| diagnostics | The same text as **Copy diagnostics**, personal details left out |
| measure | Looks at the picture for about a second and reports face colour and brightness, colour cast, darkness, brightness and noise. Needs a stream and Colour grading on |
| stats | Frame rates, drops and reasons, bitrate and timings over the last minute |
| watch | The same, collected over 5 to 120 seconds while you reproduce a problem |
| set | Changes several settings at once, with no half-way step on camera. If one value is wrong, none change |
| revert | Undoes what **set** and **run_action** changed, newest first |
| actions, run_action | The actions keyboard shortcuts run |

`stats` and `watch` need a stream. They work with the Stats panel off. At `level: nerd` they add stage times, balancing moves, CPU and memory, and make effects run while collecting even if no app reads the camera. A plugin that's switched off has no settings in **describe**. Camera pictures are never sent to the model.

## Undo and limits {#limits}

Each AI app only undoes its own changes, and leaves alone what you or another app changed afterwards. The last 200 steps survive a restart, after which only the undo button reaches them. An undo for a camera that isn't shown, or a plugin that's off, is kept and done later.

Actions that change something unsaved, like a mute or Blur now, can't be undone. **revert** lists them in its answer.

Starting or stopping the stream, switching the phone's camera off and picking another phone are left to you. Settings that guard your privacy or reach outside Telescope (Privacy blur's switch, when the stream starts, the update channel) aren't offered. Use `telescope --action` for those.

{% <fold title="How many calls at once"> %}
An AI app can have 4 calls running (12 across all), with up to 8 apps connected. A message over 1 MiB is refused, and an answer that long becomes an error asking for less.
{% </fold> %}
