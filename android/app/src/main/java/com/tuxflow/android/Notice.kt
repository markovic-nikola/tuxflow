package com.tuxflow.android

/**
 * What the bar over an open terminal says about the OTHER agents, since the
 * list that shows it is behind the terminal and nothing alerts while the app
 * is on screen: [name] and [what] it wants, then how many [more] have
 * finished. [agents] are all of them, those that need the user first, the
 * newest of each first.
 */
data class Notice(val name: String?, val what: String, val more: Int, val urgent: Boolean, val agents: List<Agent>) {
    companion object {
        /** Null when no agent but [open] waits to be looked at. */
        fun of(list: AgentList, open: Agent): Notice? {
            fun others(agents: List<Agent>) = agents.filter { it.session != open.session }.sortedByDescending { it.rang }
            val waiting = others(list.waiting())
            val finished = others(list.finished())
            // In the open project its name would say nothing new.
            fun name(a: Agent) = if (a.dir == open.dir) a.title else a.project
            val all = waiting + finished
            return when {
                waiting.size == 1 -> Notice(name(waiting[0]), "needs you", finished.size, true, all)
                waiting.isNotEmpty() -> Notice(null, "${waiting.size} need you", finished.size, true, all)
                finished.size == 1 -> Notice(name(finished[0]), "finished", 0, false, all)
                finished.isNotEmpty() -> Notice(null, "${finished.size} finished", 0, false, all)
                else -> null
            }
        }
    }

    /** [a] in the list of all of them: its project, and its own name where that alone is not enough. */
    fun label(a: Agent, open: Agent): String =
        if (a.dir == open.dir || agents.count { it.dir == a.dir } > 1) "${a.project} · ${a.title}" else a.project
}
