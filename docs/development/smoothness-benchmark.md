<!-- covers: automation/smoothness rust/crates/link/examples/smoothness_probe.rs android/app/src/test/kotlin/com/telescope/BenchPhone.kt; checked: 229ff1b71 -->
# Smoothness benchmark

`automation/smoothness/` measures how smooth and how late a phone's video comes out of the desktop over bad Wi-Fi, without a phone. A change to the link or the reader (`rust/crates/link`, `rust/crates/media/src/reader.rs`) can be judged by numbers instead of by eye.

## Running it

Linux only. It needs Python 3.12 or newer with the modules av, numpy and cryptography, plus `openssl`, the `ip` tool and unprivileged user namespaces. Most distributions allow those. Ubuntu 24.04 and later restrict them through AppArmor, which `sysctl kernel.apparmor_restrict_unprivileged_userns=0` lifts. Nothing runs as root and no window opens.

```sh
python3 automation/smoothness/bench.py run --ref origin/master --out master.json
python3 automation/smoothness/bench.py run --ref my-branch --out mine.json
python3 automation/smoothness/bench.py compare master.json mine.json
```

`run` builds the probe from the ref in a temporary worktree (`--wrap "CMD --"` puts the build through a build queue) and caches it by commit under `~/.cache/telescope-scratch/smoothness`, or takes a built one with `--probe`. It then streams every profile over TCP and UDP, 3 times each for 45 s (`--profiles`, `--transports`, `--repeats`, `--seconds`, `--jobs`). The transport `udp-paced` also spreads the phone's datagrams out the way Dynamic does, and `udp-roomy` the way it does before the link has shown its limit. It writes the result as JSON, with a table next to it as `.txt` and each run's logs in a folder of the same name. A full run takes about 15 minutes. `compare` pairs the two results' runs by seed and tells for each number whether the second is clearly better, clearly worse or no different. The verdict line sums it up for smoothness and for delay.

The stand-in phone has no Dynamic bitrate. To run the app's own sending code in its place, build its classes with `./gradlew compileDebugUnitTestKotlin` in `android/` and pass them to `linkemu.py --phone-classes` as a Java classpath, with kotlin-stdlib and kotlinx-serialization on it. `phone.py` then encodes the picture and `BenchPhone.kt` sends it with the real `UdpVideo` and `DynamicBitrate`.

## What it measures

A stand-in phone (`sender.py`) encodes a moving picture with x264 at 1280x720, 30 fps and 3 Mbps (`--bitrate`), with a keyframe as often as the phone app of that ref sends them (`--key-s` to choose). It draws the frame number into the top rows as a barcode. It frames each picture like the phone does, with the capture time SEI and a closing delimiter. It follows the phone's rules for a viewer that falls behind over TCP and over UDP. Those cover resends, keyframes on request and how long frames are kept, read from the ref's `UdpVideo.kt`. It has no Dynamic bitrate. The probe (`rust/crates/link/examples/smoothness_probe.rs`) opens the video like a stream does, through the link's feed, the media reader and a software decoder. It notes when each picture came out and which frame it was. Both run in network namespaces of their own, joined through `linkemu.py`, which passes each packet on late, lost or held back as the profile sets. Every impairment is seeded and goes by the time since the first frame, so both builds meet the same bad luck even when one sends more packets than the other.

After 5 s of warm-up it works out these numbers:

- frames shown out of those sent, plus any repeated or out of order
- the time between pictures (median, p95, p99), hitches (a gap of 50 ms or more) and freezes (100 ms or more), the longest one and the time frozen per minute
- the delay from capture to the picture coming out (median, p95, p99, max), how far it swings (p95 less p5) and how much it changes from frame to frame
- hitches in the 2 s after a freeze, the way the picture limps back

With the app's own sending code there are three more:

- how close each picture is to the one that was drawn (PSNR), the share of blocky ones (under 30 dB) and of damaged ones (decoded on top of a missing frame)
- the time from the end of an outage or a move to the first new picture
- the time until the picture is as sharp as before

## Profiles

Every number is an approximation. Published measurements of phones are rare. Most numbers are estimates anchored on the sources below. `profiles.py` has the exact values.

| Profile | What it stands for | Based on |
|---|---|---|
| `good-5ghz` | 2 ms, 0.1% lost | [measurement study of home Wi-Fi](https://pmc.ncbi.nlm.nih.gov/articles/PMC9696961/) |
| `crowded-24ghz` | 4 ms plus 8 ms jitter, losses in short bursts, 12 Mbps, spikes of 40 to 150 ms every few seconds | the same study plus [Gilbert-Elliott loss on Wi-Fi](https://www.gta.ufrj.br/ftp/gta/TechReports/CaRe07.pdf) |
| `bursty-drops` | gaps of 100 to 400 ms every 0.3 to 2 s, then everything at once, with runs of lost packets | what #1026 was tested against |
| `wifi-powersave` | DTIM 3 (307 ms): what the desktop sends waits for a beacon once the phone is quiet. The phone's sending stops for 100 to 300 ms every few seconds | [Android low-latency Wi-Fi](https://source.android.com/docs/core/connect/wifi-low-latency) |
| `scan-roam` | 3 to 8 trips off the channel of 40 to 120 ms every 8 to 20 s plus a 300 ms roam about every half minute | [Android's Wi-Fi scans](https://developer.android.com/topic/performance/vitals/bg-wifi), [handover gaps](https://arxiv.org/pdf/2004.08110) |
| `bt-coex` | Bluetooth audio takes 4 ms of every 15, the link drops to about 65% and 2% is lost | [Wi-Fi coexistence (Silicon Labs)](https://www.silabs.com/documents/public/user-guides/ug103-17-wi-fi-coexistence-fundamentals.pdf), [a report of the loss](https://e2e.ti.com/support/wireless-connectivity/wi-fi-group/wifi/f/wi-fi-forum/948733/wl1837mod-poor-wifi-bt-coexistence-performance) |
| `thin-link` | 5 Mbps with a 60 ms router queue that drops what doesn't fit, as far from the router or with an old one | estimate |
| `hot-phone` | spells of 20 fps with frames 40 ms (give or take 30) late out of the encoder, extra keyframes | [Android thermal status](https://developer.android.com/games/optimize/adpf/thermal), [hardware encoders overshooting](https://codereview.webrtc.org/2308843002) |
| `busy-phone` | the phone's sending thread stops for 10 to 80 ms every 1 to 4 s | estimate |
| `microwave` | a microwave oven beside a 2.4 GHz link: 80% lost for 10 ms of every 20, on for 6 to 12 s at a time | half of every mains period |
| `microwave-60hz` | the same oven where the mains has 60 Hz: 8.3 ms of every 16.7 | half of every mains period |
| `outages` | a good link on which nothing gets through for 0.2 to 3 s, every 3 to 7 s | estimate |
| `download` | somebody else's download: 30 Mbps drops to 3 for 5 to 10 s behind a router that queues 250 ms | estimate |
| `new-address` | the phone moves to another router: a short outage, then it has another address | estimate |
| `shuffled` | some packets arrive late, after the ones sent behind them | estimate |

## What it can't show

It isn't a phone on real Wi-Fi. The stand-in encodes with x264 rather than the phone's hardware encoder and has no Dynamic bitrate, sound, camera or Android scheduling. The link's loss and timing come from simple models. Real Wi-Fi retries and aggregation are subtler. The probe stops where a picture leaves the reader. The frame steps, the preview and the virtual camera come after it and aren't timed. Use it to compare builds, then check a change that matters on a real phone.
