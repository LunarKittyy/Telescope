+++
title = "Framing and background: Telescope"
description = "Auto framing, background blur, privacy blur, chroma key and desk and document mode settings."
weight = 3

[extra]
nav = "Framing and background"
group = "Picture"
hint = "Auto framing, Background, Chroma key, Desk and document mode"
h1 = "Framing and background"
lede = "Framing you and changing or hiding what's behind you. Each one is off until you switch it on in Settings, under **Plugins**. Press **Restart now** afterwards."
describes = "5.4"
meta = "Looking for steps? [Blur or replace your background](@/guides/background.md) and [show paper or a whiteboard](@/guides/desk-and-whiteboard.md)."
next = ["guides/background.md", "guides/desk-and-whiteboard.md", "reference/camera.md"]
covers = ["rust/crates/effects/src/framing*", "rust/crates/effects/src/background*", "rust/crates/effects/src/face_exposure*", "rust/crates/effects/src/privacy_blur*", "rust/crates/effects/src/chroma_key*", "rust/crates/effects/src/desk*", "rust/crates/vision/src"]
checked = "48c6c1683"
+++

## Auto framing {#auto-framing}

Finds you and zooms and pans to follow. It's under **People** and needs the [vision download](#the-vision-download).

{{ <shot src="steps/framing-wide.webp" alt="The wide picture from the camera with a plush moth on a chair" /> }}

{{ <shot src="framing-poster.webp" alt="The same scene zoomed in on the moth by Auto framing" /> }}

Framing{{ <button_icon name="framing" /> }}
: How much of you shows, from your head to your full body. Two people are framed together. With nobody there for two seconds it zooms out.

Speed{{ <button_icon name="gauge" /> }}
: From **Sloth** to **Zippy**. **Easy** is the default.

Room to move{{ <button_icon name="room" /> }}
: How far you can move before it follows, from **Fidget** to **Roam**. **Off** follows every move.

Pick someone
: Click one person in the preview to follow only them. **Follow everyone** undoes it. Losing sight of them for 30 seconds does too.

Show hands
: Off by default. Widens the view so your hands are in it too.

Skeleton button{{ <button_icon name="skeleton" /> }}
: Under the preview. Shows what the framing is reacting to, only on your preview.

While it's on, Zoom and Pan are greyed out. Flip and rotation still work.

{% <fold title="When it loses track of who's who"> %}
If people walk past each other and it can't tell who's who, it drops your pick. With two phones paired for 3D, a click on the combined picture can steer the wrong camera. The pick isn't saved.
{% </fold> %}

## Background {#background}

Blurs the room behind you or puts a picture there. It's under **Look** and needs the [vision download](#the-vision-download).

Blur or Picture
: **Picture** takes a PNG, JPEG, WebP or BMP file.

Edges{{ <button_icon name="edges" /> }}
: How soft the outline is.

Cut-in{{ <button_icon name="cut_in" /> }}
: Pulls the outline in towards you, to trim a rim of room around you.

High quality cutout
: A slower cutout that follows hair and edges much better and is steady where nothing moves. It uses more of the processor, about 40% of one core on a 1080p stream, and needs its own download (about 25 MB on Linux, 20 MB on Windows). Until it's ready the normal one is used. **Remove download** under People deletes it too.

It's for comfort, not privacy. It doesn't stop automatic photos from Phototrap or Stargazer.

{% <upcoming version="5.5.0"> %}
Background works without the vision download. **Cutout** has three choices and replaces the High quality cutout switch:

- **Steady** flickers the least. It can take a bed, pillow or chair right next to you for a part of you.
- **Strict** leaves out more of the furniture but flickers more and sometimes misses a part of you, like a hand.
- **High quality** follows hair best but needs its own download and more of the processor.

Up to the middle, **Edges** follows your own outline closely. Further up it turns into a wide soft one. A chair or sofa next to you that's still sharp gets blurred or replaced after standing still for about five seconds.
{% </upcoming> %}

{% <fold title="What it looks like while it catches up"> %}
The previous outline is used until a new one is ready, which avoids a black picture. Right after you switch it on, everything is blurred or replaced for a moment, you included. Pale clothes, chair backs and other large faint areas next to you are drawn solid, with soft thin edges and loose hair.
{% </fold> %}

