package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class H264EncoderTest {
    private val all = H264Encoder.Extra.values().toSet()

    @Test
    fun `ATTEMPTS pairs High with Baseline, drops latency hint first, and strips down to ANY`() {
        val attempts = H264Encoder.ATTEMPTS
        assertEquals(H264Encoder.Attempt(all, H264Encoder.Profile.HIGH), attempts.first(), "starts High with all extras")
        assertEquals(H264Encoder.Attempt(emptySet(), H264Encoder.Profile.ANY), attempts.last(), "ends ANY with no extras")
        attempts.zipWithNext().forEach { (a, b) -> assertTrue(a.extras.containsAll(b.extras) && a != b, "monotonic extras $a -> $b") }
        attempts.forEachIndexed { i, a ->
            if (a.profile == H264Encoder.Profile.HIGH) {
                assertEquals(H264Encoder.Attempt(a.extras, H264Encoder.Profile.BASELINE), attempts[i + 1], "Baseline follows High at $i")
            }
        }
        val withoutHint = attempts.first { H264Encoder.Extra.ENCODER_LATENCY !in it.extras && it.extras.isNotEmpty() }
        assertEquals(all - H264Encoder.Extra.ENCODER_LATENCY, withoutHint.extras, "latency hint dropped first")
        assertTrue(attempts.indexOf(withoutHint) <= 2)
    }

    @Test
    fun `attemptsFor filters latency hint before Android 11 and ordered promotes the accepted attempt`() {
        val old = H264Encoder.attemptsFor(29)
        assertEquals(old.size, old.toSet().size, "no duplicates before Android 11")
        assertTrue(old.none { H264Encoder.Extra.ENCODER_LATENCY in it.extras }, "no latency hint on SDK 29")
        assertEquals(H264Encoder.ATTEMPTS, H264Encoder.attemptsFor(30), "SDK 30 keeps full list")
        assertEquals(H264Encoder.ATTEMPTS.size - 2, old.size)

        val attempts = H264Encoder.attemptsFor(30)
        val third = attempts[2]
        val ordered = H264Encoder.ordered(attempts, third)
        assertEquals(third, ordered.first(), "accepted attempt promoted first")
        assertEquals(attempts.size, ordered.size)
        assertEquals(attempts.toSet(), ordered.toSet())
        assertEquals(attempts - third, ordered.drop(1), "remaining fallbacks preserve order")
        assertEquals(attempts, H264Encoder.ordered(attempts, null), "null preferred keeps original order")
    }

    @Test
    fun `a setup the encoder went silent with is skipped and the plainer ones stay in order`() {
        val attempts = H264Encoder.attemptsFor(28)
        val first = attempts.first()
        val left = H264Encoder.usable(attempts, setOf(first))
        assertEquals(attempts.drop(1), left)
        assertEquals(left, H264Encoder.ordered(left, first))  // the one it accepted before isn't put back in front
        assertTrue(H264Encoder.usable(attempts, attempts.toSet()).isEmpty())
    }

    @Test
    fun `a silent lens does not mark the same size and rate on another lens`() {
        val silent = mutableMapOf<H264Encoder.Companion.Shape, Set<H264Encoder.Attempt>>()
        val attempts = H264Encoder.attemptsFor(28)
        silent[H264Encoder.Companion.Shape("2", 1920, 1080, 30)] = attempts.toSet()
        val other = silent[H264Encoder.Companion.Shape("0", 1920, 1080, 30)].orEmpty()
        assertEquals(attempts, H264Encoder.usable(attempts, other))
    }
}
