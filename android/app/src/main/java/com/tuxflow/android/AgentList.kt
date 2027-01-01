package com.tuxflow.android

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/**
 * What `tuxflow-agents --json` prints (core `remote/agents.sh`, "The app's
 * half"). [protocol] is the version of this shape, which has not changed
 * since 1, so any server up to [PROTOCOL] is read; only a newer shape is
 * refused, as one this app would misread. What the server can DO is [can],
 * the modes it has: a feature is offered only where [has] says so.
 */
@Serializable
data class AgentList(val protocol: Int, val now: Long, val agents: List<Agent>, val can: List<String>? = null) {
    companion object {
        const val PROTOCOL = 3
        private val json = Json { ignoreUnknownKeys = true }

        fun parse(text: String): AgentList {
            val list = json.decodeFromString(serializer(), text)
            if (list.protocol > PROTOCOL) {
                throw RemoteError("The server's TuxFlow is newer than this app understands. Update this app.")
            }
            return list
        }

        /** What servers from before "can" had, by their protocol. */
        private fun before(protocol: Int): List<String> = when {
            protocol >= 3 -> listOf("attach", "start", "watch", "peek", "send")
            protocol == 2 -> listOf("attach", "start", "watch")
            else -> listOf("attach", "start")
        }
    }

    /** Whether the server's tuxflow-agents has `--[mode]`. */
    fun has(mode: String): Boolean = mode in (can ?: before(protocol))

    /**
     * Projects with their agents: those with an agent waiting on the user
     * first (what the app is usually opened for; the list has no card of
     * its own for them), then those with one that finished and has not been
     * looked at, then every other one with an agent running, so the active
     * projects stand together, then the stopped ones. The project whose
     * directory is [first] — the one last opened on the phone — leads its
     * part, so coming back from its terminal does not mean scrolling down to
     * it again, but once stopped it does not stay above the running ones.
     * Within each, the desktop sidebar's order where the server says it
     * (`rank`); projects without one (another machine's, or a server from
     * before ranks) after those, by name. Running comes before the rank
     * because the rank stands still while no desktop is open: a project
     * started from the phone sank back among the stopped ones.
     */
    fun projects(first: String? = null): List<Project> = agents.groupBy { it.project to it.dir }
        .map { (k, v) -> Project(k.first, k.second, v) }
        .sortedWith(
            compareBy<Project> { !it.waiting(now) }
                .thenBy { !it.finished(now) }
                .thenBy { it.running == 0 }
                .thenBy { it.dir != first }
                .thenBy { it.rank ?: Int.MAX_VALUE }
                .thenBy { it.name.lowercase() },
        )

    /**
     * [projects] narrowed to [query] as the desktop's sidebar filter narrows
     * its sidebar: a project whose name matches keeps every agent, otherwise
     * only the agents whose name or summary match, and a project left with
     * none is dropped. Case is ignored; a blank query keeps everything.
     */
    fun projects(query: String, first: String? = null): List<Project> {
        val q = query.trim()
        if (q.isEmpty()) return projects(first)
        return projects(first).mapNotNull { p ->
            if (p.name.contains(q, ignoreCase = true)) return@mapNotNull p
            val agents = p.agents.filter { it.title.contains(q, ignoreCase = true) || it.summary.contains(q, ignoreCase = true) }
            if (agents.isEmpty()) null else p.copy(agents = agents)
        }
    }

    fun waiting(): List<Agent> = agents.filter { it.needsUser(now) }

    fun finished(): List<Agent> = agents.filter { it.finished(now) }

    /**
     * Without the bells the user was there for: [until] says when each
     * session's terminal was last on screen here, on the server's clock. The
     * server drops a bell when an agent is opened, not one rung while it is.
     */
    fun seen(until: Map<String, Long>): AgentList =
        copy(agents = agents.map { if (it.rang > 0 && it.rang <= (until[it.session] ?: 0)) it.copy(rang = 0) else it })
}

/**
 * How an agent's last turn ended, by its own hooks (`tuxflow-host agents`):
 * Claude Code only, on a server whose TuxFlow keeps it. Without one, the
 * bell and the agent's output are all there is to go by.
 */
