package com.tuxflow.android

import org.junit.Assert.assertEquals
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
    fun a_projects_icon_is_named_by_hash_and_fetched_by_its_launch_directory() {
        val text = """{"protocol":3,"can":["icon"],"now":0,"agents":[
            {"file":"0123456789abcdef/00-tf-claude-1.sh","project":"app","dir":"/srv/app","title":"claude","session":"tf-claude-1","running":false,"icon":"feedc0de00000000"},
            {"file":"fedcba9876543210/00-tf-claude-2.sh","project":"blog","dir":"/srv/blog","title":"claude","session":"tf-claude-2","running":false}]}"""
        val projects = AgentList.parse(text).projects().associateBy { it.name }
        assertEquals("feedc0de00000000", projects.getValue("app").icon)
        assertEquals("0123456789abcdef", projects.getValue("app").launchDir)
        assertEquals(null, projects.getValue("blog").icon)
    }
}
