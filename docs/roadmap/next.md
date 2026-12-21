# Next release

The next release follows 5.4.0. Ticked here means merged and not released yet. Everything ticked is in the nightly builds.

- [ ] [Stills as raw YUV](#stills-as-raw-yuv)
- [ ] [Doing the picture work on the GPU](#doing-the-picture-work-on-the-gpu)

## Stills as raw YUV

The camera probe is out in the phone's developer settings. It writes a report of what the phone's camera supports (long exposures, burst rates, full-size YUV). The report decides whether a burst of stills could go as raw YUV rather than JPEG, with no compression and nothing to decode. That is a protocol change and gets its own design first. Nothing is built yet.

## Doing the picture work on the GPU

The heavy steps already run on the graphics card (Background's blur and Picture mode, Chroma key, Desk mode's cleanups, Spout conversion, Cinema's tints in the preview, the view's crop) and on Linux VA-API pictures reach them without a copy through memory. So do the Fun pack's Game Boy, CRT, VHS and ASCII looks, which also run on the processor while a game keeps the card busy. What's left is the steps still written for the CPU that change the picture partway through, mainly the rest of the Fun pack (the 1998 webcam, which squashes the picture through JPEG, and the effects that keep earlier frames or a mask: clones, the cloak, light painting, slit-scan, the stick figure and datamosh) and the combined picture. Each one brings the frame down and makes the next shader send it up again. That extra copy down and up costs 4 to 7 ms per 4K frame on a desktop and 28 to 50 ms on a 4-core laptop with an NVIDIA card. Privacy blur, Name tag and the wait screen come after the colour stage. The frame has to come down for the virtual camera there anyway. They add no copy and stay as they are. On Windows a decoded picture comes down to memory first unless the steps run on DX12 (see [Windows decoding](future.md#windows-decoding-without-a-copy-through-memory)).

The card isn't always the faster place though. 5.0.2 and 5.0.3 moved mirroring, flipping, zoom and stretch back to the CPU, since they're cheap there and a card busy with a game or OBS held up every frame. A step is only worth moving to the card when it's heavy enough to make up for that.

The view's crop (a zoom or Auto framing) now runs either way, since at 4K it cost the CPU about 40% of a core. Flips, turns, the stretch and Lens correction stay on the CPU. Right now the balancer picks the card or the CPU for every such step in a frame at once (colour grading is the other one). With the card picked, a lone crop or grade sends the frame up only for itself, which was still cheaper than the CPU for the crop at 1080p and 4K.

Measure first with the transfer counter (`crates/media/src/transfers.rs`). Run a heavy stack on a weak laptop and see where the time goes before moving anything. Laptops whose GPU shares memory with the CPU copy almost for free and they're also the ones whose CPU struggles first. Medium. Sharing one working frame and doing effects on the YUV planes were measured and dropped, see [dropped.md](dropped.md).
