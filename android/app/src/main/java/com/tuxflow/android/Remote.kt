package com.tuxflow.android

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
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
class Remote(@Volatile var server: Server, private val keepAliveSecs: Int = 15) {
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
        c.connection.keepAlive.keepAliveInterval = keepAliveSecs
        c.authPublickey(s.user, DeviceKey.provider)
        return c
    }

    /**
     * The agent list. Logging in is [client]'s and fails as itself; past it,
     * anything but JSON from an exit of 0 means the host's tuxflow-agents
     * predates the app modes: that one ignores --serve and draws its menu
     * for a terminal that isn't there, then hangs or drops the connection.
     */
    suspend fun agents(): AgentList = withContext(Dispatchers.IO) {
        val c = client()
        val out = try {
            c.startSession().use { session ->
                // A picker waiting on keys that never come would hold the read forever.
                val watchdog = launch {
                    delay(ANSWER_WITHIN_MS)
                    session.close()
                }
                try {
                    val cmd = session.exec("$PICKER --json")
                    val stream = cmd.inputStream
                    // The list is JSON from its first byte; the old picker starts
                    // drawing its menu at once. Judge on that, not after a timeout.
                    var first = stream.read()
                    while (first != -1 && first.toChar().isWhitespace()) first = stream.read()
                    if (first != -1 && first != '{'.code) throw pickerTooOld()
                    val out = if (first == -1) "" else "{" + stream.readBytes().decodeToString()
                    val err = cmd.errorStream.readBytes().decodeToString()
                    cmd.join(10, TimeUnit.SECONDS)
                    when (cmd.exitStatus) {
                        0 -> out
                        127 -> throw RemoteError(
                            "tuxflow-agents is not installed on ${server.label}. Open a project there in TuxFlow on the desktop once.",
                        )
                        // The current picker's refusals (a key restricted to other modes) say why on stderr.
                        126 -> throw RemoteError(err.trim().ifEmpty { "${server.label} refused the command." })
                        else -> throw pickerTooOld()
                    }
                } finally {
                    watchdog.cancel()
                }
            }
        } catch (e: RemoteError) {
            throw e
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            throw pickerTooOld()
        }
        if (!out.trimStart().startsWith("{")) throw pickerTooOld()
        AgentList.parse(out)
    }

    /**
     * `--watch`: hands [onList] every list the picker prints until the
     * connection ends, which is always by an exception. The picker prints at
     * least every minute; [silentFor] reports how long it hasn't, so the
     * caller can call a connection that went quiet dead.
     */
    suspend fun watch(delaySecs: Int, onList: (AgentList) -> Unit): Nothing = withContext(Dispatchers.IO) {
        val c = client()
        c.startSession().use { session ->
            val cmd = session.exec("$PICKER --watch '$delaySecs'")
            lastLine = System.currentTimeMillis()
            val lines = cmd.inputStream.bufferedReader()
            while (true) {
                val line = lines.readLine() ?: break
                lastLine = System.currentTimeMillis()
                if (!line.startsWith("{")) throw pickerTooOld()
                onList(AgentList.parse(line))
            }
            val err = cmd.errorStream.readBytes().decodeToString().trim()
            cmd.join(5, TimeUnit.SECONDS)
            throw when (cmd.exitStatus) {
                127 -> RemoteError("tuxflow-agents is not installed on ${server.label}.")
                // A picker from before --watch refuses it by name, listing the modes it has.
                126 -> if ("--watch" !in err) pickerTooOld() else RemoteError(err)
                else -> RemoteError(err.ifEmpty { "${server.label} closed the connection." })
            }
        }
    }

    /** `--peek`: the last [lines] non-blank lines of a running agent's screen, as plain text. */
    suspend fun peek(sessionId: String, lines: Int = 20): String =
        run("$PICKER --peek '$sessionId' '$lines'", null).trimEnd()

    /** `--send`: a quick reply typed into a running agent; answers its bell. */
    suspend fun send(sessionId: String, reply: QuickReply) {
        run("$PICKER --send '$sessionId' '${reply.mode}'", reply.payload.toByteArray())
    }

    /** `--upload`: an image saved on the server, its path pasted into the agent's input. Returns the path. */
    suspend fun upload(sessionId: String, image: PreparedImage): String =
        run("$PICKER --upload '$sessionId' '${image.ext}'", image.bytes, UPLOAD_WITHIN_MS).trim()

    /**
     * `--state`: the host's own tasks, or null when they have not moved
     * past [since] (the generation the phone already has).
     */
    suspend fun tasks(since: Long?): HostSnapshot? {
        val out = run(if (since == null) "$PICKER --state" else "$PICKER --state '$since'", null).trim()
        return if (out.isEmpty()) null else HostSnapshot.parse(out)
    }

    /** `--apply`: task changes, all of them or none; the host's tasks after them. */
    suspend fun apply(ops: List<TaskOp>): HostSnapshot =
        HostSnapshot.parse(run("$PICKER --apply", TaskOp.request(ops).toByteArray()).trim())

    /** `--icon`: the project's icon.png, as the desktop rendered its avatar. */
    suspend fun icon(project: Project): ByteArray = bytes("$PICKER --icon '${project.launchDir}'", null)

    /**
     * One short command: [input] (if any) on its stdin, then EOF; its stdout
     * when it exits 0. A picker from before these modes refuses them by name.
     */
    private suspend fun run(command: String, input: ByteArray?, within: Long = ANSWER_WITHIN_MS): String =
        bytes(command, input, within).decodeToString()

    /** [run]'s stdout as it came, for what is not text. */
    private suspend fun bytes(command: String, input: ByteArray?, within: Long = ANSWER_WITHIN_MS): ByteArray = withContext(Dispatchers.IO) {
        val mode = command.split(' ')[1]
        client().startSession().use { session ->
            val watchdog = launch {
                delay(within)
                session.close()
            }
            try {
                val cmd = session.exec(command)
                cmd.outputStream.use { if (input != null) it.write(input) }
                val out = cmd.inputStream.readBytes()
                val err = cmd.errorStream.readBytes().decodeToString().trim().removePrefix("tuxflow-agents: ")
                cmd.join(5, TimeUnit.SECONDS)
                when (cmd.exitStatus) {
                    0 -> out
                    // A picker without the mode lists the ones it has.
                    126 -> throw if (mode !in err) pickerTooOld() else RemoteError(err)
                    127 -> throw RemoteError("tuxflow-agents is not installed on ${server.label}.")
                    null -> throw RemoteError("${server.label} did not answer.")
                    else -> throw RemoteError(err.ifEmpty { "${server.label} refused it." }.replaceFirstChar { it.uppercase() })
                }
            } finally {
                watchdog.cancel()
            }
        }
    }

    @Volatile
    private var lastLine = 0L

    fun silentForMs(): Long = System.currentTimeMillis() - lastLine

    private fun pickerTooOld() = RemoteError(
        "${server.label} has an older tuxflow-agents, without what this app needs. " +
            "Update TuxFlow on the desktop and open it once: it installs the new one on the server.",
    )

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
        /** How long the agent list may take before the picker counts as one that doesn't answer the app. */
        private const val ANSWER_WITHIN_MS = 15_000L

        /** An image is a few MB at most, over a phone's uplink. */
        private const val UPLOAD_WITHIN_MS = 90_000L

        const val PICKER = "~/.local/bin/tuxflow-agents"

        fun attachCommand(agent: Agent) = "$PICKER --attach '${agent.id}'"

        fun startCommand(agent: Agent, how: String) = "$PICKER --start '${agent.file}' '$how'"

        /** A new conversation on task [id]; the host looks its text up. */
        fun startTaskCommand(agent: Agent, id: String) = "${startCommand(agent, "task")} '$id'"
    }
}
