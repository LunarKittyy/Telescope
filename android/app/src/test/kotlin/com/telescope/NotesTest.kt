package com.telescope

import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test

class NotesTest {
    private fun parse(vararg pairs: Pair<String, String>) = NotesCommand.parse(mapOf(*pairs))

    @Test
    fun `NotesCommand parses text, style, and scroll, rejects invalid inputs, and ignores camera controls`() {
        assertNull(parse("action" to "zoom", "ratio" to "2"), "camera control ignored")
        assertNull(parse(), "empty ignored")

        assertEquals(NotesCommand.Text("Hi\nthere\n"), parse("action" to "notes", "text" to "Hi\r\nthere\r"), "normalizes line endings")
        assertEquals(NotesCommand.Text(""), parse("action" to "notes", "text" to ""), "empty text")
        assertTrue(parse("action" to "notes") is NotesCommand.Refused, "missing text")
        assertTrue(parse("action" to "notes", "text" to "x".repeat(NotesCommand.TEXT_MAX_CHARS + 1)) is NotesCommand.Refused, "too long")

        assertEquals(NotesCommand.Style(120, 0, true), parse("action" to "notes_style", "size" to "500", "speed" to "-3", "playing" to "1"), "clamped style")
        assertEquals(NotesCommand.Style(null, 7, null), parse("action" to "notes_style", "speed" to "7"), "partial style")
        assertTrue(parse("action" to "notes_style", "size" to "big") is NotesCommand.Refused, "non-numeric size")
        assertTrue(parse("action" to "notes_style", "playing" to "yes") is NotesCommand.Refused, "invalid playing")

        assertEquals(NotesCommand.Scroll(1, false), parse("action" to "notes_scroll", "by" to "1"), "scroll forward")
        assertEquals(NotesCommand.Scroll(-2, false), parse("action" to "notes_scroll", "by" to "-2"), "scroll back")
        assertEquals(NotesCommand.Scroll(0, true), parse("action" to "notes_scroll", "to" to "top"), "scroll to top")
        assertTrue(parse("action" to "notes_scroll") is NotesCommand.Refused, "missing scroll target")
        assertTrue(parse("action" to "notes_scroll", "by" to "lots") is NotesCommand.Refused, "non-numeric scroll")
    }

    @Test
    fun `a style change keeps the text and the rest of the style`() {
        val state = NotesState(text = "Hello", sizeSp = 40, speed = 3, playing = false)
        val after = state.after(NotesCommand.Style(null, null, true))
        assertEquals(NotesState(text = "Hello", sizeSp = 40, speed = 3, playing = true), after)
        assertTrue(after.scrolls)
        assertFalse(after.copy(speed = 0).scrolls)
        assertEquals("Bye", after.after(NotesCommand.Text("Bye")).text)
    }

    @Test
    fun `NotesLines finds non-blank line starts and steps cleanly between them`() {
        assertEquals(listOf(0, 7, 14), NotesLines.starts("Hello\n\nthere\n\nfriend\n   \n"), "line starts")
        assertEquals(emptyList<Int>(), NotesLines.starts("\n\n"), "blank lines")

        val tops = listOf(0, 120, 400, 520)
        assertEquals(120, NotesLines.target(tops, 0, 1))
        assertEquals(400, NotesLines.target(tops, 130, 1))
        assertEquals(520, NotesLines.target(tops, 0, 10))
        assertEquals(520, NotesLines.target(tops, 520, 1))
        assertEquals(120, NotesLines.target(tops, 130, -1))
        assertEquals(0, NotesLines.target(tops, 120, -1))
        assertEquals(0, NotesLines.target(tops, 400, -5))
        assertEquals(77, NotesLines.target(emptyList(), 77, 1))
    }
}

class NotesBoardTest {
    private val heard = mutableListOf<String>()
    private val listener = object : NotesBoard.Listener {
        override fun onNotes(state: NotesState) { heard.add("notes:${state.text}") }
        override fun onScroll(by: Int, toTop: Boolean) { heard.add("scroll:$by:$toTop") }
    }

    @BeforeEach
    fun setUp() {
        NotesBoard.post = { it() }
        NotesBoard.clear()
        NotesBoard.addListener(listener)
        heard.clear()
    }

    @AfterEach
    fun tearDown() {
        NotesBoard.removeListener(listener)
        NotesBoard.clear()
        NotesBoard.setShown(false)
    }

    @Test
    fun `NotesBoard gates opening on stream and screen state and handles new text, style, and blank clearing`() {
        NotesBoard.dismissed = true
        assertTrue(NotesBoard.apply(NotesCommand.Text("Line one")), "new text requests screen")
        assertFalse(NotesBoard.dismissed, "new text clears dismissed")
        assertTrue(NotesBoard.wantsScreen)
        assertFalse(NotesBoard.apply(NotesCommand.Style(60, null, null)), "style alone does not open screen")
        assertEquals(60, NotesBoard.state.sizeSp)
        assertEquals(listOf("notes:Line one", "notes:Line one"), heard)

        assertFalse(NotesBoard.opensNow(streaming = false, previewUp = false, inFront = true), "not streaming")
        assertFalse(NotesBoard.opensNow(streaming = true, previewUp = true, inFront = true), "preview up")
        assertFalse(NotesBoard.opensNow(streaming = true, previewUp = false, inFront = false), "not in front")
        assertTrue(NotesBoard.opensNow(streaming = true, previewUp = false, inFront = true), "opens when ready")
        NotesBoard.setShown(true)
        assertFalse(NotesBoard.opensNow(streaming = true, previewUp = false, inFront = true), "already shown")
        NotesBoard.setShown(false)
        NotesBoard.dismissed = true
        assertFalse(NotesBoard.opensNow(streaming = true, previewUp = false, inFront = true), "dismissed with Back")

        assertFalse(NotesBoard.apply(NotesCommand.Text("  ")), "blank text clears notes")
        assertFalse(NotesBoard.hasNotes)
        assertFalse(NotesBoard.wantsScreen)
    }

    @Test
    fun `NotesBoard forwards scroll events and clears text while keeping style on stream end`() {
        NotesBoard.apply(NotesCommand.Text("A\nB"))
        heard.clear()
        NotesBoard.apply(NotesCommand.Scroll(1, false))
        assertEquals(listOf("scroll:1:false"), heard, "scroll forwarded")
        assertEquals("A\nB", NotesBoard.state.text, "scroll leaves text intact")

        NotesBoard.apply(NotesCommand.Style(80, 5, true))
        NotesBoard.clear()
        assertFalse(NotesBoard.hasNotes, "clear empties notes")
        assertEquals(80, NotesBoard.state.sizeSp, "clear keeps style")
        assertEquals("notes:", heard.last())
    }
}
