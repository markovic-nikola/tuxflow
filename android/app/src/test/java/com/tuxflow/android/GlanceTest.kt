package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GlanceTest {
    private fun agent(project: String, activity: Long = 0, rang: Long = 0, running: Boolean = true) = Agent(
        file = "$project/00-a.sh", project = project, dir = "/srv/$project", title = "claude", session = "tf-$project",
        running = running, activity = activity, rang = rang, summary = "Something private",
    )

    private fun glance(vararg agents: Agent) = Glance.of(AgentList(protocol = 1, now = 100, agents = agents.toList()), delaySecs = 30)

    @Test
    fun nothing_shows_while_nothing_works_or_waits() {
        assertNull(glance())
        assertNull(glance(agent("idle", activity = 10), agent("stopped", activity = 99, running = false)))
        // Rang a moment ago: not a bell gone unanswered yet.
        assertNull(glance(agent("shop", activity = 90, rang = 90)))
    }

    @Test
    fun working_agents_are_counted_and_one_alone_is_named() {
        assertEquals(Glance("shop is working", "claude", "1 busy", "tf-shop"), glance(agent("shop", activity = 99), agent("blog")))
        assertEquals(Glance("2 agents working", "shop, blog", "2 busy", null), glance(agent("shop", activity = 99), agent("blog", activity = 98)))
    }

    @Test
    fun one_that_needs_the_user_goes_before_the_working_ones() {
        assertEquals(
            Glance("shop needs you", "claude · 1 working", "1 wait", "tf-shop"),
            glance(agent("blog", activity = 99), agent("shop", activity = 50, rang = 50)),
        )
        assertEquals(
            Glance("2 agents need you", "blog, shop", "2 wait", "tf-blog"),
            glance(agent("shop", rang = 50), agent("blog", rang = 60)),
        )
    }

    @Test
    fun what_an_agent_says_stays_off_the_lock_screen_and_the_chip_fits() {
        for (g in listOf(glance(agent("a", activity = 99)), glance(agent("a", rang = 9)), glance(agent("a", rang = 9), agent("b", rang = 9)))) {
            assertTrue(g.toString(), "private" !in g.toString() && g!!.chip.length <= 7)
        }
    }

    @Test
    fun a_finished_agent_is_not_said_to_need_the_user() {
        val done = agent("shop", rang = 50).copy(turn = Turn(Turn.FINISHED))
        assertEquals(Glance("shop finished", "claude · 1 working", "1 done", "tf-shop"), glance(done, agent("blog", activity = 99)))
        assertEquals("blog needs you", glance(done, agent("blog", rang = 50))?.title)
        // Waiting on its own work: it rang, but there is nothing to do.
        assertNull(glance(agent("shop", rang = 50).copy(turn = Turn(Turn.PAUSED))))
    }
}
