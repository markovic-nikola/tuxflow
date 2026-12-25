package com.tuxflow.android

import android.Manifest
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.material3.OutlinedTextField
import androidx.compose.ui.draw.alpha

/** As the terminal draws text: cell by cell, so no ligatures. */
private val NO_LIGATURES = TextStyle(fontFeatureSettings = "liga 0, calt 0")

/** Settings' sub-pages, in the index's order. */
enum class SettingsPage(val title: String) { Font("Font"), Colours("Colours"), Keys("Extra keys"), Replies("Quick replies"), Alerts("Alerts"), Server("Server") }

/**
 * Settings: an index of the four groups (each showing its current value),
 * each opening a page of its own. Drawn over whatever screen is open (a
 * terminal stays connected beneath); every change saves and applies at once.
 */
@Composable
fun SettingsScreen(model: AppModel) {
    BackHandler { model.settingsBack() }
    val context = LocalContext.current
    // A terminal beneath keeps its focus otherwise, and a hardware key typed
    // here would reach the agent.
    DisposableEffect(Unit) {
        model.terminalView?.let { tv ->
            context.getSystemService(InputMethodManager::class.java).hideSoftInputFromWindow(tv.windowToken, 0)
            tv.clearFocus()
        }
        onDispose { model.terminalView?.let { tv -> tv.post { tv.requestFocus() } } }
    }
    val page = model.settingsPage
    Column(
        Modifier.fillMaxSize().background(Tf.Ground)
            // Swallow taps that land between rows, or they reach the screen beneath.
            .clickable(remember { MutableInteractionSource() }, indication = null) {},
    ) {
        Row(
            Modifier.fillMaxWidth().background(Tf.Chrome).padding(end = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BackButton(Modifier.size(width = 64.dp, height = 56.dp)) { model.settingsBack() }
            Text(page?.title ?: "Settings", color = Tf.Text, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        }
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            Column(Modifier.widthIn(max = 640.dp).fillMaxSize().padding(horizontal = 16.dp)) {
                when (page) {
                    null -> IndexPage(model)
                    SettingsPage.Font -> FontPage(model)
                    SettingsPage.Colours -> ColoursPage(model)
                    SettingsPage.Keys -> KeysPage(model)
                    SettingsPage.Replies -> RepliesPage(model)
                    SettingsPage.Alerts -> AlertsPage(model)
                    SettingsPage.Server -> ServerPage(model)
                }
            }
        }
    }
}

@Composable
private fun IndexPage(model: AppModel) {
    val context = LocalContext.current
    val look = model.look
    LazyColumn(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        item { Spacer(Modifier.height(12.dp)) }
        item { TerminalPreview(look, model.theme) }
        item { Spacer(Modifier.height(14.dp)) }
        val s = model.server
        val values = mapOf(
            SettingsPage.Font to "${look.font.label}, ${look.size}",
            SettingsPage.Colours to model.theme.name(),
            SettingsPage.Keys to "${look.keys.size} keys",
            SettingsPage.Replies to when (val n = model.savedReplies.size) {
                0 -> "Built-in only"
                1 -> "1 of your own"
                else -> "$n of your own"
            },
            SettingsPage.Alerts to if (model.alerts.enabled) "On · ${delayLabel(model.alerts.delaySecs)}" else "Off",
            SettingsPage.Server to (s?.let { "${it.user}@${it.host}" } ?: "Not set"),
        )
        items(SettingsPage.entries, key = { it.name }) { p ->
            val shape = when (p) {
                SettingsPage.entries.first() -> RoundedCornerShape(topStart = 14.dp, topEnd = 14.dp, bottomStart = 4.dp, bottomEnd = 4.dp)
                SettingsPage.entries.last() -> RoundedCornerShape(topStart = 4.dp, topEnd = 4.dp, bottomStart = 14.dp, bottomEnd = 14.dp)
                else -> RoundedCornerShape(4.dp)
            }
            Row(
                Modifier.fillMaxWidth().heightIn(min = 56.dp).clip(shape).background(Tf.Card)
                    .clickable(role = Role.Button) { model.settingsPage = p }.padding(horizontal = 16.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(p.title, color = Tf.Text, fontSize = 15.sp, modifier = Modifier.padding(end = 12.dp))
                Text(
                    values.getValue(p),
                    color = Tf.Secondary,
                    fontSize = 13.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    textAlign = TextAlign.End,
                    modifier = Modifier.weight(1f),
                )
                Text("›", color = Tf.Dim, fontSize = 22.sp, modifier = Modifier.padding(start = 10.dp))
            }
        }
        item {
            // The version, and the update check behind it: a newer release
            // installs from here too, the banner's Later notwithstanding.
            val update = model.update
            val state = model.updateState
            val (line, action) = when {
                update != null && state.busy -> state.words(update.version) to null
                update != null && state != UpdateState.Idle -> "${state.words(update.version)} Tap to try again." to model::installUpdate
                update != null -> "TuxFlow ${model.version} · ${update.version} available, tap to install" to model::installUpdate
                model.updateChecking -> "TuxFlow ${model.version} · checking for updates…" to null
                model.updateUnknown -> "TuxFlow ${model.version} · couldn't check for updates, tap to try again" to { model.checkForUpdate(force = true) }
                else -> "TuxFlow ${model.version} · up to date, tap to check" to { model.checkForUpdate(force = true) }
            }
            Text(
                line,
                color = if (update != null) Tf.Remote else Tf.Dim,
                fontSize = 12.sp,
                modifier = Modifier.padding(vertical = 14.dp).fillMaxWidth()
                    .then(if (action != null) Modifier.clickable(role = Role.Button) { action() } else Modifier)
                    .padding(vertical = 10.dp, horizontal = 4.dp),
            )
        }
    }
}

/** The preview stays put above a sub-page's list, so a choice far down still shows at once. */
@Composable
private fun PinnedPreview(model: AppModel) {
    Spacer(Modifier.height(12.dp))
    TerminalPreview(model.look, model.theme)
    Spacer(Modifier.height(4.dp))
}

@Composable
private fun FontPage(model: AppModel) {
    val context = LocalContext.current
    val look = model.look
    PinnedPreview(model)
    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        hint("Pinch a terminal to resize it, too.")
        items(TerminalFont.entries, key = { it.name }) { font ->
            Choice(selected = font == look.font, onClick = { model.changeLook(look.copy(font = font)) }) {
                Text(font.label, color = if (font == look.font) Tf.Remote else Tf.Text, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
                Text(
                    "claude ~/webshop  il1| O0 {}=>",
                    color = Color(0xFFCDD6F4),
                    fontFamily = font.family(context),
                    style = NO_LIGATURES,
                    fontSize = 15.sp,
                    maxLines = 1,
                )
            }
        }
        item {
            Row(Modifier.padding(top = 4.dp, bottom = 24.dp), verticalAlignment = Alignment.CenterVertically) {
                Text("Size", color = Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                KeyButton("−") { model.changeLook(look.copy(size = look.size - 1)) }
                Text("${look.size}", color = Tf.Text, fontSize = 15.sp, modifier = Modifier.width(44.dp), textAlign = TextAlign.Center)
                KeyButton("+") { model.changeLook(look.copy(size = look.size + 1)) }
            }
        }
    }
}

@Composable
private fun ColoursPage(model: AppModel) {
    val themes = TerminalTheme.all(LocalContext.current)
    val look = model.look
    val theme = model.theme
    PinnedPreview(model)
    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        hint("The desktop's terminal themes. ${themes.first().name()} is the default.")
        for ((light, group) in themes.groupBy { it.isLight }.toSortedMap()) {
            item(key = "group-$light") { Caption(if (light) "LIGHT" else "DARK") }
            items(group.chunked(2), key = { "themes-" + it.first().name }) { pair ->
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    for (t in pair) {
                        ThemeTile(t, selected = t.name == theme.name, Modifier.weight(1f)) {
                            // The default is stored as no choice, so it follows the desktop's default.
                            model.changeLook(look.copy(theme = t.name.takeIf { t != themes.first() }))
                        }
                    }
                    if (pair.size == 1) Spacer(Modifier.weight(1f))
                }
            }
        }
        item { Spacer(Modifier.height(16.dp)) }
    }
}

@Composable
private fun KeysPage(model: AppModel) {
    val look = model.look
    Spacer(Modifier.height(12.dp))
    KeyRows(look.keys, remember { KeyLatches() }) {}
    Spacer(Modifier.height(4.dp))
    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        hint("The row above the keyboard. Past ten keys it wraps onto a second row.")
        items(look.keys, key = { "on-" + it.name }) { key ->
            val i = look.keys.indexOf(key)
            KeyEntry(key) {
                SmallButton("↑", enabled = i > 0) { model.changeLook(look.copy(keys = look.keys.swap(i, i - 1))) }
                SmallButton("↓", enabled = i < look.keys.lastIndex) { model.changeLook(look.copy(keys = look.keys.swap(i, i + 1))) }
                SmallButton("✕") { model.changeLook(look.copy(keys = look.keys - key)) }
            }
        }
        val off = ExtraKey.entries - look.keys.toSet()
        if (off.isNotEmpty()) {
            item(key = "add") { Caption("ADD A KEY") }
            items(off, key = { "off-" + it.name }) { key ->
                KeyEntry(key) { SmallButton("+") { model.changeLook(look.copy(keys = look.keys + key)) } }
            }
        }
        if (look.keys != ExtraKey.DEFAULT) {
            item(key = "reset-keys") { Pill("Back to the default keys") { model.changeLook(look.copy(keys = ExtraKey.DEFAULT)) } }
        }
        item { Spacer(Modifier.height(16.dp)) }
    }
}

