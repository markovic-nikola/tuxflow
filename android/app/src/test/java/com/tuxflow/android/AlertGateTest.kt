package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AlertGateTest {
    private val gate = AlertGate()

    private fun agent(session: String, rang: Long = 1) =
        Agent(file = "$session/00-a.sh", project = session, dir = "/srv/$session", title = "claude", session = session, running = true, rang = rang)

    @Test
    fun a_bell_alerts_while_the_app_is_off_screen() {
        assertTrue(gate.rang(agent("a")))
        gate.shown()
        gate.hidden(null)
        assertTrue(gate.rang(agent("a", rang = 2)))
        // Alerted already: nothing is left for the next time the user leaves.
        gate.shown()
        assertEquals(emptyList<Agent>(), gate.hidden(null))
    }

    @Test
    fun no_bell_alerts_on_screen_and_the_unanswered_come_back_on_leaving() {
        gate.shown()
        assertFalse(gate.rang(agent("a")))
        assertFalse(gate.rang(agent("b")))
        assertFalse(gate.rang(agent("a", rang = 2)))
        gate.forget("b")
        assertEquals(listOf(agent("a", rang = 2)), gate.hidden(null))
        // Once.
        gate.shown()
        assertEquals(emptyList<Agent>(), gate.hidden(null))
    }

    @Test
    fun the_agent_whose_terminal_was_open_has_been_seen() {
        gate.shown()
        gate.rang(agent("a"))
        gate.rang(agent("b"))
        assertEquals(listOf(agent("b")), gate.hidden(open = "a"))
    }
}
