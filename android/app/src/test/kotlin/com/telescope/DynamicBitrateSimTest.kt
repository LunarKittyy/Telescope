package com.telescope

import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import kotlin.random.Random

/**
 * Dynamic bitrate against simulated links: the real H264ClientQueue and DynamicBitrate, a VBR encoder with a
 * keyframe every second, a kernel send buffer and a link whose speed changes over time. Compared with Auto and a
 * maxed-out slider on the same links.
 */
class DynamicBitrateSimTest {

    private val w = 1920
    private val h = 1080
    private val fps = 30
    private val auto = H264Stream.defaultBitrate(w, h, fps)
    private val top = H264Stream.dynamicCeiling(w, h, fps)

    /** A link: megabits per second at a given ms. */
    private fun interface Link { fun mbps(ms: Long): Double }

    data class Result(
        val name: String,
        val meanMbps: Double,      // what reached the computer
        val p50Ms: Long,           // frame latency, encoded to received
        val p95Ms: Long,
        val maxMs: Long,
        val skips: Int,            // backlog dropped, picture skipped ahead
        val changes: Int,          // bitrate changes sent to the encoder
        val bitrates: List<Int>,   // the bitrate once a second
        val fpsSteps: List<Pair<Long, Int>> = emptyList(),  // (when, to what) Dynamic's frame rate stepped
        val framesLate: Int = 0,   // frames that reached the computer in the last 10 seconds
    ) {
        override fun toString() = "%-34s %6.1f Mbps  p50 %4d ms  p95 %5d ms  max %5d ms  skips %2d  changes %3d".format(
            name, meanMbps, p50Ms, p95Ms, maxMs, skips, changes)
    }

