<!-- covers: rust/crates/shell/ui/cameras.slint android/app/src/main/res/layout/activity_main.xml; checked: 125bae2d6 -->
# Window parts

Use these names in the apps, the guides, issues and code comments. Buttons go by the words on them.

## Main window

![The main window with a name on each part](../assets/parts-window.webp)

| Name | Good to know |
|---|---|
| Header bar | Plugins can add a button here. MCP, On air, Adjusting and Update do |
| Source picker | Lists phones, webcams and every other source you haven't hidden |
| Sources | Opens the Sources tab in Settings, where you add, rename and hide them |
| Presets | Shows the name of the preset in use |
| Settings | Has a window of its own |
| Plugins | Opens the Plugins tab in Settings |
| Cameras | Opens the [Cameras window](#cameras-window) |
| Start button | Says **Start streaming** or **Stop streaming** |
| Left column, right column | Below 1300 px they become one column, below 900 px the preview joins it. The code calls them rails |
| Card | Belongs to one plugin. Click its title to fold it, drag it to another place under **Reorder cards** |
| Preview | Hiding it doesn't change what apps get |
| Preview bar | Its buttons only change the preview, except **Device camera**, which turns the phone's camera off |
| Status bar | Its left end also says why a shortcut did nothing |
| Status | One word most of the time, like **Live** |
| Active cards | The effects that are on. The button in front opens the list with a switch for each |
| Pinned stats | Load, frame rate and throughput until you change them with the stars on the Stats card. Drag them to change their order |

Buttons lose their words in a narrow window. The names stay the same.

**Edit buttons** hides buttons, pinned stats and the active cards. A hidden one is a ghost while it's open.

## Cameras window

![The Cameras window with a name on each part](../assets/parts-cameras.webp)

| Name | Good to know |
|---|---|
| Place | One camera. The first four have a virtual camera, up to five more go into One picture or to programs such as OBS. Drag a place onto another to swap them |
| Empty place | Click it to pick a camera |
| Edit picture | Only on a place with several cameras in one picture |
| Change | Opens the list of cameras in the place itself |
| More cameras | Adds five places. Only there once the first four are full |
| Take out | The last camera can't be taken out |
| Done | Closes the window. Changes are already saved |

## Phone app

<img src="../assets/parts-phone.webp" alt="The phone app's main screen with a name on each part" width="700">

| Name | Good to know |
|---|---|
| Header bar | Preview loses its word when there's no room |
| Black screen | Saves battery while the stream goes on. A double tap wakes it |
| Preview | Opens on a screen of its own |
| Settings | Has the look, updates and **Copy diagnostics** |
| Pairing card | With no computer paired its only button is **Pair a computer** |
| Status card | Adds how the phone is connected, the size and the frame rate during a stream. The stop button is above it then |
| Network card | Limits who can reach the camera and lets a computer start it |

## Drawing the pictures again

Build the desktop app, then run the script when a part moved or got another name:

```
cd rust && cargo build -p telescope-app
python ../automation/site-media/window_parts.py
```

It gets every place from the app and stops with an error when a part is gone. The phone's screen is the one the how-to clips use. [Site media](../../automation/site-media/README.md) lists what the script needs and how to take that screen again.
