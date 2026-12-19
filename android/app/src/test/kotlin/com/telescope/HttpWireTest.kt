package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test

class HttpWireTest {

    private fun parse(body: String) = HttpWire.parseJsonParams(body.toByteArray(Charsets.UTF_8))

    @Test
    fun `a flat object comes back as strings and non-object bodies are refused before parsing`() {
        assertEquals(mapOf("action" to "iso", "value" to "100"), parse(" \n{\"action\":\"iso\",\"value\":100}"), "flat object")
        for ((label, body) in listOf("array" to "[".repeat(4000), "string" to "\"start\"", "empty" to "")) {
            assertNull(parse(body), "non-object: $label")
        }
    }

    @Test
    fun `nesting deep enough to overflow the stack is refused, not thrown`() {
        // Run on a small stack so the overflow happens at a depth the body cap allows
        var result: Map<String, String>? = mapOf()
        var thrown: Throwable? = null
        val t = Thread(null, {
            try { result = parse("{\"a\":" + "[".repeat(100_000)) } catch (e: Throwable) { thrown = e }
        }, "deep-json", 64 * 1024).apply { isDaemon = true }
        t.start()
        t.join(2_000)
        assertFalse(t.isAlive, "JSON parser did not return")
        assertNull(thrown)
        assertNull(result)
    }
}
