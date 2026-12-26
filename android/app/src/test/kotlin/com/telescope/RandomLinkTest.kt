package com.telescope

import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import kotlin.random.Random

// Links nobody would think of writing down: gaps, bursts, silence, clocks that jump, another size or rate in the middle.
// None may throw, or bring out a bitrate, pace or loss that can't be
class RandomLinkTest {
    private val links = 300

    private fun Random.some(vararg values: Long) = values[nextInt(values.size)]

    // How long until the next sample: mostly the usual 250 ms, sometimes late, sometimes a clock that jumped
    private fun Random.gap(): Long = when (nextInt(20)) {
        0 -> 0
        1 -> -nextLong(1, 5_000)
        2 -> some(999, 1_000, 1_001, 1_999, 2_000, 2_001)
        3, 4 -> nextLong(500, 4_000)
        5 -> nextLong(4_000, 100_000_000)
        else -> nextLong(250, 285)
    }

    private fun check(d: DynamicBitrate, ceiling: Int, hint: String) =
        assertTrue(d.bitrate in H264Stream.DYNAMIC_MIN_BPS..maxOf(ceiling, H264Stream.DYNAMIC_MIN_BPS), "${d.bitrate} of $ceiling, $hint")

    @Test
    fun `any samples whatsoever leave a bitrate within its bounds`() {
        for (seed in 1..links) {
            val r = Random(seed)
            var ceiling = r.nextInt(100_000, 100_000_000)
            val d = DynamicBitrate(r.nextInt(0, 100_000_000), ceiling)
            val f = DynamicFrameRate(r.nextInt(1, 121)) { r.nextBoolean() }
            var now = r.nextLong(0, 1L shl 40)
            repeat(400) { i ->
                now += r.gap()
                if (r.nextInt(50) == 0) { ceiling = r.nextInt(0, 100_000_000); d.rebound(ceiling) }
                val lossy = r.nextInt(3) == 0
                val loss = if (lossy) r.nextDouble() else 0.0
                d.update(DynamicBitrate.Sample(now, r.some(0, 5, 40, 100, 300, 5_000, r.nextLong(0, 10_000)), r.some(0, 1, d.bitrate / 32L, r.nextLong(0, 1L shl 32)),
                    r.some(0, 1, d.bitrate / 32L, r.nextLong(0, 1L shl 30)), loss, r.some(0, 20, 500, 100_000), if (r.nextBoolean()) loss else r.nextDouble()))
                check(d, ceiling, "seed $seed, sample $i")
                f.update(now, d.bitrate, 1920, 1080, d.lastStallCutMs)
                assertTrue(f.fps in f.rungs, "seed $seed, sample $i")
            }
        }
    }

    @Test
    fun `any reports whatsoever make samples that can be`() {
        for (seed in 1..links) {
            val r = Random(seed)
            val link = UdpLink()
            val ceiling = 8_000_000
            val d = DynamicBitrate(ceiling, ceiling)
            // Its counters start close to where they wrap, and its clock anywhere
            var highest = r.some(0, 0xFFFFFF00L); var received = highest; var bytes = r.some(0, 0xFFFFF000L)
            val clock = r.nextLong(0, 1L shl 33)
            var now = r.nextLong(1_000_000, 1L shl 40); val start = now
            var frame = 0; var gaveUp = 0
            val late = ArrayList<UdpReport>()
            repeat(1_500) { i ->
                now += if (r.nextInt(100) == 0) r.nextLong(0, 5_000) else r.nextLong(20, 45)
                val quiet = r.nextInt(4) == 0
                if (!quiet) { link.sent(frame++, now - r.nextLong(0, 400), now, now - r.nextLong(0, 50)) }
                if (r.nextInt(40) == 0) link.stale(r.nextLong(0, 2_000))
                if (r.nextInt(6) == 0) {
                    val count = r.nextInt(1, 60)
                    link.repaired(frame - r.nextInt(0, 130), (0 until count).filter { r.nextInt(4) == 0 }, count, now)
                }
                if (i % 3 == 0) {
                    if (!quiet) { val n = r.nextLong(0, 200); highest += n; val got = r.nextLong(0, n + 1); received += got; bytes += got * 1_200 }
                    if (r.nextInt(30) == 0) gaveUp += r.nextInt(1, 4)
                    val report = UdpReport(received and 0xFFFFFFFFL, highest and 0xFFFFFFFFL, bytes and 0xFFFFFFFFL, (clock + now - start) and 0xFFFFFFFFL,
                        frame - r.nextInt(0, 130), r.some(0, 5, 65_535).toInt(), gaveUp and 0xFFFF)
                    when (r.nextInt(6)) {
                        0 -> {}                  // lost
                        1 -> late.add(report)    // comes behind newer ones
                        2 -> { link.report(report, now); link.report(report, now) }
                        else -> { link.report(report, now); if (r.nextBoolean()) { late.forEach { link.report(it, now) }; late.clear() } }
                    }
                }
                if (i % 8 != 0) return@repeat
                val peak = link.peakBps(now)
                val hint = "seed $seed, step $i"
                assertTrue(link.spareShare(now) in 0.0..1.0, hint)
                assertTrue(peak >= 0 && peak.isFinite(), hint)
                assertTrue(UdpVideoClient.paceFor(d.bitrate * 1.0, d.bitrate, peak, roomy = !d.full) >= 0, hint)
                val take = link.take(now, r.some(0, 30, 300)) ?: return@repeat
                assertTrue(take.loss in 0.0..1.0 && take.lossLately in 0.0..1.0 && take.queueMs >= 0 && take.routerMs >= 0 && take.sentBytes >= 0, "$take, $hint")
                d.update(DynamicBitrate.Sample(now, take.queueMs, take.sentBytes, d.bitrate / 32L, take.loss, take.routerMs, take.lossLately))
                check(d, ceiling, hint)
            }
        }
    }
}
