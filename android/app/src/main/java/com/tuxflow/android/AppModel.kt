package com.tuxflow.android

import android.app.Application
import android.content.Context
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.termux.terminal.TerminalSession
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import net.schmizz.sshj.userauth.UserAuthException
import java.io.File
import java.net.ConnectException
import java.net.SocketTimeoutException
import java.net.UnknownHostException
import java.time.LocalDate
import java.time.LocalDateTime

sealed interface Screen {
    data object Setup : Screen
    data object Agents : Screen

    /** [keyboardDown]: it opens without the keyboard even where that was up before ([keepKeyboardDown]). */
    data class Terminal(
        val agent: Agent,
        val command: String,
        val session: TerminalSession,
        val keyboardDown: Boolean = false,
    ) : Screen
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
        checkForUpdate()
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

    // ---- Updates (Updates.kt) ----

    private val updatePrefs = app.getSharedPreferences("updates", Context.MODE_PRIVATE)

    /** The running version, as the release tags name it. */
    val version: String = app.packageManager.getPackageInfo(app.packageName, 0).versionName ?: "0"

    /** A debug build ("TuxFlow dev") is a different app; the release APK is not its update. */
    private val updatable = !app.packageName.endsWith(".debug")

    /** A newer release carrying an APK, or null. */
    var update by mutableStateOf<Release?>(remembered())
        private set
    var updateChecking by mutableStateOf(false)
        private set
    /** The release whose banner the user dismissed; Settings still offers it. */
    var updateSkipped by mutableStateOf(updatePrefs.getString("skipped", null))
        private set
    val updateState: UpdateState get() = Updates.state

    /** The last check got no answer, so nothing is known to be up to date. */
    var updateUnknown by mutableStateOf(false)
        private set

    /** The last answer, read again on launch, so a check every start costs nothing. */
    private fun remembered(): Release? =
        updatePrefs.getString("answer", null)?.let(Updates::parse)?.takeIf { updatable && Updates.newer(it.version, version) }

    /**
     * Ask GitHub, at most every [Updates.CHECK_EVERY_MS] unless [force]d
     * (Settings). Asked whenever the app comes on screen, not only when it
     * starts: on a tablet it stays alive for days.
     */
    fun checkForUpdate(force: Boolean = false) {
        if (!updatable || updateChecking) return
        val last = updatePrefs.getLong("checked", 0L)
        if (!force && System.currentTimeMillis() - last < Updates.CHECK_EVERY_MS) return
        updateChecking = true
        viewModelScope.launch {
            val answer = Updates.latestAnswer()
            updateUnknown = answer == null
            if (answer != null) {
                updatePrefs.edit().putLong("checked", System.currentTimeMillis()).putString("answer", answer).apply()
                update = remembered()
            }
            updateChecking = false
        }
    }

    fun installUpdate() {
        val r = update ?: return
        if (Updates.state.busy) return
        viewModelScope.launch { Updates.install(getApplication(), r) }
    }

    /** The app is in front again, perhaps from the setting that lets it install the update. */
    fun resumeUpdate() {
        if (Updates.state == UpdateState.NeedsAllow && getApplication<Application>().packageManager.canRequestPackageInstalls()) installUpdate()
    }

