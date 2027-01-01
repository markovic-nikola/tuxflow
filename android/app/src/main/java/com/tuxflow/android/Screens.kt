package com.tuxflow.android

import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.foundation.text.BasicTextField
import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.view.HapticFeedbackConstants
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withStyle
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.termux.view.TerminalView

@Composable
fun TuxFlowApp(model: AppModel) {
    BoxWithConstraints(
        Modifier
            .fillMaxSize()
            .background(Tf.Ground)
            // The keyboard is left out here and padded inside: measured with
            // it, a tablet stopped being wide the moment a field took focus,
            // which dropped the sidebar and the search box being typed into.
            .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout)),
    ) {
        val wide = Layout.wide(maxWidth.value, maxHeight.value)
        SideEffect { model.wide = wide }
        AppScreens(model, wide)
    }
}

@Composable
private fun AppScreens(model: AppModel, wide: Boolean) {
    Box(Modifier.fillMaxSize().imePadding()) {
        val s = model.screen
        val terminal = s as? Screen.Terminal
        // The list: on its own, or beside the terminal on a wide screen
        // unless the bar's toggle hid it.
        val listShown = s == Screen.Agents || (terminal != null && wide && model.sidebarShown)
        if (s != Screen.Setup) PollList(model, listShown)
        if (s == Screen.Setup) {
            SetupScreen(model)
        } else {
            // One Row in every mode, each pane behind its own `if`: Compose
            // keeps a call's state by where it is written, so the terminal's
            // view outlives the sidebar coming and going (and a rotation).
            Row(Modifier.fillMaxSize()) {
                if (listShown) {
                    Box(if (wide) Modifier.width(Layout.SIDEBAR_DP.dp).fillMaxHeight() else Modifier.weight(1f)) {
                        AgentsScreen(model)
                    }
                }
                if (listShown && wide) Box(Modifier.width(1.dp).fillMaxHeight().background(Tf.Hairline))
                if (terminal != null) {
                    Box(Modifier.weight(1f).fillMaxHeight()) {
                        // A view per session: picking another agent (or an alert)
                        // switches sessions, and the old view would stay bound to the old one.
                        key(terminal.session) { TerminalScreen(model, terminal, wide) }
                    }
                } else if (wide) {
                    Box(Modifier.weight(1f).fillMaxHeight()) {
                        CenterNote("Pick an agent", "Its terminal opens here, beside the list.", logo = true)
                    }
                }
            }
        }
        model.hostKey?.let { HostKeyDialog(model, it) }
        model.starting?.let { StartSheet(model, it) }
        if (model.agendaOpen && listShown) AgendaScreen(model)
        model.taskOpen?.let { TaskSheet(model, it) }
        model.adding?.let { AddTaskSheet(model, it) }
        if (model.settingsOpen) SettingsScreen(model)
    }
}

/**
 * Keeps the agent list fresh while the app is on screen: for the list
 * itself, or for what the bar of a terminal over it says of the others. One
 * effect for both, since one screen leaving would stop what the next has
 * just started; the list coming into view reads it anew at once.
 */
@Composable
private fun PollList(model: AppModel, listShown: Boolean) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle, listShown) {
        val obs = LifecycleEventObserver { _, e ->
            when (e) {
                Lifecycle.Event.ON_RESUME -> model.startPolling()
                Lifecycle.Event.ON_PAUSE -> model.stopPolling()
                else -> {}
            }
        }
        // Added while resumed, it is told ON_RESUME at once.
        lifecycle.addObserver(obs)
        onDispose {
            lifecycle.removeObserver(obs)
            model.stopPolling()
        }
    }
}

// ---- Setup -----------------------------------------------------------------

@Composable
private fun SetupScreen(model: AppModel) {
    val context = LocalContext.current
    val saved = model.server
    var step by rememberSaveable { mutableIntStateOf(1) }
    var host by rememberSaveable { mutableStateOf(saved?.host ?: "") }
    var user by rememberSaveable { mutableStateOf(saved?.user ?: "") }
    var port by rememberSaveable { mutableStateOf((saved?.port ?: 22).toString()) }
    BackHandler(enabled = step > 1 || saved != null) {
        if (step > 1) step-- else model.backToAgents()
    }
    Column(
        Modifier
            .fillMaxSize()
            .imePadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 20.dp, vertical = 24.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Image(painterResource(R.drawable.tuxflow_icon), contentDescription = null, modifier = Modifier.size(44.dp))
            Spacer(Modifier.width(12.dp))
            Column {
                Text("Set up TuxFlow", color = Tf.Text, fontSize = 20.sp, fontWeight = FontWeight.Bold)
                Text("Step $step of 2", color = Tf.Secondary, fontSize = 13.sp)
            }
        }
        Row(Modifier.padding(vertical = 18.dp), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for (n in 1..2) {
                Box(
                    Modifier.weight(1f).height(4.dp).clip(RoundedCornerShape(2.dp))
                        .background(if (step >= n) Tf.Remote else Tf.Chip),
                )
            }
        }
        if (step == 1) {
            Text("Which server are your agents on?", color = Tf.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            Spacer(Modifier.height(6.dp))
            Body("The machine where TuxFlow runs your projects' agents. This app talks to it over SSH and nothing else.")
            Spacer(Modifier.height(14.dp))
            Field("Host", host, { host = it }, KeyboardType.Uri)
            Spacer(Modifier.height(10.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Box(Modifier.weight(1f)) { Field("User", user, { user = it }, KeyboardType.Ascii) }
                Box(Modifier.width(96.dp)) { Field("Port", port, { port = it.filter(Char::isDigit) }, KeyboardType.Number) }
            }
        } else {
            Text("Let the server know this device", color = Tf.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            Spacer(Modifier.height(6.dp))
            Body(
                "This device made its own key in its hardware keystore; it can't be copied off. Add this line to " +
                    "~/.ssh/authorized_keys on the server. It limits the key to tuxflow-agents: no shell, no forwarding.",
            )
            Spacer(Modifier.height(12.dp))
            KeyLine(model)
            model.problem?.let {
                Spacer(Modifier.height(14.dp))
                Text(it, color = Color(0xFFF6A0A0), fontSize = 13.5.sp)
            }
        }
        Spacer(Modifier.weight(1f).heightIn(min = 24.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            if (step > 1) Pill("Back") { step-- }
            val canGo = host.isNotBlank() && user.isNotBlank() && (port.toIntOrNull() ?: 0) in 1..65535
            Primary(
                text = when {
                    step == 1 -> "Next"
                    model.busy -> "Connecting…"
                    else -> "Connect"
                },
                enabled = canGo && !model.busy,
                modifier = Modifier.weight(1f),
            ) {
                if (step == 1) {
                    model.saveServer(host, user, port.toInt())
                    step = 2
                } else {
                    model.connect()
                }
            }
        }
    }
}

/** This device's authorized_keys line, with Copy and Share. */
@Composable
internal fun KeyLine(model: AppModel) {
    val context = LocalContext.current
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
            model.keyLine,
            color = Color(0xFFCDD6F4),
            fontFamily = FontFamily.Monospace,
            fontSize = 11.5.sp,
            lineHeight = 17.sp,
            modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Tf.Raised).padding(12.dp),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Pill("Copy line", Modifier.weight(1f)) {
                context.getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("authorized_keys line", model.keyLine))
            }
            Pill("Share…", Modifier.weight(1f)) {
                val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, model.keyLine)
                context.startActivity(Intent.createChooser(send, "Send the key line"))
            }
        }
    }
}

