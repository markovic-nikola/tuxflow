package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class NoticeTest {
    private fun agent(project: String, title: String = "claude", rang: Long = 0, turn: String? = null) = Agent(
        file = "$project/$title.sh", project = project, dir = "/srv/$project", title = title, session = "tf-$project-$title",
        running = true, rang = rang, turn = turn?.let { Turn(it) },
    )

    private val open = agent("shop", rang = 90, turn = Turn.FINISHED)

    private fun notice(vararg others: Agent) = Notice.of(AgentList(protocol = 3, now = 100, agents = listOf(open) + others), open)

    private fun said(n: Notice?) = n?.let { listOfNotNull(it.name, it.what, "+${it.more}".takeIf { _ -> n.more > 0 }).joinToString(" ") }

    @Test
    fun the_open_agent_and_the_idle_ones_are_not_news() {
        assertNull(notice())
        assertNull(notice(agent("blog"), agent("api", rang = 50, turn = Turn.PAUSED)))
    }

    @Test
    fun one_is_named_and_several_are_counted() {
        val blog = agent("blog", rang = 50, turn = Turn.FINISHED)
        val api = agent("api", rang = 60, turn = Turn.FINISHED)
        assertEquals("blog finished", said(notice(blog)))
        assertEquals("2 finished", said(notice(blog, api)))
        assertEquals("docs needs you", said(notice(agent("docs", rang = 10))))
        assertEquals("2 need you", said(notice(agent("docs", rang = 10), agent("site", rang = 20))))
    }

    @Test
    fun one_that_needs_the_user_goes_first_and_the_finished_are_added() {
        val n = notice(agent("blog", rang = 50, turn = Turn.FINISHED), agent("api", rang = 60, turn = Turn.FINISHED), agent("docs", rang = 10))
        assertEquals("docs needs you +2", said(n))
        assertEquals(listOf("docs", "api", "blog"), n!!.agents.map { it.project })
    }

    @Test
    fun agents_of_one_project_are_told_apart() {
        val codex = agent("shop", "codex", rang = 50, turn = Turn.FINISHED)
        assertEquals("codex finished", said(notice(codex)))
        val n = notice(codex, agent("blog", rang = 9), agent("blog", "codex", rang = 8), agent("api", rang = 7))!!
        assertEquals(listOf("blog · claude", "blog · codex", "api", "shop · codex"), n.agents.map { n.label(it, open) })
    }

    @Test
    fun a_bell_rung_while_its_terminal_was_on_screen_was_seen() {
        val list = AgentList(protocol = 3, now = 100, agents = listOf(open, agent("blog", rang = 50)))
        assertEquals(listOf(0L, 50L), list.seen(mapOf(open.session to 90L)).agents.map { it.rang })
        // Rang again after the user left it.
        assertEquals(listOf(90L, 50L), list.seen(mapOf(open.session to 89L)).agents.map { it.rang })
    }
}
