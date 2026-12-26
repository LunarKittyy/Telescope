"""The named conditions a benchmark runs under. Every number is an approximation of a real link or phone, picked from the sources
docs/development/smoothness-benchmark.md lists, and the same seed gives the same impairments to every build.

A profile has `up` (phone to computer) and `down` (computer to phone) for the link emulator (linkemu.py), `radio` for stalls both ways
share (a scan or a roam takes the phone's radio away in both directions at once) and `phone` for the stand-in phone (sender.py).

Link keys, all optional: delay_ms, jitter_ms (mean of an exponential extra delay, packets stay in order), loss (independent),
burst (Gilbert-Elliott: p_gb, p_bg, loss_bad, all counted in packets, and longest_ms after which it's over either way), rate_mbps with queue_ms (a router queue that drops what doesn't fit), stalls (every
[min s, max s] for [min s, max s], nothing goes through, then it all comes in a clump; `within` limits them to windows of their own),
slots (period_ms, busy_ms: the medium is taken this long every period, as Bluetooth takes 2.4 GHz) and psm (down only: beacon_ms, dtim,
awake_ms: a phone that sent nothing for awake_ms dozes and gets what's sent to it at the next DTIM beacon), rate_drops (every, for, mbps: the
rate falls to that for a while), pulse (period_ms, busy_ms, loss: during the profile's `pulses` this share is lost in the busy part of every
period) and reorder (share, late_ms: this share of the packets is overtaken by the ones behind it).

`outages` (every, for) are times when what's sent either way is lost, and `moves` are outages the phone comes out of with another address.
"""

GOOD_LINK = {"delay_ms": 2, "jitter_ms": 1, "loss": 0.001, "rate_mbps": 150, "queue_ms": 50}

