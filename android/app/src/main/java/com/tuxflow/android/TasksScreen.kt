package com.tuxflow.android

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DatePicker
import androidx.compose.material3.DatePickerDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TimePicker
import androidx.compose.material3.rememberDatePickerState
import androidx.compose.material3.rememberTimePickerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.time.Instant
import java.time.LocalDate
import java.time.LocalTime
import java.time.ZoneOffset

// The host's tasks on the phone (design/host-owned-state.md, "The phone"):
// the agenda, the due line under each project, a task's sheet and Add. The
// rules are the desktop's (Tasks.kt ports them); only the drawing is here.

/**
 * The header's calendar, in a ring like the search button: a red dot while
 * something is overdue, a gold one while something is due today.
 */
@Composable
internal fun TasksButton(agenda: Agenda?, onClick: () -> Unit) {
    val dot = when {
        agenda == null -> null
        agenda.late > 0 -> Tf.Crashed
        agenda.dueToday > 0 -> Tf.Remote
        else -> null
    }
    val label = when {
        agenda == null -> "Tasks"
        agenda.late > 0 -> "Tasks, ${agenda.late} overdue"
        agenda.dueToday > 0 -> "Tasks, ${agenda.dueToday} due today"
        else -> "Tasks"
    }
    Box(
        Modifier.size(44.dp).clip(CircleShape).border(1.dp, Color(0x1FFFFFFF), CircleShape)
            .clickable(role = Role.Button, onClickLabel = label, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.size(18.dp)) {
            val w = size.width
            val stroke = 1.8.dp.toPx()
            val top = w * 0.18f
            drawRoundRect(
                Tf.Text,
                topLeft = Offset(stroke / 2, top),
                size = androidx.compose.ui.geometry.Size(w - stroke, w - top - stroke / 2),
                cornerRadius = CornerRadius(3.dp.toPx()),
                style = Stroke(stroke),
            )
            drawLine(Tf.Text, Offset(0f, w * 0.42f), Offset(w, w * 0.42f), strokeWidth = stroke)
            for (x in listOf(w * 0.3f, w * 0.7f)) {
                drawLine(Tf.Text, Offset(x, 0f), Offset(x, top + stroke), strokeWidth = stroke, cap = StrokeCap.Round)
            }
        }
        if (dot != null) {
            Box(Modifier.align(Alignment.TopEnd).offset((-7).dp, 7.dp).size(9.dp).clip(CircleShape).background(dot))
        }
    }
}

