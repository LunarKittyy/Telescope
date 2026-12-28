package com.telescope

/**
 * The Dynamic bitrate: as much as the link carries, without video queueing up on the phone.
 *
 * The signal is how long video waits to go out: the shortest wait over a sample, so a keyframe's burst that clears
 * right away doesn't count, only a queue that stays. That's near zero while the link keeps up and grows as soon as
 * it can't, before the picture on the computer lags. When a queue stays, the bitrate drops to just under what got
 * through and waits for the backlog to drain. Then it climbs back quickly to just under where the link filled up,
 * settles there, and only later looks higher, a little at a time, less often each time it finds the same wall.
 *
 * Every step up is on trial: an encoder takes a moment to change its output and buffers hide the first of it, so
 * the next step waits until this one has shown it fits. A wait that starts growing meanwhile goes straight back to
 * the rate before, and that rate stays out of reach for a while, so a thin link isn't pushed over its edge again and again.
 *
 * A stall (nothing going out for a moment: Wi-Fi roaming, a microwave) isn't a slower link, so it doesn't count;
 * the server skips ahead if one lasts. And it only climbs while the encoder uses its budget: a still scene sends
 * little, which says nothing about the link. Tuned against simulated links in DynamicBitrateSimTest.
 *
 * [update] runs on the encoder's thread, [rebound] on whichever changes the size or rate; [bitrate] reads anywhere.
 */
class DynamicBitrate(startBps: Int, ceilingBps: Int) {

    /** What happened on the link since the last update. */
    data class Sample(
        val nowMs: Long,
        val queueMs: Long,       // the shortest wait to go out since the last sample, for the slowest viewer
        val sentBytes: Long,     // bytes the slowest viewer's socket took since the last sample
        val encodedBytes: Long,  // bytes the encoder produced since the last sample
        val loss: Double = 0.0,  // over UDP, the share of datagrams that didn't arrive (UdpLink); 0 over TCP
        val routerMs: Long = 0,  // over UDP, how much of the queue is on the way (UdpLink), out of the phone's reach
        val lossLately: Double = loss,  // over UDP, the share lost over the last couple of seconds
    )

    companion object {
        const val CONGESTED_MS = 60L     // a queue that stays this long means the link is full
        const val SEVERE_MS = 400L       // this long means it's far over: straight to what gets through
        const val CLEAR_MS = 25L         // under this it keeps up
        const val CUT_GAP_MS = 1_000L    // a cut needs this long to show before the next one
        const val HOLD_MS = 3_000L       // no climbing this soon after a cut or a failed step
        const val STEP_MS = 2_000L       // at most one step up every 2 s, after a second that kept up: the last one has shown by then
        const val CLEAR_FOR_MS = 1_000L
        const val TRIAL_MS = 2_000L      // a step up that makes the wait grow this soon after goes back
        const val RETURN_STEP_MS = 1_000L  // far under the wall, or after a stall, steps back up go every second
        const val QUICK_BACK_MS = 15_000L  // back to the rate before a stall, for this long
        const val WINDOW_MS = 1_000L     // rates are measured over this long
        const val OUTPUT_MS = 4_000.0    // what the encoder makes is evened out over about this long
        const val GAP_MS = 2_000L        // samples further apart than this (no viewer meanwhile) start over
        const val RECENT_MS = 500L       // the link's speed right now is measured over this long
        const val STALL_MS = 1_500L      // a stall this long counts as the worst link there is
        const val BACK_MS = 400L         // clear for this long after a stall's cut: the link is what it was, and so is the bitrate
        const val STALL_GRACE_MS = 1_000L  // after a stall the backlog drains first: no cuts meanwhile
        const val PROBE_MS = 10_000L     // after a cut, stays under where it filled up this long before looking higher,
        const val PROBE_MAX_MS = 30_000L // and longer each time looking higher only found the same wall; a rate that failed stays out of reach as long
        const val PROBE_STEP = 0.05      // looking higher goes up this much a step
        private const val MIN_CHANGE = 0.05  // smaller changes aren't worth reconfiguring the encoder
        // Over UDP a full link loses datagrams instead of queueing them: past what resends cover, loss counts like a queue
        const val LOSS_CLEAR = 0.03      // under this lately it keeps up
        const val LOSS_CONGESTED = 0.08  // a queue of CONGESTED_MS
        const val LOSS_SEVERE = 0.25     // SEVERE_MS
        const val LOSS_TRIAL_AFTER_MS = 1_000L  // loss still there this long after the first cut for it: the next cut is a trial
        const val LOSS_TRIAL_MS = 1_500L        // this long after it shows whether sending less made it lose less
        const val STILL_LOST = 0.6         // still this much of the loss then: a microwave oven or a busy channel, not a full link...
        const val BLAMELESS_MS = 10_000L   // ...so for this long loss alone doesn't count, and the bitrate is what it was
        const val WORSE = 1.5              // but loss growing by this much is something else...
        const val LESS_THROUGH = 0.7       // ...and so is this much less of the video getting through than while on trial
        const val LOSS_FULL = 0.65         // a microwave oven costs about half: more than this and the link is full, which spare data would only make worse
        const val FULL_MS = 30_000L        // for this long after that or a queue, loss means that the link is full
        const val DRAIN_MS = 2_000L      // over UDP a cut also drains a queue in the router in about this long

        /** How long a queue the sample amounts to: its own, or what its loss counts as, whichever is longer. */
        fun pressureMs(s: Sample): Long {
            // A burst over LOSS_CONGESTED counts at once; under it a little noise in one sample shouldn't stop a climb
            val l = if (s.loss >= LOSS_CONGESTED) s.loss else minOf(s.loss, s.lossLately)
            val lossMs = when {
                l < LOSS_CLEAR -> 0.0
                l < LOSS_CONGESTED -> CLEAR_MS + 1 + (l - LOSS_CLEAR) / (LOSS_CONGESTED - LOSS_CLEAR) * (CONGESTED_MS - CLEAR_MS - 2)
                l < LOSS_SEVERE -> CONGESTED_MS + (l - LOSS_CONGESTED) / (LOSS_SEVERE - LOSS_CONGESTED) * (SEVERE_MS - CONGESTED_MS)
                else -> SEVERE_MS.toDouble()
            }
            return maxOf(s.queueMs, lossMs.toLong())
        }
    }