    /**
     * mode: a fixed bitrate, or H264Stream.DYNAMIC. usage: how much of its budget the encoder spends (motion).
     */
    private fun simulate(name: String, mode: Int, link: Link, seconds: Int, usage: (Long) -> Double = { 0.9 },
                         seed: Int = 1, auto: Int = this.auto, ceiling: Int = top,
                         w: Int = this.w, h: Int = this.h, fps: Int = this.fps, stepFps: Boolean = false): Result {
        var fps = fps
        val rates = if (stepFps) DynamicFrameRate(fps) else null
        val fpsSteps = ArrayList<Pair<Long, Int>>()
        var framesLate = 0
        var rateFromMs = 0L  // the frame rate last changed here, at this frame
        var rateFromFrame = 0
        val rnd = Random(seed)
        var now = 0L
        val dynamic = mode == H264Stream.DYNAMIC
        val controller = if (dynamic) DynamicBitrate(auto, ceiling) else null
        var bitrate = controller?.bitrate ?: if (mode == 0) auto else mode
        val queue = H264ClientQueue(clock = { now })
        if (dynamic) queue.maxWaitMs = MjpegServer.DYNAMIC_MAX_WAIT_MS
        var kernelCap = if (dynamic) MjpegServer.dynamicSendBuffer(bitrate.toDouble()) * 2 else 1 shl 20
        var encodedBps = 0.0

        // The kernel buffer: (bytes left, frame id, is the frame's last byte) in order.
        val kernel = ArrayDeque<LongArray>()
        var kernelBytes = 0L
        var writing: ByteArray? = null      // a write blocked on a full buffer
        var writingFrame = -1
        var writingDone = 0                 // bytes of it already in the buffer
        val frameAt = HashMap<Int, Long>()  // frame id -> when it was encoded
        val latencies = ArrayList<Long>()
        var received = 0L
        var skips = 0
        var changes = 0
        val perSecond = ArrayList<Int>()
        var encoded = 0L
        var frame = 0
        var wantKey = true
        var linkCredit = 0.0
        val step = 1L

        // Frame ids ride along in the packet: 4 bytes up front.
        fun packet(id: Int, size: Int) = ByteArray(maxOf(size, 8)).also {
            it[0] = (id shr 24).toByte(); it[1] = (id shr 16).toByte(); it[2] = (id shr 8).toByte(); it[3] = id.toByte()
        }
        fun idOf(p: ByteArray) = ((p[0].toInt() and 0xff) shl 24) or ((p[1].toInt() and 0xff) shl 16) or
            ((p[2].toInt() and 0xff) shl 8) or (p[3].toInt() and 0xff)

        while (now < seconds * 1000L) {
            // Encoder: a frame every 1/fps. P-frames around the budget, keyframes 5x a P-frame once a second.
            if ((now - rateFromMs) * fps >= (frame - rateFromFrame) * 1000L) {
                val key = wantKey || frame % fps == 0
                wantKey = false
                val perFrame = bitrate / 8.0 / fps * usage(now)
                val size = (perFrame * (if (key) 5.0 else 25.0 / 29.0) * (0.8 + 0.4 * rnd.nextDouble())).toInt()
                frameAt[frame] = now
                encoded += size
                if (queue.offer(packet(frame, size), key)) { wantKey = true; skips++ }
                frame++
            }
            // Sender: take the next packet and push it into the kernel buffer as room allows.
            if (writing == null) {
                writing = queue.poll(0)?.also { writingFrame = idOf(it); writingDone = 0 }
            }
            writing?.let { p ->
                val room = (kernelCap - kernelBytes).toInt()
                // Like the server: 16 KB pieces, each reported once it's in.
                val n = minOf(room, p.size - writingDone, MjpegServer.WRITE_CHUNK)
                if (n > 0 && (n == MjpegServer.WRITE_CHUNK || n == p.size - writingDone)) {
                    writingDone += n
                    kernelBytes += n
                    kernel.addLast(longArrayOf(n.toLong(), writingFrame.toLong(), if (writingDone == p.size) 1 else 0))
                    queue.written(n, done = writingDone == p.size)
                }
                if (writingDone == p.size) writing = null
            }
            // Link: drain the kernel buffer at the link's speed.
            linkCredit += link.mbps(now) * 1_000_000 / 8 / 1000 * step
            while (kernel.isNotEmpty() && linkCredit >= 1) {
                val head = kernel.first()
                val n = minOf(head[0], linkCredit.toLong())
                head[0] -= n; linkCredit -= n; kernelBytes -= n; received += n
                if (head[0] == 0L) {
                    kernel.removeFirst()
                    if (head[2] == 1L) frameAt.remove(head[1].toInt())?.let {
                        latencies.add(now - it)
                        if (now >= seconds * 1000L - 10_000) framesLate++
                    }
                }
            }
            if (kernel.isEmpty()) linkCredit = minOf(linkCredit, 1.0)  // an idle link doesn't bank capacity
            // Server: sample the link every 250 ms.
            if (now > 0 && now % MjpegServer.LINK_SAMPLE_MS == 0L) {
                val sample = DynamicBitrate.Sample(now, queue.takeQueueMs(), queue.takeSentBytes(), encoded)
                // Like the server: the socket buffer follows the encoder's rate (the kernel doubles it).
                encodedBps = 0.8 * encodedBps + 0.2 * encoded * 8_000.0 / MjpegServer.LINK_SAMPLE_MS
                if (dynamic) kernelCap = MjpegServer.dynamicSendBuffer(encodedBps) * 2
                encoded = 0
                controller?.update(sample)?.let { bitrate = it; changes++ }
                if (controller != null && rates != null) {
                    rates.update(now, bitrate, w, h, controller.lastStallCutMs)?.let {
                        fps = it
                        rateFromMs = now
                        rateFromFrame = frame
                        fpsSteps.add(now to it)
                        controller.rebound(H264Stream.dynamicCeiling(w, h, it))
                        bitrate = controller.bitrate
                    }
                }
            }
            if (now % 1000 == 0L) perSecond.add(bitrate)
            now += step
        }
        latencies.sort()
        fun pct(p: Double) = if (latencies.isEmpty()) 0L else latencies[((latencies.size - 1) * p).toInt()]
        return Result(name, received * 8.0 / seconds / 1_000_000, pct(0.5), pct(0.95), latencies.lastOrNull() ?: 0,
            skips, changes, perSecond, fpsSteps, framesLate)
    }