@Composable
private fun HostKeyDialog(model: AppModel, k: HostKeyProblem) {
    val changed = k.known != null
    AlertDialog(
        onDismissRequest = { model.dismissHostKey() },
        containerColor = Tf.Raised,
        title = { Text(if (changed) "The server's key changed" else "Is this your server?", color = Tf.Text) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Body(
                    if (changed) {
                        "It no longer matches the key this device trusted. That happens when the server was reinstalled — " +
                            "or when something is in the way. Don't connect unless you know why it changed."
                    } else {
                        "First connection. On the server, this prints the fingerprint to compare:\n" +
                            "ssh-keygen -lf /etc/ssh/ssh_host_${k.type.removePrefix("ssh-").substringBefore('-')}_key.pub"
                    },
                )
                Text(k.type, color = Tf.Secondary, fontSize = 12.5.sp)
                Text(k.fingerprint, color = Tf.Remote, fontFamily = FontFamily.Monospace, fontSize = 13.sp)
            }
        },
        confirmButton = {
            if (!changed) TextButton(onClick = { model.trustHostKey() }) { Text("Trust and connect", color = Tf.Remote) }
        },
        dismissButton = { TextButton(onClick = { model.dismissHostKey() }) { Text("Cancel", color = Tf.Text) } },
    )
}

// ---- Agents ----------------------------------------------------------------

/** The list screen; on a wide screen also the sidebar of the open terminal. */
@Composable
private fun AgentsScreen(model: AppModel) {
    val list = model.list
    val server = model.server
    var searching by rememberSaveable { mutableStateOf(false) }
    var query by rememberSaveable { mutableStateOf("") }
    BackHandler(enabled = searching) {
        searching = false
        query = ""
    }
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(start = 20.dp, end = 12.dp, top = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Agents", color = Tf.Text, fontSize = 24.sp, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
            if (!searching && list != null && list.agents.isNotEmpty()) {
                SearchButton { searching = true }
                Spacer(Modifier.width(8.dp))
            }
            if (model.hasTasks) {
                TasksButton(model.agenda) { model.openAgenda() }
                Spacer(Modifier.width(8.dp))
            }
            Pill("Settings") { model.openSettings() }
        }
        // Under the title and the button alike: beside the button an IP
        // address left the counts a column of their own to wrap in.
        Row(Modifier.padding(start = 20.dp, end = 20.dp, top = 2.dp, bottom = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.size(8.dp).clip(CircleShape).background(Tf.Remote))
            Spacer(Modifier.width(6.dp))
            Text(
                buildAnnotatedString {
                    withStyle(SpanStyle(color = Tf.Remote, fontWeight = FontWeight.SemiBold)) { append(server?.label ?: "") }
                    withStyle(SpanStyle(color = Tf.Secondary)) {
                        append(
                            when {
                                model.problem != null && list != null -> " · offline · showing the last list"
                                list == null -> ""
                                else -> " · ${list.agents.count { it.running }} running · ${list.waiting().size} waiting" +
                                    list.finished().size.let { if (it > 0) " · $it finished" else "" }
                            },
                        )
                    }
                },
                fontSize = 13.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (searching) {
            SearchField(query, { query = it }) {
                searching = false
                query = ""
            }
        }
        model.sharing?.let { ShareBanner(it.count, list?.has("upload") ?: true) { model.cancelShare() } }
        BackHandler(enabled = model.sharing != null) { model.cancelShare() }
        model.problem?.let { OfflineBanner(it) { model.refresh() } }
        model.update?.takeIf { it.version != model.updateSkipped || model.updateState != UpdateState.Idle }
            ?.let { UpdateBanner(model, it) }
        when {
            list == null && model.problem == null -> CenterNote("Connecting…")
            list == null -> {}
            list.agents.isEmpty() -> CenterNote(
                "No agents on ${server?.label} yet",
                "Agents show up here once TuxFlow on your desktop has a project on this server with an agent in it.",
            )
            else -> AgentList(model, list, query, open = (model.screen as? Screen.Terminal)?.agent?.session)
        }
    }
}

/** A magnifier in a ring the size of the Settings pill's height. */
@Composable
private fun SearchButton(onClick: () -> Unit) {
    Box(
        Modifier.size(44.dp).clip(CircleShape).border(1.dp, Color(0x1FFFFFFF), CircleShape)
            .clickable(role = Role.Button, onClickLabel = "Search projects", onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Canvas(Modifier.size(18.dp)) {
            val stroke = Stroke(width = 2.dp.toPx(), cap = StrokeCap.Round)
            val r = size.width * 0.32f
            val c = Offset(size.width * 0.42f, size.height * 0.42f)
            drawCircle(Tf.Text, radius = r, center = c, style = stroke)
            val k = r * 0.7071f
            drawLine(Tf.Text, Offset(c.x + k, c.y + k), Offset(size.width * 0.88f, size.height * 0.88f), strokeWidth = stroke.width, cap = StrokeCap.Round)
        }
    }
}

/** The search box under the header: focused when it opens, ✕ closes it and clears the search. */
@Composable
private fun SearchField(query: String, onChange: (String) -> Unit, onClose: () -> Unit) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    Row(
        Modifier.padding(start = 16.dp, end = 16.dp, bottom = 8.dp).fillMaxWidth().height(44.dp)
            .clip(RoundedCornerShape(22.dp)).background(Tf.Card).border(1.dp, Tf.Hairline, RoundedCornerShape(22.dp)),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.weight(1f).padding(start = 18.dp), contentAlignment = Alignment.CenterStart) {
            if (query.isEmpty()) Text("Search projects and agents", color = Tf.Dim, fontSize = 14.sp)
            BasicTextField(
                query,
                onChange,
                singleLine = true,
                textStyle = TextStyle(color = Tf.Text, fontSize = 14.sp),
                cursorBrush = SolidColor(Tf.Remote),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                modifier = Modifier.fillMaxWidth().focusRequester(focus),
            )
        }
        Box(
            Modifier.size(44.dp).clickable(role = Role.Button, onClickLabel = "Close search", onClick = onClose),
            contentAlignment = Alignment.Center,
        ) { Text("✕", color = Tf.Secondary, fontSize = 15.sp) }
    }
}

