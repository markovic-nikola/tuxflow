package com.tuxflow.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.view.HapticFeedbackConstants
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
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
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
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
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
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
    Box(
        Modifier
            .fillMaxSize()
            .background(Tf.Ground)
            .safeDrawingPadding(),
    ) {
        when (val s = model.screen) {
            Screen.Setup -> SetupScreen(model)
            Screen.Agents -> AgentsScreen(model)
            is Screen.Terminal -> TerminalScreen(model, s)
        }
        model.hostKey?.let { HostKeyDialog(model, it) }
        model.starting?.let { StartSheet(model, it) }
        if (model.choosingFont && model.screen is Screen.Terminal) FontSheet(model)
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
            Box(
                Modifier.size(40.dp).clip(RoundedCornerShape(11.dp)).background(Tf.Remote),
                contentAlignment = Alignment.Center,
            ) { Text("›", color = Tf.OnRemote, fontSize = 22.sp, fontWeight = FontWeight.Bold) }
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
            Text(
                model.keyLine,
                color = Color(0xFFCDD6F4),
                fontFamily = FontFamily.Monospace,
                fontSize = 11.5.sp,
                lineHeight = 17.sp,
                modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Tf.Raised).padding(12.dp),
            )
            Spacer(Modifier.height(10.dp))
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

@Composable
private fun AgentsScreen(model: AppModel) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle) {
        val obs = LifecycleEventObserver { _, e ->
            when (e) {
                Lifecycle.Event.ON_RESUME -> model.startPolling()
                Lifecycle.Event.ON_PAUSE -> model.stopPolling()
                else -> {}
            }
        }
        lifecycle.addObserver(obs)
        if (lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) model.startPolling()
        onDispose {
            lifecycle.removeObserver(obs)
            model.stopPolling()
        }
    }
    val list = model.list
    val server = model.server
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(start = 20.dp, end = 12.dp, top = 16.dp, bottom = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text("Agents", color = Tf.Text, fontSize = 24.sp, fontWeight = FontWeight.Bold)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.size(8.dp).clip(CircleShape).background(Tf.Remote))
                    Spacer(Modifier.width(6.dp))
                    Text(server?.label ?: "", color = Tf.Remote, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                    Text(
                        when {
                            model.problem != null && list != null -> " · offline · showing the last list"
                            list == null -> ""
                            else -> " · ${list.agents.count { it.running }} running · ${list.waiting().size} waiting"
                        },
                        color = Tf.Secondary,
                        fontSize = 13.sp,
                    )
                }
            }
            Pill("Server") { model.editServer() }
        }
        model.problem?.let { OfflineBanner(it) { model.refresh() } }
        when {
            list == null && model.problem == null -> CenterNote("Connecting…")
            list == null -> {}
            list.agents.isEmpty() -> CenterNote(
                "No agents on ${server?.label} yet",
                "Agents show up here once TuxFlow on your desktop has a project on this server with an agent in it.",
            )
            else -> AgentList(model, list)
        }
    }
}

