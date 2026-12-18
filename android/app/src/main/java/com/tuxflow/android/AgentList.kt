package com.tuxflow.android

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

/**
 * What `tuxflow-agents --json` prints (core `remote/agents.sh`, "The app's
 * half"). [PROTOCOL] must match its APP_PROTOCOL; a server with an older or
 * newer picker is told so rather than misread.
 */
@Serializable
data class AgentList(val protocol: Int, val now: Long, val agents: List<Agent>) {
    companion object {
        const val PROTOCOL = 2
        private val json = Json { ignoreUnknownKeys = true }

        fun parse(text: String): AgentList {
            val list = json.decodeFromString(serializer(), text)
            if (list.protocol != PROTOCOL) {
                throw RemoteError(
                    "The server's tuxflow-agents speaks protocol ${list.protocol}, this app ${PROTOCOL}. " +
                        "Update ${if (list.protocol < PROTOCOL) "TuxFlow on the desktop" else "this app"}.",
                )
            }
            return list
        }
    }

    /** Projects with their agents, running projects first, then by name. */
    fun projects(): List<Project> = agents.groupBy { it.project to it.dir }
        .map { (k, v) -> Project(k.first, k.second, v) }
        .sortedWith(compareBy<Project> { it.running == 0 }.thenBy { it.name.lowercase() })

    fun waiting(): List<Agent> = agents.filter { it.state(now) == AgentState.Waiting }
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
    val resume: Boolean = false,
    val pick: Boolean = false,
) {
    fun state(now: Long): AgentState = when {
        !running -> AgentState.Stopped
        rang > 0 -> AgentState.Waiting
        now - activity < WORKING_SECS -> AgentState.Working
        else -> AgentState.Idle
    }

    companion object {
        /** Output within this window = working; the picker's WORKING_SECS. */
        const val WORKING_SECS = 5
    }
}

enum class AgentState { Waiting, Working, Idle, Stopped }

data class Project(val name: String, val dir: String, val agents: List<Agent>) {
    val running: Int get() = agents.count { it.running }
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
