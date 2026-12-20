package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.time.LocalDate
import java.time.LocalDateTime

class TasksTest {
    /** The desktop's own cases (model `util/due.rs` tests the same file). */
    @Test
    fun groups_match_the_desktops_fixture() {
        // Unit tests run in android/app.
        val fixture = File("../../tuxflow-model/tests/fixtures/due_buckets.tsv")
        assertTrue("fixture not found from ${File(".").absolutePath}", fixture.isFile)
        var cases = 0
        for (line in fixture.readLines().filter { it.isNotEmpty() && !it.startsWith("#") }) {
            val (today, date, group) = line.split('\t')
            assertEquals(line, group, Due.bucket(LocalDate.parse(date), LocalDate.parse(today)).key)
            cases++
        }
        assertTrue(cases > 20)
    }

    @Test
    fun state_parses_as_the_picker_prints_it() {
        val text = """{"exists":true,"state":{"format":1,"generation":7,"tasks":{
            "1":{"project":"/srv/app","title":"Renew","date":"2026-12-22","time":"09:00"},
            "2":{"project":"/srv/app","title":"Half"}}},
            "prompts":{"1":"Renew\n\n(This is task 1 …)"},"later":"ignored"}"""
        val s = HostSnapshot.parse(text)
        assertEquals(7, s.state.generation)
        assertTrue(s.state.tasks.getValue("1").valid)
        assertFalse("no date: left out, as the desktop does", s.state.tasks.getValue("2").valid)
        assertTrue(s.prompts.getValue("1").startsWith("Renew"))
        assertFalse(HostSnapshot.parse("""{"exists":false,"state":{"format":0,"generation":0,"tasks":{}}}""").exists)
    }

    /** The JSON model `host.rs` `Op` reads (serde tag "op", absent rather than null). */
    @Test
    fun ops_are_written_as_the_host_reads_them() {
        val add = TaskOp.Add("5", HostTask(project = "/srv/app", title = "Ship", date = "2026-12-22"))
        assertEquals(
            """{"ops":[{"op":"add_task","id":"5","task":{"project":"/srv/app","title":"Ship","date":"2026-12-22"}},""" +
                """{"op":"set_done","id":"5","done":"2026-12-20"},{"op":"set_done","id":"5","done":null},{"op":"remove_task","id":"5"}]}""",
            TaskOp.request(listOf(add, TaskOp.SetDone("5", "2026-12-20"), TaskOp.SetDone("5", null), TaskOp.Remove("5"))),
        )
    }

    @Test
    fun ops_show_before_the_host_answers() {
        val tasks = mapOf("1" to HostTask(project = "/a", title = "One", date = "2026-12-22"))
        assertEquals("2026-12-20", TaskOp.SetDone("1", "2026-12-20").appliedTo(tasks).getValue("1").done)
        assertEquals(tasks, TaskOp.SetDone("gone", "2026-12-20").appliedTo(tasks))
        assertEquals(tasks, TaskOp.Add("1", HostTask(title = "Other")).appliedTo(tasks))
        assertTrue(TaskOp.Remove("1").appliedTo(tasks).isEmpty())
    }

    @Test
    fun the_agenda_counts_groups_and_hints_as_the_desktop() {
        // Sunday 20 Dec 2026, 10:00.
        val now = LocalDateTime.of(2026, 12, 20, 10, 0)
        fun task(project: String, date: String, time: String? = null, done: String? = null) =
            HostTask(project = project, title = "t$date$time", date = date, time = time, done = done)
        val agenda = Agenda(
            mapOf(
                "late" to task("/a", "2026-12-18"),
                "early" to task("/a", "2026-12-20", "09:00"),
                "noon" to task("/a", "2026-12-20", "12:00"),
                "anytime" to task("/b", "2026-12-20"),
                "ticked" to task("/b", "2026-12-19", done = "2026-12-20"),
                "old" to task("/b", "2026-12-01", done = "2026-12-02"),
                "far" to task("/c", "2027-01-10"),
            ),
            now,
        )
        assertEquals(2, agenda.late)
        assertEquals(2, agenda.dueToday)
        assertEquals(listOf(Bucket.Overdue, Bucket.Today, Bucket.Later), agenda.groups.map { it.first })
        // Timed before untimed within a day; finished today still listed, older not.
        assertEquals(listOf("late", "ticked", "early", "noon", "anytime", "far"), agenda.listed.map { it.id })
        assertEquals("late", agenda.hintFor("/a")?.id)
        assertEquals("anytime", agenda.hintFor("/b")?.id)
        assertNull("three weeks off: not yet", agenda.hintFor("/c"))
        assertEquals("Overdue", Due.hintLabel(LocalDate.of(2026, 12, 20), java.time.LocalTime.of(9, 0), now))
        assertEquals("12:00", Due.hintLabel(LocalDate.of(2026, 12, 20), java.time.LocalTime.of(12, 0), now))
        assertEquals("Mon 21", Due.hintLabel(LocalDate.of(2026, 12, 21), null, now))
        val overdue = agenda.groups.first().second
        assertEquals("Overdue", agenda.heading(Bucket.Overdue, overdue))
        assertEquals("Earlier", agenda.heading(Bucket.Overdue, overdue.filter { it.id == "ticked" }))
    }
}