    private var floor = H264Stream.DYNAMIC_MIN_BPS
    private var ceiling = ceilingBps.coerceAtLeast(floor)  // H264Stream.dynamicCeiling

    /** The bitrate the encoder should run at. */
    @Volatile var bitrate: Int = startBps.coerceIn(floor, ceiling)
        private set

    /** What the encoder made of it over the last few seconds, for [DynamicFrameRate]: a still scene needs less than its budget. */
    @Volatile var output: Int = bitrate
        private set

    private var target = bitrate.toDouble()
    private var capacity = 0.0          // what got through when the link last filled up; 0 = not known
    /** Whether the link has filled up at all: UDP then paces near the speed it last went at (UdpVideoClient.paceFor). */
    @Volatile var full = false
        private set
    private var lastCutMs = Long.MIN_VALUE / 2
    private var lastStepMs = Long.MIN_VALUE / 2
    private var clearSinceMs = -1L
    private var stallSinceMs = -1L
    private var lossCutMs = -1L    // the first cut for loss alone, -1 once the loss is gone
    private var beforeLoss = 0.0   // and the target before it
    private var lossTrialMs = -1L      // the cut on trial, -1 = none
    private var trialLoss = 0.0    // the share lost when it was made
    private var lossTriedMs = Long.MIN_VALUE / 2  // when the last trial ended without a change
    private var trialShare = 0.0   // the share of the video that got through during it
    private var blamelessUntilMs = Long.MIN_VALUE / 2
    private var queuedMs = Long.MIN_VALUE / 2  // when there last was a queue
    private var climbs = 0  // steps up in a row since the last cut
    private var trialSinceMs = -1L  // the last step up, still on trial; -1 = none
    private var trialMs = TRIAL_MS
    private var trialWaitMs = 0L    // the wait in the last sample on trial
    private var trialPastWall = false  // the step on trial went past where the link filled up, or nothing was known
    private var beforeTrial = 0.0   // the target before it
    private var failedBps = 0.0     // the last rate a step up to went back from, out of reach for probeMs
    private var failedAtMs = 0L
    private var backMs = Long.MIN_VALUE / 2  // when a step up last went back
    private var beforeStall = 0.0   // the rate a stall cut from, which the link carried: climbing back there is quick
    /** When the link last stalled (nothing going out), for [DynamicFrameRate]. */
    @Volatile var lastStallMs = Long.MIN_VALUE / 2
        private set
    /** When a stall last lasted long enough to cut the bitrate, which then climbs back: not the link's speed. */
    @Volatile var lastStallCutMs = Long.MIN_VALUE / 2
        private set
    private var probeMs = PROBE_MS
    private var probing = false  // looking past the wall
    private val window = ArrayDeque<Sample>()
    private val stalled = ArrayDeque<Boolean>()  // alongside window: nothing went out in that sample