    private fun compare(title: String, link: Link, seconds: Int, usage: (Long) -> Double = { 0.9 }, seed: Int = 1,
                        auto: Int = this.auto, ceiling: Int = top): List<Result> {
        val results = listOf(
            simulate("Dynamic", H264Stream.DYNAMIC, link, seconds, usage, seed, auto, ceiling),
            simulate("Auto (%.1f Mbps)".format(auto / 1e6), 0, link, seconds, usage, seed, auto),
            simulate("Maxed slider (100 Mbps)", H264Stream.MAX_BPS, link, seconds, usage, seed, auto),
        )
        println("\n$title")
        results.forEach { println("  $it") }
        println("  Dynamic's bitrate each second (Mbps): " +
            results[0].bitrates.joinToString(" ") { "%.1f".format(it / 1e6) })
        return results
    }

    // Changes in direction of the bitrate after the first `settle` seconds: a sawtooth shows up as many.
    private fun swings(r: Result, settle: Int): Int {
        val b = r.bitrates.drop(settle)
        var swings = 0
        var dir = 0
        for (i in 1 until b.size) {
            val d = Integer.signum(b[i] - b[i - 1])
            if (d != 0 && d != dir) { if (dir != 0) swings++; dir = d }
        }
        return swings
    }

    @Test
    fun `strong links climb to each resolution's ceiling without lag`() {
        val (wifi, wifiAuto, _) = compare("Strong Wi-Fi, 60 Mbps", { 60.0 }, 60)
        assertTrue(wifi.bitrates.last() == top, "1080p Wi-Fi reaches ceiling")
        assertTrue(wifi.meanMbps > wifiAuto.meanMbps * 1.8, "1080p Wi-Fi sends much more than Auto")
        assertTrue(wifi.p95Ms < 150, "1080p Wi-Fi stays quick: ${wifi.p95Ms}")
        assertTrue(wifi.skips == 0, "1080p Wi-Fi has zero skips")

        val (usb, _, _) = compare("USB, 300 Mbps", { 300.0 }, 40)
        assertTrue(usb.bitrates.last() == top, "USB reaches ceiling")
        assertTrue(usb.p95Ms < 50, "USB p95: ${usb.p95Ms}")

        val top720 = H264Stream.dynamicCeiling(1280, 720, 30)
        val (hd, _, _) = compare("720p30 on strong Wi-Fi", { 60.0 }, 40,
            auto = H264Stream.defaultBitrate(1280, 720, 30), ceiling = top720)
        assertTrue(hd.bitrates.last() == top720, "720p ceiling: ${hd.bitrates.last()}")
        assertTrue(hd.p95Ms < 50, "720p p95: ${hd.p95Ms}")

        val auto4k = H264Stream.defaultBitrate(3840, 2160, 30)
        val top4k = H264Stream.dynamicCeiling(3840, 2160, 30)
        assertTrue(top4k in 75_000_000..85_000_000, "4K ceiling: $top4k")
        val (uhd, uhdAuto, _) = compare("4K30 on very strong Wi-Fi, 200 Mbps", { 200.0 }, 40, auto = auto4k, ceiling = top4k)
        assertTrue(uhd.bitrates.last() == top4k, "4K reaches ceiling: ${uhd.bitrates.last()}")
        assertTrue(uhd.meanMbps > uhdAuto.meanMbps * 1.8 && uhd.p95Ms < 100, "4K: ${uhd.meanMbps} ${uhd.p95Ms}")
    }

