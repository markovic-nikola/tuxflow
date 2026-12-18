package com.tuxflow.android

import android.app.Application
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.termux.terminal.TerminalSession
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import net.schmizz.sshj.userauth.UserAuthException
import java.net.ConnectException
import java.net.SocketTimeoutException
import java.net.UnknownHostException

sealed interface Screen {
    data object Setup : Screen
    data object Agents : Screen
    data class Terminal(val agent: Agent, val command: String, val session: TerminalSession) : Screen
}

/** Everything the screens show, kept across rotation. */
class AppModel(app: Application) : AndroidViewModel(app) {
    var server by mutableStateOf(Server.load(app))
        private set
    private var remote: Remote? = server?.let { Remote(it) }

    var screen by mutableStateOf<Screen>(if (server == null) Screen.Setup else Screen.Agents)
        private set
    var list by mutableStateOf<AgentList?>(null)
        private set
    /** Why the list could not be read, in words; null while it can. */
    var problem by mutableStateOf<String?>(null)
        private set
    var lastGood by mutableStateOf(0L)
        private set
    var busy by mutableStateOf(false)
        private set
    /** A host key waiting for the user's yes. */
    var hostKey by mutableStateOf<HostKeyProblem?>(null)
        private set
    /** A stopped agent whose start options are on screen. */
    var starting by mutableStateOf<Agent?>(null)
        private set
    /** The terminal's font, size, colours and extra keys. */
    var look by mutableStateOf(TerminalLook.load(app))
        private set
    val theme: TerminalTheme get() = TerminalTheme.named(getApplication(), look.theme)

    fun changeLook(new: TerminalLook) {
        val clamped = new.copy(size = new.size.coerceIn(TerminalLook.SIZES))
        if (clamped == look) return
        if (clamped.theme != look.theme) applyTheme(TerminalTheme.named(getApplication(), clamped.theme))
        look = clamped
        clamped.save(getApplication())
    }

    /** The user's own quick replies (Settings → Quick replies). */
    var savedReplies by mutableStateOf(SavedReplies.load(app))
        private set

    fun changeSavedReplies(new: List<String>) {
        val clean = new.map { it.trim().take(SavedReplies.MAX_LENGTH) }.filter { it.isNotEmpty() }.distinct()
        if (clean == savedReplies) return
        savedReplies = clean
        SavedReplies.save(getApplication(), clean)
    }

    /** The waiting agent whose reply sheet is open, what its screen shows, and how sending goes. */
    var replying by mutableStateOf<Agent?>(null)
        private set
    var peek by mutableStateOf<String?>(null)
        private set
    var replyProblem by mutableStateOf<String?>(null)
        private set
    var sending by mutableStateOf(false)
        private set
    private var peekJob: Job? = null

    fun openReply(agent: Agent) {
        val r = remote ?: return
        val id = agent.id ?: return
        replying = agent
        peek = null
        replyProblem = null
        sending = false
        peekJob?.cancel()
        if (list?.has("peek") != true) {
            peek = ""
            return
        }
        peekJob = viewModelScope.launch {
            try {
                peek = r.peek(id)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                replyProblem = describe(e)
            }
        }
    }

    fun sendReply(reply: QuickReply) {
        val r = remote ?: return
        val agent = replying ?: return
        val id = agent.id ?: return
        if (sending) return
        sending = true
        replyProblem = null
        viewModelScope.launch {
            try {
                r.send(id, reply)
                AlertService.dismiss(getApplication(), agent.session)
                closeReply()
                refresh()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                replyProblem = describe(e)
            } finally {
                sending = false
            }
        }
    }

    fun closeReply() {
        peekJob?.cancel()
        replying = null
        peek = null
        replyProblem = null
    }

    /** From the reply sheet to the agent's terminal. */
    fun replyInTerminal() {
        val agent = replying ?: return
        closeReply()
        open(agent)
    }

    /** Whether the phone listens for agents that need the user (AlertService). */
    var alerts by mutableStateOf(AlertSettings.load(app))
        private set

    fun changeAlerts(new: AlertSettings) {
        if (new == alerts) return
        val delayChanged = new.delaySecs != alerts.delaySecs
        alerts = new
        new.save(getApplication())
        AlertService.sync(getApplication(), restart = delayChanged)
    }

    /** Settings, drawn over whatever screen is open, so a terminal stays connected beneath it. */
    var settingsOpen by mutableStateOf(false)
        private set

    /** The Settings sub-page open, or null for the index. */
    var settingsPage by mutableStateOf<SettingsPage?>(null)

    fun openSettings() {
        settingsPage = null
        settingsOpen = true
    }

    /** Back from a sub-page lands on the index; back from the index closes Settings. */
    fun settingsBack() {
        if (settingsPage != null) settingsPage = null else settingsOpen = false
    }

    val deviceName: String = "tuxflow-" + (Build.MODEL ?: "android").lowercase().replace(Regex("[^a-z0-9]+"), "-").trim('-')

    /** The authorized_keys line: this key, limited to tuxflow-agents. */
    val keyLine: String by lazy {
        "command=\"${Remote.PICKER} --serve\",no-port-forwarding,no-agent-forwarding,no-X11-forwarding " +
            DeviceKey.publicLine(deviceName)
    }

    private var poll: Job? = null

    init {
        applyTheme(theme)
    }

