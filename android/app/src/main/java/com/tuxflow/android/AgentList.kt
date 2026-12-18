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
