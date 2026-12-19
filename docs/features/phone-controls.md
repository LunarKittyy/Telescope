<!-- covers: android/app/src/main/kotlin/com/telescope/PreviewControlsView.kt android/app/src/main/kotlin/com/telescope/PreviewOptions.kt android/app/src/main/kotlin/com/telescope/PhoneCameraControls.kt android/app/src/main/kotlin/com/telescope/CogPanel.kt android/app/src/main/kotlin/com/telescope/PreviewLook.kt android/app/src/main/kotlin/com/telescope/PreviewOverlayView.kt android/app/src/main/kotlin/com/telescope/PreviewPass.kt rust/crates/effects/src/transforms.rs; checked: 9ed63fe59 -->
# Camera controls on the phone

The person holding the phone can change zoom, focus, exposure and white balance from Preview on the phone itself, while the computer keeps working as before.

## What you see in Preview

While a stream runs, Preview shows a row of controls over the picture: **EV**, **ISO**, **S** (shutter), **WB** and focus, plus a zoom pill with the lens stops. The row sits along the bottom in portrait and along the side the phone's bottom is on in landscape. Without a stream, Preview only shows the cog.

- **Tap a control** to open its ruler beside the row. Drag the dial to change the value and tap elsewhere to close it. Shutter runs slow on the left to fast on the right (up to the lens's maximum), and focus runs ∞ on the left to Near on the right in the phone's own focus numbers (the same scale as the computer)
- **A** on the ruler switches that control between auto and manual. Turning auto off freezes the value auto had, and manual starts from what the picture shows now. On a lens that can't be set by hand the label reads **Hold** and A holds auto's last value instead (and is greyed out when the lens can't lock either). On **Brightness** (EV), the button reads **Reset** when non-zero
- **WB** has a **K** and **Tint** switch beside A. Double tap the Brightness (EV) or Tint dial to reset it to 0
- **Zoom** works by tapping a lens stop or dragging the pill to open an arc marked in millimetres. The arc ticks and pauses briefly as it passes a lens stop. Let go within a few ticks of a stop and it settles exactly on it. Both apps use the same zoom scale (`1x` is the main lens); dragging the phone dial outside a physical lens picked on the computer switches the computer's lens back to Auto. Preview also shows any extra crop set on the computer
- **Flip camera** switches between the back and front cameras while streaming. Hold the button beside the zoom pill for 1 s, or turn off **Hold to flip camera** in the cog panel to flip with one tap
- **Tap to focus** switches focus and metering to that point from Auto or Manual. Focus then reads **Tap** with a square marker on the picture until you press **A** for Auto or drag the dial for Manual. Taps on the black bars are ignored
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
- **Level** shows a line that turns with the horizon and goes green when the phone is level. Held sideways, the line still follows the real horizon and its marks and angle sit along the edges that are your left and right
- **Zebras** put diagonal stripes on anything brighter than 95% of white. On some phones older than Android 13 they only show with the stream set to Heavy and Light shows none
- **Hand** moves the ruler's dial and the A button to suit the thumb you use: right is the default, and in portrait left swaps them. In landscape the side follows how you turn the phone
- **Picture** is **Fit** to show the whole picture or **Fill** to crop it to the screen
- **Orientation** is **Auto** (the controls turn with the phone), **Portrait**, **Landscape left** or **Landscape right**. With a fixed pick, Preview's controls, panel and level face that way however you turn the phone. Only the phone's own screen changes. The computer still gets the phone's real orientation for auto-rotate
- **Close preview** ends Preview

Opened without a stream, to aim and see the lens, the panel shows only **Picture**, **Orientation** and **Close preview**, since the rest need the streaming picture. It closes when a stream opens the camera.

Peaking, zebras, guides, the level and magnify only change what you see on the phone. None of it reaches the computer or the apps using the camera.

## Auto-rotate on the computer

Preview doesn't rotate when you turn the phone and only its icons turn. The computer is told how the phone is held, and the **Transforms** card has an **Auto-rotate** choice per camera:

- **Off** leaves the picture as it is
- **Flip upside down** (the default) turns the picture over when it would otherwise come out upside down
- **Any way** turns the picture upright for every quarter turn. The picture changes shape mid-stream when it does

The picture follows where gravity points, however the phone was held when the stream started. The front camera turns the opposite way to the back ones. A phone lying flat, or one with no sensor reading yet, leaves the last turn in place. A rotation you pick on the card is added on top.

The picture follows a few frames after the phone, because the computer hears about the turn from the phone's report.