@Composable
private fun RepliesPage(model: AppModel) {
    val saved = model.savedReplies
    var draft by remember { mutableStateOf("") }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        item { Spacer(Modifier.height(4.dp)) }
        hint(
            "Suggestions under Reply on an agent's alert, sent with one tap: the reply is typed and Enter is pressed. " +
                "When the agent asks with a numbered menu, the alert also gets its first two options as buttons.",
        )
        item(key = "own") { Caption("YOUR OWN") }
        items(saved, key = { "r-$it" }) { text ->
            val i = saved.indexOf(text)
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(12.dp)).background(Tf.Card)
                    .padding(start = 14.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(text, color = Tf.Text, fontSize = 14.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                SmallButton("↑", enabled = i > 0) { model.changeSavedReplies(saved.swap(i, i - 1)) }
                SmallButton("↓", enabled = i < saved.lastIndex) { model.changeSavedReplies(saved.swap(i, i + 1)) }
                SmallButton("✕") { model.changeSavedReplies(saved - text) }
            }
        }
        item(key = "add") {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = draft,
                    onValueChange = { draft = it.take(SavedReplies.MAX_LENGTH) },
                    placeholder = { Text("e.g. run the tests", color = Tf.Dim) },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                    colors = fieldColors(),
                )
                val ok = draft.isNotBlank() && draft.trim() !in saved
                Pill("Add", Modifier.then(if (ok) Modifier else Modifier.alpha(0.4f))) {
                    if (ok) {
                        model.changeSavedReplies(saved + draft.trim())
                        draft = ""
                    }
                }
            }
        }
        item { Spacer(Modifier.height(16.dp)) }
    }
}

