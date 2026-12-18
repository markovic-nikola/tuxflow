package com.tuxflow.android

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import androidx.compose.ui.graphics.toArgb
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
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
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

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
 * Listens for agents that need the user, while alerts are on: one SSH
 * connection of its own running `tuxflow-agents --watch`, which prints the
 * agent list whenever the set of bells unanswered for the delay changes, and
 * every minute regardless. Nothing but the user's server is involved.
 *
 * Android shows a foreground service as a notification of its own; it sits
 * in a silent channel. The connection is reopened after any drop, at once
 * when the phone gets a network back, and called dead when the picker's
 * minute heartbeat has not arrived for [SILENT_MS].
 */
class AlertService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var remote: Remote? = null
    /** Session name -> the bell it was notified for. */
    private val notified = mutableMapOf<String, Long>()
    private val wake = Channel<Unit>(Channel.CONFLATED)
    private var netCallback: ConnectivityManager.NetworkCallback? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        createChannels(this)
        val type = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0
        ServiceCompat.startForeground(this, WATCHING_ID, watching("Connecting…"), type)
        netCallback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                wake.trySend(Unit)
            }
        }.also { getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(it) }
        scope.launch { listen() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_RESTART) {
            // The delay changed: drop the connection, and listen again with the new one.
            remote?.disconnect()
            wake.trySend(Unit)
        }
        return START_STICKY
    }

    override fun onDestroy() {
        netCallback?.let { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(it) }
        scope.cancel()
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
            r.disconnect()
            status.value = AlertStatus.Retrying(why, backoff)
            show(watching("Reconnecting to ${server.label}…"))
            // A network coming back, or the delay changing, retries at once.
            withTimeoutOrNull(backoff * 1000L) { wake.receive() }
            backoff = (backoff * 2).coerceAtMost(MAX_BACKOFF)
        }
    }

    private fun onList(list: AgentList, delaySecs: Int, server: Server) {
        val due = list.agents.filter { it.running && it.rang > 0 && list.now - it.rang >= delaySecs }
        val nm = NotificationManagerCompat.from(this)
        for (a in due) {
            if (notified[a.session] == a.rang) continue
            notified[a.session] = a.rang
            if (canNotify(this)) nm.notify(a.session, ALERT_ID, alert(a))
        }
        for (session in notified.keys - due.map { it.session }.toSet()) {
            notified.remove(session)
            nm.cancel(session, ALERT_ID)
        }
        val running = list.agents.count { it.running }
        status.value = AlertStatus.Listening(running)
        show(watching("Watching $running agent${if (running == 1) "" else "s"} on ${server.label}"))
    }

    private fun alert(a: Agent): Notification =
        NotificationCompat.Builder(this, ALERTS)
            .setSmallIcon(R.drawable.ic_notification)
            .setColor(Tf.Remote.toArgb())
            .setContentTitle("${a.title} · ${a.project}")
            .setContentText(a.summary.ifEmpty { "Needs you" })
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setOnlyAlertOnce(true)
            .setAutoCancel(true)
            .setContentIntent(
                PendingIntent.getActivity(
                    this,
                    a.session.hashCode(),
                    Intent(this, MainActivity::class.java)
                        .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                        .putExtra(EXTRA_SESSION, a.session),
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                ),
            )
            .build()

    private fun watching(text: String): Notification =
        NotificationCompat.Builder(this, WATCHING)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("Alerts")
            .setContentText(text)
            .setOngoing(true)
            .setSilent(true)
            .setPriority(NotificationCompat.PRIORITY_MIN)
            .setContentIntent(
                PendingIntent.getActivity(
                    this,
                    0,
                    Intent(this, MainActivity::class.java).setFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
                    PendingIntent.FLAG_IMMUTABLE,
                ),
            )
            .build()

    private fun show(n: Notification) {
        if (canNotify(this)) NotificationManagerCompat.from(this).notify(WATCHING_ID, n)
    }

    companion object {
        private const val ALERTS = "alerts"
        private const val WATCHING = "watching"
        private const val ALERT_ID = 1
        private const val WATCHING_ID = 2
        private const val SILENT_MS = 150_000L // the picker's WATCH_BEAT is 60 s
        private const val MAX_BACKOFF = 60
        private const val ACTION_RESTART = "restart"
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

        /** An agent answered in the app: its alert has no business staying up. */
        fun dismiss(context: Context, session: String) {
            NotificationManagerCompat.from(context).cancel(session, ALERT_ID)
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
            nm.createNotificationChannel(
                NotificationChannel(WATCHING, "Listening for alerts", NotificationManager.IMPORTANCE_MIN).apply {
                    description = "Shown while TuxFlow keeps its connection for alerts"
                    setShowBadge(false)
                },
            )
        }
    }
}

/** Brings the listener back after a reboot or an app update. */
class AlertBoot : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED) {
            AlertService.sync(context)
        }
    }
}
