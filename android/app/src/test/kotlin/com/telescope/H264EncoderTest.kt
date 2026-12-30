package com.telescope

import android.media.MediaCodecInfo
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class H264EncoderTest {
    private val all = H264Encoder.Extra.values().toSet()

    @Test
    fun `High comes first, then Baseline, then fewer extras, down to whatever the encoder picks`() {
        val attempts = H264Encoder.ATTEMPTS
        assertEquals(H264Encoder.Attempt(all, H264Encoder.Profile.HIGH), attempts.first())
        assertEquals(H264Encoder.Attempt(emptySet(), H264Encoder.Profile.ANY), attempts.last())
        attempts.zipWithNext().forEach { (a, b) -> assertTrue(a.extras.containsAll(b.extras) && a != b) }
    }

    @Test
    fun `every attempt with High has a Baseline one right after it`() {
        val attempts = H264Encoder.ATTEMPTS.filter { !it.level }
        attempts.forEachIndexed { i, a ->
            if (a.profile == H264Encoder.Profile.HIGH) {
                assertEquals(H264Encoder.Attempt(a.extras, H264Encoder.Profile.BASELINE), attempts[i + 1])
            }
        }
    }

    @Test
    fun `the encoder latency hint is the first extra to go, so an encoder that refuses it keeps the rest`() {
        val attempts = H264Encoder.ATTEMPTS
        val withoutHint = attempts.first { H264Encoder.Extra.ENCODER_LATENCY !in it.extras && it.extras.isNotEmpty() }
        assertEquals(all - H264Encoder.Extra.ENCODER_LATENCY, withoutHint.extras)
        assertTrue(attempts.indexOf(withoutHint) <= 2)
    }

    @Test
    fun `before Android 11 the latency hint is left out and no attempt is tried twice`() {
        val old = H264Encoder.attemptsFor(29)
        assertEquals(old.size, old.toSet().size)
        assertTrue(old.none { H264Encoder.Extra.ENCODER_LATENCY in it.extras })
        assertEquals(H264Encoder.ATTEMPTS, H264Encoder.attemptsFor(30))
        assertEquals(H264Encoder.ATTEMPTS.size - 2, old.size)
    }

    @Test
    fun `High with a level is only tried once every High without one is refused, and before the last Baseline`() {
        for (sdk in listOf(29, 30)) {
            val attempts = H264Encoder.attemptsFor(sdk)
            val leveled = attempts.indexOf(H264Encoder.Attempt(emptySet(), H264Encoder.Profile.HIGH, level = true))
            assertEquals(1, attempts.count { it.level })
            assertTrue(attempts.drop(leveled).none { it.profile == H264Encoder.Profile.HIGH && !it.level })
            assertEquals(listOf(H264Encoder.Profile.BASELINE, H264Encoder.Profile.ANY), attempts.drop(leveled + 1).map { it.profile })
        }
    }

    @Test
    fun `H265 is asked for with a level last, for encoders that refuse a profile alone`() {
        for (sdk in listOf(29, 30)) {
            val attempts = H264Encoder.attemptsFor(sdk, LightFormat.H265)
            assertEquals(H264Encoder.Attempt(emptySet(), H264Encoder.Profile.MAIN, level = true), attempts.last())
            assertTrue(attempts.dropLast(1).none { it.level })
        }
    }

    @Test
    fun `the H265 level is the lowest one the size, the rate and the bitrate fit in`() {
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel31, H264Encoder.level(LightFormat.H265, 1280, 720, 30, 1_500_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel4, H264Encoder.level(LightFormat.H265, 1920, 1080, 30, 2_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel41, H264Encoder.level(LightFormat.H265, 1920, 1080, 60, 2_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel41, H264Encoder.level(LightFormat.H265, 1920, 1080, 30, 15_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel5, H264Encoder.level(LightFormat.H265, 3840, 2160, 30, 8_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel52, H264Encoder.level(LightFormat.H265, 7680, 4320, 60, 8_000_000))
    }

    @Test
    fun `the H264 level is the lowest one the blocks, their rate and the bitrate fit in`() {
        fun level(width: Int, height: Int, fps: Int, bitrate: Int) = H264Encoder.level(LightFormat.H264, width, height, fps, bitrate)
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel3, level(256, 144, 30, 1_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel31, level(1280, 720, 30, 4_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel4, level(1920, 1080, 30, 8_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel41, level(1920, 1080, 30, 40_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel42, level(1920, 1080, 60, 12_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel51, level(1920, 1080, 120, 12_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel51, level(3840, 2160, 30, 30_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel52, level(4032, 2268, 30, 30_000_000))
        assertEquals(MediaCodecInfo.CodecProfileLevel.AVCLevel52, level(7680, 4320, 60, 30_000_000))
    }

    @Test
    fun `a rebuild starts at the attempt the encoder accepted and keeps the others as fallbacks`() {
        val attempts = H264Encoder.attemptsFor(30)
        val third = attempts[2]
        val ordered = H264Encoder.ordered(attempts, third)
        assertEquals(third, ordered.first())
        assertEquals(attempts.size, ordered.size)
        assertEquals(attempts.toSet(), ordered.toSet())
        assertEquals(attempts - third, ordered.drop(1))
        assertEquals(attempts, H264Encoder.ordered(attempts, null))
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
