<!-- covers: android/app/src/main/kotlin/com/telescope/PreviewControlsView.kt android/app/src/main/kotlin/com/telescope/PreviewOptions.kt android/app/src/main/kotlin/com/telescope/PhoneCameraControls.kt android/app/src/main/kotlin/com/telescope/CogPanel.kt android/app/src/main/kotlin/com/telescope/PreviewLook.kt android/app/src/main/kotlin/com/telescope/PreviewOverlayView.kt android/app/src/main/kotlin/com/telescope/PreviewPass.kt rust/crates/effects/src/transforms.rs; checked: bb9dfed21 -->
# Camera controls on the phone

The person holding the phone can change zoom, focus, exposure and white balance from Preview on the phone itself, while the computer keeps working as before.

## What you see in Preview

While a stream runs, Preview shows a row of controls over the picture: **EV**, **ISO**, **S** (shutter), **WB** and focus, plus a zoom pill with the lens stops. The row sits along the bottom in portrait and along the side the phone's bottom is on in landscape. Without a stream, Preview only shows the cog.

- **Tap a control** to open its ruler beside the row. Drag the dial to change the value and tap elsewhere to close it
- **A** on the ruler switches that control between auto and manual. Turning auto off freezes the value auto had, and manual starts from what the picture shows now. On a lens that can't be set by hand the label reads **Hold** and A holds auto's last value instead
- **Zoom**: tap a lens stop, or drag the pill to open an arc marked in millimetres. The arc ticks when it passes a lens stop and holds there for a moment, and if you let go within a few ticks of a stop it settles exactly on it
- **Flip camera**: hold the flip button beside the zoom pill for 2 s to switch between the back and front cameras (works without a stream too; **Hold to flip camera** in the cog panel switches to a single tap)
- **Tap to focus**: tap the picture to focus and meter there. A tap on the black bars is ignored and so is any tap while focus is off auto
- **Back** closes what's open first and then Preview

## How changes travel

The computer stays in charge and the phone reports what it did. A change on the phone applies at once. The computer picks it up within a moment and shows the same value on its Camera card and zoom. A phone change isn't saved with the computer's settings. A change from the computer wins, moves the phone's controls to match and shows a short toast on the phone, such as "Exposure set on the computer". Switching lens on the phone shows on the computer too.

Bitrate, frame rate, noise reduction and the other settings that only the computer has are changed there.

The controls are greyed out with **Update Telescope on the computer** when the computer's version doesn't take phone changes. The wire details are in [Control API](../development/protocol.md#control-groups-and-revisions).

## The cog

The cog opens a small panel with settings for this phone's Preview. They don't touch the stream and are remembered.

- **Peaking** outlines the sharp edges in red, the way the [Cinema tools](effects.md#cinema-tools) do on the computer
- **Magnify while focusing** zooms Preview in about 5x around the focus point for as long as a finger is on the focus ruler, then eases back out
- **Guides** draw lines over the picture. Turning them on shows a switch for each of **Thirds**, **Centre cross** and **Safe area**, all on until you turn one off
- **Level** shows a line that turns with the horizon and goes green when the phone is level. Held sideways, the line stays level with the real horizon and its marks and angle sit along the edges that are your left and right
- **Zebras** put diagonal stripes on anything brighter than 95% of white
- **Hand** moves the ruler's dial and the A button to suit the thumb you use: right is the default, and in portrait left swaps them. In landscape the side follows how you turn the phone
- **Picture** is **Fit** to show the whole picture or **Fill** to crop it to the screen
- **Orientation** is **Auto** (the controls turn with the phone), **Portrait**, **Landscape left** or **Landscape right**. A pick keeps Preview's controls, panel and level that way up however the phone is held. It only changes the phone's own screen: the orientation sent to the computer for auto-rotate stays the way the phone is really held
- **Close preview** ends Preview

Opened without a stream, to aim and see the lens, the panel shows only **Picture**, **Orientation** and **Close preview**, since the rest need the streaming picture.

Peaking, zebras, guides, the level and magnify only change what you see on the phone. None of it reaches the computer or the apps using the camera.

## Auto-rotate on the computer

Preview doesn't rotate when you turn the phone and only its icons turn. The computer is told how the phone is held, and the **Transforms** card has an **Auto-rotate** choice per camera:

- **Off** leaves the picture as it is
- **Flip upside down** (the default) turns the picture over when the phone is held so that its picture would otherwise be upside down
- **Any way** keeps the picture upright for every quarter turn, and the picture changes shape mid-stream

Up is up: the picture follows where gravity points, however the phone was held when the stream started, and the front camera turns the opposite way to the back ones. A phone lying flat, or one that hasn't read how it is held yet, keeps the last turn. A rotation you pick on the card is added on top.

The picture follows a few frames after the phone, because the computer hears about the turn from the phone's report.