    @Test
    fun `constrained and noisy steady links settle under capacity without lag or sawtooth`() {
        val (weak, weakAuto, weakMax) = compare("Weak Wi-Fi, 5 Mbps", { 5.0 }, 90)
        assertTrue(weak.p95Ms < 400, "weak Wi-Fi no lag: ${weak.p95Ms}")
        assertTrue(weak.bitrates.take(5).all { it >= 3_800_000 }, "weak Wi-Fi no initial overshoot: ${weak.bitrates.take(5)}")
        assertTrue(weakAuto.p95Ms > 1_000 && weakMax.p95Ms > 1_000, "weak Wi-Fi fixed modes lag")
        assertTrue(weak.meanMbps > 3.5, "weak Wi-Fi uses link: ${weak.meanMbps}")
        assertTrue(weak.bitrates.drop(20).all { it in 4_000_000..7_000_000 }, "weak Wi-Fi settles: ${weak.bitrates.drop(20)}")
        assertTrue(swings(weak, 20) <= 12, "weak Wi-Fi swings: ${swings(weak, 20)}")

        val rnd = Random(3)
        val noise = DoubleArray(1200) { 12.0 * (0.7 + 0.6 * rnd.nextDouble()) }
        val (noisy, noisyAuto, _) = compare("Noisy Wi-Fi: 12 Mbps +-30% every 100 ms", { ms -> noise[(ms / 100).toInt() % noise.size] }, 100)
        assertTrue(noisy.p95Ms < 300, "noisy Wi-Fi p95 ${noisy.p95Ms}")
        assertTrue(noisy.meanMbps > noisyAuto.meanMbps, "noisy Wi-Fi beats Auto: ${noisy.meanMbps}")
        assertTrue(swings(noisy, 20) <= 10, "noisy Wi-Fi swings: ${swings(noisy, 20)}")
        assertTrue(noisy.bitrates.drop(20).all { it in 7_000_000..16_000_000 }, "noisy Wi-Fi stays near link: ${noisy.bitrates.drop(20)}")

        val auto4k = H264Stream.defaultBitrate(3840, 2160, 30)
        val (uhd, _, uhdMax) = compare("4K30 on 50 Mbps Wi-Fi", { 50.0 }, 90, auto = auto4k,
            ceiling = H264Stream.dynamicCeiling(3840, 2160, 30))
        assertTrue(uhd.p95Ms < 300 && uhdMax.p95Ms > 1_000, "4K 50 Mbps: ${uhd.p95Ms} ${uhdMax.p95Ms}")
        assertTrue(uhd.bitrates.drop(30).all { it in 35_000_000..62_000_000 }, "4K 50 Mbps settles: ${uhd.bitrates.drop(30)}")
    }

    @Test
    fun `link drops and gradual fades follow capacity down and climb back`() {
        val stepLink = Link { ms -> if (ms in 30_000 until 60_000) 4.0 else 25.0 }
        val (dropped, _, _) = compare("Wi-Fi drops from 25 to 4 Mbps at 30 s, back at 60 s", stepLink, 100)
        assertTrue(dropped.bitrates[33] <= 4_000_000, "step drop down within 3 s: ${dropped.bitrates[33]}")
        assertTrue(dropped.bitrates[99] >= 15_000_000, "step drop back up: ${dropped.bitrates[99]}")
        assertTrue(dropped.p95Ms < 400, "step drop p95 ${dropped.p95Ms}")

        val walkLink = Link { ms -> val t = (ms / 1000.0).coerceAtMost(120.0); if (t < 60) 30 - 27 * t / 60 else 3 + 27 * (t - 60) / 60 }
        val (walk, walkAuto, walkMax) = compare("Walking away: 30 Mbps down to 3 over 60 s, back over 60 s", walkLink, 130)
        assertTrue(walk.p95Ms < 400 && walk.p95Ms < walkAuto.p95Ms && walk.p95Ms < walkMax.p95Ms, "walk p95 ${walk.p95Ms}")
        assertTrue(walk.bitrates[60] <= 4_000_000, "walk down with link: ${walk.bitrates[60]}")
        assertTrue(walk.bitrates[125] >= 15_000_000, "walk back up: ${walk.bitrates[125]}")
    }

    @Test
    fun `flaky wifi with stalls stays responsive`() {
        for (seed in listOf(7, 21, 99)) flaky(seed)
    }