    fun saveServer(host: String, user: String, port: Int) {
        val old = server
        // The trusted host key belongs to the address; a new address asks again.
        val same = old?.takeIf { it.host == host.trim() && it.port == port }
        val s = Server(
            host = host.trim(),
            user = user.trim(),
            port = port,
            hostKeyType = same?.hostKeyType,
            hostKeyFingerprint = same?.hostKeyFingerprint,
        )
        s.save(getApplication())
        server = s
        remote?.disconnect()
        remote = Remote(s)
        list = null
        AlertService.sync(getApplication(), restart = true)
    }

    /** Connect and read the list once; the setup screen's last step. */
    fun connect(onConnected: () -> Unit = {}) {
        viewModelScope.launch {
            busy = true
            if (load()) {
                screen = Screen.Agents
                onConnected()
            }
            busy = false
        }
    }

    private suspend fun load(): Boolean {
        val r = remote ?: return false
        return try {
            list = r.agents()
            problem = null
            lastGood = System.currentTimeMillis()
            true
        } catch (e: HostKeyProblem) {
            hostKey = e
            false
        } catch (e: CancellationException) {
            // The poll restarting (the screen came back) is not the server's fault.
            throw e
        } catch (e: Exception) {
            problem = describe(e)
            false
        }
    }

    fun trustHostKey() {
        val k = hostKey ?: return
        val s = server ?: return
        val trusted = s.copy(hostKeyType = k.type, hostKeyFingerprint = k.fingerprint)
        trusted.save(getApplication())
        server = trusted
        remote?.server = trusted
        hostKey = null
        connect()
        AlertService.sync(getApplication(), restart = true)
    }

    fun dismissHostKey() {
        hostKey = null
    }

    /** Keep the list fresh while it is on screen. */
    fun startPolling() {
        poll?.cancel()
        poll = viewModelScope.launch {
            while (true) {
                load()
                delay(if (problem == null) 5_000 else 8_000)
            }
        }
    }

    fun stopPolling() {
        poll?.cancel()
        poll = null
    }

    fun refresh() {
        viewModelScope.launch { load() }
    }

    fun open(agent: Agent) {
        when {
            agent.running -> openTerminal(agent, Remote.attachCommand(agent))
            agent.resume || agent.pick -> starting = agent
            else -> openTerminal(agent, Remote.startCommand(agent, "new"))
        }
    }

    /** A tapped alert: the agent it named, attached, once the list says it is still there. */
    fun openSession(session: String) {
        if (server == null) return
        if ((screen as? Screen.Terminal)?.agent?.session == session) return
        viewModelScope.launch {
            if (!load()) return@launch
            val agent = list?.agents?.firstOrNull { it.session == session && it.running } ?: return@launch
            (screen as? Screen.Terminal)?.session?.finishIfRunning()
            settingsOpen = false
            open(agent)
        }
    }

    fun start(agent: Agent, how: String) {
        starting = null
        openTerminal(agent, Remote.startCommand(agent, how))
    }

    fun cancelStart() {
        starting = null
    }

    var onBell: () -> Unit = {}

    private fun openTerminal(agent: Agent, command: String) {
        val r = remote ?: return
        lateinit var session: TerminalSession
        val transport = SshTransport(
            r,
            command,
            viewModelScope,
            reattach = {
                r.agents().agents.firstOrNull { it.session == agent.session && it.running }?.let(Remote::attachCommand)
            },
            onLink = { up ->
                viewModelScope.launch {
                    if ((screen as? Screen.Terminal)?.session === session) reconnecting = !up
                }
            },
        )
        session = TerminalSession(
            5000,
            SessionCallbacks(getApplication(), { terminalView }, { status -> ended(session, status) }, { onBell() }),
            transport,
        )
        transport.session = session
        AlertService.dismiss(getApplication(), agent.session)
        stopPolling()
        endedWith = null
        reconnecting = false
        screen = Screen.Terminal(agent, command, session)
    }

    /** The open terminal lost its connection and is getting back to its agent. */
    var reconnecting by mutableStateOf(false)
        private set

    /** How the open terminal's channel ended, when it ended badly; the screen says so and waits. */
    var endedWith by mutableStateOf<Int?>(null)
        private set

    private fun ended(session: TerminalSession, status: Int) {
        if ((screen as? Screen.Terminal)?.session !== session) return
        reconnecting = false
        // 0 is a detach (Ctrl+b d) or an agent that finished: back to the list.
        if (status == 0) closeTerminal() else endedWith = status
    }

    /** Set by the terminal screen while its view exists. */
    var terminalView: com.termux.view.TerminalView? = null

    /** Back from a terminal: closing the channel detaches; the agent keeps running. */
    fun closeTerminal() {
        (screen as? Screen.Terminal)?.session?.finishIfRunning()
        terminalView = null
        endedWith = null
        reconnecting = false
        screen = Screen.Agents
        refresh()
    }

    fun editServer() {
        stopPolling()
        settingsOpen = false
        (screen as? Screen.Terminal)?.session?.finishIfRunning()
        terminalView = null
        screen = Screen.Setup
    }

    fun backToAgents() {
        if (server != null) screen = Screen.Agents
    }

    private fun describe(e: Exception): String = when (e) {
        is RemoteError -> e.message ?: "The server refused."
        is UserAuthException -> "${server?.label ?: "The server"} refused this phone's key. Is its line in ~/.ssh/authorized_keys?"
        is UnknownHostException -> "No such host: ${server?.host}"
        is ConnectException, is SocketTimeoutException -> "Can't reach ${server?.label ?: "the server"}"
        else -> e.message?.takeIf { it.isNotBlank() } ?: e.javaClass.simpleName
    }

    override fun onCleared() {
        remote?.disconnect()
    }
}
