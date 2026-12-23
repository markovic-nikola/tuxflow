package com.tuxflow.android

/**
 * What the agents are up to, in the few words a Live Update has room for
 * (Android 16; Xiaomi may draw it in its island): [chip] in the status bar,
 * the rest when it is opened. Projects are named and nothing an agent said
 * is quoted, since a Live Update always shows on the lock screen.
 */
data class Glance(val title: String, val text: String, val chip: String, val session: String?) {
    companion object {
        /**
         * Null when nothing works, waits or has just finished: then there is
         * nothing to show. A bell counts once unanswered for [delaySecs].
         */
        fun of(list: AgentList, delaySecs: Int): Glance? {
            fun due(agents: List<Agent>) = agents.filter { it.calls && list.now - it.rang >= delaySecs }.sortedByDescending { it.rang }
            val waiting = due(list.waiting())
            val finished = due(list.finished())
            val working = list.agents.filter { it.state(list.now) == AgentState.Working }
            val busy = "${working.size} working"
            // Always a number, and at most 7 characters: Android may cut a longer chip.
            val wait = "${waiting.size} wait"
            val work = "${working.size} busy"
            val done = "${finished.size} done"
            fun title(a: Agent) = if (working.isEmpty()) a.title else "${a.title} · $busy"
            return when {
                waiting.size == 1 -> Glance(
                    "${waiting[0].project} needs you",
                    title(waiting[0]),
                    wait,
                    waiting[0].session,
                )
                waiting.isNotEmpty() -> Glance("${waiting.size} agents need you", names(waiting), wait, waiting[0].session)
                finished.size == 1 -> Glance("${finished[0].project} finished", title(finished[0]), done, finished[0].session)
                finished.isNotEmpty() -> Glance("${finished.size} agents finished", names(finished), done, finished[0].session)
                working.size == 1 -> Glance("${working[0].project} is working", working[0].title, work, working[0].session)
                working.isNotEmpty() -> Glance("${working.size} agents working", names(working), work, null)
                else -> null
            }
        }

        private fun names(agents: List<Agent>) = agents.map { it.project }.distinct().joinToString(", ")
    }
}
