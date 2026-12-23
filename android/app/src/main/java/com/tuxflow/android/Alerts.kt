package com.tuxflow.android

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.provider.Settings
import android.media.RingtoneManager
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import androidx.annotation.RequiresApi
import androidx.compose.ui.graphics.toArgb
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.RemoteInput
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.util.concurrent.ConcurrentHashMap

/** Whether to listen for agents that need the user, and how long a bell must go unanswered first. */
data class AlertSettings(val enabled: Boolean = false, val delaySecs: Int = DEFAULT_DELAY) {
    companion object {
        const val DEFAULT_DELAY = 30
        val DELAYS = listOf(0, 15, 30, 60, 120, 300)
        private const val FILE = "alerts"

        fun load(context: Context): AlertSettings {
            val p = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            return AlertSettings(p.getBoolean("enabled", false), p.getInt("delay", DEFAULT_DELAY))
        }
    }

    fun save(context: Context) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putBoolean("enabled", enabled)
            .putInt("delay", delaySecs)
            .apply()
    }
}

/** What the listener is doing, for the Alerts page. */
sealed interface AlertStatus {
    data object Off : AlertStatus
    data object Connecting : AlertStatus
    data class Listening(val agents: Int) : AlertStatus
    data class Retrying(val why: String, val inSecs: Int) : AlertStatus
}

/**
 * Which bells may alert now. None while the app is on screen: they are held,
 * and what still waits when the user leaves is handed back, but for the agent
 * whose terminal was open ([hidden]).
 */
internal class AlertGate {
    private var onScreen = false
    private val held = LinkedHashMap<String, Agent>()

    /** Whether to alert for [a] now; held otherwise. */
    @Synchronized
    fun rang(a: Agent): Boolean {
        if (onScreen) held[a.session] = a else held.remove(a.session)
        return !onScreen
    }

    /** Answered, or opened in the app. */
    @Synchronized
    fun forget(session: String) {
        held.remove(session)
    }

    @Synchronized
    fun shown() {
        onScreen = true
    }

    @Synchronized
    fun hidden(open: String?): List<Agent> {
        onScreen = false
        return held.values.filter { it.session != open }.also { held.clear() }
    }

    /** The listener ended: nobody is left to alert for these. */
    @Synchronized
    fun clear() {
        held.clear()
    }
}

/**
 * Listens for agents that need the user, while alerts are on: one SSH
 * connection of its own running `tuxflow-agents --watch`, which prints the
 * agent list whenever the set of bells unanswered for the delay changes, and
 * every minute regardless. Nothing but the user's server is involved.
 *
 * Android shows a foreground service as a notification of its own; it sits
 * in a silent channel. The connection is reopened after any drop, at once
 * when the phone gets a network back, and called dead when the picker's
 * minute heartbeat has not arrived for [SILENT_MS].
 *
 * Nothing alerts while the app is on screen ([AlertGate]); an agent still
 * waiting when the user leaves gets its alert then, without a sound.
 */