## Expose for my face {#expose-for-my-face}

Measures the light on your face, which helps with a bright window behind you. It's under **People** and needs the vision download.

It moves slowly and ignores small head movements. When you leave, the point is left where your face was.

Picking a point or a focus mode overrides it until you press **Follow my face**.

It pauses while focus is on **Manual**. With manual exposure the point only sets focus. A front camera that can't focus on a point only measures light there, and a few lenses can do neither.

## Privacy blur {#privacy-blur}

**Limited**: it can't promise to hide every person, because it can only blur someone once it has found them. It can miss someone who is turned away, small or half out of the frame, and it takes a moment to react. Don't rely on it to protect anything private.

When it sees more than one person it hides everything, with **Blur the whole picture** or **Show the wait screen**. It stops after 4 seconds with one person or nobody.

Blur now
: Blurs by hand until you click it again. It can go on a key and works without the vision download.

With several cameras it watches the one shown in the window, and blurs the others while that one is covered.

{% <upcoming version="5.5.0"> %}
A camera that starts while Privacy blur is on is blurred until people have been looked for in its first pictures. That usually takes less than a second.

With several cameras it counts the people on each one separately. A camera with more than one person in it is blurred even if it isn't the one shown in the window. While the shown one is covered all the others are blurred too.

**Blur now** is still on after you close Telescope and open it again.
{% </upcoming> %}

## Chroma key {#chroma-key}

Swaps a green or blue screen for a colour or a picture. No download, sharper edges than Background and much less work for the computer. It's under **Look**.

A picture in **Background** covers the screen too. Set Background to **Off** or **Blur** to see the one from Chroma key.

Screen{{ <button_icon name="monitor" /> }}
: **Green**, **Blue** or **Picked**, where you click the screen in the preview.

Tolerance{{ <button_icon name="sliders" /> }}
: How many shades of the screen go. Raise it for creases and shadows, lower it if bits of you vanish.

Edges and Spill
: Soften the outline, and take the green or blue glow off your skin.

Behind you{{ <button_icon name="person" /> }}
: A **Colour** or a **Picture**, scaled to cover the frame.

If the graphics card fails while it's on, the picture goes dark rather than showing the room. Presets save it.

## Desk and document mode {#desk-and-document-mode}

Straightens a sheet you mark with four corners. It's **Desk and document mode** under **Camera**.

Mark the sheet{{ <button_icon name="corners" /> }}
: Drag the corners onto the sheet's or drag the middle to move all four. Enter or **Done** saves, Esc or **Cancel** undoes. Marking shows you the camera's real picture. Zooming or flipping afterwards keeps the corners on the sheet, moving the phone or paper doesn't.

Writing{{ <button_icon name="contrast" /> }}
: **Contrast** evens out the light for white paper and dark ink. **Black and white** makes pure black ink on white.

Shape{{ <button_icon name="corners" /> }}
: **Auto** works out the real shape from the corners. **A4**, **Letter** and **Square** force one. **Fill** stretches it over the whole frame.

Width and Height
: Move these sliders if the page still looks squashed, from 50% to 200%. Double-click one to reset it.

The sheet is shown in its real proportions with bars beside it. Clicks, **Tap a point** and scroll zoom still land where you click.

If zoom or Auto framing pushes part of the sheet off screen, the card warns you.

The corners are saved for each phone and presets save them too.

## The vision download {#the-vision-download}

Auto framing, Background, Expose for my face and Privacy blur find people with Google's MediaPipe, and the Fun pack can use it too. The first time you switch one of them on, Telescope shows a prompt to download it (about 47 MB on Linux, 28 MB on Windows). **Remove download** next to **People** in the Plugins tab deletes it.

{% <upcoming version="5.5.0"> %}
Background no longer needs it.
{% </upcoming> %}

It only works on 64-bit Intel and AMD computers for now.

{% <fold title="Saving processor and battery"> %}
Effects that use the download work less while nothing moves. **Power-saving effects** under Video in Settings slows them while you move too. With Auto framing on Head or Chest it can follow your face instead of your body, which costs a fraction as much. A big move still gets a fresh outline at once.
{% </fold> %}
