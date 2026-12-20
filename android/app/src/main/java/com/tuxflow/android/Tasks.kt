package com.tuxflow.android

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.put
import java.time.DayOfWeek
import java.time.LocalDate
import java.time.LocalDateTime
import java.time.LocalTime
import java.time.format.DateTimeFormatter
import java.time.temporal.ChronoUnit
import java.util.Locale

/**
 * The host's own tasks, as `tuxflow-agents --state` prints them (model
 * `host.rs` `Snapshot`, through `tuxflow-host get --prompts`). A task's
 * [HostTask.project] is its project's directory on the host, the [Agent.dir]
 * of that project's agents.
 */
@Serializable
data class HostSnapshot(
    val exists: Boolean,
    val state: HostState = HostState(),
    /** What handing each task to an agent types, by id (model `agent_prompt`). */
    val prompts: Map<String, String> = emptyMap(),
) {
    companion object {
        private val json = Json { ignoreUnknownKeys = true }

        fun parse(text: String): HostSnapshot = json.decodeFromString(serializer(), text)
    }
}

@Serializable
data class HostState(val format: Int = 0, val generation: Long = 0, val tasks: Map<String, HostTask> = emptyMap())

/** One task: model `config/schedule.rs` `Task`, every field defaulting as there. */
@Serializable
data class HostTask(
    val project: String = "",
    val title: String = "",
    val notes: String? = null,
    /** `2026-12-22`: the user's wall-clock day. */
    val date: String = "",
    /** `09:00`; null = any time that day. */
    val time: String? = null,
    /** The day it was ticked off; null = open. */
    val done: String? = null,
) {
    val day: LocalDate? get() = runCatching { LocalDate.parse(date) }.getOrNull()
    val clock: LocalTime? get() = time?.let { runCatching { LocalTime.parse(it, Due.TIME) }.getOrNull() }
    val isDone: Boolean get() = done != null

    /** Whole enough to show, as model `Task::valid`. */
    val valid: Boolean get() = project.isNotEmpty() && title.isNotBlank() && day != null

    fun isLate(now: LocalDateTime): Boolean = !isDone && day?.let { Due.isLate(it, clock, now) } == true

    /** The notes' first line, for a one-line row. */
    val notesLine: String? get() = notes?.lineSequence()?.map { it.trim() }?.firstOrNull { it.isNotEmpty() }
}

/**
 * A change sent with `--apply` (model `host.rs` `Op`, the ones a phone may
 * send: `Op::for_phone`). Dates are the phone's: the host never reads its
 * own clock.
 */
sealed interface TaskOp {
    data class Add(val id: String, val task: HostTask) : TaskOp
    data class SetDone(val id: String, val done: String?) : TaskOp
    data class Remove(val id: String) : TaskOp

    fun toJson(): JsonObject = when (this) {
        is Add -> buildJsonObject {
            put("op", "add_task")
            put("id", id)
            put("task", wire.encodeToJsonElement(task))
        }
        is SetDone -> buildJsonObject {
            put("op", "set_done")
            put("id", id)
            put("done", done?.let(::JsonPrimitive) ?: kotlinx.serialization.json.JsonNull)
        }
        is Remove -> buildJsonObject {
            put("op", "remove_task")
            put("id", id)
        }
    }

    /** What the host will make of it, shown before it answers. */
    fun appliedTo(tasks: Map<String, HostTask>): Map<String, HostTask> = when (this) {
        is Add -> if (id in tasks) tasks else tasks + (id to task)
        is SetDone -> tasks[id]?.let { tasks + (id to it.copy(done = done)) } ?: tasks
        is Remove -> tasks - id
    }

    companion object {
        /** Absent rather than null, as the desktop writes a task. */
        private val wire = Json { explicitNulls = false }

        fun request(ops: List<TaskOp>): String =
            JsonObject(mapOf("ops" to JsonArray(ops.map { it.toJson() as JsonElement }))).toString()

        /** A new task's id: creation time in nanoseconds, as the desktop names them. */
        fun newId(): String = (System.currentTimeMillis() * 1_000_000L + System.nanoTime() % 1_000_000L).toString()
    }
}

/** The agenda's groups, in the order they are listed: model `util/due.rs` `Bucket`. */
enum class Bucket(val key: String) {
    Overdue("overdue"),
    Today("today"),
    Tomorrow("tomorrow"),
    ThisWeek("this_week"),
    NextWeek("next_week"),
    Later("later"),
    ;

    fun title(today: LocalDate): String = when (this) {
        Overdue -> "Overdue"
        Today -> "Today · ${Due.dayShort(today)}"
        Tomorrow -> "Tomorrow · ${Due.dayShort(today.plusDays(1))}"
        ThisWeek -> "This week"
        NextWeek -> "Next week"
        Later -> "Later"
    }
}

/**
 * The calendar rules of model `util/due.rs`, ported: the groups are tested
 * against the same fixture as the Rust (`tuxflow-model/tests/fixtures/
 * due_buckets.tsv`), so the phone and the desktop group a task alike.
 */
