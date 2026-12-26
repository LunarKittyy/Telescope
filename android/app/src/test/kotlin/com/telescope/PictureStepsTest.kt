package com.telescope

import java.io.ByteArrayOutputStream
import java.util.Base64
import java.util.zip.DeflaterOutputStream
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class PictureStepsTest {
    private fun packed(text: String): String =
        Base64.getEncoder().encodeToString(ByteArrayOutputStream().also { out -> DeflaterOutputStream(out).use { it.write(text.toByteArray()) } }.toByteArray())

    private fun list(width: Int = 1080, passes: Int = 1, rgba: String = "AAAAAA==", id: String = "a") = """{"width":$width,"height":1920,"there":[0,1,0,-1,0,1],"back":[0,-1,1,1,0,0],"steps":[
        {"vertex":"v","passes":[${List(passes) { """{"source":"f","width":1080,"height":1920,"textures":{"a":"input"},"blocks":{"b":"frame"}}""" }.joinToString(",")}],
         "pictures":[{"width":1,"height":1,"id":"$id","rgba":"$rgba"}],"params":"AAAAAA==","last":false}]}"""

    @Test
    fun `a list is read and one that is broken, too big or out of bounds is refused`() {
        val good = StepList.parse(7, packed(list()))
        assertNotNull(good)
        assertEquals(7, good!!.id)
        assertArrayEquals(ByteArray(4), good.steps[0].pictures[0].bytes)
        assertNull(StepList.parse(7, packed(list(width = 5000))))
        assertNull(StepList.parse(7, packed(list(passes = 10))))
        assertNull(StepList.parse(7, packed(list(rgba = "AAAAAAAAAAA="))), "a picture of another size than it says")
        assertNull(StepList.parse(7, "not base64 !"))
        assertNull(StepList.parse(7, packed(" ".repeat(5_000_000) + list())), "a small body that unpacks to far too much")
    }

    @Test
    fun `a picture without its pixels is the one the list before it had`() {
        val first = StepList.parse(1, packed(list(rgba = "AQIDBA==")))
        val second = StepList.parse(2, packed(list(rgba = "")), before = first)
        val third = StepList.parse(3, packed(list(rgba = "")), before = second)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), third!!.steps[0].pictures[0].bytes)
        assertNull(StepList.parse(4, packed(list(rgba = "", id = "b")), before = third))
        assertNull(StepList.parse(4, packed(list(rgba = ""))), "a phone app that started over")
    }

    @Test
    fun `a picture says which list is in it and an encoder's own times get the newest answer`() {
        val log = DrewLog()
        assertEquals(0, log.of(5))
        val asked = log::of
        log.put(10, 0); log.put(20, 3); log.put(30, 4)
        assertEquals(listOf(0, 3, 4, 4), listOf<Long>(10, 20, 30, 77).map(asked))
        log.clear()
        assertEquals(0, asked(30), "a new gate starts over in the log the encoder has")
    }

    @Test
    fun `a warm phone or a low battery stops the drawing and it doesn't go back and forth`() {
        assertTrue(StepList.allowed(1, 80, charging = false, was = true))
        assertFalse(StepList.allowed(2, 80, charging = true, was = true))
        assertFalse(StepList.allowed(0, 19, charging = false, was = true))
        assertTrue(StepList.allowed(0, 22, charging = false, was = true))
        assertFalse(StepList.allowed(0, 22, charging = false, was = false))
        assertTrue(StepList.allowed(0, 5, charging = true, was = false))
    }

    @Test
    fun `one slow picture is no reason to stop, slow ones in a row are`() {
        val cost = StepCost()
        assertEquals(1, (0 until 15).count { cost.due() })
        assertEquals(listOf(0.0, 0.0, 0.0, 0.0, 4.0, 30.0), listOf(4.0, 90.0, 4.0, 4.0, 30.0, 40.0).map { cost.add(it, 16.0) })
        // The next list, a lighter one, isn't blamed for the slow pictures of the one before
        assertEquals(List(5) { 0.0 } .dropLast(1) + 4.0, List(5) { cost.add(4.0, 16.0) })
        cost.add(20.0, 16.0)
        assertEquals(5, (0 until 5).count { cost.due() }, "after a slow one each is timed")
    }

    @Test
    fun `the settings alone don't change a list's shape`() {
        fun shape(text: String) = StepList.parse(1, packed(text))!!.shape
        assertEquals(shape(list()), shape(list().replace("\"params\":\"AAAAAA==\"", "\"params\":\"AQIDBA==\"")))
        for (other in listOf(list(width = 720), list(passes = 2), list().replace("\"source\":\"f\"", "\"source\":\"\""), list().replace("\"textures\"", "\"soft\":true,\"textures\"")))
            assertFalse(shape(list()) == shape(other), other)
    }

    @Test
    fun `a shader's clock stays fine after days`() {
        assertEquals(3600f, shaderSeconds(3600L * 1_000_000_000))
        assertEquals(2 * 3600f, shaderSeconds(48L * 3600 * 1_000_000_000))
    }

    @Test
    fun `the list's number goes out beside the time`() {
        val sei = H264Stream.captureTimeSei(false, 5, drew = 0x01020304)
        val at = String(sei, Charsets.ISO_8859_1).indexOf("TELESCOPE-DREW11")
        assertTrue(at > 0)
        assertArrayEquals(byteArrayOf(1, 2, 3, 4), sei.copyOfRange(at + 16, at + 20))
        assertFalse("DREW" in String(H264Stream.captureTimeSei(false, 5), Charsets.ISO_8859_1))
    }
}
