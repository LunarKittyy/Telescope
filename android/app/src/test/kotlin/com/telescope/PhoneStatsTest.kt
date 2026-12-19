package com.telescope

import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PhoneStatsTest {
    private var now = 1_000L
    private val stats = PhoneStats { now }

    @Test
    fun `measures only while leased, clears on release, expires after lease, and uses monotonic clock`() {
        stats.addEncode(12.0)
        stats.addQueue(5)
        assertNull(stats.report(30.0, 0, null), "unleased")
        stats.ask(true)
        stats.addEncode(12.0)
        assertEquals(12.0, stats.report(null, null, null)?.encode_ms)
        stats.ask(false)
        assertFalse(stats.active(), "released")
        assertNull(stats.report(null, null, null))
        stats.ask(true)
        assertNull(stats.report(null, null, null)!!.encode_ms, "what was measured before is gone")

        now += PhoneStats.LEASE_MS - 1
        assertTrue(stats.active(), "still active before lease expiry")
        now += 2
        assertFalse(stats.active(), "expired after lease")
        stats.addEncode(9.0)
        assertNull(stats.report(null, null, null), "no report after expiry")

        val live = PhoneStats()
        live.ask(true)
        assertTrue(live.active())
        assertTrue(kotlin.math.abs(PhoneStats.monotonicMs() - System.nanoTime() / 1_000_000) < 1_000, "monotonic clock")
    }

    @Test
    fun `averages encode times, keeps peak queue over window, and omits unmeasured fields`() {
        stats.ask(true)
        stats.addEncode(10.0); stats.addEncode(20.0); stats.addEncode(30.0)
        stats.addQueue(3); stats.addQueue(40)
        val r = stats.report(29.97, 4, 1.04f)!!
        assertEquals(20.0, r.encode_ms)
        assertEquals(30.0, r.encode_max_ms)
        assertEquals(40.0, r.queue_ms)
        assertEquals(30.0, r.encoder_fps)
        assertEquals(4, r.thermal)
        assertEquals(1.04f, r.thermal_headroom)
        now += PhoneStats.WINDOW_MS + 1
        stats.ask(true)
        assertNull(stats.report(null, null, null)!!.queue_ms, "old samples fall out of the window")

        val empty = stats.report(0.0, null, Float.NaN)!!
        assertNull(empty.encoder_fps)
        assertNull(empty.thermal)
        assertNull(empty.thermal_headroom)
        assertEquals("{}", Json.encodeToString(empty), "unmeasured fields omitted")
    }

    @Test
    fun `delayMs resolves single-clock, dual-clock, and named-clock camera timestamps`() {
        val nowNs = 50_000_000_000L
        assertEquals(25.0, PhoneStats.delayMs((nowNs - 25_000_000L) / 1000, nowNs)!!, 0.001, "single clock")
        assertNull(PhoneStats.delayMs((nowNs + 5_000_000L) / 1000, nowNs), "from the future")
        assertNull(PhoneStats.delayMs(1_000_000L, nowNs), "seconds away")
        assertNull(PhoneStats.delayMs(0, nowNs), "zero stamp")

        val realFar = nowNs + 3_600_000_000_000L
        assertEquals(25.0, PhoneStats.delayMs((nowNs - 25_000_000L) / 1000, nowNs, realFar)!!, 0.001, "monotonic stamp")
        assertEquals(25.0, PhoneStats.delayMs((realFar - 25_000_000L) / 1000, nowNs, realFar)!!, 0.001, "elapsed-realtime stamp")
        assertNull(PhoneStats.delayMs(1_000_000L, nowNs, realFar), "on neither")

        val realClose = nowNs + 20_000_000L
        val stamp = (realClose - 93_000_000L) / 1000
        assertEquals(93.0, PhoneStats.delayMs(stamp, nowNs, realClose, realtime = true)!!, 0.001, "named realtime")
        assertEquals(73.0, PhoneStats.delayMs(stamp, nowNs, realClose, realtime = null)!!, 0.001, "unnamed picks first believable")
        assertEquals(93.0, PhoneStats.delayMs((nowNs - 93_000_000L) / 1000, nowNs, realClose, realtime = false)!!, 0.001, "named monotonic")
        assertNull(PhoneStats.delayMs((nowNs - 93_000_000L) / 1000, nowNs, realClose + 9_000_000_000L, realtime = true), "named clock not second-guessed")
    }

    @Test
    fun `the packet queue reports how long each packet waited`() {
        var t = 0L
        val waits = mutableListOf<Long>()
        val queue = H264ClientQueue(clock = { t }, onWaited = { waits += it })
        queue.offer(byteArrayOf(1), key = true)
        t = 42
        queue.poll(0)
        assertEquals(listOf(42L), waits)
    }

    @Test
    fun `the state carries stats only while they were asked for, and an older desktop can ignore them`() {
        val json = Json { ignoreUnknownKeys = true; encodeDefaults = false }
        val report = PhoneStatsReport(encode_ms = 8.5, thermal = 2)
        val text = json.encodeToString(report)
        assertEquals("""{"encode_ms":8.5,"thermal":2}""", text)
        assertEquals(report, json.decodeFromString<PhoneStatsReport>(text))
        assertEquals(report, json.decodeFromString<PhoneStatsReport>("""{"encode_ms":8.5,"thermal":2,"future":1}"""))
    }

    @Test
    fun `stampClock identifies realtime vs monotonic clocks using delay and camera source`() {
        val monoNs = 5_000_000_000_000L
        val realFar = 9_000_000_000_000L
        assertEquals(true, PhoneStats.stampClock((realFar - 25_000_000L) / 1000, monoNs, realFar), "realtime stamp")
        assertEquals(false, PhoneStats.stampClock((monoNs - 25_000_000L) / 1000, monoNs, realFar), "monotonic stamp")
        assertNull(PhoneStats.stampClock(1_000_000L, monoNs, realFar), "neither")
        assertNull(PhoneStats.stampClock(0, monoNs, realFar), "no stamp")

        val realNear = monoNs + 100_000_000L
        assertEquals(false, PhoneStats.stampClock((monoNs - 10_000_000L) / 1000, monoNs, realNear), "closer monotonic")
        assertEquals(true, PhoneStats.stampClock((realNear - 10_000_000L) / 1000, monoNs, realNear), "closer realtime")
        val old = (realNear - 150_000_000L) / 1000
        assertEquals(false, PhoneStats.stampClock(old, monoNs, realNear), "unknown prefers smaller delay")
        assertEquals(true, PhoneStats.stampClock(old, monoNs, realNear, true), "camera says realtime")
        assertEquals(false, PhoneStats.stampClock((monoNs - 10_000_000L) / 1000, monoNs, realNear, false), "camera says monotonic")
    }
}
