package com.telescope

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.float
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import kotlin.math.cos
import kotlin.math.sin

class SensorStreamTest {
    private fun wrap(deg: Int): Int = ((deg % 360) + 540) % 360 - 180

    private fun assertAngle(expected: Int, actual: Float?, what: String) {
        assertNotNull(actual, what)
        // -180 and 180 are the same tilt
        val diff = (((actual!! - expected) % 360f) + 540f) % 360f - 180f
        assertTrue(kotlin.math.abs(diff) < 0.01f, "$what: expected $expected, got $actual")
    }

    // Which way is up in device axes with the phone turned held degrees anticlockwise from upright portrait (90:
    // its top points left), leaning back by lean degrees (the screen tips towards the sky).
    private fun up(held: Int, lean: Double = 0.0): FloatArray {
        val h = Math.toRadians(held.toDouble())
        val l = Math.toRadians(lean)
        return floatArrayOf((sin(h) * cos(l) * 9.81).toFloat(), (cos(h) * cos(l) * 9.81).toFloat(), (sin(l) * 9.81).toFloat())
    }

    @Test
    fun `roll follows facing, sensor orientation, phone hold, and small tilts`() {
        for (sensor in listOf(0, 90, 180, 270)) for (held in listOf(0, 90, 180, 270)) {
            val back = PictureOrientation.of(up(held), LensLabel.BACK, sensor)!!
            assertAngle(wrap(held - sensor), back.roll, "back, sensor $sensor, held $held")
            assertEquals(0f, back.pitch, 0.01f)
            val front = PictureOrientation.of(up(held), LensLabel.FRONT, sensor)!!
            assertAngle(wrap(-(held + sensor)), front.roll, "front, sensor $sensor, held $held")
            assertEquals(0f, front.pitch, 0.01f)
        }
        assertAngle(0, PictureOrientation.of(up(90), LensLabel.BACK, 90)!!.roll, "back landscape")
        assertAngle(0, PictureOrientation.of(up(90), LensLabel.FRONT, 270)!!.roll, "front landscape")
        assertAngle(-90, PictureOrientation.of(up(0), LensLabel.BACK, 90)!!.roll, "back portrait")
        assertAngle(90, PictureOrientation.of(up(0), LensLabel.FRONT, 270)!!.roll, "front portrait")
        assertAngle(5, PictureOrientation.of(up(95), LensLabel.BACK, 90)!!.roll, "back small tilt")
        assertAngle(-5, PictureOrientation.of(up(95), LensLabel.FRONT, 270)!!.roll, "front small tilt")
    }

    @Test
    fun `pitch tracks lean, flat phones omit roll, and external or zero gravity returns null`() {
        for (sensor in listOf(0, 90, 180, 270)) for (held in listOf(0, 90, 180, 270)) {
            val back = PictureOrientation.of(up(held, lean = 30.0), LensLabel.BACK, sensor)!!
            assertEquals(-30f, back.pitch, 0.01f)
            assertAngle(wrap(held - sensor), back.roll, "back leaning, sensor $sensor, held $held")
            val front = PictureOrientation.of(up(held, lean = 30.0), LensLabel.FRONT, sensor)!!
            assertEquals(30f, front.pitch, 0.01f)
            assertAngle(wrap(-(held + sensor)), front.roll, "front leaning, sensor $sensor, held $held")
        }
        val flatBack = PictureOrientation.of(floatArrayOf(0.3f, 0.2f, 9.8f), LensLabel.BACK, 90)!!
        assertNull(flatBack.roll, "flat back roll")
        assertEquals(-90f, flatBack.pitch, 3f)
        val flatFront = PictureOrientation.of(floatArrayOf(0f, 0f, 9.8f), LensLabel.FRONT, 270)!!
        assertNull(flatFront.roll, "flat front roll")
        assertEquals(90f, flatFront.pitch, 0.01f)

        assertNull(PictureOrientation.of(up(90), LensLabel.EXTERNAL, 0), "external camera")
        assertNull(PictureOrientation.of(floatArrayOf(0f, 0f, 0f), LensLabel.BACK, 90), "zero gravity")
    }