    /** A new size or frame rate: same link, another ceiling. [startBps] is what a new stream would start at. */
    @Synchronized
    fun rebound(ceilingBps: Int, startBps: Int = 0) {
        val newCeiling = ceilingBps.coerceAtLeast(floor)
        if (newCeiling == ceiling) return
        // Only the smaller size held it down, not the link: climbing from there would take most of a minute
        if (newCeiling > ceiling && bitrate >= rounded(ceiling.toDouble())) {
            target = maxOf(target, if (capacity > 0) minOf(startBps.toDouble(), capacity) else startBps.toDouble())
        }
        ceiling = newCeiling
        target = target.coerceIn(floor.toDouble(), ceiling.toDouble())
        bitrate = rounded(target)
    }

    // The share lost over the window, without what was lost before it
    private fun recentLoss(): Double = window.map { it.loss }.average()

    // The share of the video that got through over the window
    private fun through(): Double = rate { it.sentBytes } / rate { it.encodedBytes }.coerceAtLeast(1.0)

    // Whether a cut for loss alone turns out to have changed nothing. A full link loses less when less is sent, and has a queue
    private fun judgeLoss(s: Sample): Boolean {
        if (s.queueMs >= CONGESTED_MS && s.sentBytes > 0 || s.lossLately >= LOSS_FULL) { queuedMs = s.nowMs; blamelessUntilMs = s.nowMs; lossTrialMs = -1; lossCutMs = -1 }
        if (s.lossLately < LOSS_CLEAR && lossTrialMs < 0) lossCutMs = -1
        if (lossTrialMs >= 0 && s.nowMs - lossTrialMs >= LOSS_TRIAL_MS) {
            lossTrialMs = -1
            if (recentLoss() in trialLoss * STILL_LOST..trialLoss * WORSE) {
                blamelessUntilMs = s.nowMs + BLAMELESS_MS
                lossCutMs = -1
                trialShare = through()
                lossTriedMs = s.nowMs
                return true
            }
        }
        if (s.nowMs < blamelessUntilMs) {
            val less = s.nowMs - lossTriedMs >= WINDOW_MS + CUT_GAP_MS && through() < trialShare * LESS_THROUGH  // once the bitrate that's back shows
            if (less || recentLoss() > trialLoss * WORSE) { blamelessUntilMs = s.nowMs; queuedMs = s.nowMs }
            else if (s.lossLately >= LOSS_CLEAR) blamelessUntilMs = s.nowMs + BLAMELESS_MS
        }
        return false
    }

