package com.tuxflow.android

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import net.schmizz.sshj.SSHClient
import net.schmizz.sshj.common.KeyType
import net.schmizz.sshj.transport.TransportException
import net.schmizz.sshj.transport.verification.HostKeyVerifier
import java.security.PublicKey
import java.util.concurrent.TimeUnit

/** A host key the app has not been told to trust, or one that changed. */
class HostKeyProblem(val type: String, val fingerprint: String, val known: String?) :
    Exception(if (known == null) "New server key" else "The server's key changed")

/**
 * One SSH connection to the server, shared by the list and every terminal,
 * opened on first use and again after it drops.
 *
 * The commands are the `tuxflow-agents` modes the picker serves the app, and
 * they are written so one string works through either kind of key: a phone
 * key whose forced command hands SSH_ORIGINAL_COMMAND to `bash -lc` (the
 * README's), and a `tuxflow-agents --serve` key, which takes only these.
 * Hence the full path (a login shell may not have ~/.local/bin on PATH) and
 * single quotes around anything a shell would expand.
 */
class Remote(@Volatile var server: Server) {
    private var client: SSHClient? = null
    private val lock = Mutex()

    suspend fun client(): SSHClient = lock.withLock {
        client?.takeIf { it.isConnected && it.isAuthenticated } ?: withContext(Dispatchers.IO) {
            closeQuietly()
            connect().also { client = it }
        }
    }

    private fun connect(): SSHClient {
        val s = server
        var seen: Pair<String, String>? = null
        val c = SSHClient(sshConfig())
        c.addHostKeyVerifier(object : HostKeyVerifier {
            override fun verify(hostname: String, port: Int, key: PublicKey): Boolean {
                val type = KeyType.fromKey(key).toString()
                val fp = fingerprint(key)
                seen = type to fp
                return s.hostKeyFingerprint != null && s.hostKeyFingerprint == fp
            }

            override fun findExistingAlgorithms(hostname: String, port: Int): List<String> =
                listOfNotNull(s.hostKeyType)
        })
        c.connectTimeout = 10_000
        try {
            c.connect(s.host, s.port)
        } catch (e: TransportException) {
            val (type, fp) = seen ?: throw e
            if (fp != s.hostKeyFingerprint) throw HostKeyProblem(type, fp, s.hostKeyFingerprint)
            throw e
        }
        c.connection.keepAlive.keepAliveInterval = 15
        c.authPublickey(s.user, DeviceKey.provider)
        return c
    }

    /** Run one non-interactive command and return its output; a failure carries its stderr. */
    private suspend fun run(command: String): String = withContext(Dispatchers.IO) {
        client().startSession().use { session ->
            val cmd = session.exec(command)
            val out = cmd.inputStream.readBytes().decodeToString()
            val err = cmd.errorStream.readBytes().decodeToString()
            cmd.join(10, TimeUnit.SECONDS)
            val status = cmd.exitStatus
            if (status != 0) {
                throw RemoteError(
                    err.trim().ifEmpty {
                        if (status == 127) "tuxflow-agents is not installed on ${server.label}. Open a project there in TuxFlow on the desktop once."
                        else "tuxflow-agents failed (exit $status)"
                    },
                )
            }
            out
        }
    }

    suspend fun agents(): AgentList = AgentList.parse(run("$PICKER --json"))

    fun disconnect() {
        closeQuietly()
        client = null
    }

    private fun closeQuietly() {
        try {
            client?.disconnect()
        } catch (_: Exception) {
        }
    }

    companion object {
        const val PICKER = "~/.local/bin/tuxflow-agents"

        fun attachCommand(agent: Agent) = "$PICKER --attach '${agent.id}'"

        fun startCommand(agent: Agent, how: String) = "$PICKER --start '${agent.file}' '$how'"
    }
}