@Composable
private fun ServerPage(model: AppModel) {
    val s = model.server
    LazyColumn {
        item {
            Column(Modifier.padding(vertical = 16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (s != null) {
                    Text("${s.user}@${s.host}" + if (s.port != 22) ":${s.port}" else "", color = Tf.Text, fontSize = 15.sp)
                    s.hostKeyFingerprint?.let { Text("Trusted key $it", color = Tf.Dim, fontSize = 12.sp) }
                }
                Pill("Change server…") { model.editServer() }
                Spacer(Modifier.height(8.dp))
                Text("This device's key", color = Tf.Text, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                Body("The line for ~/.ssh/authorized_keys on the server, limited to tuxflow-agents.")
                KeyLine(model)
            }
        }
    }
}

@Composable
private fun AlertsPage(model: AppModel) {
    val context = LocalContext.current
    val alerts = model.alerts
    val status by AlertService.statusFlow.collectAsState()
    var denied by remember { mutableStateOf(false) }
    // Re-read when the user comes back from a system screen (permission, battery).
    var resumed by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        resumed++
        onPauseOrDispose {}
    }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        denied = !granted
        if (granted) model.changeAlerts(alerts.copy(enabled = true))
    }
    val pkg = context.packageName
    val sound = remember(resumed) { AlertService.soundName(context) }
    val unrestricted = remember(resumed) {
        context.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(pkg)
    }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item { Spacer(Modifier.height(8.dp)) }
        item {
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Tf.Card)
                    .clickable(role = Role.Switch) {
                        when {
                            alerts.enabled -> model.changeAlerts(alerts.copy(enabled = false))
                            !AlertService.canNotify(context) && Build.VERSION.SDK_INT >= 33 ->
                                ask.launch(Manifest.permission.POST_NOTIFICATIONS)
                            else -> model.changeAlerts(alerts.copy(enabled = true))
                        }
                    }
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text("Alert me when an agent needs me", color = Tf.Text, fontSize = 15.sp)
                    Text(
                        when (val s = status) {
                            AlertStatus.Off -> "Off"
                            AlertStatus.Connecting -> "Connecting…"
                            is AlertStatus.Listening -> "Listening · ${s.agents} agent${if (s.agents == 1) "" else "s"} running"
                            is AlertStatus.Retrying -> "Reconnecting · ${s.why}"
                        },
                        color = if (status is AlertStatus.Retrying) Tf.Attention else Tf.Secondary,
                        fontSize = 12.sp,
                    )
                }
                Switch(checked = alerts.enabled, onCheckedChange = null)
            }
        }
        if (denied) {
            item {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Body("Notifications are off for TuxFlow, so there is nothing to alert with.")
                    Pill("Notification settings") {
                        context.startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, pkg))
                    }
                }
            }
        }
        item {
            Text(
                "Your phone keeps one connection to your server, with the same key, and buzzes when an agent has rung and nobody " +
                    "answered it, at your desk or here. No other service is involved. It stays quiet while you have the app on " +
                    "screen. Alerts run while the app is in your recent apps; swiping it away ends them, and the connection, until you open it again.",
                color = Tf.Secondary,
                fontSize = 13.sp,
            )
        }
        item { Caption("BUZZ AFTER") }
        item {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                for (d in AlertSettings.DELAYS) {
                    val on = d == alerts.delaySecs
                    Box(
                        Modifier.weight(1f).height(40.dp).clip(RoundedCornerShape(10.dp))
                            .background(if (on) Tf.Remote.copy(alpha = 0.12f) else Tf.Card)
                            .border(1.dp, if (on) Tf.Remote.copy(alpha = 0.7f) else Color.Transparent, RoundedCornerShape(10.dp))
                            .clickable(role = Role.RadioButton) { model.changeAlerts(alerts.copy(delaySecs = d)) },
                        contentAlignment = Alignment.Center,
                    ) { Text(delayLabel(d), color = if (on) Tf.Remote else Tf.Text, fontSize = 12.sp) }
                }
            }
        }
        item {
            Text(
                "How long a bell goes unanswered before the phone buzzes. Answering it anywhere first means no buzz.",
                color = Tf.Secondary,
                fontSize = 13.sp,
            )
        }
        item { Caption("SOUND") }
        item {
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(Tf.Card)
                    .clickable(role = Role.Button) { AlertService.soundSettings(context) }
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Alert sound", color = Tf.Text, fontSize = 15.sp, modifier = Modifier.weight(1f))
                Text(sound, color = Tf.Secondary, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 180.dp))
                Text("  ›", color = Tf.Dim, fontSize = 18.sp)
            }
        }
        item {
            Text(
                "Android keeps a notification's sound in its own settings: pick one under Sound there, from the sounds on this phone.",
                color = Tf.Secondary,
                fontSize = 13.sp,
            )
        }
        if (alerts.enabled) {
            item { Caption("IN THE BACKGROUND") }
            item {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (!unrestricted) {
                        Body("Android may pause the connection while the phone sleeps, and alerts then arrive late.")
                        Pill("Let TuxFlow run in the background") {
                            context.startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$pkg")))
                        }
                    }
                    Body(
                        "On some phones (OnePlus, Xiaomi) also set TuxFlow's battery use to Unrestricted in its app info. " +
                            "While alerts are on, a quiet \"Alerts\" notification shows the connection.",
                    )
                    Pill("App info") {
                        context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$pkg")))
                    }
                }
            }
        }
        item { Spacer(Modifier.height(16.dp)) }
    }
}

