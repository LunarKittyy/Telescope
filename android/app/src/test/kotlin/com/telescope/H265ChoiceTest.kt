package com.telescope

import com.telescope.H265Choice.Step
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

/** When a stream goes to H.265 and back, against encoders that do as they should and ones that don't. */
class H265ChoiceTest {
    // A stream at 30 fps, moved on by hand: what the encoder does with each picture is the test's to say
    private class Stream(val width: Int = 1920, val height: Int = 1080, var fps: Int = 30, var bitrate: Int = 3_000_000) {
        val choice = H265Choice().apply { allow(true) }
        private val asked = fps  // the rate the camera is asked for, whatever it does
        var nowMs = 0L
        var delayMs = 25.0
        var drops: (Int) -> Boolean = { false }
        var cap: Int? = null
        var alone = true
        var frames = 0
        val steps = mutableListOf<Pair<Long, Step>>()

        fun run(ms: Long): Stream {
            val until = nowMs + ms
            while (nowMs < until) {
                nowMs += 1000L / fps
                val step = choice.cameraFrame(nowMs, width, height, asked, bitrate, cap, alone)
                if (step != Step.STAY) {
                    steps += nowMs to step
                    choice.began(step == Step.TRY)
                }
                if (!drops(frames++)) choice.packet(nowMs, delayMs)
            }
            return this
        }

        val kinds get() = steps.map { it.second }
    }

    @Test fun it_takes_over_where_bits_are_scarce_and_stays() {
        val s = Stream().run(60_000)
        assertEquals(listOf(Step.TRY), s.kinds)
        assertTrue(s.steps[0].first in 5_000..6_000, "after ${s.steps[0].first} ms")
        // More bits later don't take it back: it would only cost a change
        s.bitrate = 12_000_000
        s.run(30_000)
        assertEquals(listOf(Step.TRY), s.kinds)
    }

    @Test fun with_plenty_of_bits_a_stream_stays_in_h264() {
        assertEquals(emptyList<Step>(), Stream(bitrate = 8_000_000).run(60_000).kinds)
        // Auto stops at 30 Mbps, which is plenty for 4K at 30 fps and little for 4K at 60
        fun auto(fps: Int) = Stream(3840, 2160, fps, H264Stream.defaultBitrate(3840, 2160, fps)).run(20_000).kinds
        assertEquals(emptyList<Step>(), auto(30))
        assertEquals(listOf(Step.TRY), auto(60))
    }

    @Test fun a_stream_that_has_to_stay_h264_doesnt_say_h265_would_help() {
        val s = Stream().apply { alone = false }.run(10_000)
        assertTrue(s.choice.helps)
        s.choice.rest()
        assertTrue(!s.choice.helps)
        // Allowed again, it waits as long as at the start
        s.alone = true
        s.run(4_000)
        assertEquals(emptyList<Step>(), s.kinds)
        s.run(3_000)
        assertEquals(listOf(Step.TRY), s.kinds)
    }

    @Test fun a_moment_of_low_bitrate_changes_nothing() {
        val s = Stream()
        repeat(10) { s.bitrate = 3_000_000; s.run(4_000); s.bitrate = 8_000_000; s.run(1_000) }
        assertEquals(emptyList<Step>(), s.kinds)
    }

    @Test fun nobody_gets_it_who_did_not_say_they_take_it() {
        val s = Stream()
        s.choice.allow(false)
        assertEquals(emptyList<Step>(), s.run(20_000).kinds)
        assertTrue(s.choice.helps, "it would help all the same")
        s.choice.allow(true)
        assertEquals(listOf(Step.TRY), s.run(10_000).kinds)
        // A second computer joins, which may take only H.264
        s.alone = false
        assertEquals(listOf(Step.TRY, Step.BACK), s.run(1_000).kinds)
        assertNull(s.choice.failure, "not a failure")
    }

    private fun goesBack(why: String, withinMs: Long, change: Stream.() -> Unit) {
        val s = Stream().run(60_000)
        val at = s.nowMs
        s.change()
        s.run(20_000)
        assertEquals(listOf(Step.TRY, Step.BACK), s.kinds)
        assertEquals(why, s.choice.failure)
        assertTrue(s.steps[1].first - at <= withinMs, "$why after ${s.steps[1].first - at} ms")
        // Once is enough until the computer asks again
        assertEquals(2, s.run(60_000).kinds.size)
        s.choice.allow(true)
        s.delayMs = 25.0; s.drops = { false }
        assertEquals(Step.TRY, s.run(10_000).kinds.last())
        assertNull(s.choice.failure)
    }

