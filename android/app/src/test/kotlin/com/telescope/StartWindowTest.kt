package com.telescope

import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class StartWindowTest {

    private var now = 1_000L
    private val window = StartWindow { now }

    @Test
    fun `closed initially and stays open until PENDING_MS elapses`() {
        assertFalse(window.open(), "closed initially")
        window.begin()
        now += StartWindow.PENDING_MS - 1
        assertTrue(window.open(), "open before PENDING_MS")
        now += 1
        assertFalse(window.open(), "closed at PENDING_MS")
    }

    @Test
    fun `settle bounds the window to SETTLE_MS without extending or opening a closed window`() {
        window.settle()
        assertFalse(window.open(), "settling when closed keeps closed")

        window.begin()
        window.settle()
        now += StartWindow.SETTLE_MS - 1
        assertTrue(window.open(), "open during SETTLE_MS")
        now += 1
        assertFalse(window.open(), "closed after SETTLE_MS")

        val shortWindow = StartWindow { now }
        shortWindow.begin()
        now += StartWindow.PENDING_MS - 100
        shortWindow.settle()
        now += 100
        assertFalse(shortWindow.open(), "settling never extends past PENDING_MS")
    }

    @Test
    fun `cancel closes a failed start while leaving another computer's start queued`() {
        val ticket = window.begin()
        window.cancel(ticket)
        assertFalse(window.open(), "sole cancelled start closes window")

        val a = window.begin("a")
        val b = window.begin("b")
        window.cancel(b)
        assertTrue(window.open(), "a remains queued after b cancelled")
        assertTrue(window.abort("a"))
        assertTrue(window.aborted(a))
        assertFalse(window.open())
    }

    @Test
    fun `abort cancels in-flight starts without affecting later starts, idle window, or ticket zero`() {
        assertFalse(window.abort(), "abort on idle cancels nothing")
        assertFalse(window.aborted(window.begin()), "start after idle abort not cancelled")

        val w2 = StartWindow { now }
        val before = w2.begin()
        assertTrue(w2.abort(), "abort cancels in-flight start")
        assertFalse(w2.open(), "window closed after abort")
        assertTrue(w2.aborted(before), "before ticket aborted")
        assertFalse(w2.aborted(0L), "ticket 0 never aborted")
        val after = w2.begin()
        assertFalse(w2.aborted(after), "start after abort not cancelled")
    }

    @Test
    fun `another computer's stop leaves a queued start alone`() {
        val ticket = window.begin("a")
        assertFalse(window.abort("b"))
        assertTrue(window.open())
        assertFalse(window.aborted(ticket))
        assertTrue(window.abort("a"))
        assertTrue(window.aborted(ticket))
    }

    @Test
    fun `unnamed stops cancel any start and unowned starts are cancelled by any stop`() {
        val owned = window.begin("a")
        assertTrue(window.abort(null), "unnamed stop cancels owned start")
        assertTrue(window.aborted(owned))

        val unowned = window.begin()
        assertTrue(window.abort("b"), "any stop cancels unowned start")
        assertTrue(window.aborted(unowned))
    }

    @Test
    fun `per-computer abort cancels only matching starts, ignores third computers, and ignores expired starts`() {
        val a = window.begin("a")
        val b = window.begin("b")
        assertFalse(window.abort("c"), "third computer cancels neither")
        assertFalse(window.aborted(a))
        assertFalse(window.aborted(b))
        assertTrue(window.open())

        assertTrue(window.abort("b"), "cancels only b")
        assertTrue(window.aborted(b))
        assertFalse(window.aborted(a))
        assertTrue(window.open())
        assertTrue(window.abort("a"), "then cancels a")
        assertTrue(window.aborted(a))
        assertFalse(window.open())

        window.begin("a")
        now += StartWindow.PENDING_MS
        val freshB = window.begin("b")
        assertTrue(window.abort("b"), "expired earlier start does not keep window open")
        assertTrue(window.aborted(freshB))
        assertFalse(window.open())
    }

    @Test
    fun `abort runs onAbort immediately for cancelled starts and releases unadopted ownership`() {
        val lock = CameraOwnerLock(clock = { now }, pendingMs = StartWindow.PENDING_MS)
        val leaseA = lock.tryAcquire(CameraOwner.STREAM, adopted = false)!!
        window.begin("a") { lock.releaseIfUnadopted(leaseA.id) }
        val leaseB = lock.tryAcquire(CameraOwner.STREAM, adopted = false)!!
        window.begin("b") { lock.releaseIfUnadopted(leaseB.id) }

        // Stopping b releases b's lease immediately without disturbing a's queued start.
        assertTrue(window.abort("b"))
        assertTrue(lock.isHeldBy(CameraOwner.STREAM))

        // Stopping a releases the last pending lease at once without waiting for PENDING_MS.
        assertTrue(window.abort("a"))
        assertFalse(lock.isHeld())
        assertFalse(window.open())
    }
}
