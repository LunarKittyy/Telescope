package com.telescope

import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

class EndpointWatchTest {
    private val looks = LinkedBlockingQueue<Long>()
    @Volatile private var well = true
    private lateinit var watch: EndpointWatch

    private fun start(retryMs: Long, checkMs: Long, look: () -> Boolean = { well }) {
        watch = EndpointWatch(retryMs, checkMs) { looks.add(System.nanoTime() / 1_000_000); look() }
    }

    private fun nextLook(): Long = checkNotNull(looks.poll(5, TimeUnit.SECONDS)) { "nobody looked" }

    private fun noLookFor(ms: Long) = assertNull(looks.poll(ms, TimeUnit.MILLISECONDS), "nobody should look yet")

    @AfterEach
    fun stop() = watch.stop()

    @Test
    fun `reported trouble is looked at right away and then again until all is well`() {
        start(retryMs = 100, checkMs = 60_000)
        well = false
        watch.soon()
        val first = nextLook()
        assertTrue(nextLook() - first >= 90, "the next try waits")
        nextLook()
        well = true
        while (looks.poll(400, TimeUnit.MILLISECONDS) != null) Unit
        noLookFor(300)
    }

    @Test
    fun `trouble is not left waiting for the look nobody asked for`() {
        start(retryMs = 200, checkMs = 60_000)
        watch.later()
        nextLook()  // all is well: the next one is a minute away
        watch.soon()
        nextLook()
    }

    @Test
    fun `what keeps breaking is looked at once per retry`() {
        start(retryMs = 60_000, checkMs = 600_000)
        watch.soon()
        nextLook()
        repeat(20) { watch.soon() }
        noLookFor(300)
    }

    @Test
    fun `more trouble does not push a waiting look further away`() {
        start(retryMs = 600, checkMs = 60_000)
        watch.soon()
        val first = nextLook()
        repeat(4) { Thread.sleep(100); watch.soon(); watch.later() }
        assertTrue(nextLook() - first < 900)
    }

    @Test
    fun `trouble reported during a look gets one of its own`() {
        var reported = false
        start(retryMs = 100, checkMs = 60_000) { if (!reported) { reported = true; watch.soon() }; true }
        watch.later()
        nextLook()
        nextLook()
    }

    @Test
    fun `a look that throws is tried again`() {
        start(retryMs = 50, checkMs = 60_000) { error("no") }
        watch.soon()
        repeat(3) { nextLook() }
    }

    @Test
    fun `a stopped watch looks at nothing any more`() {
        start(retryMs = 50, checkMs = 50)
        watch.later()
        watch.stop()
        watch.soon()
        assertNull(watch.after(10) { looks.add(0) })
        noLookFor(200)
    }
}
