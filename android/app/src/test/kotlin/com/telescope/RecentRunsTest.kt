package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class RecentRunsTest {
    @Test
    fun `keeps newest three runs, round-trips through file text, and decodes empty as none`() {
        var runs = emptyList<String>()
        for (i in 1..5) runs = RecentRuns.add(runs, "run $i\n")
        assertEquals(listOf("run 5", "run 4", "run 3"), runs, "newest three")

        val stored = listOf("Stream ended: a\nCurrent state: Idle", "Stream ended: b\n  Idle -> Stopping")
        assertEquals(stored, RecentRuns.decode(RecentRuns.encode(stored)), "round trip")
        assertEquals(emptyList<String>(), RecentRuns.decode(""), "empty text")
    }

    @Test
    fun `report deduplicates matching camera lists and leaves a lone live report untouched`() {
        assertEquals("live\n", RecentRuns.report("live\n", emptyList()), "no previous runs")
        val cams = "Cameras:\n  0 Back: LEVEL_3\n  1 Front: FULL\n"
        val fewer = "Cameras:\n  0 Back: LEVEL_3\n"
        val live = "Current state: Streaming\n$cams"
        val report = RecentRuns.report(live, listOf("Stream ended: a\n$cams".trimEnd(),
            "Stream ended: b\n$fewer".trimEnd(), "Stream ended: c\n$cams".trimEnd()))
        assertEquals(live + "\nPrevious streams, newest first:\n\n" +
            "Stream ended: a\nCameras: same as above\n\n" +
            "Stream ended: b\n${fewer.trimEnd()}\n\n" +
            "Stream ended: c\n${cams.trimEnd()}\n", report, "deduplicated report")
    }
}