    /** Feed one sample; returns the new bitrate when the encoder should change, else null. */
    @Synchronized
    fun update(sample: Sample): Int? {
        // Everything below goes by the queue; over UDP that's the one its loss amounts to as well
        val useless = judgeLoss(sample)
        // Loss that sending less doesn't cure, or that's on trial for it, neither cuts nor lets it climb
        val aside = lossTrialMs >= 0 || sample.nowMs < blamelessUntilMs
        val s = sample.copy(queueMs = if (aside && pressureMs(sample) > CLEAR_MS) maxOf(sample.queueMs, CLEAR_MS + 1) else pressureMs(sample))
        var prev = window.lastOrNull()
        if (prev != null && s.nowMs <= prev.nowMs) return null
        if (prev != null && s.nowMs - prev.nowMs > GAP_MS) {  // nobody watched for a while: measure afresh
            window.clear(); stalled.clear(); stallSinceMs = -1; clearSinceMs = -1; prev = null
        }
        // Video waiting but nothing going out: a stall (Wi-Fi roaming, a microwave), not a slower link. Cutting
        // wouldn't help, and what got through says nothing about the link. Only a long one counts, as the worst link.
        val stall = prev != null && s.queueMs > CLEAR_MS && s.sentBytes * 8_000.0 / (s.nowMs - prev.nowMs) < target * 0.05
        window.addLast(s)
        stalled.addLast(stall)
        // Reports can be late, so the last two samples stay even when they're further apart than that
        while (window.size > 2 && s.nowMs - window.first().nowMs > WINDOW_MS) { window.removeFirst(); stalled.removeFirst() }
        if (prev == null) return null
        output += ((s.encodedBytes * 8_000.0 / (s.nowMs - prev.nowMs) - output) * minOf(1.0, (s.nowMs - prev.nowMs) / OUTPUT_MS)).toInt()
        if (useless) return set(maxOf(beforeLoss, target), force = true)
        // What the encoder actually spends of its budget (a VBR encoder rarely spends all of it).
        val usage = (rate { it.encodedBytes } / target).coerceIn(0.3, 1.2)

        if (stall) {
            clearSinceMs = -1
            lastStallMs = s.nowMs
            if (stallSinceMs < 0) stallSinceMs = prev.nowMs
            if (s.nowMs - stallSinceMs < STALL_MS || s.nowMs - lastCutMs < CUT_GAP_MS) return null
            lastCutMs = s.nowMs
            // What it sent before kept up: the climb back there afterwards is the quick one
            capacity = maxOf(capacity, target * usage * 0.9)
            if (s.nowMs - lastStallCutMs > QUICK_BACK_MS) beforeStall = 0.0
            beforeStall = maxOf(beforeStall, target)
            lastStallCutMs = s.nowMs
            trialSinceMs = -1
            // The worst link there is, but only down to what a usable link carries: a slower one shows as a queue
            return set(minOf(target, H264Stream.MIN_BPS.toDouble()), force = true)
        }
        stallSinceMs = -1
        // A backlog draining shows the link carries at least that much, e.g. right after a stall that looked slow
        // (the kernel's buffer can make a half second look up to a fifth faster than it was).
        if (capacity > 0) capacity = maxOf(capacity, sentRate(s.nowMs, RECENT_MS) * 0.8)

        if (trialSinceMs >= 0) {
            // The wait growing right after a step up: that step was too far. Straight back, before it grows into lag.
            // Only the wait itself: over UDP a keyframe's lost datagrams are noise the rules below sort out.
            val wait = sample.queueMs
            val growing = wait > CLEAR_MS && (wait >= CONGESTED_MS || (trialWaitMs > CLEAR_MS && wait >= trialWaitMs))
            trialWaitMs = wait
            if (growing) return stepBack(s.nowMs, usage)
            if (s.nowMs - trialSinceMs >= trialMs && wait <= CLEAR_MS) trialSinceMs = -1  // it fits
        }

        if (s.queueMs >= CONGESTED_MS) {
            clearSinceMs = -1
            // One sample is noisy (a stall starting halfway through it, a keyframe): a queue has to stay for two.
            val lasting = prev.queueMs >= CONGESTED_MS && !stalled[stalled.size - 2]
            if (!lasting && s.queueMs < SEVERE_MS) return null
            val sent = sentRate(s.nowMs, RECENT_MS)
            if (sent <= 0 || s.nowMs - lastStallMs < STALL_GRACE_MS) return null  // let a stall's backlog drain first
            if (s.queueMs < prev.queueMs * 0.8) return null  // shrinking: the last cut is working, let it drain
            // Going out faster than the encoder fills it: a backlog from a stall draining, not a full link.
            if (sent > target * usage * 1.1 || s.nowMs - lastCutMs < CUT_GAP_MS) return null
            // What got through is what the link carries right now: aim the encoder's output a little under it, so the
            // backlog drains. Far over, or slower for the whole last second, goes straight there: the link is slower.
            // A short dip may be over already, so that's at most 30% at a time.
            // Over UDP the queue may be in the router, where skipping ahead can't clear it: aim low enough to drain that too.
            val drain = minOf(0.4, sample.routerMs.toDouble() / DRAIN_MS)
            val toSent = sent * (0.9 - drain) / usage
            val slower = s.queueMs >= SEVERE_MS || sentRate(s.nowMs, WINDOW_MS) < target * usage * 0.8
            val next = if (slower) minOf(target * 0.9, toSent) else maxOf(target * 0.7, minOf(target * 0.9, toSent))
            // Where the wall is: what got through on a slower link, or after a dip, about where the output ran into it.
            if (sample.queueMs < CONGESTED_MS && s.nowMs - queuedMs >= FULL_MS) {
                if (lossCutMs < 0) { lossCutMs = s.nowMs; beforeLoss = target }
                else if (s.nowMs - lossCutMs >= LOSS_TRIAL_AFTER_MS) { lossTrialMs = s.nowMs; trialLoss = recentLoss() }
            }
            capacity = if (slower) sent else maxOf(sent, target * usage * 0.9)
            beforeStall = 0.0
            full = true
            lastCutMs = s.nowMs
            climbs = 0
            trialSinceMs = -1
            if (probing) probeMs = minOf(PROBE_MAX_MS, probeMs * 3 / 2)
            probing = false
            return set(next, force = true)
        }
        if (s.queueMs > CLEAR_MS) { clearSinceMs = -1; return null }
        if (clearSinceMs < 0) clearSinceMs = s.nowMs
        val output = target * usage
        val returning = capacity > 0 && output < capacity * 0.85
        // Back up to where it was before a stall goes quicker: that rate kept up
        if (target >= beforeStall * 0.95 || s.nowMs - lastStallCutMs > QUICK_BACK_MS) beforeStall = 0.0
        // Nothing got through and now everything does: that was an outage, so no climbing back a step a second
        if (beforeStall > 0 && s.nowMs - clearSinceMs >= BACK_MS) return beforeStall.let { beforeStall = 0.0; set(maxOf(it, target), force = true) }
        val quick = returning && (beforeStall > 0 || output < capacity * 0.5)
        val stepMs = if (quick) RETURN_STEP_MS else STEP_MS
        val calm = s.nowMs - clearSinceMs >= (if (quick) CLEAR_FOR_MS / 2 else CLEAR_FOR_MS) && s.nowMs - lastCutMs >= HOLD_MS && s.nowMs - backMs >= HOLD_MS &&
            s.nowMs - lastStepMs >= stepMs && trialSinceMs < 0
        // A still scene uses a fraction of the budget, and climbing on that would find the wall only once it moves.
        if (!calm || usage < 0.5) return null
        if (capacity > 0 && output > capacity * 1.1) {  // well past where it filled up: the link got better
            capacity = 0.0
            probeMs = PROBE_MS
            probing = false
            failedBps = 0.0
        }
        // Nothing known: climbs a little faster while it goes well. Well under the wall: quickly up to just under it,
        // and settles there. Then looks higher, a little at a time: past the wall, the link got better and it's forgotten.
        var next = when {
            capacity <= 0 -> target * (1 + minOf(0.15, 0.05 + 0.02 * climbs++))
            returning -> minOf(target * (if (output < capacity * 0.5) 1.25 else 1.08), capacity * 0.9 / usage)
            // Each step is judged before the next, so a few that fit may grow a little
            s.nowMs - maxOf(lastCutMs, backMs) >= probeMs -> { probing = true; target * (1 + minOf(0.15, PROBE_STEP + 0.02 * climbs++)) }
            else -> return null
        }
        // A rate that just failed stays out of reach for a while
        if (failedBps > 0 && s.nowMs - failedAtMs < probeMs) next = minOf(next, failedBps * 0.95)
        if (next <= target) return null
        lastStepMs = s.nowMs
        val was = bitrate
        // Every step counts, however small: they're two seconds apart at most, and each is judged before the next
        return set(next, force = true)?.also {
            trialSinceMs = s.nowMs; trialMs = stepMs; trialWaitMs = 0; beforeTrial = was.toDouble(); trialPastWall = !returning
        }
    }