class AlertService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    @Volatile private var remote: Remote? = null
    /** Session name -> the bell it was notified for, and what its screen showed then. */
    private val notified = ConcurrentHashMap<String, Long>()
    private val peeks = ConcurrentHashMap<String, String>()
    private val wake = Channel<Unit>(Channel.CONFLATED)
    @Volatile private var lastList: AgentList? = null
    private var netCallback: ConnectivityManager.NetworkCallback? = null

    /** Listening, as the app asked; a reply tapped on an alert after it closed starts the service without. */
    private var watching = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createChannels(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_REPLY -> reply(intent) { if (!watching) stopSelf(startId) }
            else -> {
                if (watching && intent?.action == ACTION_RESTART) {
                    // The delay changed: drop the connection, and listen again with the new one.
                    remote?.disconnect()
                    wake.trySend(Unit)
                }
                if (!watching) watch()
            }
        }
        return if (watching) START_STICKY else START_NOT_STICKY
    }

    private fun watch() {
        watching = true
        val type = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0
        ServiceCompat.startForeground(this, WATCHING_ID, watching("Connecting…"), type)
        netCallback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                wake.trySend(Unit)
            }
        }.also { getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(it) }
        scope.launch { listen() }
        if (Build.VERSION.SDK_INT >= 36) scope.launch { glance() }
        scope.launch { for (a in left) if (notified[a.session] == a.rang) announce(a, silent = true) }
    }

    /**
     * Swiped out of recent apps: alerts end with the app, connection and its
     * "Alerts" notification too, until the app is opened again. An alert
     * already up stays, and its replies still work.
     */
    override fun onTaskRemoved(rootIntent: Intent?) {
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        netCallback?.let { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(it) }
        scope.cancel()
        gate.clear()
        NotificationManagerCompat.from(this).cancel(GLANCE_ID)
        remote?.disconnect()
        status.value = AlertStatus.Off
        super.onDestroy()
    }

    private suspend fun listen() {
        var backoff = 2
        while (scope.isActive) {
            val server = Server.load(this)
            val settings = AlertSettings.load(this)
            if (server == null || !settings.enabled) {
                stopSelf()
                return
            }
            val r = Remote(server, keepAliveSecs = 0).also { remote = it }
            status.value = AlertStatus.Connecting
            show(watching("Connecting to ${server.label}…"))
            var failure: Throwable? = null
            var quiet = false
            val reader = scope.launch(Dispatchers.IO) {
                try {
                    r.watch(settings.delaySecs) { list ->
                        backoff = 2
                        onList(list, settings.delaySecs, server)
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Throwable) {
                    failure = e
                }
            }
            // Called dead when the heartbeat stops; the read alone would wait for TCP to give up.
            while (reader.isActive) {
                withTimeoutOrNull(15_000) { reader.join() }
                if (reader.isActive && r.silentForMs() > SILENT_MS) {
                    quiet = true
                    r.disconnect()
                    reader.join()
                }
            }
            val why = if (quiet) "The connection went quiet" else failure?.message ?: "The connection closed"
            // Not left for others to use: a call on it would open it again.
            remote = null
            r.disconnect()
            status.value = AlertStatus.Retrying(why, backoff)
            show(watching("Reconnecting to ${server.label}…"))
            // A network coming back, or the delay changing, retries at once.
            withTimeoutOrNull(backoff * 1000L) { wake.receive() }
            backoff = (backoff * 2).coerceAtMost(MAX_BACKOFF)
        }
    }

    private fun onList(list: AgentList, delaySecs: Int, server: Server) {
        lastList = list
        if (Build.VERSION.SDK_INT >= 36 && !onScreen.value) showGlance(Glance.of(list, delaySecs))
        val due = list.agents.filter { it.calls && list.now - it.rang >= delaySecs }
        val nm = NotificationManagerCompat.from(this)
        for (a in due) {
            if (notified[a.session] == a.rang) continue
            notified[a.session] = a.rang
            peeks.remove(a.session)
            if (gate.rang(a)) announce(a, silent = false)
        }
        for (session in notified.keys - due.map { it.session }.toSet()) {
            notified.remove(session)
            peeks.remove(session)
            gate.forget(session)
            nm.cancel(session, ALERT_ID)
        }
        val running = list.agents.count { it.running }
        status.value = AlertStatus.Listening(running)
        show(watching("Watching $running agent${if (running == 1) "" else "s"} on ${server.label}"))
    }

    /**
     * The Live Update, while the app is off screen. `--watch` prints a line
     * a minute when no bell changes, so while something is shown the list is
     * read more often, or "working" would outlive the work.
     */
    @RequiresApi(36)
    private suspend fun glance(): Nothing = onScreen.collectLatest { on ->
        showGlance(null)
        if (on) return@collectLatest
        while (true) {
            val list = try {
                withContext(Dispatchers.IO) { remote?.agents() }
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null // reconnecting; the watch line that follows shows it again
            }
            showGlance(list?.let { Glance.of(it, AlertSettings.load(this).delaySecs) })
            do delay(GLANCE_MS) while (glanced == null)
        }
    }

    @Volatile private var glanced: Glance? = null

    @RequiresApi(36)
    private fun showGlance(g: Glance?) {
        val nm = NotificationManagerCompat.from(this)
        if (g == null || !canNotify(this) || !nm.canPostPromotedNotifications()) {
            if (glanced != null) nm.cancel(GLANCE_ID)
            glanced = null
            return
        }
        if (g == glanced) return
        glanced = g
        nm.notify(
            GLANCE_ID,
            NotificationCompat.Builder(this, GLANCE)
                .setSmallIcon(R.drawable.ic_glance)
                .setColor(Tf.Ground.toArgb())
                .setContentTitle(g.title)
                .setContentText(g.text)
                .setShortCriticalText(g.chip)
                .setRequestPromotedOngoing(true)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setContentIntent(openApp(GLANCE_ID, g.session))
                .build(),
        )
    }

    /** Opens the app, at the terminal of [session] if given. */
    private fun openApp(request: Int, session: String?): PendingIntent = PendingIntent.getActivity(
        this,
        request,
        Intent(this, MainActivity::class.java)
            .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .apply { if (session != null) putExtra(EXTRA_SESSION, session) },
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )

    /** Posts [a]'s alert, then again with what it is asking, so a reply from the alert is not a blind one. */
    private fun announce(a: Agent, silent: Boolean) {
        if (!canNotify(this)) return
        val nm = NotificationManagerCompat.from(this)
        nm.notify(a.session, ALERT_ID, alert(a, silent = silent))
        val r = remote ?: return
        val id = a.id?.takeIf { lastList?.has("peek") == true } ?: return
        scope.launch(Dispatchers.IO) {
            val lines = try {
                r.peek(id, PEEK_LINES)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                return@launch
            }
            if (notified[a.session] != a.rang || lines.isBlank()) return@launch
            peeks[a.session] = lines
            nm.notify(a.session, ALERT_ID, alert(a, silent = silent))
        }
    }

    /**
     * An agent that needs the user: its screen's last lines when they have
     * been read, [problem] when a reply from here failed, and the replies —
     * the first two options of a menu on its screen as buttons (Android
     * allows three actions), and Reply, which takes typing and suggests
     * the user's own saved replies (none built in).
     */
    private fun alert(a: Agent, problem: String? = null, silent: Boolean = false): Notification {
        val lines = peeks[a.session]
        val outcome = a.outcome?.replaceFirstChar(Char::uppercase)
        val text = problem ?: listOfNotNull(outcome, a.summary.ifEmpty { null }).joinToString(" · ").ifEmpty { "Needs you" }
        val choices = SavedReplies.load(this).distinct().toTypedArray<CharSequence>()
        val replies = lastList?.has("send") == true
        return NotificationCompat.Builder(this, ALERTS)
            .setSmallIcon(R.drawable.ic_notification)
            .setColor(Tf.Remote.toArgb())
            .setContentTitle("${a.title} · ${a.project}")
            .setContentText(text)
            .setStyle(
                NotificationCompat.BigTextStyle().bigText(
                    lines?.let(AgentScreen::tidy)?.ifEmpty { null }?.let { listOfNotNull(problem ?: outcome, it).joinToString("\n") } ?: text,
                ),
            )
            .apply {
                if (replies) {
                    // Buttons only for a menu on screen; a finished agent wants words.
                    for (b in lines?.let(QuickReply::menu).orEmpty().take(2)) addAction(replyAction(a, b))
                    addAction(
                        NotificationCompat.Action.Builder(R.drawable.ic_notification, "Reply", replyIntent(a, null, mutable = true))
                            .addRemoteInput(RemoteInput.Builder(KEY_TEXT).setLabel("Reply to ${a.title}").setChoices(choices).build())
                            .setAllowGeneratedReplies(false)
                            .build(),
                    )
                }
            }
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setOnlyAlertOnce(true)
            .setSilent(silent)
            .setAutoCancel(true)
            .setContentIntent(openApp(a.session.hashCode(), a.session))
            .build()
    }

    private fun replyAction(a: Agent, r: QuickReply) =
        NotificationCompat.Action.Builder(R.drawable.ic_notification, r.label, replyIntent(a, r, mutable = false)).build()

    /** To this service: [r], or with [r] null the text typed under Reply (which needs a mutable intent). */
    private fun replyIntent(a: Agent, r: QuickReply?, mutable: Boolean): PendingIntent {
        val intent = Intent(this, AlertService::class.java)
            .setAction(ACTION_REPLY)
            .putExtra(EXTRA_SESSION, a.session)
            .putExtra(EXTRA_ID, a.id)
            .putExtra(EXTRA_KEYS, r?.keys)
            .putExtra(EXTRA_LABEL, r?.label)
            .putExtra(EXTRA_TEXT, r?.text)
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or if (mutable) PendingIntent.FLAG_MUTABLE else PendingIntent.FLAG_IMMUTABLE
        return PendingIntent.getService(this, "${a.session}/${r?.label ?: "typed"}".hashCode(), intent, flags)
    }

    /** A reply from an alert: sent over this service's own connection, and the alert goes once it lands. */
    /** Sends the reply [intent] carries, then [done] (at once when it carries none). */
    private fun reply(intent: Intent, done: () -> Unit) {
        val session = intent.getStringExtra(EXTRA_SESSION)
        val id = intent.getStringExtra(EXTRA_ID)
        val typed = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(KEY_TEXT)?.toString()?.trim()
        val r = when {
            !typed.isNullOrEmpty() -> QuickReply.typed(typed)
            intent.getStringExtra(EXTRA_KEYS) != null -> QuickReply(intent.getStringExtra(EXTRA_LABEL) ?: "", keys = intent.getStringExtra(EXTRA_KEYS))
            intent.getStringExtra(EXTRA_TEXT) != null -> QuickReply.typed(intent.getStringExtra(EXTRA_TEXT)!!)
            else -> null
        }
        val server = Server.load(this)
        if (session == null || id == null || r == null || server == null) return done()
        scope.launch(Dispatchers.IO) {
            val nm = NotificationManagerCompat.from(this@AlertService)
            val title = lastList?.agents?.firstOrNull { it.session == session }?.let { "${it.title} · ${it.project}" }
            try {
                (remote ?: Remote(server)).send(id, r)
                // Cancelling alone is not enough after a typed reply: Android 15
                // keeps a notification it was replied in on screen until the app
                // posts to it again. So it says what was sent and times out itself.
                if (canNotify(this@AlertService)) nm.notify(session, ALERT_ID, sent(title ?: "Sent", r.label))
                delay(SENT_SHOWN_MS)
                nm.cancel(session, ALERT_ID)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                // Back as it was, saying why, so the reply can be tried again or made in the app.
                val a = lastList?.agents?.firstOrNull { it.session == session }
                if (a != null && canNotify(this@AlertService)) nm.notify(session, ALERT_ID, alert(a, "Not sent: ${e.message ?: e.javaClass.simpleName}"))
            } finally {
                done()
            }
        }
    }

    private fun sent(title: String, label: String): Notification =
        NotificationCompat.Builder(this, ALERTS)
            .setSmallIcon(R.drawable.ic_notification)
            .setColor(Tf.Remote.toArgb())
            .setContentTitle(title)
            .setContentText("Sent: $label")
            .setSilent(true)
            .setOnlyAlertOnce(true)
            .setTimeoutAfter(SENT_SHOWN_MS)
            .build()

    private fun watching(text: String): Notification =
        NotificationCompat.Builder(this, WATCHING)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Alerts")
            .setContentText(text)
            .setOngoing(true)
            .setSilent(true)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setContentIntent(openApp(0, null))
            .build()

    private fun show(n: Notification) {
        if (canNotify(this)) NotificationManagerCompat.from(this).notify(WATCHING_ID, n)
    }

    companion object {
        private const val ALERTS = "alerts"
        private const val WATCHING = "watching"
        private const val ALERT_ID = 1
        private const val WATCHING_ID = 2
        private const val GLANCE = "glance"
        private const val GLANCE_ID = 3
        private const val GLANCE_MS = 15_000L
        private const val SILENT_MS = 150_000L // the picker's WATCH_BEAT is 60 s
        private const val MAX_BACKOFF = 60
        private const val ACTION_RESTART = "restart"
        private const val ACTION_REPLY = "reply"
        private const val EXTRA_ID = "id"
        private const val EXTRA_KEYS = "keys"
        private const val EXTRA_LABEL = "label"
        private const val EXTRA_TEXT = "text"
        private const val KEY_TEXT = "typed"
        /** Enough for [AgentScreen.SHOWN] lines once the TUI's furniture is dropped. */
        private const val PEEK_LINES = 30
        private const val SENT_SHOWN_MS = 2_500L
        const val EXTRA_SESSION = "session"

        val status: MutableStateFlow<AlertStatus> = MutableStateFlow(AlertStatus.Off)
        val statusFlow: StateFlow<AlertStatus> get() = status

        /** Start or stop the listener to match the saved settings. */
        fun sync(context: Context, restart: Boolean = false) {
            val on = AlertSettings.load(context).enabled && Server.load(context) != null
            val intent = Intent(context, AlertService::class.java)
            if (on) {
                if (restart) intent.action = ACTION_RESTART
                ContextCompat.startForegroundService(context, intent)
            } else {
                context.stopService(intent)
            }
        }

        private val gate = AlertGate()
        private val onScreen = MutableStateFlow(false)

        /** Agents still waiting when the app went off screen, for the listener to post. */
        private val left = Channel<Agent>(Channel.UNLIMITED)

        /** The app came on screen: no alerts until [appHidden]. */
        fun appShown() {
            gate.shown()
            onScreen.value = true
        }

        /** The app went off screen, with the terminal of session [open] in it, if any. */
        fun appHidden(open: String?) {
            for (a in gate.hidden(open)) left.trySend(a)
            onScreen.value = false
        }

        /** An agent answered in the app: its alert has no business staying up. */
        fun dismiss(context: Context, session: String) {
            gate.forget(session)
            NotificationManagerCompat.from(context).cancel(session, ALERT_ID)
        }

        /**
         * The alert sound's name as the device calls it, "Silent" for none.
         * Android keeps a channel's sound for the user to change, so this
         * only reads it; [soundSettings] is where it is picked.
         */
        fun soundName(context: Context): String {
            createChannels(context)
            val uri = context.getSystemService(NotificationManager::class.java).getNotificationChannel(ALERTS)?.sound
                ?: return "Silent"
            return runCatching { RingtoneManager.getRingtone(context, uri)?.getTitle(context) }.getOrNull() ?: "Default"
        }

        /** The system page for the alert channel, whose Sound entry lists the device's sounds. */
        fun soundSettings(context: Context) {
            createChannels(context)
            context.startActivity(
                Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                    .putExtra(Settings.EXTRA_CHANNEL_ID, ALERTS),
            )
        }

        fun canNotify(context: Context): Boolean =
            Build.VERSION.SDK_INT < 33 ||
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED

        private fun createChannels(context: Context) {
            val nm = context.getSystemService(NotificationManager::class.java)
            nm.createNotificationChannel(
                NotificationChannel(ALERTS, "Agents that need you", NotificationManager.IMPORTANCE_HIGH).apply {
                    description = "An agent's bell went unanswered"
                },
            )
            // Live Updates are refused in a channel of the lowest importance.
            nm.createNotificationChannel(
                NotificationChannel(GLANCE, "Agents at work", NotificationManager.IMPORTANCE_DEFAULT).apply {
                    description = "How many agents work or wait, while the app is not on screen"
                    setSound(null, null)
                    enableVibration(false)
                    setShowBadge(false)
                },
            )
            nm.createNotificationChannel(
                NotificationChannel(WATCHING, "Listening for alerts", NotificationManager.IMPORTANCE_MIN).apply {
                    description = "Shown while TuxFlow keeps its connection for alerts"
                    setShowBadge(false)
                },
            )
        }
    }
}
