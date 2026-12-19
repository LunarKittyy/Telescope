package com.telescope

import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PendingLimiterTest {

    @Test
    fun `per-address and total caps hold across addresses`() {
        val perAddr = PendingLimiter(maxTotal = 10, maxPerAddress = 2)
        assertTrue(perAddr.tryAcquire("10.0.0.5"), "first slot")
        assertTrue(perAddr.tryAcquire("10.0.0.5"), "second slot")
        assertFalse(perAddr.tryAcquire("10.0.0.5"), "third slot refused")
        assertTrue(perAddr.tryAcquire("10.0.0.6"), "other address allowed")

        val total = PendingLimiter(maxTotal = 2, maxPerAddress = 2)
        assertTrue(total.tryAcquire("a"))
        assertTrue(total.tryAcquire("b"))
        assertFalse(total.tryAcquire("c"), "total cap reached")
    }

    @Test
    fun `release frees held slots and ignores unknown addresses`() {
        val limiter = PendingLimiter(maxTotal = 10, maxPerAddress = 1)
        assertTrue(limiter.tryAcquire("a"))
        limiter.release("a")
        assertTrue(limiter.tryAcquire("a"), "slot freed after release")

        val ghost = PendingLimiter(maxTotal = 1, maxPerAddress = 1)
        ghost.release("ghost")
        assertTrue(ghost.tryAcquire("a"), "ghost release did not corrupt count")
        assertFalse(ghost.tryAcquire("b"))
    }
}