    // A step up made the wait grow: back to the rate before it, which kept up, and that one stays out of reach a while.
    private fun stepBack(nowMs: Long, usage: Double): Int? {
        trialSinceMs = -1
        beforeStall = 0.0
        // Only a rate past the wall is kept out of reach: one under it that failed met a moment's dip, not the link's edge
        if (trialPastWall) {
            failedBps = target
            failedAtMs = nowMs
        }
        if (probing) probeMs = minOf(PROBE_MAX_MS, probeMs * 3 / 2)
        probing = false
        climbs = 0
        backMs = nowMs
        clearSinceMs = -1
        // The rate before kept up: the wall is about there
        capacity = maxOf(capacity, beforeTrial * usage)
        full = true
        return set(beforeTrial, force = true)
    }

    // What got through over the last spanMs, stalls left out: the link's speed.
    private fun sentRate(nowMs: Long, spanMs: Long): Double {
        var bytes = 0L
        var ms = 0L
        for (i in window.indices.reversed()) {
            if (i == 0 || nowMs - window[i - 1].nowMs > spanMs) break
            if (stalled[i]) continue
            bytes += window[i].sentBytes
            ms += window[i].nowMs - window[i - 1].nowMs
        }
        return if (ms > 0) bytes * 8_000.0 / ms else 0.0
    }

    // Bits per second over the window, from a byte count per sample (the first sample only marks the start).
    private inline fun rate(bytes: (Sample) -> Long): Double {
        if (window.size < 2) return 0.0
        val ms = window.last().nowMs - window.first().nowMs
        if (ms <= 0) return 0.0
        var total = 0L
        for (i in 1 until window.size) total += bytes(window[i])
        return total * 8_000.0 / ms
    }

    private fun set(next: Double, force: Boolean): Int? {
        target = next.coerceIn(floor.toDouble(), ceiling.toDouble())
        val bps = rounded(target)
        val small = kotlin.math.abs(bps - bitrate) < bitrate * MIN_CHANGE && bps != ceiling && bps != floor
        if (bps == bitrate || (!force && small)) return null
        bitrate = bps
        return bps
    }

    private fun rounded(bps: Double): Int = ((bps / 100_000).toLong() * 100_000).toInt().coerceIn(floor, ceiling)
}
