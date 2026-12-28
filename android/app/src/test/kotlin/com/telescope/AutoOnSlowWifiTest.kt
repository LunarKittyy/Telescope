package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/** Auto at 1080p and 30 fps over Wi-Fi that gets slow and recovers, put together as the camera's controller does, in both of Light's formats. */
class AutoOnSlowWifiTest {
    private val auto = H264Stream.defaultBitrate(W, H, FPS)

    private inner class Stream(takesH265: Boolean) {
        val dynamic = DynamicBitrate(auto, auto)
        val rate = DynamicFrameRate(FPS)
        val choice = H265Choice().apply { allow(takesH265) }
        val steps = mutableListOf<Pair<Long, H265Choice.Step>>()
        val bitrates = mutableListOf<Int>()  // once a second
        val rates = mutableListOf(FPS)
        private var nowMs = 0L
        private var waiting = 0.0  // bytes that haven't gone out yet
        private var sent = 0.0
        private var encoded = 0L
        private var due = 0.0

        /** The stream over a link of so many bits a second. */
        fun run(seconds: Int, linkBps: Int) = apply {
            val until = nowMs + seconds * 1000L
            while (nowMs < until) {
                nowMs += 10
                if (nowMs % 30 == 0L) frame()
                val went = minOf(waiting, linkBps / 8.0 / 100)
                waiting -= went
                sent += went
                if (nowMs % MjpegServer.LINK_SAMPLE_MS == 0L) sample(linkBps)
                if (nowMs % 1000 == 0L) bitrates += dynamic.bitrate
            }
        }

        // The camera goes on at the rate asked for and the encoder drops what's over the cap
        private fun frame() {
            val step = choice.cameraFrame(nowMs, W, H, FPS, dynamic.bitrate, rate.cap, true)
            if (step != H265Choice.Step.STAY) {
                steps += nowMs to step
                choice.began(step == H265Choice.Step.TRY)
            }
            due += rate.fps / FPS.toDouble()
            if (due < 1) return
            due -= 1
            val bytes = (dynamic.bitrate * 0.9 / 8 / rate.fps).toInt()
            waiting += bytes
            encoded += bytes
            choice.packet(nowMs, 25.0)
        }

        private fun sample(linkBps: Int) {
            dynamic.update(DynamicBitrate.Sample(nowMs, (waiting * 8_000 / linkBps).toLong(), sent.toLong(), encoded))
            sent = 0.0
            encoded = 0
            rate.update(nowMs, dynamic.bitrate, W, H, dynamic.lastStallCutMs)?.let {
                rates += it
                dynamic.rebound(H264Stream.defaultBitrate(W, H, it), H264Stream.defaultBitrate(W, H, it))
            }
        }
    }

    @Test fun h265_takes_over_on_slow_wifi_and_auto_steps_down_and_back_up_as_in_h264() {
        val (new, old) = listOf(true, false).map { Stream(it).run(20, 30_000_000) }
        assertEquals(emptyList<H265Choice.Step>(), new.steps, "Auto has all its bits")
        for (s in listOf(new, old)) s.run(60, 1_500_000)
        assertEquals(listOf(H265Choice.Step.TRY), new.steps.map { it.second })
        assertTrue(new.steps[0].first < 40_000, "after ${new.steps[0].first - 20_000} ms of slow Wi-Fi")
        assertTrue(new.dynamic.bitrate <= 1_500_000 && new.rate.cap != null, "${new.dynamic.bitrate} at ${new.rate.fps} fps")
        for (s in listOf(new, old)) s.run(180, 30_000_000)
        assertEquals(auto / 100_000 to FPS, new.dynamic.bitrate / 100_000 to new.rate.fps, "all the way back up, in the 0.1 Mbps steps Dynamic takes")
        assertTrue(new.bitrates.max() <= auto, "never more than Auto")
        assertNull(new.choice.failure, "the steps aren't the encoder's doing")
        assertEquals(1, new.steps.size)
        // The link decides, not the format
        assertEquals(old.bitrates to old.rates, new.bitrates to new.rates)
        assertEquals(0, old.steps.size)
    }

    private companion object {
        const val W = 1920
        const val H = 1080
        const val FPS = 30
    }
}
