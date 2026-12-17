package com.tuxflow.android

import android.content.Context

/** The one server this app talks to, and the host key it was told to trust. */
data class Server(
    val host: String,
    val user: String,
    val port: Int = 22,
    val hostKeyType: String? = null,
    val hostKeyFingerprint: String? = null,
) {
    /** A hostname's first part ("my-server" of my-server.example.com); an IP address whole. */
    val label: String
        get() = if (host.contains(':') || host.all { it.isDigit() || it == '.' }) host else host.substringBefore('.')

    companion object {
        private const val FILE = "server"

        fun load(context: Context): Server? {
            val p = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            val host = p.getString("host", null) ?: return null
            return Server(
                host = host,
                user = p.getString("user", null) ?: return null,
                port = p.getInt("port", 22),
                hostKeyType = p.getString("hostKeyType", null),
                hostKeyFingerprint = p.getString("hostKeyFingerprint", null),
            )
        }
    }

    fun save(context: Context) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putString("host", host)
            .putString("user", user)
            .putInt("port", port)
            .putString("hostKeyType", hostKeyType)
            .putString("hostKeyFingerprint", hostKeyFingerprint)
            .apply()
    }
}