    @Test fun an_encoder_that_goes_silent_costs_under_a_second() = goesBack(H265Choice.SILENT, 700) { drops = { true } }

    @Test fun one_that_loses_pictures_is_given_up() = goesBack(H265Choice.SLOW, 4_000) { drops = { it % 3 == 0 } }

    @Test fun one_that_gets_later_than_h264_was_is_given_up() = goesBack(H265Choice.LATE, 4_000) { delayMs = 70.0 }

    @Test fun a_little_more_delay_than_h264_is_the_encoders_way() {
        val s = Stream().run(10_000)
        s.delayMs = 40.0
        assertEquals(listOf(Step.TRY), s.run(60_000).kinds)
    }

    @Test fun a_camera_that_slows_down_isnt_the_encoders_fault() {
        // A dark room: frames half as often, exposed for longer and as many of them on their way as before
        val s = Stream().apply { delayMs = 70.0 }.run(20_000)
        s.fps = 15
        s.delayMs = 170.0
        s.run(20_000)
        s.fps = 30
        s.delayMs = 70.0
        s.run(20_000)
        assertEquals(listOf(Step.TRY), s.kinds)
        // An encoder that is late is still found out in there
        s.fps = 15
        s.delayMs = 300.0
        assertEquals(listOf(Step.TRY, Step.BACK), s.run(10_000).kinds)
        assertEquals(H265Choice.LATE, s.choice.failure)
    }

    @Test fun a_photo_or_a_lower_rate_says_nothing_about_the_encoder() {
        val s = Stream().run(20_000)
        s.nowMs += 3_000  // the camera stood still for a photo
        s.run(20_000)
        s.cap = 10  // Dynamic's step
        s.drops = { it % 3 != 0 }
        s.run(20_000)
        s.cap = null  // and back up
        s.drops = { false }
        s.run(20_000)
        assertEquals(listOf(Step.TRY), s.kinds)
    }

    @Test fun a_try_that_could_not_start_is_made_again_later() {
        val choice = H265Choice().apply { allow(true) }
        val tries = (1..900L).filter { i ->
            choice.packet(i * 33, 20.0)
            choice.cameraFrame(i * 33, 1920, 1080, 30, 2_000_000, null, true) == Step.TRY
        }
        assertTrue(tries.size in 3..6, "$tries")
    }

    private val setup = byteArrayOf(0, 0, 0, 1, 0x40, 1, 12, 0, 0, 0, 1, 0x42, 1, 9, 0, 0, 0, 1, 0x44, 1, 8)

    @Test fun the_check_before_it_passes_only_an_encoder_that_does_as_it_should() {
        assertNull(H265Check.verdict(12, 12, broke = false, turned = false, setup = setup))
        assertNull(H265Check.verdict(12, 11, broke = false, turned = false, setup = setup), "the last one may still be on its way")
        assertEquals(H265Choice.LATE, H265Check.verdict(12, 9, broke = false, turned = false, setup = setup))
        assertEquals(H265Choice.SILENT, H265Check.verdict(12, 0, broke = false, turned = false, setup = null))
        assertEquals(H265Choice.STOPPED, H265Check.verdict(12, 12, broke = true, turned = false, setup = setup))
        assertEquals(H265Choice.REORDERS, H265Check.verdict(12, 12, broke = false, turned = true, setup = setup))
        // Setup without a parameter set, in another form, or none at all: a viewer couldn't start
        assertEquals(H265Choice.REFUSED, H265Check.verdict(12, 12, broke = false, turned = false, setup = setup.copyOf(14)))
        assertEquals(H265Choice.REFUSED, H265Check.verdict(12, 12, broke = false, turned = false, setup = byteArrayOf(1, 1, 0x60, 0, 0)))
        assertEquals(H265Choice.REFUSED, H265Check.verdict(12, 12, broke = false, turned = false, setup = null))
    }
}