private fun delayLabel(secs: Int): String = when {
    secs == 0 -> "At once"
    secs < 60 -> "$secs s"
    else -> "${secs / 60} min"
}

private fun LazyListScope.hint(text: String) {
    item(key = "hint") { Text(text, color = Tf.Secondary, fontSize = 13.sp, modifier = Modifier.padding(top = 8.dp)) }
}

@Composable
private fun Caption(text: String) {
    Text(text, color = Tf.Dim, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 6.dp))
}

/** A few lines as an agent's terminal shows them, in the chosen font, size and colours. */
@Composable
private fun TerminalPreview(look: TerminalLook, theme: TerminalTheme) {
    val family = look.font.family(LocalContext.current)
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).background(theme.bg)
            .border(1.dp, Tf.Hairline, RoundedCornerShape(14.dp)).padding(12.dp),
    ) {
        val lines = listOf(
            buildAnnotatedString {
                withStyle(SpanStyle(color = theme.ansi(4))) { append("~/webshop") }
                withStyle(SpanStyle(color = theme.ansi(2))) { append(" main") }
                withStyle(SpanStyle(color = theme.fg)) { append(" ❯ claude") }
            },
            buildAnnotatedString {
                withStyle(SpanStyle(color = theme.ansi(2))) { append("● ") }
                withStyle(SpanStyle(color = theme.fg)) { append("Update(src/cart.ts)") }
            },
            buildAnnotatedString { withStyle(SpanStyle(color = theme.ansi(1))) { append("  - total = items.length") } },
            buildAnnotatedString { withStyle(SpanStyle(color = theme.ansi(2))) { append("  + total = sum(items)") } },
            buildAnnotatedString {
                withStyle(SpanStyle(color = theme.ansi(3))) { append("✻ ") }
                withStyle(SpanStyle(color = theme.ansi(8))) { append("Thinking… (esc to interrupt)") }
            },
            buildAnnotatedString {
                withStyle(SpanStyle(color = theme.fg)) { append("> ") }
                withStyle(SpanStyle(background = theme.fg.copy(alpha = 0.85f))) { append(" ") }
            },
        )
        for (line in lines) Text(line, fontFamily = family, fontSize = look.size.sp, style = NO_LIGATURES, maxLines = 1)
        Spacer(Modifier.height(10.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(3.dp)) {
            for (i in 0 until 16) Box(Modifier.weight(1f).height(10.dp).clip(RoundedCornerShape(2.dp)).background(theme.ansi(i)))
        }
    }
}

