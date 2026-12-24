package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class TranscriptTest {
    @Test
    fun guesses_replace_each_other_and_utterances_add_up() {
        val t = Transcript()
        t.hear("fix")
        t.hear("fix the test")
        assertEquals("fix the test", t.text)
        assertTrue(t.end("Fix the tests."))
        t.hear("then")
        assertEquals("Fix the tests. then", t.text)
        assertTrue(t.end("Then push."))
        assertEquals("Fix the tests. Then push.", t.text)
    }

    @Test
    fun an_utterance_that_ends_without_a_result_keeps_its_last_guess() {
        val t = Transcript()
        t.hear("run the build")
        t.hear("")
        assertTrue(t.end(null))
        assertEquals("run the build", t.text)
        // Silence adds nothing, and says so.
        assertFalse(t.end(" "))
        assertEquals("run the build", t.text)
    }

    @Test
    fun a_line_break_never_reaches_the_terminal() {
        val t = Transcript()
        t.end("first line\nsecond\r\n line ")
        assertEquals("first line second line", t.text)
    }

    /** What a program's input holds after [keys], deleting one character per backspace. */
    private fun typed(keys: List<String>) = buildString {
        for (c in keys.joinToString("").codePoints().toArray()) {
            if (c == 0x7f) setLength(offsetByCodePoints(length, -1)) else appendCodePoint(c)
        }
    }

    @Test
    fun live_text_is_corrected_from_the_first_change_on() {
        val line = LiveText()
        assertEquals("fix the best", line.to("fix the best"))
        assertEquals("\u007f\u007f\u007f\u007ftest", line.to("fix the test"))
        assertEquals("", line.to("fix the test"))
        assertEquals(" now", line.to("fix the test now"))
    }

    @Test
    fun live_text_ends_as_the_last_guess() {
        val line = LiveText()
        val guesses = listOf("sta ces", "\u0160ta \u0107e\u0161.", "ok \uD83D\uDE00", "ok \uD83D\uDE01 done", "", "again ")
        val keys = mutableListOf<String>()
        for (g in guesses) {
            keys += line.to(g)
            assertEquals(g, typed(keys))
        }
    }

    @Test
    fun a_loose_accent_joins_its_letter() {
        val t = Transcript()
        t.end("c\u0301e")
        assertEquals("\u0107e", t.text)
    }
}
