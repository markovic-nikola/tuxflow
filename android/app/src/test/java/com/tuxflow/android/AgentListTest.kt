package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentListTest {
    private fun agent(project: String, running: Boolean, rank: Int? = null) =
        Agent(file = "$project/00-a.sh", project = project, dir = "/srv/$project", title = "claude", session = "tf-$project", running = running, rank = rank)

    @Test
    fun running_projects_come_first_each_part_in_the_desktop_sidebars_order() {
        val list = AgentList(
            protocol = 3,
            now = 0,
            agents = listOf(agent("alpha", true, rank = 3), agent("beta", false, rank = 0), agent("gamma", true, rank = 1), agent("eta", false, rank = 2), agent("zeta", true), agent("delta", false)),
        )
        assertEquals(listOf("gamma", "alpha", "zeta", "beta", "eta", "delta"), list.projects().map { it.name })
    }

    @Test
    fun without_ranks_running_projects_come_first_then_by_name() {
        val list = AgentList(protocol = 3, now = 0, agents = listOf(agent("b", false), agent("c", true), agent("a", false)))
        assertEquals(listOf("c", "a", "b"), list.projects().map { it.name })
    }

    @Test
    fun a_search_keeps_a_matching_project_whole_and_otherwise_the_matching_agents() {
        val shop = listOf(
            agent("webshop", true).copy(title = "claude", summary = "Fix the checkout total"),
            agent("webshop", true).copy(title = "codex", session = "tf-webshop-2", summary = "Gift cards"),
        )
        val list = AgentList(protocol = 3, now = 0, agents = shop + agent("blog", false))
        assertEquals(listOf("webshop" to 2), list.projects("WEB").map { it.name to it.agents.size })
        assertEquals(listOf("webshop" to listOf("codex")), list.projects("gift").map { p -> p.name to p.agents.map { it.title } })
        assertEquals(emptyList<String>(), list.projects("nothing").map { it.name })
        assertEquals(2, list.projects("  ").size)
    }

    @Test
    fun a_project_with_an_agent_waiting_comes_first_whatever_its_rank() {
        val list = AgentList(
            protocol = 3,
            now = 100,
            agents = listOf(agent("alpha", true, rank = 0), agent("beta", true, rank = 1).copy(rang = 90, activity = 90)),
        )
        assertEquals(listOf("beta", "alpha"), list.projects().map { it.name })
    }

    @Test
    fun the_project_last_opened_comes_first_below_a_waiting_one() {
        val list = AgentList(
            protocol = 3,
            now = 100,
            agents = listOf(
                agent("alpha", true, rank = 0),
                agent("beta", true, rank = 1).copy(rang = 90, activity = 90),
                agent("gamma", false, rank = 2),
                agent("delta", true, rank = 3),
            ),
        )
        assertEquals(listOf("beta", "delta", "alpha", "gamma"), list.projects(first = "/srv/delta").map { it.name })
        assertEquals(listOf("delta"), list.projects("del", first = "/srv/delta").map { it.name })
        assertEquals(listOf("beta", "alpha", "delta", "gamma"), list.projects(first = "/srv/gone").map { it.name })
    }

    @Test
    fun the_project_last_opened_leads_only_the_stopped_ones_once_stopped() {
        val list = AgentList(
            protocol = 3,
            now = 100,
            agents = listOf(agent("alpha", true, rank = 0), agent("beta", false, rank = 1), agent("gamma", true, rank = 2), agent("delta", false, rank = 3)),
        )
        assertEquals(listOf("alpha", "gamma", "delta", "beta"), list.projects(first = "/srv/delta").map { it.name })
    }

    @Test
    fun a_projects_icon_is_named_by_hash_and_fetched_by_its_launch_directory() {
        val text = """{"protocol":3,"can":["icon"],"now":0,"agents":[
            {"file":"0123456789abcdef/00-tf-claude-1.sh","project":"app","dir":"/srv/app","title":"claude","session":"tf-claude-1","running":false,"icon":"feedc0de00000000"},
            {"file":"fedcba9876543210/00-tf-claude-2.sh","project":"blog","dir":"/srv/blog","title":"claude","session":"tf-claude-2","running":false}]}"""
        val projects = AgentList.parse(text).projects().associateBy { it.name }
        assertEquals("feedc0de00000000", projects.getValue("app").icon)
        assertEquals("0123456789abcdef", projects.getValue("app").launchDir)
        assertEquals(null, projects.getValue("blog").icon)
    }

    private fun state(turn: Turn?, rang: Long = 0, activity: Long = 0) =
        agent("app", true).copy(turn = turn, rang = rang, activity = activity).state(now = 100)

    @Test
    fun what_an_agents_hooks_say_decides_what_its_bell_meant() {
        // Nothing but a bell to go by, as with Codex or an older server.
        assertEquals(AgentState.Waiting, state(null, rang = 90))
        assertEquals(AgentState.Idle, state(null))
        assertEquals(AgentState.Finished, state(Turn(Turn.FINISHED), rang = 90))
        assertEquals(AgentState.Idle, state(Turn(Turn.FINISHED)))
        assertEquals(AgentState.Waiting, state(Turn(Turn.NEEDS_YOU, reason = "Commit it?"), rang = 90))
        assertEquals(AgentState.Idle, state(Turn(Turn.NEEDS_YOU, reason = "Commit it?")))
        // A dialog holds it up before any bell.
        assertEquals(AgentState.Waiting, state(Turn(Turn.NEEDS_YOU, blocked = true)))
        assertEquals(AgentState.Failed, state(Turn(Turn.FAILED, reason = "server error"), activity = 99))
        assertEquals(AgentState.Background, state(Turn(Turn.FINISHED, running = "1 shell still running"), rang = 90))
        assertEquals(AgentState.Working, state(Turn(Turn.PAUSED), activity = 99))
        // A state from a newer server: the bell still counts.
        assertEquals(AgentState.Waiting, state(Turn("dreaming"), rang = 90))
    }

    @Test
    fun an_agent_waiting_on_its_own_work_calls_nobody() {
        val paused = agent("app", true).copy(turn = Turn(Turn.PAUSED), rang = 50)
        assertEquals(AgentState.Background, paused.state(100))
        assertEquals(listOf(false, false, false), listOf(paused.calls, paused.needsUser(100), paused.finished(100)))
        assertEquals("waiting on its own work", paused.outcome)
    }

    @Test
    fun waiting_projects_come_before_finished_ones_and_both_before_the_rest() {
        val list = AgentList(
            protocol = 3,
            now = 100,
            agents = listOf(
                agent("alpha", true, rank = 0),
                agent("beta", true, rank = 1).copy(turn = Turn(Turn.FINISHED, running = "1 shell still running"), rang = 50),
                agent("gamma", true, rank = 2).copy(turn = Turn(Turn.FAILED, reason = "server error"), rang = 50),
                // Looked at already: marked, but it stands where it belongs.
                agent("delta", true, rank = 3).copy(turn = Turn(Turn.FAILED, reason = "server error")),
            ),
        )
        assertEquals(listOf("gamma", "beta", "alpha", "delta"), list.projects().map { it.name })
        assertEquals(listOf(1, 1), listOf(list.waiting().size, list.finished().size))
    }

    @Test
    fun a_turn_is_read_as_the_server_prints_it() {
        val text = """{"protocol":3,"now":100,"agents":[{"file":"a/00.sh","project":"app","dir":"/srv/app","title":"claude",
            "session":"tf-claude-1","running":true,"id":"7","rang":50,
            "turn":{"state":"finished","running":"1 shell still running"}}]}"""
        val a = AgentList.parse(text).agents.single()
        assertEquals("finished, 1 shell still running", a.outcome)
        assertEquals(AgentState.Background, a.state(100))
    }

    @Test
    fun an_agent_starts_on_a_task_by_its_id_where_the_server_can() {
        fun agents(extra: String) = AgentList.parse(
            """{"protocol":3,"can":["start","tasks"],"now":0,"agents":[
            {"file":"0f/00-tf-a-1.sh","project":"a","dir":"/srv/a","title":"claude","session":"tf-a-1","running":false$extra}]}""",
        ).agents.single()
        val a = agents(""","task":true""")
        assertTrue(a.task)
        assertEquals("~/.local/bin/tuxflow-agents --start '0f/00-tf-a-1.sh' 'task' '18a1f'", Remote.startTaskCommand(a, "18a1f"))
        // A server from before it says nothing about it.
        assertFalse(agents("").task)
    }
}