@Serializable
data class Turn(
    /** [FINISHED], [PAUSED], [NEEDS_YOU] or [FAILED]. */
    val state: String,
    /** What a finished turn left going: "1 shell still running". */
    val running: String? = null,
    /** What it asks, or what stopped it. */
    val reason: String? = null,
    /** A dialog holds it up now, whether or not it rang. */
    val blocked: Boolean = false,
) {
    companion object {
        const val FINISHED = "finished"
        const val PAUSED = "paused"
        const val NEEDS_YOU = "needs_you"
        const val FAILED = "failed"
    }
}

@Serializable
data class Agent(
    /** Its launch file, as `--start` takes it. */
    val file: String,
    val project: String,
    val dir: String,
    val title: String,
    val session: String,
    val running: Boolean,
    /** tmux session id (`$3`), as `--attach` takes it; running agents only. */
    val id: String? = null,
    val activity: Long = 0,
    val attached: Int = 0,
    /** What the agent titled its pane: Claude Code's conversation summary. */
    val summary: String = "",
    /** When its bell last rang and nobody has answered since, else 0. */
    val rang: Long = 0,
    /** Its project's place in the desktop's sidebar; absent when unknown. */
    val rank: Int? = null,
    /** Hash of its project's icon.png (`--icon`); absent while it has none. */
    val icon: String? = null,
    val resume: Boolean = false,
    val pick: Boolean = false,
    /** It can be started on a scheduled task (`--start … task <id>`). */
    val task: Boolean = false,
    /** Absent while the user's answer is the last thing that happened, and when not known. */
    val turn: Turn? = null,
) {
    /** Its bell is unanswered, and not one it rang while waiting on its own work. */
    val calls: Boolean get() = running && rang > 0 && turn?.state != Turn.PAUSED

    fun state(now: Long): AgentState = when {
        !running -> AgentState.Stopped
        turn?.state == Turn.FAILED -> AgentState.Failed
        turn?.blocked == true -> AgentState.Waiting
        calls && turn?.state != Turn.FINISHED -> AgentState.Waiting
        now - activity < WORKING_SECS -> AgentState.Working
        turn?.state == Turn.PAUSED || turn?.running != null -> AgentState.Background
        calls -> AgentState.Finished
        else -> AgentState.Idle
    }

    fun needsUser(now: Long): Boolean = when (state(now)) {
        AgentState.Waiting -> true
        // Seen or answered elsewhere, it keeps its mark but no longer calls.
        AgentState.Failed -> calls
        else -> false
    }

    /** Done, perhaps with a shell still going, and nobody has looked yet. */
    fun finished(now: Long): Boolean = calls && when (state(now)) {
        AgentState.Finished, AgentState.Background -> true
        else -> false
    }

    /** How its turn ended, in words; null when that is not known. */
    val outcome: String? get() = when (turn?.state) {
        Turn.FINISHED -> listOfNotNull("finished", turn.running).joinToString(", ")
        Turn.PAUSED -> "waiting on its own work"
        Turn.NEEDS_YOU -> listOfNotNull("needs you", turn.reason).joinToString(": ")
        Turn.FAILED -> listOfNotNull("stopped", turn.reason).joinToString(": ")
        else -> null
    }

    companion object {
        /** Output within this window = working; the picker's WORKING_SECS. */
        const val WORKING_SECS = 5
    }
}

/** [Background]: its turn is over, but something it started still runs. */
enum class AgentState { Waiting, Failed, Finished, Working, Background, Idle, Stopped }

data class Project(val name: String, val dir: String, val agents: List<Agent>) {
    val running: Int get() = agents.count { it.running }
    val rank: Int? get() = agents.firstNotNullOfOrNull { it.rank }
    val icon: String? get() = agents.firstNotNullOfOrNull { it.icon }

    /** Its directory among the launch lists, as `--icon` takes it. */
    val launchDir: String get() = agents.first().file.substringBefore('/')
    fun waiting(now: Long): Boolean = agents.any { it.needsUser(now) }
    fun finished(now: Long): Boolean = agents.any { it.finished(now) }
}

/** Something the server said no to, in words for the user. */
class RemoteError(message: String) : Exception(message)

/** "12s", "4m", "3h", "2d", as the picker shows ages. */
fun ago(seconds: Long): String = when {
    seconds < 60 -> "${seconds}s"
    seconds < 3600 -> "${seconds / 60}m"
    seconds < 86400 -> "${seconds / 3600}h"
    else -> "${seconds / 86400}d"
}
