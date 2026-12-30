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
describes = "5.4"
next = ["reference/desktop-app.md", "reference/colour.md", "reference/privacy.md"]
covers = ["rust/crates/system/src/mcp*.rs"]
checked = "48c6c1683"
+++

It's off until you switch it on and it opens no network port. Telescope sends no data to a model. The model only gets what your AI app asks for and shows you. Camera pictures are never sent.

## Switch it on {#on}

1. Click the settings button{{ <button_icon name="sliders" /> }} next to **Start streaming** and open **Plugins**{{ <button_icon name="plug" /> }}.
2. Switch on **MCP server** under **Extras** and click **Restart now**.
3. Add Telescope to your AI app.

Telescope notifies you when the first AI app connects. Switching the plugin off turns every connection away.

## Add it to an AI app {#adding}

In Claude Desktop open Settings, **Developer**, **Edit Config** and add:

```json
{
  "mcpServers": {
    "telescope": { "command": "telescope", "args": ["mcp"] }
  }
}
```

The **MCP**{{ <button_icon name="plug" /> }} tab in Telescope has this entry with a copy button. If your computer can't find `telescope`, use the program's full path.

Other AI apps that run MCP servers from a command take the same command and argument. You can start the AI app before Telescope. It connects once Telescope is open.

## In Telescope {#button}

The **MCP**{{ <button_icon name="plug" /> }} button in the header bar has a brighter icon while an AI app is connected. It gets an outline when the app looks at something or changes something. Click the left side to open the **MCP** tab. Click the right side to undo what the AI changed, for every AI app.

{% <upcoming version="5.5.0"> %}
The button and the tab now show a robot{{ <button_icon name="robot" /> }}. The plug{{ <button_icon name="plug" /> }} near it is **Plugins**.
{% </upcoming> %}

{{ <shot src="steps/mcp.webp" alt="The MCP tab with a connected AI app, the Access choice, the entry to copy and the recent activity" /> }}

The **MCP**{{ <button_icon name="plug" /> }} tab shows:

- the AI apps connected now
- **Access**, either **Read and change** (default) or **Read only**. With **Read only** the AI can't use **set**, **revert** and **run_action**. The undo button still works
- the settings entry to copy
- the last 30 things the AI did, with refused ones marked. The list is empty again after a restart

When the AI changes a control you can see, that control gets an outline for a second and a half.

## What it can do {#tools}

| Tool | Does |
|---|---|
| status | Whether a phone streams, the sources, plugins on and AI apps connected |
| describe, get | The settings the model can change, with range, default, meaning and value |
| diagnostics | The same text as **Copy** next to **Diagnostics**, personal details left out |
| measure | Looks at the picture for about a second and reports face colour and brightness, colour cast, darkness, brightness and noise. Needs a stream and Colour grading on |
| stats | Frame rates, drops and reasons, bitrate and timings over the last minute |
| watch | The same, collected over 5 to 120 seconds while you reproduce a problem |
| set | Changes several settings at once, with no half-way step on camera. If one value is wrong, none change |
| revert | Undoes what **set** and **run_action** changed, newest first |
| actions, run_action | The actions keyboard shortcuts run |

{% <upcoming version="5.5.0"> %}
**run_action** can take the `camera` to run on, by its name. **actions** lists the cameras and which actions can.
{% </upcoming> %}

A plugin that's switched off has no settings in **describe**.

**stats** and **watch** need a stream. They work with the Stats card off. At `level: nerd` they add stage times, processor use and memory. Effects then run while they collect, even if no app is using the camera.

## Undo and limits {#limits}

Each AI app only undoes its own changes. What you or another app changed afterwards isn't touched. Telescope saves the last 200 steps. After a restart only the undo button can undo them.

An undo for a camera that isn't shown or a plugin that's off is done later, when you undo with that camera or plugin there.

Actions like a mute or Blur now can't be undone. **revert** lists them in its answer.

An AI app can't:

- start or stop the stream
- switch the phone's camera off or pick another phone
- change settings that guard your privacy or reach outside Telescope, like Privacy blur's switch, when the stream starts and the update channel

Use `telescope --action` for those.

{% <fold title="How many calls at once"> %}
An AI app can have 4 calls running (12 across all), with up to 8 apps connected. A message over 1 MiB is refused, and an answer that long becomes an error asking for less.
{% </fold> %}
