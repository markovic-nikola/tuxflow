package com.tuxflow.android

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.IntentCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/**
 * A release newer than the running app, with its APK.
 *
 * The phone app is installed from a file, so nothing updates it but itself:
 * it asks GitHub for the latest release (the one the desktop's update chip
 * reads) and offers the `tuxflow-<version>-android.apk` it carries when that
 * is newer. The version is the APK's own, not the release's: a release that
 * left the app as it was carries the last APK again (scripts/android-apk.sh),
 * and that is no update. The download is checked against the asset's SHA-256 digest
 * from the same answer, and Android then checks that the APK is signed with
 * the key the installed app carries, so only our own build can replace us.
 */
data class Release(val version: String, val apkUrl: String, val size: Long, val sha256: String?, val page: String)

/** Where an update stands, drawn by the list's banner and Settings. */
sealed interface UpdateState {
    data object Idle : UpdateState
    /** Android's setting that lets TuxFlow install apps is open; the install goes on once it is given. */
    data object NeedsAllow : UpdateState
    data class Downloading(val percent: Int) : UpdateState
    /** Handed to Android's installer, which asks the user. */
    data object Installing : UpdateState
    data class Failed(val why: String) : UpdateState

    /** How the update to [version] goes, in words. */
    fun words(version: String): String = when (this) {
        Idle -> "TuxFlow $version is ready to install."
        NeedsAllow -> "Allow TuxFlow to install apps, and the update goes on."
        is Downloading -> "Downloading TuxFlow $version… $percent %"
        Installing -> "Confirm the update in Android's dialog."
        is Failed -> why
    }

    /** Whether it goes on by itself, with nothing to tap in the app. */
    val busy: Boolean get() = this is Downloading || this == Installing
}

object Updates {
    private const val LATEST = "https://api.github.com/repos/markovic-nikola/tuxflow/releases/latest"

    /**
     * How often the app asks at most. GitHub allows an address 60 unsigned
     * API calls an hour.
     */
    const val CHECK_EVERY_MS = 60 * 60 * 1000L

    var state by mutableStateOf<UpdateState>(UpdateState.Idle)

    @Serializable
    private data class GhAsset(val name: String, val size: Long, val digest: String? = null, val browser_download_url: String)

    @Serializable
    private data class GhRelease(val html_url: String, val assets: List<GhAsset> = emptyList())

    private val json = Json { ignoreUnknownKeys = true }

    private val APK = Regex("""tuxflow-(\d+\.\d+\.\d+)-android\.apk""")

    /** The APK in GitHub's answer about a release, the newest if it has several; null for anything else. */
    fun parse(answer: String): Release? = runCatching {
        val r = json.decodeFromString<GhRelease>(answer)
        val (version, apk) = r.assets.mapNotNull { a -> APK.matchEntire(a.name)?.let { it.groupValues[1] to a } }
            .reduceOrNull { a, b -> if (newer(b.first, a.first)) b else a } ?: return null
        Release(version, apk.browser_download_url, apk.size, apk.digest?.removePrefix("sha256:"), r.html_url)
    }.getOrNull()

    /** Whether [candidate] is a later MAJOR.MINOR.PATCH than [running]. */
    fun newer(candidate: String, running: String): Boolean {
        fun parts(v: String) = v.substringBefore('-').split('.').map { it.toIntOrNull() ?: 0 }
        val a = parts(candidate)
        val b = parts(running)
        for (i in 0 until maxOf(a.size, b.size)) {
            val x = a.getOrElse(i) { 0 }
            val y = b.getOrElse(i) { 0 }
            if (x != y) return x > y
        }
        return false
    }

    /** GitHub's answer about the latest release, or null when it cannot be asked. */
    suspend fun latestAnswer(): String? = withContext(Dispatchers.IO) {
        runCatching {
            val c = URL(LATEST).openConnection() as HttpURLConnection
            c.connectTimeout = 10_000
            c.readTimeout = 10_000
            c.setRequestProperty("Accept", "application/vnd.github+json")
            c.setRequestProperty("User-Agent", "TuxFlow-Android")
            try {
                if (c.responseCode != 200) null else c.inputStream.bufferedReader().readText()
            } finally {
                c.disconnect()
            }
        }.getOrNull()
    }