object Due {
    val TIME: DateTimeFormatter = DateTimeFormatter.ofPattern("HH:mm")
    private val SHORT = DateTimeFormatter.ofPattern("EEE d MMM", Locale.ENGLISH)
    private val WITH_YEAR = DateTimeFormatter.ofPattern("EEE d MMM yyyy", Locale.ENGLISH)
    private val WEEKDAY_DAY = DateTimeFormatter.ofPattern("EEE d", Locale.ENGLISH)
    private val WEEKDAY = DateTimeFormatter.ofPattern("EEE", Locale.ENGLISH)

    /** Model `HINT_DAYS`: how far ahead a task shows under its project. */
    const val HINT_DAYS = 7L

    /** Weeks start on Monday, so on a Sunday "this week" is already empty. */
    fun bucket(date: LocalDate, today: LocalDate): Bucket {
        val days = ChronoUnit.DAYS.between(today, date)
        val weekEnd = 6L - (today.dayOfWeek.value - DayOfWeek.MONDAY.value)
        return when {
            days < 0 -> Bucket.Overdue
            days == 0L -> Bucket.Today
            days == 1L -> Bucket.Tomorrow
            days <= weekEnd -> Bucket.ThisWeek
            days <= weekEnd + 7 -> Bucket.NextWeek
            else -> Bucket.Later
        }
    }

    /** Past its time, or past its day when it has no time. */
    fun isLate(date: LocalDate, time: LocalTime?, now: LocalDateTime): Boolean =
        if (time != null) !date.atTime(time).isAfter(now) else date.isBefore(now.toLocalDate())

    fun dayShort(date: LocalDate): String = SHORT.format(date)

    /** "Mon 14 Dec", with the year once it is not the obvious one. */
    fun dayLabel(date: LocalDate, today: LocalDate): String =
        if (date.year != today.year && Math.abs(ChronoUnit.DAYS.between(today, date)) > 180) WITH_YEAR.format(date) else SHORT.format(date)

    /** A row's "when" inside its group, as model `when_label`. */
    fun whenLabel(date: LocalDate, time: LocalTime?, today: LocalDate): String {
        val clock = time?.let(TIME::format)
        val day = when (bucket(date, today)) {
            Bucket.Today, Bucket.Tomorrow -> return clock ?: "Any time"
            Bucket.ThisWeek, Bucket.NextWeek -> WEEKDAY_DAY.format(date)
            Bucket.Overdue, Bucket.Later -> dayLabel(date, today)
        }
        return if (clock != null) "$day · $clock" else day
    }

    /** The few words before a title under its project, as model `hint_label`. */
    fun hintLabel(date: LocalDate, time: LocalTime?, now: LocalDateTime): String {
        val clock = time?.let(TIME::format)
        if (isLate(date, time, now)) return "Overdue"
        return when {
            bucket(date, now.toLocalDate()) == Bucket.Today -> clock ?: "Today"
            clock != null -> "${WEEKDAY.format(date)} $clock"
            else -> WEEKDAY_DAY.format(date)
        }
    }
}

/** A task as the screens list it. */
data class TaskEntry(val id: String, val task: HostTask)

/**
 * What the screens show of the host's tasks at [now]: the digest the
 * desktop's chrome reads too (`schedule_counts`, `schedule_hints`), built
 * once per change rather than per frame.
 */
class Agenda(val tasks: Map<String, HostTask>, val now: LocalDateTime) {
    private val today: LocalDate = now.toLocalDate()
    private val todayText = today.toString()

    private val valid = tasks.filter { it.value.valid }.map { TaskEntry(it.key, it.value) }

    /** Earliest first; within a day, timed tasks before the untimed. */
    private val order = compareBy<TaskEntry>({ it.task.day }, { it.task.clock == null }, { it.task.clock })

    /** Every open task, plus those finished today (a mistaken tick undone in place). */
    val listed: List<TaskEntry> = valid.filter { it.task.done == null || it.task.done == todayText }.sortedWith(order)

    /** [listed] in its groups, empty groups left out. */
    val groups: List<Pair<Bucket, List<TaskEntry>>> =
        listed.groupBy { Due.bucket(it.task.day!!, today) }.toSortedMap().toList()

    /** Open tasks that are late, and open tasks due today that are not. */
    val late: Int = valid.count { it.task.isLate(now) }
    val dueToday: Int = valid.count { !it.task.isDone && it.task.day == today && !it.task.isLate(now) }

    /** The task to mention under a project ([dir]): its next open one, once overdue or near. */
    fun hintFor(dir: String): TaskEntry? = valid.filter { it.task.project == dir && !it.task.isDone }
        .minWithOrNull(order)
        ?.takeIf { ChronoUnit.DAYS.between(today, it.task.day) <= Due.HINT_DAYS }

    /** The open caption of a group: how many of its tasks are still to do. */
    fun open(entries: List<TaskEntry>): Int = entries.count { !it.task.isDone }

    /** Overdue with nothing left in it (ticked today) reads as "Earlier", as the desktop's agenda. */
    fun heading(bucket: Bucket, entries: List<TaskEntry>): String =
        if (bucket == Bucket.Overdue && open(entries) == 0) "Earlier" else bucket.title(today)
}
