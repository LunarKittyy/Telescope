package com.telescope

import android.hardware.camera2.CaptureRequest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.double
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test
import java.io.File

// docs/lens-reset.json is also read by the desktop's a_lens_switch_leaves_the_card_what_the_phone_keeps test in camera_control.rs
class LensResetTest {
    private val old = CameraEntry(
        id = "old", logicalId = null, label = "old", hasOis = false, isoMin = 50, isoMax = 3200, shutterMinNs = 100_000L, shutterMaxNs = 1_000_000_000L,
        supportsManualSensor = true, supportsManualWB = true, supportsManualFocus = true, supportsAeLock = true, supportsAwbLock = true,
        supportsAfLock = true, minFocusDistance = 20f, afModes = setOf(CaptureRequest.CONTROL_AF_MODE_AUTO),
        maxAfRegions = 1, maxAeRegions = 1, activeArray = SensorBox(0, 0, 4000, 3000),
    )

    @Test
    fun `a lens switch keeps what the desktop's card keeps`() {
        val cases = Json.parseToJsonElement(File("../../docs/lens-reset.json").readText()).jsonObject["cases"]!!.jsonArray
        for (case in cases.map { it.jsonObject }) {
            val name = case["name"]!!.jsonPrimitive.content
            val can = case["lens"]!!.jsonObject
            fun can(key: String) = can[key]!!.jsonPrimitive.boolean
            fun range(key: String, otherwise: Double) = can[key]?.jsonPrimitive?.double ?: otherwise
            val values = case["values"]?.jsonObject
            fun value(key: String) = values?.get(key)?.jsonPrimitive?.content
            val next = old.copy(
                isoMin = range("isoMin", old.isoMin.toDouble()).toInt(), isoMax = range("isoMax", old.isoMax.toDouble()).toInt(),
                shutterMinNs = range("shutterMinNs", old.shutterMinNs.toDouble()).toLong(),
                shutterMaxNs = range("shutterMaxNs", old.shutterMaxNs.toDouble()).toLong(),
                minFocusDistance = range("minFocusDistance", old.minFocusDistance.toDouble()).toFloat(),
                id = "new", supportsManualSensor = can("supportsManualSensor"), supportsManualWB = can("supportsManualWB"),
                supportsManualFocus = can("supportsManualFocus"), supportsAeLock = can("supportsAeLock"),
                supportsAwbLock = can("supportsAwbLock"), supportsAfLock = can("supportsAfLock"),
            )
            val target = FakeTarget(listOf(old, next), old)
            val controls = PhoneControls(target)
            fun apply(action: String, vararg params: Pair<String, String>) =
                assertEquals(true, controls.apply(action, params.toMap()).ok, "$name: $action")

            val before = case["before"]!!.jsonObject.mapValues { it.value.jsonPrimitive.content }
            when (before["exposure"]) {
                "manual" -> apply("exposure", "iso" to (value("iso") ?: "400"), "shutter" to (value("shutter_ns") ?: "8000000"))
                "hold" -> apply("ae_lock", "value" to "1")
            }
            when (before["wb"]) {
                "manual" -> apply("wb_kelvin", "kelvin" to "4000")
                "hold" -> apply("awb_lock", "value" to "1")
            }
            when (before["focus"]) {
                "manual" -> {
                    apply("focus_mode", "value" to "manual")
                    value("focus_distance")?.let { apply("focus_distance", "value" to it) }
                }
                "hold" -> apply("af_lock", "value" to "1")
                "point" -> apply("focus_point", "x" to "0.5", "y" to "0.5")
            }
            if (case["meter"]?.jsonPrimitive?.boolean == true) apply("meter_point", "x" to "0.5", "y" to "0.5")

            fun modes() = target.snapshot().let { s ->
                mapOf(
                    "exposure" to if (s.aeLock) "hold" else if (s.iso != null) "manual" else "auto",
                    "wb" to if (s.awbLock) "hold" else if (s.wbMode != PhoneControls.WB_MODE_AUTO) "manual" else "auto",
                    "focus" to if (s.afLock) "hold" else if (s.focusMode == "continuous") "auto" else s.focusMode,
                )
            }
            assertEquals(before, modes(), "$name: set up")
            val revs = controls.state().revs

            apply("camera", "id" to "new")

            val after = before + case["after"]!!.jsonObject.mapValues { it.value.jsonPrimitive.content }
            assertEquals(after, modes(), name)
            val moved = controls.state().revs.filter { (group, rev) -> group != ControlGroup.LENS && rev != revs[group] }.keys.map { it.wire }
            assertEquals(case["moved"]!!.jsonArray.map { it.jsonPrimitive.content }, moved, "$name: moved")
            assertEquals(false, target.snapshot().hasMeterPoint, "$name: metering point")
            case["kept"]?.jsonObject?.let { kept ->
                fun want(key: String) = kept[key]!!.jsonPrimitive.double
                val s = target.snapshot()
                assertEquals(want("iso"), s.iso!!.toDouble(), "$name: ISO")
                assertEquals(want("shutter_ns"), s.shutterNs!!.toDouble(), "$name: shutter")
                assertEquals(want("focus_distance"), s.focusDistance.toDouble(), "$name: focus distance")
            }
        }
    }
}