    /**
     * Download [release]'s APK into the cache, checking its size and digest,
     * then hand it to Android's installer. Earlier downloads are removed.
     */
    suspend fun install(context: Context, release: Release) {
        val app = context.applicationContext
        if (!app.packageManager.canRequestPackageInstalls()) {
            // Android lets an app install others only once the user allows it in
            // its settings; back from there the app goes on (AppModel.resumeUpdate).
            state = UpdateState.NeedsAllow
            app.startActivity(
                Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${app.packageName}"))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            return
        }
        state = UpdateState.Downloading(0)
        val apk = try {
            download(app, release)
        } catch (e: Exception) {
            state = UpdateState.Failed("The download failed: ${e.message ?: e.javaClass.simpleName}.")
            return
        }
        state = UpdateState.Installing
        try {
            withContext(Dispatchers.IO) { commit(app, apk) }
        } catch (e: Exception) {
            state = UpdateState.Failed("Android refused the update: ${e.message ?: e.javaClass.simpleName}.")
        }
    }

    private suspend fun download(context: Context, release: Release): File = withContext(Dispatchers.IO) {
        val dir = File(context.cacheDir, "updates").apply { mkdirs() }
        dir.listFiles()?.forEach { it.delete() }
        val file = File(dir, "tuxflow-${release.version}-android.apk")
        val c = URL(release.apkUrl).openConnection() as HttpURLConnection
        c.connectTimeout = 15_000
        c.readTimeout = 30_000
        c.setRequestProperty("User-Agent", "TuxFlow-Android")
        val digest = MessageDigest.getInstance("SHA-256")
        try {
            check(c.responseCode == 200) { "HTTP ${c.responseCode}" }
            c.inputStream.use { input ->
                file.outputStream().use { out ->
                    val buf = ByteArray(64 * 1024)
                    var total = 0L
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        out.write(buf, 0, n)
                        digest.update(buf, 0, n)
                        total += n
                        if (release.size > 0) state = UpdateState.Downloading((total * 100 / release.size).toInt().coerceIn(0, 100))
                    }
                }
            }
        } finally {
            c.disconnect()
        }
        check(file.length() == release.size) { "got ${file.length()} bytes of ${release.size}" }
        val got = digest.digest().joinToString("") { "%02x".format(it) }
        check(release.sha256 == null || got.equals(release.sha256, ignoreCase = true)) { "its checksum does not match the release's" }
        file
    }

    private fun commit(context: Context, apk: File) {
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(context.packageName)
            // Once this app is the one that installed itself (after the first
            // update the user confirms), Android may let later ones through
            // without asking again; until then it asks either way.
            if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        val id = installer.createSession(params)
        installer.openSession(id).use { session ->
            session.openWrite("tuxflow.apk", 0, apk.length()).use { out ->
                apk.inputStream().use { it.copyTo(out) }
                session.fsync(out)
            }
            val done = PendingIntent.getBroadcast(
                context,
                id,
                Intent(context, UpdateReceiver::class.java),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
            )
            session.commit(done.intentSender)
        }
    }
}

/** The installer's answer: show its confirmation, or say why it failed. */
class UpdateReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION ->
                IntentCompat.getParcelableExtra(intent, Intent.EXTRA_INTENT, Intent::class.java)
                    ?.let { context.startActivity(it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            // Android replaces the app and ends this process; the new one starts clean.
            PackageInstaller.STATUS_SUCCESS -> Updates.state = UpdateState.Idle
            PackageInstaller.STATUS_FAILURE_ABORTED -> Updates.state = UpdateState.Idle
            else -> Updates.state = UpdateState.Failed(
                intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "The update did not install.",
            )
        }
    }
}