    @Test
    fun `asked kinds are the known ones named, or all of them`() {
        assertEquals(SensorKinds.ALL.toSet(), SensorKinds.asked(""))
        assertEquals(SensorKinds.ALL.toSet(), SensorKinds.asked("x=1"))
        assertEquals(setOf("orientation", "light"), SensorKinds.asked("kinds=orientation,light,sonar"))
        assertEquals(emptySet<String>(), SensorKinds.asked("kinds="))
    }

    @Test
    fun `SensorWire encodes hello, updates with non-finite values as null, and empty ticks`() {
        val hello = SensorWire.hello(listOf("orientation", "light"), 15_000L)
        assertTrue(hello.endsWith("\n"))
        val helloJson = Json.parseToJsonElement(hello).jsonObject
        assertEquals(1L, helloJson.getValue("version").jsonPrimitive.long)
        assertEquals(listOf("orientation", "light"), helloJson.getValue("sensors").jsonArray.map { it.jsonPrimitive.content })
        assertEquals(15_000L, helloJson.getValue("alive_ms").jsonPrimitive.long)

        val line = SensorWire.line(1234L, linkedMapOf(
            "orientation" to SensorValue(1, floatArrayOf(Float.NaN, -12.3456f), "0"),
            "light" to SensorValue(2, floatArrayOf(250.5f)),
            "gravity" to SensorValue(3, floatArrayOf(0.123f, 9.8f, Float.POSITIVE_INFINITY)),
        ))
        assertTrue(line.endsWith("\n"))
        assertEquals(1, line.count { it == '\n' })
        val json = Json.parseToJsonElement(line).jsonObject
        assertEquals(1234L, json.getValue("t").jsonPrimitive.long)
        val orientation = json.getValue("orientation").jsonObject
        assertEquals(JsonNull, orientation.getValue("roll"))
        assertEquals(-12.35f, orientation.getValue("pitch").jsonPrimitive.float, 0.001f)
        assertEquals("0", orientation.getValue("camera").jsonPrimitive.content)
        assertEquals(250.5f, json.getValue("light").jsonPrimitive.float, 0.001f)
        val gravity = json.getValue("gravity").jsonArray
        assertEquals(0.12f, gravity[0].jsonPrimitive.float, 0.001f)
        assertEquals(JsonNull, gravity[2])

        assertEquals("{\"t\":5}\n", SensorWire.line(5L, emptyMap()), "empty update line")
    }

    @Test
    fun `a quaternion without w gets the one that makes it unit length`() {
        val q = PhoneSensors.quaternion(floatArrayOf(0f, 0f, 0.6f))
        assertEquals(0.8f, q[3], 0.0001f)
        assertEquals(4, PhoneSensors.quaternion(floatArrayOf(0.1f, 0.2f, 0.3f, 0.9f, 0f)).size)
    }

    private class Registrations {
        val on = mutableSetOf<Int>()
        val log = mutableListOf<String>()
        val use = SensorUse({ on.add(it); log.add("+$it") }, { on.remove(it); log.add("-$it") })
    }

    @Test
    fun `SensorUse refcounts registrations, ignores unknown removals, and isolates generations across removeAll`() {
        val r = Registrations()
        val first = r.use.add(listOf(9))
        val second = r.use.add(listOf(9, 5))
        assertEquals(listOf("+9", "+5"), r.log)
        assertEquals(emptyList<Int>(), r.use.remove(listOf(4), first), "removing unrequested sensor is no-op")
        assertEquals(emptyList<Int>(), r.use.remove(listOf(9), first), "shared sensor stays on")
        assertEquals(setOf(9, 5), r.on)
        assertEquals(listOf(9, 5), r.use.remove(listOf(9, 5), second), "last user unregisters")
        assertTrue(r.on.isEmpty() && r.use.idle())
        assertEquals(listOf("+9", "+5", "-9", "-5"), r.log)

        val gen = Registrations()
        val old = gen.use.add(listOf(9, 5))
        assertEquals(setOf(9, 5), gen.use.removeAll().toSet())
        assertTrue(gen.on.isEmpty())
        val fresh = gen.use.add(listOf(9))
        assertEquals(emptyList<Int>(), gen.use.remove(listOf(9, 5), old), "stale generation removal ignored")
        assertEquals(setOf(9), gen.on)
        assertEquals(listOf(9), gen.use.remove(listOf(9), fresh))
        assertTrue(gen.on.isEmpty())
    }
}