@Composable
private fun AgentList(model: AppModel, list: AgentList, query: String, open: String? = null) {
    val dim = model.problem != null
    val context = LocalContext.current
    val projects = list.projects(query, model.lastOpened)
    val scroll = rememberLazyListState()
    FollowOpen(scroll, projects, open)
    LazyColumn(
        Modifier.fillMaxSize().padding(horizontal = 16.dp),
        state = scroll,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (projects.isEmpty()) {
            item { Text("No project or agent matches \"${query.trim()}\".", color = Tf.Secondary, fontSize = 14.sp, modifier = Modifier.padding(4.dp)) }
        }
        items(projects, key = { it.dir }) { p ->
            // A project with an agent waiting on the user sorts first and is
            // pink as a whole; there is no separate card for it. The waiting
            // agent's own line says which one, for a project with several.
            val waiting = p.waiting(list.now)
            // The project whose terminal is beside the list is lit as a whole,
            // as the desktop lights its open card; the row alone looked stray.
            val isOpen = open != null && p.agents.any { it.session == open }
            val ground = when {
                waiting -> SolidColor(Tf.AttentionGround)
                isOpen -> Tf.OpenCard
                else -> SolidColor(Tf.Card)
            }
            val ring = when {
                waiting -> Tf.Attention.copy(alpha = if (isOpen) 0.75f else 0.45f)
                isOpen -> Tf.OpenRing
                else -> Tf.Hairline
            }
            // Gold over the waiting card's pink turned brown, so the row follows the card.
            val openTint = if (waiting) Tf.Attention else Tf.Remote
            Column(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(ground)
                    .border(if (isOpen) 1.5.dp else 1.dp, ring, RoundedCornerShape(14.dp))
                    .then(if (dim) Modifier.background(Color(0x55121217)) else Modifier)
                    .padding(bottom = 6.dp),
            ) {
                Row(Modifier.padding(start = 12.dp, end = 14.dp, top = 9.dp, bottom = 1.dp), verticalAlignment = Alignment.CenterVertically) {
                    ProjectAvatar(p, model.icon(p))
                    Spacer(Modifier.width(9.dp))
                    Text(
                        p.name,
                        color = if (p.running > 0) Tf.Remote else Tf.Secondary,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Text("${p.running}/${p.agents.size}", color = Tf.Dim, fontSize = 12.sp)
                }
                model.agenda?.let { agenda ->
                    agenda.hintFor(p.dir)?.let { next -> DueLine(next, agenda) { model.openTask(next.id) } }
                }
                for (a in p.agents) {
                    AgentRow(a, list.now, choosing = model.sharing != null, openTint = openTint.takeIf { a.session == open }) {
                        when {
                            model.sharing == null -> model.open(a)
                            !list.has("upload") -> {}
                            a.running -> model.shareTo(a)
                            else -> Toast.makeText(context, "Start ${a.title} first: only a running agent can take an image.", Toast.LENGTH_LONG).show()
                        }
                    }
                }
            }
        }
        item { Spacer(Modifier.height(12.dp)) }
    }
}

/**
 * Where the list stands when projects change places. A lazy list holds on to
 * the card at its top edge, so one that moved above it (the project just
 * opened, or one that started waiting) was out of sight. A list at its top
 * stays there, and opening an agent goes back to it, or further down to the
 * agent's card if waiting projects fill the screen; one the user scrolled is
 * otherwise left alone.
 */
@Composable
private fun FollowOpen(scroll: LazyListState, projects: List<Project>, open: String?) {
    // Asked for while the new order is applied, before it is measured.
    DisposableEffect(projects.map { it.dir }) {
        if (!scroll.canScrollBackward) scroll.requestScrollToItem(0)
        onDispose {}
    }
    DisposableEffect(open) {
        if (open != null) scroll.requestScrollToItem(0)
        onDispose {}
    }
    LaunchedEffect(open) {
        if (open == null) return@LaunchedEffect
        withFrameNanos {}
        val at = projects.indexOfFirst { p -> p.agents.any { it.session == open } }
        val layout = scroll.layoutInfo
        val seen = layout.visibleItemsInfo.any { it.index == at && it.offset + it.size <= layout.viewportEndOffset }
        if (at >= 0 && !seen) scroll.scrollToItem(at)
    }
}

@Composable
private fun AgentRow(a: Agent, now: Long, choosing: Boolean = false, openTint: Color? = null, onClick: () -> Unit) {
    val state = a.state(now)
    // Two lines at most: the agent and its state, then what it is about.
    val waiting = a.needsUser(now)
    val finished = a.finished(now)
    Row(
        // Inset and rounded inside the card, as the desktop's rows are.
        Modifier.padding(horizontal = 6.dp).fillMaxWidth().heightIn(min = 44.dp).clip(RoundedCornerShape(8.dp))
            // Tinted: the agent whose terminal is beside the list, as the desktop marks the selected row.
            .then(if (openTint != null) Modifier.background(openTint.copy(alpha = 0.14f)) else Modifier)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(start = 12.dp, end = 8.dp, top = 5.dp, bottom = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
            StatusDot(state, finished)
            Spacer(Modifier.width(13.dp))
            Column(Modifier.weight(1f)) {
                val since = if (a.calls) " · ${ago(now - a.rang)}" else ""
                val detail = when (state) {
                    AgentState.Waiting -> (a.outcome ?: "needs you") + since
                    AgentState.Failed, AgentState.Finished, AgentState.Background -> a.outcome + since
                    AgentState.Working -> "working"
                    AgentState.Idle -> "idle ${ago(now - a.activity)}"
                    AgentState.Stopped -> "stopped"
                }
                Text(
                    buildAnnotatedString {
                        withStyle(SpanStyle(color = Tf.Text, fontWeight = FontWeight.SemiBold)) { append(a.title) }
                        withStyle(
                            SpanStyle(
                                color = when {
                                    state == AgentState.Failed -> Tf.Crashed
                                    waiting || finished -> Tf.Attention
                                    state == AgentState.Stopped -> Tf.Dim
                                    else -> Tf.Secondary
                                },
                                fontSize = 12.5.sp,
                                fontWeight = if (waiting || finished) FontWeight.SemiBold else null,
                            ),
                        ) { append("  ·  $detail") }
                    },
                    fontSize = 14.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (a.summary.isNotBlank()) {
                    Text(a.summary, color = if (waiting) Tf.Secondary else Tf.Dim, fontSize = 12.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            if (choosing) {
                // Choosing where shared images go: a running agent takes them.
                if (state != AgentState.Stopped) {
                    Text(
                        "Send",
                        color = Tf.OnRemote,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.clip(RoundedCornerShape(15.dp)).background(Tf.Remote).padding(horizontal = 14.dp, vertical = 6.dp),
                    )
                }
            } else if (state == AgentState.Stopped) {
                Text(
                    "Start",
                    color = Tf.Text,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.clip(RoundedCornerShape(15.dp)).background(Tf.Chip).padding(horizontal = 14.dp, vertical = 6.dp),
                )
            } else {
                Text("›", color = if (waiting) Tf.Attention else Tf.Dim, fontSize = 20.sp)
            }
    }
}

/**
 * The desktop's status light, in the gold of a remote project, as every one
 * here is: an arc while working, a disc at rest, in a still ring while
 * something it started runs on; red when an error stopped it, hollow
 * stopped. Pink is the desktop's attention badge: a "!" when the
 * agent needs the user, a plain disc when it [finished] and nobody has
 * looked yet.
 */
@Composable
private fun StatusDot(state: AgentState, finished: Boolean = false) {
    val spin = rememberInfiniteTransition(label = "spin")
    val angle by spin.animateFloat(0f, 360f, infiniteRepeatable(tween(1100, easing = LinearEasing), RepeatMode.Restart), label = "angle")
    Canvas(Modifier.size(11.dp).then(if (state == AgentState.Working) Modifier.rotate(angle) else Modifier)) {
        val r = size.minDimension / 2
        fun halo(color: Color) {
            drawCircle(color.copy(alpha = 0.22f), radius = r + 3.dp.toPx())
            drawCircle(color, radius = r)
        }
        when (state) {
            AgentState.Waiting -> {
                halo(Tf.Attention)
                val w = 1.7.dp.toPx()
                drawLine(Tf.AttentionGround, Offset(center.x, r * 0.5f), Offset(center.x, r * 1.1f), w, StrokeCap.Round)
                drawCircle(Tf.AttentionGround, radius = w / 2, center = Offset(center.x, r * 1.55f))
            }
            AgentState.Failed -> halo(Tf.Crashed)
            AgentState.Finished -> halo(Tf.Attention)
            AgentState.Background -> {
                val w = 1.5.dp.toPx()
                val color = if (finished) Tf.Attention else Tf.Remote
                drawCircle(color, radius = r * 0.45f)
                drawCircle(color, radius = r - w / 2, style = Stroke(w))
            }
            AgentState.Working -> {
                val w = 2.dp.toPx()
                drawCircle(Tf.Remote.copy(alpha = 0.25f), radius = r - w / 2, style = Stroke(w))
                drawArc(Tf.Remote, -90f, 90f, false, style = Stroke(w, cap = StrokeCap.Round),
                    topLeft = Offset(w / 2, w / 2), size = androidx.compose.ui.geometry.Size(size.width - w, size.height - w))
            }
            AgentState.Idle -> drawCircle(Tf.Remote, radius = r)
            AgentState.Stopped -> drawCircle(Tf.Stopped, radius = r - 0.75.dp.toPx(), style = Stroke(1.5.dp.toPx()))
        }
    }
}

@Composable
private fun OfflineBanner(problem: String, onRetry: () -> Unit) {
    Row(
        Modifier.padding(horizontal = 16.dp).padding(bottom = 10.dp).fillMaxWidth()
            .clip(RoundedCornerShape(14.dp)).background(Tf.Crashed.copy(alpha = 0.12f))
            .border(1.dp, Tf.Crashed.copy(alpha = 0.35f), RoundedCornerShape(14.dp))
            .padding(start = 14.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(problem, color = Color(0xFFF6A0A0), fontSize = 13.5.sp, modifier = Modifier.weight(1f))
        Spacer(Modifier.width(8.dp))
        Pill("Retry", onClick = onRetry)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun StartSheet(model: AppModel, a: Agent) {
    ModalBottomSheet(onDismissRequest = { model.cancelStart() }, containerColor = Tf.Raised) {
        Column(Modifier.padding(horizontal = 16.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Start ${a.title}", color = Tf.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            Text("${a.project} · the same session the desktop would start", color = Tf.Secondary, fontSize = 13.sp)
            Spacer(Modifier.height(4.dp))
            StartOption("+", "New conversation", "A fresh session in this project") { model.start(a, "new") }
            if (a.resume) StartOption("↻", "Continue the last one", "Picks up the latest conversation here") { model.start(a, "resume") }
            if (a.pick) StartOption("☰", "Pick a conversation", "Opens the agent's own chooser") { model.start(a, "pick") }
        }
    }
}

@Composable
private fun StartOption(glyph: String, label: String, hint: String, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 64.dp).clip(RoundedCornerShape(14.dp)).background(Tf.Chip)
            .clickable(role = Role.Button, onClick = onClick).padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.size(36.dp).clip(RoundedCornerShape(10.dp)).background(Tf.Remote.copy(alpha = 0.14f)),
            contentAlignment = Alignment.Center,
        ) { Text(glyph, color = Tf.Remote, fontWeight = FontWeight.Bold) }
        Spacer(Modifier.width(14.dp))
        Column {
            Text(label, color = Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
            Text(hint, color = Tf.Secondary, fontSize = 12.5.sp)
        }
    }
}

// ---- Terminal --------------------------------------------------------------

/** A newer release: install it, or not now; then how the install goes. */
@Composable
private fun UpdateBanner(model: AppModel, release: Release) {
    Row(
        Modifier.padding(horizontal = 16.dp).padding(bottom = 10.dp).fillMaxWidth()
            .clip(RoundedCornerShape(14.dp)).background(Tf.Remote.copy(alpha = 0.12f))
            .border(1.dp, Tf.Remote.copy(alpha = 0.4f), RoundedCornerShape(14.dp))
            .padding(start = 14.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val state = model.updateState
        Text(
            state.words(release.version),
            color = Tf.Text,
            fontSize = 13.5.sp,
            modifier = Modifier.weight(1f),
        )
        when (state) {
            UpdateState.Idle -> {
                Spacer(Modifier.width(8.dp))
                Pill("Later") { model.skipUpdate() }
                Spacer(Modifier.width(6.dp))
                Pill("Update") { model.installUpdate() }
            }
            UpdateState.NeedsAllow, is UpdateState.Failed -> {
                Spacer(Modifier.width(8.dp))
                Pill("Update") { model.installUpdate() }
            }
            else -> {}
        }
    }
}

/** Over the list while images shared from another app wait for an agent. */
@Composable
private fun ShareBanner(count: Int, serverTakes: Boolean, onCancel: () -> Unit) {
    Row(
        Modifier.padding(horizontal = 16.dp).padding(bottom = 10.dp).fillMaxWidth()
            .clip(RoundedCornerShape(14.dp)).background(Tf.Remote.copy(alpha = 0.12f))
            .border(1.dp, Tf.Remote.copy(alpha = 0.4f), RoundedCornerShape(14.dp))
            .padding(start = 14.dp, end = 10.dp, top = 10.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            if (serverTakes) {
                (if (count == 1) "Send the image" else "Send $count images") + " to a running agent: tap it."
            } else {
                "This server's TuxFlow can't take images yet. Update TuxFlow on the desktop and open it once."
            },
            color = Tf.Text,
            fontSize = 13.5.sp,
            modifier = Modifier.weight(1f),
        )
        Spacer(Modifier.width(8.dp))
        Pill("Cancel", onClick = onCancel)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun TerminalScreen(model: AppModel, s: Screen.Terminal, wide: Boolean = false) {
    // Composed after the list beside it, so this handler is asked first:
    // Back while shared images wait for an agent cancels that, as on the list.
    BackHandler { if (wide && model.sharing != null) model.cancelShare() else model.closeTerminal() }
    val latches = remember(s.session) { KeyLatches() }
    val context = LocalContext.current
    val density = LocalDensity.current
    fun px(look: TerminalLook) = with(density) { look.size.sp.roundToPx() }
    val voice = remember(s.session) {
        Dictation(
            context,
            type = { keys -> s.session.write(keys) },
            onProblem = { Toast.makeText(context, it, Toast.LENGTH_LONG).show() },
            projects = { listOf(s.agent.project) + model.list?.agents.orEmpty().map { it.project } },
        )
    }
    val viewClient = remember(s.session) {
        ViewCallbacks(
            context,
            { model.terminalView },
            latches,
            stepSize = { step -> model.changeLook(model.look.copy(size = model.look.size + step)) },
            takesImages = { model.canUpload },
            onImage = { uri, release ->
                voice.cancel()
                model.sendImages(s.agent, listOf(uri), release)
            },
            onInput = voice::cancel,
        )
    }
    // Android's photo picker: no storage permission, the user picks.
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(Images.MAX_COUNT)) { uris ->
        if (uris.isNotEmpty()) model.sendImages(s.agent, uris)
    }
    val askMic = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) {
            voice.start()
        } else {
            Toast.makeText(context, "To talk to an agent, allow TuxFlow the microphone in Android's settings.", Toast.LENGTH_LONG).show()
        }
    }
    val connected = !model.reconnecting && model.endedWith == null
    LaunchedEffect(voice, connected) { if (!connected) voice.cancel() }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(voice, lifecycle) {
        // Off screen Android takes the microphone away.
        val obs = LifecycleEventObserver { _, e -> if (e == Lifecycle.Event.ON_STOP) voice.finishNow() }
        lifecycle.addObserver(obs)
        onDispose {
            lifecycle.removeObserver(obs)
            voice.cancel()
        }
    }
    // The list beside the terminal says it already.
    val notice = model.list?.takeUnless { wide && model.sidebarShown }?.let { Notice.of(it, s.agent) }
    var noticeOpen by remember(s.session) { mutableStateOf(false) }
    LaunchedEffect(notice == null) { if (notice == null) noticeOpen = false }
    Column(Modifier.fillMaxSize().imePadding().background(model.theme.bg)) {
        // One slim line: the terminal gets the height. The back target spans
        // the bar's height and a thumb's width, the agent and its project
        // share the line, and Settings stays on the list (Back gets there).
        Row(
            Modifier.fillMaxWidth().height(36.dp).background(Tf.Chrome),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (wide) {
                // The list is beside the terminal (or a tap away): the button
                // shows and hides it; Back still detaches.
                SidebarButton(model.sidebarShown, Modifier.fillMaxHeight().width(64.dp)) { model.showSidebar(!model.sidebarShown) }
            } else {
                BackButton(Modifier.fillMaxHeight().width(64.dp)) { model.closeTerminal() }
            }
            Text(
                buildAnnotatedString {
                    withStyle(SpanStyle(color = Tf.Text, fontWeight = FontWeight.SemiBold)) { append(s.agent.title) }
                    withStyle(SpanStyle(color = Tf.Remote, fontSize = 12.sp)) { append("  ${s.agent.project}") }
                },
                fontSize = 14.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f).padding(end = 12.dp),
            )
            if (notice != null) {
                NoticePill(notice) {
                    if (notice.agents.size == 1) model.open(notice.agents[0]) else noticeOpen = !noticeOpen
                }
            }
        }
        AndroidView(
            factory = { ctx ->
                TerminalView(ctx, null).apply {
                    setUp(viewClient)
                    // Before attachSession, which measures cells with the renderer this makes.
                    applyLook(model.look, px(model.look))
                    model.terminalView = this
                    model.onBell = { performHapticFeedback(HapticFeedbackConstants.LONG_PRESS) }
                    attachSession(s.session)
                    // Focus once attached to the window: before that the request is
                    // dropped, keys go to the focused Compose button instead, and an
                    // Enter meant for the agent "clicks" the back arrow.
                    post {
                        requestFocus()
                        if (s.keyboardDown) keepKeyboardDown(this)
                    }
                }
            },
            update = {
                model.terminalView = it
                it.applyLook(model.look, px(model.look))
            },
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )
        if (model.reconnecting && model.endedWith == null) {
            Row(
                Modifier.fillMaxWidth().background(Tf.Chrome).padding(horizontal = 14.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Connection lost · reconnecting…", color = Tf.Secondary, fontSize = 13.sp, modifier = Modifier.weight(1f))
            }
        }
        model.endedWith?.let { code ->
            Row(
                Modifier.fillMaxWidth().background(Tf.Crashed.copy(alpha = 0.12f)).padding(horizontal = 14.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Session ended (code $code)", color = Color(0xFFF6A0A0), fontSize = 13.sp, modifier = Modifier.weight(1f))
                Pill("Back") { model.closeTerminal() }
            }
        }
        val keyboard = WindowInsets.isImeVisible
        KeyRows(
            model.look.keys,
            latches,
            keyboard = keyboard,
            onKeyboard = { model.terminalView?.let { toggleKeyboard(it, keyboard) } },
            onAttach = if (model.canUpload) {
                {
                    voice.cancel()
                    pick.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                }
            } else {
                null
            },
            attaching = model.uploading > 0,
            voice = voice.state,
        ) {
            if (it == ExtraKey.Mic) {
                when {
                    voice.state != Dictation.State.Off -> voice.finish()
                    !connected -> Toast.makeText(context, "Not connected.", Toast.LENGTH_SHORT).show()
                    context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED -> voice.start()
                    else -> askMic.launch(Manifest.permission.RECORD_AUDIO)
                }
                model.terminalView?.resetKeyboardInput()
                return@KeyRows
            }
            voice.cancel()
            model.terminalView?.resetKeyboardInput()
            it.press(s.session, latches)
            // A command's name comes next, so `/` brings the keyboard for it.
            if (it == ExtraKey.Slash && !keyboard) model.terminalView?.let { tv -> toggleKeyboard(tv, shown = false) }
        }
    }
    val now = model.list?.now
    if (noticeOpen && notice != null && now != null) {
        NoticeMenu(notice, s.agent, now, onDismiss = { noticeOpen = false }) {
            noticeOpen = false
            model.open(it)
        }
    }
}

/** The other agents in the terminal's bar, pink as in the list. Its target is the bar's full height. */
@Composable
private fun NoticePill(notice: Notice, onClick: () -> Unit) {
    Box(
        Modifier.fillMaxHeight().clickable(role = Role.Button, onClick = onClick).padding(horizontal = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier.height(24.dp).widthIn(max = 200.dp).clip(RoundedCornerShape(12.dp))
                .background(Tf.Attention.copy(alpha = 0.18f)).padding(horizontal = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            StatusDot(if (notice.urgent) AgentState.Waiting else AgentState.Finished)
            Spacer(Modifier.width(8.dp))
            // A long name is what gives way, never what it wants.
            if (notice.name != null) {
                NoticeText(notice.name, Modifier.weight(1f, fill = false))
                Spacer(Modifier.width(4.dp))
            }
            NoticeText(if (notice.more > 0) "${notice.what} +${notice.more}" else notice.what)
        }
    }
}

@Composable
private fun NoticeText(text: String, modifier: Modifier = Modifier) {
    Text(text, color = Tf.Attention, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = modifier)
}

/**
 * All of them under the bar, to pick one from. Drawn over the terminal
 * rather than as a popup, which would take the focus and the keyboard with
 * it, and a terminal that changes size changes it on the desktop too.
 */
@Composable
private fun NoticeMenu(notice: Notice, open: Agent, now: Long, onDismiss: () -> Unit, onPick: (Agent) -> Unit) {
    BackHandler(onBack = onDismiss)
    Box(Modifier.fillMaxSize().clickable(interactionSource = null, indication = null, onClick = onDismiss)) {
        val shape = RoundedCornerShape(12.dp)
        Column(
            Modifier.align(Alignment.TopEnd).padding(top = 40.dp, start = 8.dp, end = 8.dp).widthIn(max = 280.dp)
                .heightIn(max = 280.dp).clip(shape).background(Tf.Raised).border(1.dp, Tf.Chip, shape)
                .verticalScroll(rememberScrollState()),
        ) {
            for (a in notice.agents) {
                val state = a.state(now)
                val finished = a.finished(now)
                val what = when {
                    finished -> "finished"
                    state == AgentState.Failed -> "stopped"
                    else -> "needs you"
                }
                Row(
                    Modifier.fillMaxWidth().heightIn(min = 46.dp).clickable(role = Role.Button) { onPick(a) }.padding(horizontal = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    StatusDot(state, finished)
                    Spacer(Modifier.width(13.dp))
                    Text(
                        notice.label(a, open),
                        color = Tf.Text,
                        fontSize = 14.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    Spacer(Modifier.width(12.dp))
                    NoticeText(if (a.rang > 0) "$what · ${ago(now - a.rang)}" else what)
                }
            }
        }
    }
}

/**
 * The extra keys, fitted to the width: keys share it (words a little wider
 * than arrows), wrap onto a second row past [KEYS_PER_ROW], and stop growing
 * on a tablet. The terminal and Settings' preview draw the same rows. The
 * first row starts with ⌨, which is not one of the user's keys: it is the
 * way to the keyboard (as is `/`), since a tap on the terminal is a click; lit
 * while the keyboard is up ([keyboard]). Then 📎, where the server takes
 * images ([onAttach]), with a gold band sweeping it while one is on its way
 * ([attaching]): a lit key reads as a latch, not as work under way. The
 * microphone does both: lit while it listens, swept while the last words
 * are on their way ([voice]).
 */
@Composable
internal fun KeyRows(
    keys: List<ExtraKey>,
    latches: KeyLatches,
    keyboard: Boolean = false,
    onKeyboard: () -> Unit = {},
    onAttach: (() -> Unit)? = null,
    attaching: Boolean = false,
    voice: Dictation.State = Dictation.State.Off,
    onPress: (ExtraKey) -> Unit,
) {
    val slots = KeySlot.of(keys)
    val rows = when {
        slots.isEmpty() -> listOf(emptyList())
        slots.size <= KEYS_PER_ROW -> listOf(slots)
        else -> slots.chunked((slots.size + 1) / 2)
    }
    Box(Modifier.fillMaxWidth().background(Tf.Chrome), contentAlignment = Alignment.Center) {
        Column(
            Modifier.widthIn(max = 560.dp).fillMaxWidth().padding(horizontal = 6.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            val attach: @Composable RowScope.() -> Unit = {
                if (onAttach != null) KeyButton("Attach an image", Modifier.weight(1.3f), icon = KeyIcons.Attach, busy = attaching, onClick = onAttach)
            }
            for ((i, row) in rows.withIndex()) {
                // The first row opens with ⌨ and the keys that type, as the
                // keyboard does (`/`), then 📎, then the rest.
                val typing = if (i == 0) row.takeWhile { it is KeySlot.One && it.key.types }.size else 0
                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (i == 0) KeyButton("Keyboard", Modifier.weight(1.3f), icon = KeyIcons.Keyboard, latched = keyboard, onClick = onKeyboard)
                    for ((j, slot) in row.withIndex()) {
                        if (i == 0 && j == typing) attach()
                        val key = when (slot) {
                            KeySlot.Pad -> {
                                CursorPad(Modifier.weight(1.4f), onPress)
                                continue
                            }
                            is KeySlot.One -> slot.key
                        }
                        val latched = (key == ExtraKey.Ctrl && latches.ctrl) || (key == ExtraKey.Alt && latches.alt) ||
                            (key == ExtraKey.Mic && voice == Dictation.State.Listening)
                        val busy = key == ExtraKey.Mic && voice == Dictation.State.Finishing
                        val share = if (key.icon == null && key.label.any(Char::isLetter)) 1.3f else 1f
                        KeyButton(key.label, Modifier.weight(share), icon = key.icon, latched = latched, busy = busy) { onPress(key) }
                    }
                    if (i == 0 && typing == row.size) attach()
                }
            }
        }
    }
}

private const val KEYS_PER_ROW = 10

@Composable
internal fun KeyButton(
    label: String,
    modifier: Modifier = Modifier.width(44.dp),
    /** Drawn instead of [label], which then only names the key to TalkBack. */
    icon: ImageVector? = null,
    latched: Boolean = false,
    busy: Boolean = false,
    onClick: () -> Unit,
) {
    Box(
        modifier.heightIn(min = 40.dp).clip(RoundedCornerShape(8.dp))
            .background(if (latched) Tf.Remote else Tf.Chip)
            .clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (busy) Sweep(Modifier.matchParentSize())
        val ink = if (latched) Tf.OnRemote else Tf.Text
        if (icon != null) {
            Icon(icon, contentDescription = label, tint = ink, modifier = Modifier.size(19.dp))
        } else {
            Text(label, color = ink, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, softWrap = false)
        }
    }
}

// ---- Small pieces ----------------------------------------------------------

/** Work under way on a key: a gold band crossing it, again and again. */
@Composable
private fun Sweep(modifier: Modifier) {
    val pass = rememberInfiniteTransition(label = "sweep")
    val x by pass.animateFloat(-0.6f, 1.6f, infiniteRepeatable(tween(1000, easing = LinearEasing)), label = "x")
    Canvas(modifier) {
        drawRect(Tf.Remote.copy(alpha = 0.16f))
        val band = size.width * 0.8f
        val centre = x * size.width
        drawRect(
            Brush.horizontalGradient(
                listOf(Color.Transparent, Tf.Remote.copy(alpha = 0.65f), Color.Transparent),
                startX = centre - band / 2,
                endX = centre + band / 2,
            ),
        )
    }
}

@Composable
internal fun Body(text: String) = Text(text, color = Tf.Secondary, fontSize = 13.5.sp, lineHeight = 20.sp)

/** [logo] puts the Tux above it, faint as on the desktop's empty pane (`welcome_pane`). */
@Composable
private fun CenterNote(title: String, body: String? = null, logo: Boolean = false) {
    Column(Modifier.fillMaxSize().padding(36.dp), verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
        if (logo) {
            // Weighted, so the text is measured first: with the keyboard up
            // on a small tablet it is the logo that shrinks. The drawable's own
            // empty margin is the gap under it.
            Icon(
                painterResource(R.drawable.ic_notification),
                contentDescription = null,
                tint = Tf.Dim.copy(alpha = 0.45f),
                modifier = Modifier.weight(1f, fill = false).size(224.dp),
            )
        }
        Text(title, color = Tf.Text, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        if (body != null) {
            Spacer(Modifier.height(8.dp))
            Text(body, color = Tf.Secondary, fontSize = 13.5.sp, lineHeight = 20.sp)
        }
    }
}

@Composable
private fun Field(label: String, value: String, onChange: (String) -> Unit, type: KeyboardType) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(keyboardType = type, autoCorrectEnabled = false),
        modifier = Modifier.fillMaxWidth(),
        colors = fieldColors(),
    )
}

@Composable
internal fun fieldColors() = OutlinedTextFieldDefaults.colors(
    focusedTextColor = Tf.Text,
    unfocusedTextColor = Tf.Text,
    focusedBorderColor = Tf.Remote,
    unfocusedBorderColor = Color(0x1AFFFFFF),
    focusedLabelColor = Tf.Remote,
    unfocusedLabelColor = Tf.Secondary,
    cursorColor = Tf.Remote,
    focusedContainerColor = Tf.Raised,
    unfocusedContainerColor = Tf.Raised,
)

/**
 * Back, as the desktop draws it (Adwaita's go-previous): a chevron of even
 * stroke with round ends, centred in a target as large as [modifier] makes it.
 * A "‹" in the UI font was thin, sat low and changed with the font.
 */
@Composable
internal fun BackButton(modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(modifier.clickable(role = Role.Button, onClickLabel = "Back", onClick = onClick), contentAlignment = Alignment.Center) {
        Canvas(Modifier.size(18.dp)) {
            val w = size.width
            val h = size.height
            drawPath(
                Path().apply {
                    moveTo(w * 0.64f, h * 0.16f)
                    lineTo(w * 0.30f, h * 0.50f)
                    lineTo(w * 0.64f, h * 0.84f)
                },
                color = Tf.Text,
                style = Stroke(width = 2.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
    }
}

/** The terminal bar's sidebar toggle on a wide screen, gold while the list is shown. */
@Composable
private fun SidebarButton(shown: Boolean, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier.clickable(role = Role.Button, onClickLabel = if (shown) "Hide the list" else "Show the list", onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(KeyIcons.Sidebar, contentDescription = "Agent list", tint = if (shown) Tf.Remote else Tf.Text, modifier = Modifier.size(20.dp))
    }
}

@Composable
internal fun Pill(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier.heightIn(min = 44.dp).clip(RoundedCornerShape(22.dp))
            .border(1.dp, Color(0x1FFFFFFF), RoundedCornerShape(22.dp))
            .clickable(role = Role.Button, onClick = onClick).padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) { Text(text, color = Tf.Text, fontWeight = FontWeight.SemiBold, fontSize = 14.sp) }
}

@Composable
internal fun Primary(text: String, modifier: Modifier = Modifier, enabled: Boolean = true, onClick: () -> Unit) {
    Box(
        modifier.heightIn(min = 48.dp).clip(RoundedCornerShape(24.dp))
            .background(if (enabled) Tf.Remote else Tf.Remote.copy(alpha = 0.35f))
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick).padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) { Text(text, color = Tf.OnRemote, fontWeight = FontWeight.Bold, fontSize = 15.sp) }
}

/**
 * The project's icon as the desktop's sidebar draws it — bare, no wash
 * behind it, corners rounded as the sidebar rounds a raster logo — or its
 * initials on the remote accent until there is one.
 */
@Composable
private fun ProjectAvatar(p: Project, icon: ImageBitmap?) {
    if (icon != null) {
        Image(icon, contentDescription = null, modifier = Modifier.size(22.dp).clip(RoundedCornerShape(6.dp)))
    } else {
        Box(
            Modifier.size(22.dp).clip(RoundedCornerShape(6.dp)).background(Tf.Remote.copy(alpha = 0.14f)),
            contentAlignment = Alignment.Center,
        ) { Text(initials(p.name), color = Tf.Remote, fontSize = 10.sp, fontWeight = FontWeight.Bold) }
    }
}

private fun initials(name: String) =
    name.split('-', '_', ' ').filter { it.isNotEmpty() }.take(2).joinToString("") { it.first().uppercase() }