@Composable
private fun Choice(selected: Boolean, onClick: () -> Unit, content: @Composable () -> Unit) {
    Column(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp))
            .background(if (selected) Tf.Remote.copy(alpha = 0.12f) else Tf.Chip)
            .border(1.dp, if (selected) Tf.Remote.copy(alpha = 0.6f) else Color.Transparent, RoundedCornerShape(14.dp))
            .clickable(role = Role.RadioButton, onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 10.dp),
    ) { content() }
}

/** A theme as a tile: its background with text and five of its colours, the name under it. */
@Composable
private fun ThemeTile(t: TerminalTheme, selected: Boolean, modifier: Modifier, onClick: () -> Unit) {
    Column(
        modifier.clip(RoundedCornerShape(12.dp))
            .background(if (selected) Tf.Remote.copy(alpha = 0.12f) else Tf.Card)
            .border(1.dp, if (selected) Tf.Remote.copy(alpha = 0.7f) else Color.Transparent, RoundedCornerShape(12.dp))
            .clickable(role = Role.RadioButton, onClick = onClick)
            .padding(6.dp),
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Row(
            Modifier.fillMaxWidth().height(30.dp).clip(RoundedCornerShape(8.dp)).background(t.bg)
                .border(1.dp, Tf.Hairline, RoundedCornerShape(8.dp)).padding(horizontal = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text("Aa", color = t.fg, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
            for (i in 1..5) Box(Modifier.size(6.dp).clip(CircleShape).background(t.ansi(i)))
        }
        Text(
            t.name(),
            color = if (selected) Tf.Remote else Tf.Text,
            fontSize = 12.5.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 2.dp),
        )
    }
}

@Composable
private fun KeyEntry(key: ExtraKey, actions: @Composable () -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(12.dp)).background(Tf.Card).padding(horizontal = 10.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        KeyButton(key.label, Modifier.width(52.dp), icon = key.icon) {}
        Text(key.hint, color = Tf.Secondary, fontSize = 13.sp, modifier = Modifier.weight(1f).padding(start = 6.dp))
        actions()
    }
}

@Composable
private fun SmallButton(label: String, enabled: Boolean = true, onClick: () -> Unit) {
    Box(
        Modifier.size(40.dp).clip(CircleShape).clickable(enabled = enabled, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { Text(label, color = if (enabled) Tf.Text else Tf.Stopped, fontSize = 16.sp) }
}

/** The desktop's label without the "(Default)" it carries in the desktop's picker. */
private fun TerminalTheme.name(): String = label.removeSuffix(" (Default)")

private fun <T> List<T>.swap(a: Int, b: Int): List<T> = toMutableList().also { val x = it[a]; it[a] = it[b]; it[b] = x }