@Composable
private fun AgentList(model: AppModel, list: AgentList) {
    val dim = model.problem != null
    LazyColumn(
        Modifier.fillMaxSize().padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        items(list.waiting(), key = { "w-" + it.file }) { a ->
            Column(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Tf.AttentionGround)
                    .border(1.dp, Tf.Attention.copy(alpha = 0.28f), RoundedCornerShape(14.dp)).padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text("NEEDS YOU · rang ${ago(list.now - a.rang)} ago", color = Tf.Attention, fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
                Text(
                    buildString { append(a.title); append("  "); append(a.project) },
                    color = Tf.Text,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                if (a.summary.isNotBlank()) Text(a.summary, color = Tf.Secondary, fontSize = 13.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                Primary("Open terminal", Modifier.fillMaxWidth()) { model.open(a) }
            }
        }
        items(list.projects(), key = { it.dir }) { p ->
            Column(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Tf.Card)
                    .border(1.dp, Tf.Hairline, RoundedCornerShape(14.dp))
                    .then(if (dim) Modifier.background(Color(0x55121217)) else Modifier),
            ) {
                Row(Modifier.padding(start = 14.dp, end = 14.dp, top = 12.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                    Box(
                        Modifier.size(28.dp).clip(RoundedCornerShape(8.dp)).background(Tf.Remote.copy(alpha = 0.14f)),
                        contentAlignment = Alignment.Center,
                    ) { Text(initials(p.name), color = Tf.Remote, fontSize = 12.sp, fontWeight = FontWeight.Bold) }
                    Spacer(Modifier.width(10.dp))
                    Text(
                        p.name,
                        color = if (p.running > 0) Tf.Remote else Tf.Secondary,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.weight(1f),
                    )
                    Text("${p.running}/${p.agents.size}", color = Tf.Dim, fontSize = 12.sp)
                }
                for (a in p.agents) AgentRow(a, list.now) { model.open(a) }
            }
        }
        item { Spacer(Modifier.height(12.dp)) }
    }
}

@Composable
private fun AgentRow(a: Agent, now: Long, onClick: () -> Unit) {
    val state = a.state(now)
    Column(
        Modifier.fillMaxWidth().heightIn(min = 56.dp)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(start = 23.dp, end = 14.dp, top = 8.dp, bottom = 8.dp),
    ) {
        Box(Modifier.fillMaxWidth().height(1.dp))
        Row(verticalAlignment = Alignment.CenterVertically) {
            StatusDot(state)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(a.title, color = Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                val detail = when (state) {
                    AgentState.Waiting -> "rang ${ago(now - a.rang)} ago"
                    AgentState.Working -> "working"
                    AgentState.Idle -> "idle ${ago(now - a.activity)}"
                    AgentState.Stopped -> "stopped"
                } + if (a.attached > 0) " · open elsewhere" else ""
                Text(
                    detail,
                    color = when (state) {
                        AgentState.Waiting -> Tf.Attention
                        AgentState.Stopped -> Tf.Dim
                        else -> Tf.Secondary
                    },
                    fontSize = 12.5.sp,
                )
                if (a.summary.isNotBlank()) {
                    Text(a.summary, color = Tf.Dim, fontSize = 12.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
            if (state == AgentState.Stopped) {
                Text(
                    "Start",
                    color = Tf.Text,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.clip(RoundedCornerShape(15.dp)).background(Tf.Chip).padding(horizontal = 14.dp, vertical = 6.dp),
                )
            } else {
                Text("›", color = Tf.Dim, fontSize = 20.sp)
            }
        }
    }
}

/** The desktop's status light: amber arc while working, pink while waiting, green idle, hollow stopped. */
@Composable
private fun StatusDot(state: AgentState) {
    val spin = rememberInfiniteTransition(label = "spin")
    val angle by spin.animateFloat(0f, 360f, infiniteRepeatable(tween(1100, easing = LinearEasing), RepeatMode.Restart), label = "angle")
    Canvas(Modifier.size(11.dp).then(if (state == AgentState.Working) Modifier.rotate(angle) else Modifier)) {
        val r = size.minDimension / 2
        when (state) {
            AgentState.Waiting -> {
                drawCircle(Tf.Attention.copy(alpha = 0.22f), radius = r + 3.dp.toPx())
                drawCircle(Tf.Attention, radius = r)
            }
            AgentState.Working -> {
                val w = 2.dp.toPx()
                drawCircle(Tf.Working.copy(alpha = 0.25f), radius = r - w / 2, style = Stroke(w))
                drawArc(Tf.Working, -90f, 90f, false, style = Stroke(w, cap = StrokeCap.Round),
                    topLeft = Offset(w / 2, w / 2), size = androidx.compose.ui.geometry.Size(size.width - w, size.height - w))
            }
            AgentState.Idle -> drawCircle(Tf.Idle, radius = r)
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

@Composable
private fun TerminalScreen(model: AppModel, s: Screen.Terminal) {
    BackHandler { model.closeTerminal() }
    var ctrl by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val density = LocalDensity.current
    fun px(look: TerminalLook) = with(density) { look.size.sp.roundToPx() }
    val viewClient = remember(s.session) {
        ViewCallbacks(context, { model.terminalView }, { ctrl }, { ctrl = false }) { step ->
            model.changeLook(model.look.copy(size = model.look.size + step))
        }
    }
    Column(Modifier.fillMaxSize().imePadding().background(Tf.Pane)) {
        Row(
            Modifier.fillMaxWidth().background(Tf.Chrome).padding(start = 4.dp, end = 12.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "‹",
                color = Tf.Text,
                fontSize = 28.sp,
                modifier = Modifier.size(44.dp).clickable(role = Role.Button) { model.closeTerminal() }.padding(start = 14.dp),
            )
            Column(Modifier.weight(1f)) {
                Text(s.agent.title, color = Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                Text(s.agent.project, color = Tf.Remote, fontSize = 12.sp)
            }
            Text(
                "Aa",
                color = Tf.Text,
                fontSize = 15.sp,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier.clip(RoundedCornerShape(10.dp)).clickable(role = Role.Button) { model.choosingFont = true }
                    .padding(horizontal = 12.dp, vertical = 10.dp),
            )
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
                    post { requestFocus() }
                }
            },
            update = {
                model.terminalView = it
                it.applyLook(model.look, px(model.look))
            },
            modifier = Modifier.weight(1f).fillMaxWidth(),
        )
        model.endedWith?.let { code ->
            Row(
                Modifier.fillMaxWidth().background(Tf.Crashed.copy(alpha = 0.12f)).padding(horizontal = 14.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Session ended (code $code)", color = Color(0xFFF6A0A0), fontSize = 13.sp, modifier = Modifier.weight(1f))
                Pill("Back") { model.closeTerminal() }
            }
        }
        Row(
            Modifier.fillMaxWidth().background(Tf.Chrome).horizontalScroll(rememberScrollState())
                .padding(horizontal = 10.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            KeyButton(ExtraKey.Esc.label) { ExtraKey.Esc.send(s.session) }
            KeyButton("Ctrl", latched = ctrl) { ctrl = !ctrl }
            for (k in listOf(ExtraKey.Tab, ExtraKey.BackTab, ExtraKey.Up, ExtraKey.Down, ExtraKey.Left, ExtraKey.Right, ExtraKey.Enter)) {
                KeyButton(k.label) { k.send(s.session) }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FontSheet(model: AppModel) {
    val context = LocalContext.current
    val look = model.look
    ModalBottomSheet(
        onDismissRequest = { model.choosingFont = false },
        // Open whole: half-open hid two fonts and the size row below the fold.
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = Tf.Raised,
    ) {
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 16.dp).padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("Terminal font", color = Tf.Text, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
            Text("Pinch the terminal to resize, too.", color = Tf.Secondary, fontSize = 13.sp)
            Spacer(Modifier.height(4.dp))
            for (font in TerminalFont.entries) {
                val chosen = font == look.font
                Column(
                    Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp))
                        .background(if (chosen) Tf.Remote.copy(alpha = 0.12f) else Tf.Chip)
                        .border(1.dp, if (chosen) Tf.Remote.copy(alpha = 0.6f) else Color.Transparent, RoundedCornerShape(14.dp))
                        .clickable(role = Role.RadioButton) { model.changeLook(look.copy(font = font)) }
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                ) {
                    Text(font.label, color = if (chosen) Tf.Remote else Tf.Text, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                    Text(
                        "claude ~/webshop  il1| O0 {}=>",
                        color = Color(0xFFCDD6F4),
                        fontFamily = font.family(context),
                        // As the terminal draws it: cell by cell, so no ligatures.
                        style = TextStyle(fontFeatureSettings = "liga 0, calt 0"),
                        fontSize = 15.sp,
                        maxLines = 1,
                    )
                }
            }
            Spacer(Modifier.height(4.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Size", color = Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                KeyButton("−") { model.changeLook(look.copy(size = look.size - 1)) }
                Text("${look.size}", color = Tf.Text, fontSize = 15.sp, modifier = Modifier.width(44.dp), textAlign = TextAlign.Center)
                KeyButton("+") { model.changeLook(look.copy(size = look.size + 1)) }
            }
        }
    }
}

@Composable
private fun KeyButton(label: String, latched: Boolean = false, onClick: () -> Unit) {
    Box(
        Modifier.heightIn(min = 40.dp).width(if (label.length > 2) 52.dp else 44.dp).clip(RoundedCornerShape(8.dp))
            .background(if (latched) Tf.Remote else Tf.Chip)
            .clickable(role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, color = if (latched) Tf.OnRemote else Tf.Text, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
    }
}

// ---- Small pieces ----------------------------------------------------------

@Composable
private fun Body(text: String) = Text(text, color = Tf.Secondary, fontSize = 13.5.sp, lineHeight = 20.sp)

@Composable
private fun CenterNote(title: String, body: String? = null) {
    Column(Modifier.fillMaxSize().padding(36.dp), verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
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
        colors = OutlinedTextFieldDefaults.colors(
            focusedTextColor = Tf.Text,
            unfocusedTextColor = Tf.Text,
            focusedBorderColor = Tf.Remote,
            unfocusedBorderColor = Color(0x1AFFFFFF),
            focusedLabelColor = Tf.Remote,
            unfocusedLabelColor = Tf.Secondary,
            cursorColor = Tf.Remote,
            focusedContainerColor = Tf.Raised,
            unfocusedContainerColor = Tf.Raised,
        ),
    )
}

@Composable
private fun Pill(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier.heightIn(min = 44.dp).clip(RoundedCornerShape(22.dp))
            .border(1.dp, Color(0x1FFFFFFF), RoundedCornerShape(22.dp))
            .clickable(role = Role.Button, onClick = onClick).padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) { Text(text, color = Tf.Text, fontWeight = FontWeight.SemiBold, fontSize = 14.sp) }
}

@Composable
private fun Primary(text: String, modifier: Modifier = Modifier, enabled: Boolean = true, onClick: () -> Unit) {
    Box(
        modifier.heightIn(min = 48.dp).clip(RoundedCornerShape(24.dp))
            .background(if (enabled) Tf.Remote else Tf.Remote.copy(alpha = 0.35f))
            .clickable(enabled = enabled, role = Role.Button, onClick = onClick).padding(horizontal = 18.dp),
        contentAlignment = Alignment.Center,
    ) { Text(text, color = Tf.OnRemote, fontWeight = FontWeight.Bold, fontSize = 15.sp) }
}

private fun initials(name: String) =
    name.split('-', '_', ' ').filter { it.isNotEmpty() }.take(2).joinToString("") { it.first().uppercase() }