PROFILES = {
    # A clean 5 GHz link in the same room: a couple of ms, almost no loss
    "good-5ghz": {"up": GOOD_LINK, "down": GOOD_LINK},
    # A busy 2.4 GHz channel: more delay and jitter, loss in short bursts, a slower link and spikes of 40 to 150 ms every few seconds
    "crowded-24ghz": {
        "up": {"delay_ms": 4, "jitter_ms": 8, "burst": {"p_gb": 0.01, "p_bg": 0.3, "loss_bad": 0.5}, "rate_mbps": 12, "queue_ms": 150,
               "stalls": {"every": [1.0, 4.0], "for": [0.04, 0.15]}},
        "down": {"delay_ms": 4, "jitter_ms": 8, "loss": 0.01, "rate_mbps": 12, "queue_ms": 150},
    },
    # Wi-Fi that delivers in bunches with long gaps and loses runs of packets
    "bursty-drops": {
        "up": {"delay_ms": 5, "jitter_ms": 3, "burst": {"p_gb": 0.005, "p_bg": 0.1, "loss_bad": 0.8}, "rate_mbps": 20, "queue_ms": 200,
               "stalls": {"every": [0.3, 2.0], "for": [0.1, 0.4]}},
        "down": {"delay_ms": 5, "jitter_ms": 3, "loss": 0.01, "rate_mbps": 20, "queue_ms": 200},
    },
    # Power save with DTIM 3 (307 ms). Once the phone has sent nothing for 50 ms, what the computer sends waits for a beacon. The
    # phone's own sending also stops now and then for 100 to 300 ms while it dozes
    "wifi-powersave": {
        "up": dict(GOOD_LINK, stalls={"every": [2.0, 6.0], "for": [0.1, 0.3]}),
        "down": dict(GOOD_LINK, psm={"beacon_ms": 102.4, "dtim": 3, "awake_ms": 50}),
    },
    # Background scans: 3 to 8 trips off the channel of 40 to 120 ms within 1 to 2 s, every 8 to 20 s (a weak signal), plus a 300 ms
    # roam about every half minute
    "scan-roam": {
        "up": GOOD_LINK, "down": GOOD_LINK,
        "radio": [{"every": [0.15, 0.3], "for": [0.04, 0.12], "within": {"every": [8.0, 20.0], "for": [1.0, 2.0]}},
                  {"every": [20.0, 40.0], "for": [0.3, 0.3]}],
    },
    # Bluetooth audio on 2.4 GHz: it takes 4 ms of every 15, the link drops to about 65% and a little more is lost
    "bt-coex": {
        "up": {"delay_ms": 3, "jitter_ms": 3, "loss": 0.02, "rate_mbps": 13, "queue_ms": 100, "slots": {"period_ms": 15, "busy_ms": 4}},
        "down": {"delay_ms": 3, "jitter_ms": 3, "loss": 0.02, "rate_mbps": 13, "queue_ms": 100, "slots": {"period_ms": 15, "busy_ms": 4}},
    },
    # A thin link: far from the router or an old one, 5 Mbps with a queue of 60 ms that drops what doesn't fit
    "thin-link": {
        "up": {"delay_ms": 5, "jitter_ms": 2, "loss": 0.002, "rate_mbps": 5, "queue_ms": 60},
        "down": {"delay_ms": 5, "jitter_ms": 2, "loss": 0.002, "rate_mbps": 5, "queue_ms": 60},
    },
    # A hot phone on a good link: spells of 20 fps where frames take 40 ms (give or take 30) longer to encode. Keyframes come now and then
    "hot-phone": {
        "up": GOOD_LINK, "down": GOOD_LINK,
        "phone": {"hot": {"every": [5.0, 15.0], "for": [5.0, 15.0], "fps": 20, "encode_ms": [40, 30]},
                  "key_spikes": {"every": [3.0, 8.0], "for": [0.05, 0.05]}},
    },
    # A busy phone on a good link: the sending thread doesn't run for 10 to 80 ms every 1 to 4 s
    "busy-phone": {
        "up": GOOD_LINK, "down": GOOD_LINK,
        "phone": {"cpu_stalls": {"every": [1.0, 4.0], "for": [0.01, 0.08]}},
    },
    # A microwave oven beside a 2.4 GHz link: it radiates for half of every mains period (50 Hz) and is on for 6 to 12 s at a time
    "microwave": {
        "up": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.005, "rate_mbps": 40, "queue_ms": 100, "pulse": {"period_ms": 20, "busy_ms": 10, "loss": 0.8}},
        "down": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.005, "rate_mbps": 40, "queue_ms": 100, "pulse": {"period_ms": 20, "busy_ms": 10, "loss": 0.8}},
        "pulses": {"every": [3.0, 8.0], "for": [6.0, 12.0]},
    },
    # The same oven where the mains has 60 Hz
    "microwave-60hz": {
        "up": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.005, "rate_mbps": 40, "queue_ms": 100, "pulse": {"period_ms": 16.67, "busy_ms": 8.33, "loss": 0.8}},
        "down": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.005, "rate_mbps": 40, "queue_ms": 100, "pulse": {"period_ms": 16.67, "busy_ms": 8.33, "loss": 0.8}},
        "pulses": {"every": [3.0, 8.0], "for": [6.0, 12.0]},
    },
    # A good link on which nothing gets through for 0.2 to 3 s every few seconds
    "outages": {"up": GOOD_LINK, "down": GOOD_LINK, "outages": {"every": [3.0, 7.0], "for": [0.2, 3.0]}},
    # Somebody else's download: what's left for the phone falls to a tenth for 5 to 10 s, behind a router that queues a quarter second
    "download": {
        "up": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.001, "rate_mbps": 30, "queue_ms": 250, "rate_drops": {"every": [5.0, 10.0], "for": [5.0, 10.0], "mbps": 3}},
        "down": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.001, "rate_mbps": 30, "queue_ms": 250},
    },
    # Walking to another router: nothing for 0.3 to 1 s, then the phone has another address
    "new-address": {"up": GOOD_LINK, "down": GOOD_LINK, "moves": {"every": [6.0, 11.0], "for": [0.3, 1.0]}},
    # One packet in 20 arrives 2 to 25 ms late, behind ones sent after it (two access points, or a repeater)
    "shuffled": {
        "up": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.002, "rate_mbps": 100, "queue_ms": 100, "reorder": {"share": 0.05, "late_ms": [2, 25]}},
        "down": {"delay_ms": 3, "jitter_ms": 2, "loss": 0.002, "rate_mbps": 100, "queue_ms": 100, "reorder": {"share": 0.05, "late_ms": [2, 25]}},
    },
}
