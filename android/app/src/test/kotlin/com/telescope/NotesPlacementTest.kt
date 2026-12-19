package com.telescope

import com.telescope.NotesPlacement.Box
import com.telescope.NotesPlacement.Edge
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class NotesPlacementTest {
    private val margin = 40
    private val line = 150

    @Test
    fun `portrait and upside-down placement tracks punch holes, bezels, corners, and nearest cutout`() {
        val hole = Box(500, 30, 580, 110)
        val top = NotesPlacement.place(1080, 2400, NotesPlacement.lens(1080, 2400, listOf(hole), 0), margin, line)
        assertEquals(Edge.TOP, top.lensEdge, "top hole edge")
        assertEquals(110 + margin, top.readingTop)
        assertEquals(top.readingTop, top.column.top)
        assertEquals(Box(margin, 150, 1080 - margin, 2400 - margin), top.column)

        val cornerLens = NotesPlacement.lens(1440, 3000, listOf(Box(1200, 20, 1300, 120)), 0)
        assertEquals(1440 - margin, NotesPlacement.place(1440, 3000, cornerLens, margin, line).column.right, "corner pulls column")

        val bezel = NotesPlacement.place(1080, 1920, NotesPlacement.lens(1080, 1920, emptyList(), 0), margin, line)
        assertEquals(Edge.TOP, bezel.lensEdge, "no cutout assumes top bezel")
        assertEquals(margin, bezel.readingTop)

        val upsideDown = NotesPlacement.place(1080, 2400, NotesPlacement.lens(1080, 2400, emptyList(), 2), margin, line)
        assertEquals(Edge.BOTTOM, upsideDown.lensEdge, "upside down bottom edge")
        assertEquals(2400 - margin, upsideDown.column.bottom)
        assertEquals(2400 - margin - 3 * line, upsideDown.readingTop)

        val nearest = NotesPlacement.lens(1080, 2400, listOf(Box(400, 900, 600, 1000), Box(500, 0, 580, 90)), 0)
        assertEquals(Box(500, 0, 580, 90), nearest, "nearest cutout to edge wins")
    }

    @Test
    fun `landscape placement puts column beside lens and keeps low corner holes readable`() {
        val left = NotesPlacement.place(2400, 1080, NotesPlacement.lens(2400, 1080, listOf(Box(30, 500, 110, 580)), 1), margin, line)
        assertEquals(Edge.LEFT, left.lensEdge)
        assertEquals(110 + margin, left.column.left)
        assertEquals(540 - line / 2, left.readingTop)
        assertTrue(left.column.right - left.column.left <= 1080 - 2 * margin, "landscape column width capped")

        val right = NotesPlacement.place(2400, 1080, NotesPlacement.lens(2400, 1080, emptyList(), 3), margin, line)
        assertEquals(Edge.RIGHT, right.lensEdge)
        assertEquals(2400 - margin, right.column.right)

        val lowCorner = NotesPlacement.place(2400, 1080, NotesPlacement.lens(2400, 1080, listOf(Box(30, 950, 110, 1030)), 1), margin, line)
        assertEquals(Edge.LEFT, lowCorner.lensEdge)
        assertEquals(540, lowCorner.readingTop, "low corner hole clamps reading line halfway up")
        assertTrue(lowCorner.column.bottom - lowCorner.readingTop >= 3 * line)
    }
}