    fun skipUpdate() {
        val v = update?.version ?: return
        updatePrefs.edit().putString("skipped", v).apply()
        updateSkipped = v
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
                show(Screen.Agents)
                onConnected()
            }
            busy = false
        }
    }

    private suspend fun load(): Boolean {
        val r = remote ?: return false
        return try {
            val fresh = r.agents()
            (screen as? Screen.Terminal)?.let { watched[it.agent.session] = fresh.now }
            list = fresh.seen(watched)
            problem = null
            lastGood = System.currentTimeMillis()
            fetchIcons()
            loadTasks(r)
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

    /**
     * Project icons by their hash (`--json`'s "icon"): the desktop's own
     * rendering of each avatar, kept in the cache folder so each is fetched
     * once, and again only when the desktop publishes a different one.
     */
    private val icons = mutableStateMapOf<String, ImageBitmap>()
    private val iconDir: File get() = File(getApplication<Application>().cacheDir, "icons")
    private var iconsFetching: Job? = null

    /** The project's icon, once it is here; null draws its initials. */
    fun icon(project: Project): ImageBitmap? = project.icon?.let { icons[it] }

    private fun fetchIcons() {
        val l = list ?: return
        val r = remote ?: return
        if (!l.has("icon") || iconsFetching?.isActive == true) return
        val wanted = l.projects().filter { it.icon != null && it.icon !in icons }
        if (wanted.isEmpty()) return
        iconsFetching = viewModelScope.launch {
            withContext(Dispatchers.IO) {
                iconDir.mkdirs()
                // Icons the desktop has replaced since.
                val current = l.projects().mapNotNull { it.icon }.toSet()
                iconDir.listFiles()?.filter { it.nameWithoutExtension !in current }?.forEach { it.delete() }
            }
            for (p in wanted) {
                val hash = p.icon ?: continue
                val file = File(iconDir, "$hash.png")
                val bytes = try {
                    withContext(Dispatchers.IO) {
                        if (file.isFile) file.readBytes() else r.icon(p).also { file.writeBytes(it) }
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    // Initials meanwhile; the next list asks again.
                    continue
                }
                val bitmap = withContext(Dispatchers.Default) { BitmapFactory.decodeByteArray(bytes, 0, bytes.size) }
                if (bitmap == null) {
                    file.delete()
                    continue
                }
                icons[hash] = bitmap.asImageBitmap()
            }
        }
    }

    // ---- Tasks (Tasks.kt; the host's own, through --state / --apply) ----

    /** The host's tasks as last read; null where the server keeps none (no "tasks" in "can"). */
    var tasks by mutableStateOf<HostSnapshot?>(null)
        private set

    /** [tasks] digested for the screens at the last look at the clock. */
    var agenda by mutableStateOf<Agenda?>(null)
        private set

    /** Whether the server offers tasks at all. */
    val hasTasks: Boolean get() = list?.has("tasks") == true

    /** The agenda, drawn over the list as Settings is, so the list keeps polling beneath it. */
    var agendaOpen by mutableStateOf(false)
        private set

    /** The task whose sheet is open, by id. */
    var taskOpen by mutableStateOf<String?>(null)
        private set

    /** The Add sheet, and the project it starts on (a directory), or null while it is closed. */
    var adding by mutableStateOf<String?>(null)
        private set

    fun openAgenda() {
        agendaOpen = true
    }

    fun closeAgenda() {
        agendaOpen = false
    }

    fun openTask(id: String) {
        taskOpen = id
    }

    fun closeTask() {
        taskOpen = null
    }

    /** [project]: the directory the form starts on; "" for the first one listed. */
    fun startAdding(project: String = "") {
        adding = project
    }

    fun cancelAdding() {
        adding = null
    }

    /** Changes go to the host one batch at a time, in the order they were made. */
    private val applying = Mutex()

    private suspend fun loadTasks(r: Remote) {
        val l = list ?: return
        if (!l.has("tasks")) {
            tasks = null
            agenda = null
            return
        }
        try {
            // Nothing comes back while the generation has not moved.
            r.tasks(tasks?.state?.generation)?.let { showTasks(it) } ?: rebuildAgenda()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // The agent list is what the banner speaks for; the tasks keep their last reading.
            rebuildAgenda()
        }
    }

    private fun showTasks(snapshot: HostSnapshot) {
        tasks = snapshot.takeIf { it.exists }
        rebuildAgenda()
    }

    /** Also on every poll: "overdue" and "today" move with the clock. */
    private fun rebuildAgenda() {
        agenda = tasks?.let { Agenda(it.state.tasks, LocalDateTime.now()) }
    }

    /** Projects a task can be added to: the list's, then any that only tasks name. */
    fun taskProjects(): List<Pair<String, String>> {
        val named = list?.projects(lastOpened)?.map { it.dir to it.name }.orEmpty()
        val known = named.map { it.first }.toSet()
        val others = tasks?.state?.tasks?.values?.map { it.project }?.filter { it.isNotEmpty() && it !in known }?.distinct().orEmpty()
        return named + others.map { it to projectName(it) }
    }

    /** A project's name by its directory: its agents', else the directory's own. */
    fun projectName(dir: String): String =
        list?.agents?.firstOrNull { it.dir == dir }?.project ?: dir.trimEnd('/').substringAfterLast('/')

    fun setDone(id: String, done: Boolean) {
        change(TaskOp.SetDone(id, if (done) LocalDate.now().toString() else null))
    }

    fun removeTask(id: String) {
        if (taskOpen == id) taskOpen = null
        change(TaskOp.Remove(id))
    }

    fun addTask(project: String, title: String, notes: String, date: LocalDate, time: java.time.LocalTime?) {
        adding = null
        val task = HostTask(
            project = project,
            title = title.trim(),
            notes = notes.trim().ifEmpty { null },
            date = date.toString(),
            time = time?.let(Due.TIME::format),
        )
        change(TaskOp.Add(TaskOp.newId(), task))
    }

    /** Shown at once, then whatever the host answers; a refusal says so and reads the host again. */
    private fun change(op: TaskOp) {
        val r = remote ?: return
        val shown = tasks ?: return
        tasks = shown.copy(state = shown.state.copy(tasks = op.appliedTo(shown.state.tasks)))
        rebuildAgenda()
        viewModelScope.launch {
            applying.withLock {
                try {
                    showTasks(r.apply(listOf(op)))
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    Toast.makeText(getApplication(), "The change did not reach ${server?.label ?: "the server"}: ${describe(e)}", Toast.LENGTH_LONG).show()
                    try {
                        r.tasks(null)?.let { showTasks(it) }
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                    }
                }
            }
        }
    }

    /**
     * The task typed into [agent] (running) as the desktop's task card hands
     * one over: the prompt the host built (title, notes, how to tick it off),
     * one paste and Enter; then its terminal, to see it taken up.
     */
    fun handTask(id: String, agent: Agent) {
        val r = remote ?: return
        val prompt = tasks?.prompts?.get(id) ?: tasks?.state?.tasks?.get(id)?.title ?: return
        if (prompt.toByteArray().size > SEND_MAX) {
            Toast.makeText(getApplication(), "This task is too long to hand over from the phone.", Toast.LENGTH_LONG).show()
            return
        }
        taskOpen = null
        agendaOpen = false
        viewModelScope.launch {
            try {
                val sid = liveId(r, agent) ?: throw RemoteError("${agent.title} is not running any more.")
                r.send(sid, QuickReply(label = "task", text = prompt))
                open(agent)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                Toast.makeText(getApplication(), "The task did not reach ${agent.title}: ${describe(e)}", Toast.LENGTH_LONG).show()
            }
        }
    }

    private var startingTask = false

    /**
     * [agent] (stopped) started on the task, as the desktop's "Start with
     * task": a new conversation with the task as its first message, and its
     * terminal. Only the id is sent. One that runs by now (the desktop or
     * another phone started it) is left alone, since a start would attach to
     * it and drop the task: the sheet stays up, offering to hand it over.
     */
    fun startWithTask(id: String, agent: Agent) {
        val r = remote ?: return
        if (startingTask) return
        startingTask = true
        viewModelScope.launch {
            try {
                if (liveId(r, agent) != null) {
                    load()
                    Toast.makeText(getApplication(), "${agent.title} is running already. You can hand it the task.", Toast.LENGTH_LONG).show()
                    return@launch
                }
                taskOpen = null
                agendaOpen = false
                // It has its work: nothing to type.
                openTerminal(agent, Remote.startTaskCommand(agent, id), keyboardDown = true)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                Toast.makeText(getApplication(), "${agent.title} did not start: ${describe(e)}", Toast.LENGTH_LONG).show()
            } finally {
                startingTask = false
            }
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

    /** Keep the list fresh while it, or a terminal whose bar tells of the others ([Notice]), is on screen. */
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
        // Picked again in the sidebar: it is the terminal beside it already.
        val shown = (screen as? Screen.Terminal)?.agent
        if (shown != null && shown.session == agent.session && endedWith == null) return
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
            leaveTerminal()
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

    /** Whether the window is wide enough for the list beside a terminal ([Layout.wide]); set by the UI. */
    var wide = false

    /** The list beside an open terminal on a wide screen; the bar's toggle hides it, remembered. */
    var sidebarShown by mutableStateOf(app.getSharedPreferences(LIST_PREFS, Context.MODE_PRIVATE).getBoolean(SIDEBAR, true))
        private set

    fun showSidebar(shown: Boolean) {
        if (shown == sidebarShown) return
        sidebarShown = shown
        getApplication<Application>().getSharedPreferences(LIST_PREFS, Context.MODE_PRIVATE).edit().putBoolean(SIDEBAR, shown).apply()
    }

    /** The directory of the project last opened here, listed first among the running or the stopped (`AgentList.projects`). */
    var lastOpened by mutableStateOf(app.getSharedPreferences(LIST_PREFS, Context.MODE_PRIVATE).getString(LAST_OPENED, null))
        private set

    private fun openTerminal(agent: Agent, command: String, keyboardDown: Boolean = false) {
        val r = remote ?: return
        if (lastOpened != agent.dir) {
            lastOpened = agent.dir
            getApplication<Application>().getSharedPreferences(LIST_PREFS, Context.MODE_PRIVATE).edit().putString(LAST_OPENED, agent.dir).apply()
        }
        // Another agent can be picked while one is open (beside the list, or
        // from the bar): one live terminal at a time, the old one detached as
        // Back would.
        leaveTerminal()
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
        endedWith = null
        reconnecting = false
        show(Screen.Terminal(agent, command, session, keyboardDown))
    }

    /** Whether the server's tuxflow-agents takes images (`--upload`). */
    val canUpload: Boolean get() = list?.has("upload") == true

    /** Uploads under way; the 📎 key is lit while there are any. */
    var uploading by mutableStateOf(0)
        private set

    /**
     * Images [uris] (at most [Images.MAX_COUNT]) handed to [agent]: each
     * shrunk and re-encoded, saved on the server and its path pasted into
     * the agent's input, where Claude Code and Codex attach it. [after]
     * runs once the images have been read, whatever happened.
     */
    fun sendImages(agent: Agent, uris: List<Uri>, after: () -> Unit = {}) {
        val app = getApplication<Application>()
        val images = viewModelScope.async(Dispatchers.Default) {
            try {
                uris.take(Images.MAX_COUNT).map { Images.prepare(app, it) }
            } finally {
                withContext(Dispatchers.Main) { after() }
            }
        }
        upload(agent, images)
    }

    private fun upload(agent: Agent, images: Deferred<List<PreparedImage>>) {
        val r = remote ?: return
        viewModelScope.launch {
            uploading++
            try {
                val ready = images.await()
                val id = liveId(r, agent) ?: throw RemoteError("${agent.title} is not running any more.")
                for (image in ready) r.upload(id, image)
                // The agent's input moved on without the keyboard.
                terminalView?.resetKeyboardInput()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val what = if (e is RemoteError) describe(e) else e.message ?: e.javaClass.simpleName
                Toast.makeText(getApplication(), "The image did not reach ${agent.title}: $what", Toast.LENGTH_LONG).show()
            } finally {
                uploading--
            }
        }
    }

    /**
     * The tmux session id of [agent] now: an agent started from this phone
     * was listed stopped, without one, when its terminal opened.
     */
    private suspend fun liveId(r: Remote, agent: Agent): String? =
        agent.id?.takeIf { agent.running }
            ?: r.agents().agents.firstOrNull { it.session == agent.session && it.running }?.id

    /**
     * Images shared from another app, read at once (the right to read them
     * may end with the sharing app) and waiting for the user to choose a
     * running agent from the list; null when nothing is being shared.
     */
    var sharing by mutableStateOf<Sharing?>(null)
        private set

    class Sharing(val count: Int, val images: Deferred<List<PreparedImage>>)

    fun share(uris: List<Uri>) {
        if (uris.isEmpty()) return
        val app = getApplication<Application>()
        if (server == null) {
            Toast.makeText(app, "Connect TuxFlow to your server first.", Toast.LENGTH_LONG).show()
            return
        }
        sharing?.images?.cancel()
        val picked = uris.take(Images.MAX_COUNT)
        sharing = Sharing(picked.size, viewModelScope.async(Dispatchers.Default) { picked.map { Images.prepare(app, it) } })
        if (uris.size > picked.size) {
            Toast.makeText(app, "Only the first ${Images.MAX_COUNT} images go.", Toast.LENGTH_SHORT).show()
        }
        // Back to the list, where the user picks the agent: beside the
        // terminal on a wide screen, else in its place.
        settingsOpen = false
        if (wide) showSidebar(true) else if (screen is Screen.Terminal) closeTerminal()
    }

    fun cancelShare() {
        sharing?.images?.cancel()
        sharing = null
    }

    /** The shared images to [agent], whose terminal opens to show them arrive. */
    fun shareTo(agent: Agent) {
        val s = sharing ?: return
        sharing = null
        open(agent)
        upload(agent, s.images)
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

    /**
     * The one way [screen] changes. The terminal it leaves gives up its focus
     * first: Android looks for a new focus the moment a focused view is
     * removed, which is while Compose applies the change, and that search
     * makes the agent list beside it compose more rows, which Compose refuses
     * by crashing the app. Not focusable rather than only cleared, or with a
     * hardware keyboard Android would hand the focus straight back to it.
     */
    private fun show(next: Screen) {
        val leaving = (screen as? Screen.Terminal)?.session
        if (leaving != null && leaving !== (next as? Screen.Terminal)?.session) {
            terminalView?.isFocusable = false
            terminalView = null
        }
        screen = next
    }

    /** When each session's terminal was last on screen, on the server's clock ([AgentList.seen]). */
    private val watched = HashMap<String, Long>()

    private fun leaveTerminal() {
        val open = screen as? Screen.Terminal ?: return
        // The bell may have rung since the last poll.
        list?.let {
            watched[open.agent.session] = it.now + (System.currentTimeMillis() - lastGood).coerceAtLeast(0) / 1000
            list = it.seen(watched)
        }
        open.session.finishIfRunning()
    }

    /** Back from a terminal: closing the channel detaches; the agent keeps running. */
    fun closeTerminal() {
        leaveTerminal()
        endedWith = null
        reconnecting = false
        show(Screen.Agents)
        refresh()
    }

    fun editServer() {
        settingsOpen = false
        leaveTerminal()
        show(Screen.Setup)
    }

    fun backToAgents() {
        if (server != null) show(Screen.Agents)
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

/** The picker's SEND_MAX: the most `--send text` takes. */
private const val SEND_MAX = 4096

/** The list's own preferences: which project was opened last. */
private const val LIST_PREFS = "list"
private const val LAST_OPENED = "last_opened"
private const val SIDEBAR = "sidebar"