    private fun flaky(seed: Int) {
        val rnd = Random(seed)
        val speeds = DoubleArray(240) { 4.0 + rnd.nextDouble() * 16.0 }  // a new speed every 500 ms, 4-20 Mbps
        val stalls = (1 until 12).map { it * 10_000L + rnd.nextLong(3_000) to 300L + rnd.nextLong(600) }
        val link = Link { ms ->
            if (stalls.any { (at, len) -> ms in at until at + len }) 0.0 else speeds[(ms / 500).toInt() % speeds.size]
        }
        val (dyn, autoR, maxed) = compare("Flaky Wi-Fi (seed $seed): 4-20 Mbps every 500 ms, 0.3-0.9 s stalls every 10 s",
            link, 120, seed = seed)
        // Faster swings than anything can follow: the best is Auto's safe level, and far better than maxing out.
        assertTrue(dyn.p95Ms < autoR.p95Ms * 1.25 && dyn.p95Ms < maxed.p95Ms / 3, "p95 ${dyn.p95Ms}")
        assertTrue(dyn.meanMbps > autoR.meanMbps * 0.8, "sends about what Auto does: ${dyn.meanMbps}")
        assertTrue(dyn.skips <= 2, "skips ahead only after the longest stalls: ${dyn.skips}")
    }

    @Test
    fun `still scenes hold flat on unused budget and settle quickly once motion starts`() {
        val (still, _, _) = compare("Strong Wi-Fi, still scene (20% of the budget)", { 60.0 }, 40, usage = { 0.2 })
        assertTrue(still.bitrates.all { it == still.bitrates.first() }, "still scene stays at Auto's rate")

        val (moving, _, _) = compare("10 Mbps Wi-Fi, still for 20 s then moving", { 10.0 }, 60,
            usage = { ms -> if (ms < 20_000) 0.2 else 0.9 })
        assertTrue(moving.p95Ms < 300, "still-to-moving p95 ${moving.p95Ms}")
        assertTrue(moving.bitrates.drop(30).all { it in 8_000_000..13_500_000 }, "still-to-moving settles: ${moving.bitrates.drop(30)}")
        assertTrue(swings(moving, 30) <= 6, "still-to-moving swings: ${swings(moving, 30)}")
    }

    @Test
    fun `dynamic frame rate steps down on very thin links and recovers on flaky or fading links`() {
        val (w720, h720) = 1280 to 720
        val thin = simulate("Dynamic at 0.7 Mbps", H264Stream.DYNAMIC, { 0.7 }, 90, w = w720, h = h720, stepFps = true,
            auto = H264Stream.defaultBitrate(w720, h720, 30), ceiling = H264Stream.dynamicCeiling(w720, h720, 30))
        assertTrue(thin.fpsSteps.isNotEmpty() && thin.fpsSteps.first().first < 10_000, "thin link first step: ${thin.fpsSteps}")
        val thinFps = thin.fpsSteps.last().second
        assertTrue(thin.framesLate >= thinFps * 10 * 0.8, "thin link delivered ${thin.framesLate} frames at $thinFps fps")
        assertTrue(thin.p95Ms < 1_000, "thin link p95 ${thin.p95Ms} ms")

        for (seed in listOf(7, 21, 99)) {
            val rnd = Random(seed)
            val speeds = DoubleArray(240) { 4.0 + rnd.nextDouble() * 16.0 }
            val stalls = (1 until 12).map { it * 10_000L + rnd.nextLong(3_000) to 300L + rnd.nextLong(600) }
            val link = Link { ms ->
                if (stalls.any { (at, len) -> ms in at until at + len }) 0.0 else speeds[(ms / 500).toInt() % speeds.size]
            }
            val r = simulate("Flaky Wi-Fi with frame rate steps", H264Stream.DYNAMIC, link, 120, seed = seed, stepFps = true)
            val ok = r.fpsSteps.all { it.second >= 24 } && (r.fpsSteps.isEmpty() || r.fpsSteps.last().second == 30)
            assertTrue(ok && r.fpsSteps.size <= 2, "flaky seed $seed stepped: ${r.fpsSteps}")
        }

        val walk = Link { ms -> val t = (ms / 1000.0).coerceAtMost(120.0); if (t < 60) 30 - 28.5 * t / 60 else 1.5 + 28.5 * (t - 60) / 60 }
        val r = simulate("Walking away with frame rate steps", H264Stream.DYNAMIC, walk, 130, stepFps = true)
        assertTrue(r.fpsSteps.isNotEmpty() && r.fpsSteps.last().second == 30, "walk back to 30: ${r.fpsSteps}")
    }
}