/** Under a project's name: its next task, once overdue or within the week. */
@Composable
internal fun DueLine(entry: TaskEntry, agenda: Agenda, onClick: () -> Unit) {
    val t = entry.task
    val late = t.isLate(agenda.now)
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button, onClickLabel = "Open the task", onClick = onClick)
            .padding(start = 43.dp, end = 14.dp, top = 1.dp, bottom = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            buildAnnotatedString {
                withStyle(SpanStyle(color = if (late) Tf.Crashed else Tf.Remote, fontWeight = FontWeight.SemiBold)) {
                    append(Due.hintLabel(t.day!!, t.clock, agenda.now))
                }
                withStyle(SpanStyle(color = Tf.Secondary)) { append("  ${t.title}") }
            },
            fontSize = 12.5.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** The agenda, over the agent list (which keeps polling beneath it, the tasks with it). */
@Composable
internal fun AgendaScreen(model: AppModel) {
    BackHandler { model.closeAgenda() }
    val agenda = model.agenda
    Column(Modifier.fillMaxSize().background(Tf.Ground).safeDrawingPadding()) {
        Row(Modifier.padding(start = 4.dp, end = 12.dp, top = 12.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            BackButton(Modifier.size(48.dp)) { model.closeAgenda() }
            Text("Tasks", color = Tf.Text, fontSize = 24.sp, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
            if (agenda != null) Pill("Add") { model.startAdding() }
        }
        when {
            !model.hasTasks && model.list != null -> Note(
                "No tasks on ${model.server?.label ?: "this server"}",
                "Tasks live on the server once an up-to-date TuxFlow on your desktop has opened its projects there. That needs an x86_64 server.",
            )
            agenda == null -> Note(
                "No tasks here yet",
                "Open this server's projects in TuxFlow on your desktop once: it moves their tasks here.",
            )
            agenda.listed.isEmpty() -> Note("Nothing scheduled", "Add a task, or schedule one from the desktop or an agent.")
            else -> LazyColumn(Modifier.fillMaxSize().padding(horizontal = 16.dp)) {
                for ((bucket, entries) in agenda.groups) {
                    item(key = bucket.key) {
                        val red = bucket == Bucket.Overdue && agenda.open(entries) > 0
                        Row(Modifier.padding(start = 4.dp, top = 14.dp, bottom = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                agenda.heading(bucket, entries),
                                color = if (red) Tf.Crashed else Tf.Secondary,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.SemiBold,
                                modifier = Modifier.weight(1f),
                            )
                            val open = agenda.open(entries)
                            if (open > 0) Text("$open", color = Tf.Dim, fontSize = 12.sp)
                        }
                    }
                    items(entries, key = { it.id }) { e -> TaskRow(model, agenda, e) }
                }
                item { Spacer(Modifier.height(16.dp)) }
            }
        }
    }
}

@Composable
private fun Note(title: String, body: String) {
    Column(Modifier.fillMaxSize().padding(36.dp), verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
        Text(title, color = Tf.Text, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        Spacer(Modifier.height(8.dp))
        Text(body, color = Tf.Secondary, fontSize = 13.5.sp, lineHeight = 20.sp)
    }
}

@Composable
private fun TaskRow(model: AppModel, agenda: Agenda, e: TaskEntry) {
    val t = e.task
    val late = t.isLate(agenda.now)
    Row(
        Modifier.fillMaxWidth().padding(vertical = 3.dp).clip(RoundedCornerShape(14.dp)).background(Tf.Card)
            .border(1.dp, Tf.Hairline, RoundedCornerShape(14.dp))
            .clickable(role = Role.Button, onClick = { model.openTask(e.id) })
            .padding(end = 14.dp, top = 6.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Check(t.isDone) { model.setDone(e.id, !t.isDone) }
        Column(Modifier.weight(1f)) {
            Text(
                t.title,
                color = if (t.isDone) Tf.Dim else Tf.Text,
                fontSize = 14.5.sp,
                fontWeight = FontWeight.SemiBold,
                textDecoration = if (t.isDone) TextDecoration.LineThrough else null,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                buildAnnotatedString {
                    withStyle(SpanStyle(color = if (late) Tf.Crashed else Tf.Secondary)) {
                        append(Due.whenLabel(t.day!!, t.clock, agenda.now.toLocalDate()))
                    }
                    withStyle(SpanStyle(color = Tf.Remote)) { append("  ·  ${model.projectName(t.project)}") }
                },
                fontSize = 12.5.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            t.notesLine?.let { Text(it, color = Tf.Dim, fontSize = 12.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
    }
}

/** A round tick box with a 48 dp target: ticks off, or opens again. */
@Composable
private fun Check(done: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.size(48.dp).clickable(role = Role.Checkbox, onClickLabel = if (done) "Open again" else "Done", onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.size(20.dp)) {
            val r = size.minDimension / 2
            if (done) {
                drawCircle(Tf.Idle, radius = r)
                drawLine(Tf.OnIdle, Offset(size.width * 0.28f, size.height * 0.52f), Offset(size.width * 0.44f, size.height * 0.68f), strokeWidth = 2.dp.toPx(), cap = StrokeCap.Round)
                drawLine(Tf.OnIdle, Offset(size.width * 0.44f, size.height * 0.68f), Offset(size.width * 0.74f, size.height * 0.34f), strokeWidth = 2.dp.toPx(), cap = StrokeCap.Round)
            } else {
                drawCircle(Tf.Secondary, radius = r - 0.9.dp.toPx(), style = Stroke(1.8.dp.toPx()))
            }
        }
    }
}

/** One task: what it is, Done, Hand to a running agent of its project, Delete. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun TaskSheet(model: AppModel, id: String) {
    val agenda = model.agenda
    val t = model.tasks?.state?.tasks?.get(id)
    if (agenda == null || t == null || !t.valid) {
        // Deleted meanwhile (another machine, or a refusal read back).
        LaunchedEffect(id) { model.closeTask() }
        return
    }
    var confirmDelete by rememberSaveable { mutableStateOf(false) }
    ModalBottomSheet(onDismissRequest = { model.closeTask() }, containerColor = Tf.Raised) {
        // Scrolls: long notes and a button per agent can outgrow a screen on its side.
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(t.title, color = Tf.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            val late = t.isLate(agenda.now)
            Text(
                buildAnnotatedString {
                    withStyle(SpanStyle(color = if (late) Tf.Crashed else Tf.Secondary)) {
                        append(Due.dayLabel(t.day!!, agenda.now.toLocalDate()))
                        t.clock?.let { append(" · ${Due.TIME.format(it)}") }
                        if (late) append(" · overdue")
                    }
                    withStyle(SpanStyle(color = Tf.Remote)) { append("  ·  ${model.projectName(t.project)}") }
                },
                fontSize = 13.sp,
            )
            t.notes?.let { Body(it) }
            Spacer(Modifier.height(4.dp))
            SheetAction(if (t.isDone) "↺" else "✓", if (t.isDone) "Open again" else "Done", if (t.isDone) "Back on the agenda" else "Ticked off on every machine") {
                model.setDone(id, !t.isDone)
                model.closeTask()
            }
            if (!t.isDone) {
                val (running, stopped) = model.list?.agents?.filter { it.dir == t.project }.orEmpty().partition { it.running }
                val startable = stopped.filter { it.task }
                if (running.isEmpty() && startable.isEmpty()) {
                    Text("Start an agent in ${model.projectName(t.project)} to hand this task to it.", color = Tf.Dim, fontSize = 12.5.sp, modifier = Modifier.padding(4.dp))
                }
                for (a in running) {
                    SheetAction("→", "Hand to ${a.title}", a.summary.ifBlank { "Typed into it, with how to tick it off" }) { model.handTask(id, a) }
                }
                for (a in startable) {
                    SheetAction("▶", "Start ${a.title} with this task", "New conversation, works on it right away") { model.startWithTask(id, a) }
                }
            }
            SheetAction("✕", "Delete", "From the server, for every machine", danger = true) { confirmDelete = true }
        }
    }
    if (confirmDelete) {
        AlertDialog(
            onDismissRequest = { confirmDelete = false },
            containerColor = Tf.Raised,
            title = { Text("Delete this task?", color = Tf.Text) },
            text = { Text("\"${t.title}\" leaves the schedule on every machine.", color = Tf.Secondary) },
            confirmButton = {
                TextButton(onClick = {
                    confirmDelete = false
                    model.removeTask(id)
                }) { Text("Delete", color = Tf.Crashed) }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = false }) { Text("Cancel", color = Tf.Text) } },
        )
    }
}

@Composable
private fun SheetAction(glyph: String, label: String, hint: String, danger: Boolean = false, onClick: () -> Unit) {
    val accent = if (danger) Tf.Crashed else Tf.Remote
    Row(
        Modifier.fillMaxWidth().heightIn(min = 60.dp).clip(RoundedCornerShape(14.dp)).background(Tf.Chip)
            .clickable(role = Role.Button, onClick = onClick).padding(horizontal = 14.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(34.dp).clip(RoundedCornerShape(10.dp)).background(accent.copy(alpha = 0.14f)), contentAlignment = Alignment.Center) {
            Text(glyph, color = accent, fontWeight = FontWeight.Bold)
        }
        Spacer(Modifier.width(14.dp))
        Column {
            Text(label, color = if (danger) accent else Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(hint, color = Tf.Secondary, fontSize = 12.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** A new task: project, title, notes, a day from Android's date picker, a time or none. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun AddTaskSheet(model: AppModel, startProject: String) {
    val projects = model.taskProjects()
    if (projects.isEmpty()) {
        LaunchedEffect(Unit) { model.cancelAdding() }
        return
    }
    val today = LocalDate.now()
    var project by rememberSaveable { mutableStateOf(startProject.takeIf { s -> projects.any { it.first == s } } ?: projects.first().first) }
    var title by rememberSaveable { mutableStateOf("") }
    var notes by rememberSaveable { mutableStateOf("") }
    var day by rememberSaveable { mutableStateOf(today.toString()) }
    var time by rememberSaveable { mutableStateOf<String?>(null) }
    var pickingDay by rememberSaveable { mutableStateOf(false) }
    var pickingTime by rememberSaveable { mutableStateOf(false) }
    val date = LocalDate.parse(day)
    ModalBottomSheet(onDismissRequest = { model.cancelAdding() }, containerColor = Tf.Raised) {
        Column(Modifier.padding(horizontal = 16.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("New task", color = Tf.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for ((dir, name) in projects) Chip(name, dir == project) { project = dir }
            }
            OutlinedTextField(
                title,
                { title = it },
                label = { Text("Title") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                modifier = Modifier.fillMaxWidth(),
                colors = fieldColors(),
            )
            OutlinedTextField(
                notes,
                { notes = it },
                label = { Text("Notes (optional)") },
                minLines = 2,
                maxLines = 5,
                keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
                modifier = Modifier.fillMaxWidth(),
                colors = fieldColors(),
            )
            Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Chip("Today", date == today) { day = today.toString() }
                Chip("Tomorrow", date == today.plusDays(1)) { day = today.plusDays(1).toString() }
                val other = date != today && date != today.plusDays(1)
                Chip(if (other) Due.dayLabel(date, today) else "Pick a day…", other) { pickingDay = true }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Chip("Any time", time == null) { time = null }
                Chip(time ?: "At a time…", time != null) { pickingTime = true }
            }
            Spacer(Modifier.height(2.dp))
            Primary("Add", Modifier.fillMaxWidth(), enabled = title.isNotBlank()) {
                model.addTask(project, title, notes, date, time?.let { LocalTime.parse(it, Due.TIME) })
            }
        }
    }
    if (pickingDay) {
        // The picker counts in UTC midnights; a LocalDate is just that day.
        val state = rememberDatePickerState(
            initialSelectedDateMillis = date.atStartOfDay(ZoneOffset.UTC).toInstant().toEpochMilli(),
            selectableDates = object : androidx.compose.material3.SelectableDates {
                override fun isSelectableDate(utcTimeMillis: Long): Boolean =
                    !Instant.ofEpochMilli(utcTimeMillis).atZone(ZoneOffset.UTC).toLocalDate().isBefore(today)
            },
        )
        DatePickerDialog(
            onDismissRequest = { pickingDay = false },
            confirmButton = {
                TextButton(onClick = {
                    state.selectedDateMillis?.let { day = Instant.ofEpochMilli(it).atZone(ZoneOffset.UTC).toLocalDate().toString() }
                    pickingDay = false
                }) { Text("OK") }
            },
            dismissButton = { TextButton(onClick = { pickingDay = false }) { Text("Cancel") } },
        ) { DatePicker(state) }
    }
    if (pickingTime) {
        val start = time?.let { LocalTime.parse(it, Due.TIME) } ?: LocalTime.of(9, 0)
        val state = rememberTimePickerState(start.hour, start.minute, is24Hour = true)
        AlertDialog(
            onDismissRequest = { pickingTime = false },
            containerColor = Tf.Raised,
            text = { TimePicker(state) },
            confirmButton = {
                TextButton(onClick = {
                    time = Due.TIME.format(LocalTime.of(state.hour, state.minute))
                    pickingTime = false
                }) { Text("OK") }
            },
            dismissButton = { TextButton(onClick = { pickingTime = false }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun Chip(label: String, on: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.heightIn(min = 40.dp).clip(RoundedCornerShape(20.dp))
            .background(if (on) Tf.Remote else Tf.Chip)
            .clickable(role = Role.RadioButton, onClick = onClick).padding(horizontal = 16.dp),
        contentAlignment = Alignment.Center,
    ) { Text(label, color = if (on) Tf.OnRemote else Tf.Text, fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold, maxLines = 1) }
}
