package com.telescope

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.float
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test
import java.io.File

// docs/lenses.json is also read by the desktop's lens_families_match_the_phones test in core/src/view.rs
class LensFixtureTest {
    private fun JsonElement.field(name: String): JsonElement? = jsonObject[name]?.takeIf { it !is JsonNull }
    private fun JsonElement.text(name: String): String? = field(name)?.jsonPrimitive?.content
    private fun JsonElement.number(name: String): Float? = field(name)?.jsonPrimitive?.float
    private fun JsonElement.list(name: String): List<JsonElement> = field(name)?.jsonArray.orEmpty()

    private fun camera(c: JsonElement) = CameraEntry(
        id = c.text("id")!!, logicalId = c.text("logicalId"), label = c.text("id")!!, hasOis = false, isoMin = 50, isoMax = 3200,
        shutterMinNs = 100_000L, shutterMaxNs = 1_000_000_000L,
        zoomRatioMax = c.number("zoomRatioMax") ?: 1f, cropZoomMax = c.number("cropZoomMax") ?: 1f,
        lensZooms = c.list("lensZooms").map { it.jsonPrimitive.float },
        facing = c.text("facing")!!, focalMm = c.field("focalMm")?.jsonPrimitive?.int ?: 0, lensKind = c.text("lensKind") ?: "",
    )

    private fun assertNear(want: List<Float>, got: List<Float>, what: String) {
        assertEquals(want.size, got.size, "$what: $got")
        want.zip(got).forEach { (w, g) -> assertEquals(w, g, 1e-4f, "$what: $got") }
    }

    @Test
    fun `lens families match the desktop's`() {
        val fixture = Json.parseToJsonElement(File("../../docs/lenses.json").readText())
        for (set in fixture.list("sets")) {
            val cameras = set.list("cameras").map(::camera)
            for (want in set.list("families")) {
                val what = "${set.text("name")} on ${want.text("current")}"
                val current = cameras.first { it.id == want.text("current") }
                val family = LensZoom.family(cameras, current)
                val main = want.text("main")
                if (main == null) {
                    assertNull(family, what)
                    continue
                }
                assertNotNull(family, what)
                family!!
                assertEquals(main, family.main.id, what)
                assertEquals(want.number("base")!!, family.baseOf(current), 1e-4f, what)
                val lenses = want.list("lenses").map { it.jsonArray }
                assertEquals(lenses.map { it[0].jsonPrimitive.content }, family.lenses.map { it.camera.id }, what)
                assertNear(lenses.map { it[1].jsonPrimitive.float }, family.lenses.map { it.base }, what)
                assertNear(want.list("stops").map { it.jsonPrimitive.float }, family.stops.map { it.zoom }, what)
                assertEquals(want.number("min")!!, family.min, 1e-4f, what)
                assertEquals(want.number("max")!!, family.max, 1e-4f, what)
                for (pick in want.list("picks").map { it.jsonArray }) {
                    val zoom = pick[0].jsonPrimitive.float
                    assertEquals(pick[1].jsonPrimitive.content, LensZoom.plan(family, zoom).camera.id, "$what at $zoom")
                }
            }
        }
    }
}
