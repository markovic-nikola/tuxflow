package com.tuxflow.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.net.Uri
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewTreeObserver
import android.view.inputmethod.InputMethodManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import com.termux.terminal.KeyHandler
import com.termux.terminal.TerminalColors
import com.termux.terminal.TerminalSession
import com.termux.terminal.TerminalSessionClient
import com.termux.view.TerminalView
import com.termux.view.TerminalViewClient
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import net.schmizz.sshj.connection.channel.direct.Session
import net.schmizz.sshj.connection.channel.direct.SessionChannel
import java.io.IOException
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean

private const val TAG = "TuxFlowTerminal"

/** How long a terminal keeps trying to get back to its agent before it says the connection is lost. */
private const val RECONNECT_FOR_MS = 90_000L

/**
 * One terminal on the server: `command` (an attach or a start) run with a pty
 * over the shared connection. The channel opens when the terminal first
 * learns its size, so tmux draws for the right width from the first frame.
 *
 * A channel that ends without an exit status lost its connection rather than
 * its agent: Android cuts the sockets of an app in the background, so every
 * return from a locked phone found the terminal "ended" while the agent ran
 * on. Then the transport reconnects and runs what [reattach] returns, an
 * attach to the same session (never the first command again: a `--start`
 * would start a second agent), retrying for [RECONNECT_FOR_MS]. [reattach]
 * returns null once the agent is gone, and throws while the server can't be
 * reached. [onLink] says when the link is down and back up.
 */
class SshTransport(
    private val remote: Remote,
    private val command: String,
    private val scope: CoroutineScope,
    private val reattach: suspend () -> String?,
    private val onLink: (up: Boolean) -> Unit,
) : TerminalSession.Transport {
    lateinit var session: TerminalSession
    private val opened = AtomicBoolean()
    @Volatile private var closed = false
    @Volatile private var channel: Session? = null
    @Volatile private var out: OutputStream? = null
    @Volatile private var size = IntArray(4)

    override fun resize(columns: Int, rows: Int, cellWidthPixels: Int, cellHeightPixels: Int) {
        size = intArrayOf(columns, rows, columns * cellWidthPixels, rows * cellHeightPixels)
        if (opened.compareAndSet(false, true)) {
            scope.launch(Dispatchers.IO) { pump() }
        } else {
            val s = size
            scope.launch(Dispatchers.IO) {
                try {
                    (channel as? SessionChannel)?.changeWindowDimensions(s[0], s[1], s[2], s[3])
                } catch (e: IOException) {
                    Log.w(TAG, "resize failed", e)
                }
            }
        }
    }

    private suspend fun pump() {
        var next = command
        while (true) {
            val status = runOnce(next)
            if (status != null || closed) {
                session.transportClosed(status ?: -1)
                return
            }
            onLink(false)
            next = reconnect() ?: return
            onLink(true)
        }
    }

    /** Runs `command` until its channel ends: its exit status, or null when the link dropped. */
    private suspend fun runOnce(command: String): Int? = try {
        val first = size
        val ch = remote.client().startSession()
        // tmux takes a client for UTF-8 only by its locale, and a host sets
        // none for a client that sends none (sshj sends none): emoji and
        // every glyph past ASCII arrived as "_". Ubuntu's sshd accepts LANG;
        // a host that refuses it is covered by the picker's `tmux -u`.
        runCatching { ch.setEnvVar("LANG", "C.UTF-8") }
        ch.allocatePTY("xterm-256color", first[0], first[1], first[2], first[3], emptyMap())
        val cmd = ch.exec(command)
        channel = ch
        out = cmd.outputStream
        // A resize that landed while the channel was opening.
        val now = size
        if (!now.contentEquals(first)) {
            (ch as? SessionChannel)?.changeWindowDimensions(now[0], now[1], now[2], now[3])
        }
        val buf = ByteArray(16 * 1024)
        val input = cmd.inputStream
        while (true) {
            val n = input.read(buf)
            if (n < 0) break
            if (n > 0) session.feed(buf, 0, n)
        }
        cmd.join()
        cmd.exitStatus
    } catch (e: Exception) {
        Log.w(TAG, "terminal channel failed", e)
        null
    }

    /** The command that takes the terminal back to its agent, or null once that is not to be. */
    private suspend fun reconnect(): String? {
        val until = System.currentTimeMillis() + RECONNECT_FOR_MS
        var wait = 0L
        var last: Exception? = null
        while (!closed) {
            delay(wait)
            wait = (wait * 2).coerceIn(1_000, 8_000)
            remote.disconnect()
            try {
                return reattach() ?: null.also { end("The agent is no longer running.") }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                last = e
                Log.w(TAG, "reconnect failed", e)
            }
            if (System.currentTimeMillis() > until) break
        }
        if (!closed) end("Lost the connection: ${last?.message ?: "the server does not answer"}")
        return null
    }

    /** Ends the terminal with `why` in red as its last line. */
    private fun end(why: String) {
        val msg = "\r\n\u001b[31m$why\u001b[0m\r\n".toByteArray()
        session.feed(msg, 0, msg.size)
        session.transportClosed(-1)
    }

    override fun write(data: ByteArray, offset: Int, count: Int) {
        val o = out ?: return
        try {
            o.write(data, offset, count)
            o.flush()
        } catch (e: IOException) {
            Log.w(TAG, "write failed", e)
        }
    }

    override fun close() {
        closed = true
        scope.launch(Dispatchers.IO) {
            try {
                channel?.close()
            } catch (_: IOException) {
            }
        }
    }
}

/**
 * Makes [theme] the colours every terminal starts from (Termux keeps one
 * global scheme); a terminal already open takes it in [applyLook].
 */
fun applyTheme(theme: TerminalTheme) {
    TerminalColors.COLOR_SCHEME.updateWith(theme.properties())
}

/** Ctrl and Alt from the extra keys: each holds for the next key, typed or tapped. */
class KeyLatches {
    var ctrl by mutableStateOf(false)
    var alt by mutableStateOf(false)

    /** Reads one modifier and lets it go, as the next key consumes it. */
    fun takeCtrl(): Boolean = ctrl.also { ctrl = false }
    fun takeAlt(): Boolean = alt.also { alt = false }
}

/**
 * The session-side callbacks. `onExit` runs when the channel ends: the agent
 * exited, the session was killed, or the user detached (Ctrl+b d).
 */
class SessionCallbacks(
    private val context: Context,
    private val view: () -> TerminalView?,
    private val onExit: (Int) -> Unit,
    private val onBellRang: () -> Unit,
) : TerminalSessionClient {
    override fun onTextChanged(changedSession: TerminalSession) { view()?.onScreenUpdated() }
    override fun onTitleChanged(changedSession: TerminalSession) {}
    override fun onSessionFinished(finishedSession: TerminalSession) = onExit(finishedSession.exitStatus)
    override fun onCopyTextToClipboard(session: TerminalSession, text: String) {
        val cm = context.getSystemService(ClipboardManager::class.java)
        cm.setPrimaryClip(ClipData.newPlainText("TuxFlow", text))
    }
    override fun onPasteTextFromClipboard(session: TerminalSession) {
        val cm = context.getSystemService(ClipboardManager::class.java)
        val text = cm.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString() ?: return
        view()?.mEmulator?.paste(text)
    }
    override fun onBell(session: TerminalSession) = onBellRang()
    override fun onColorsChanged(session: TerminalSession) { view()?.invalidate() }
    override fun onTerminalCursorStateChange(state: Boolean) {}
    override fun getTerminalCursorStyle(): Int? = null
    override fun logError(tag: String, message: String) { Log.e(tag, message) }
    override fun logWarn(tag: String, message: String) { Log.w(tag, message) }
    override fun logInfo(tag: String, message: String) { Log.i(tag, message) }
    override fun logDebug(tag: String, message: String) { Log.d(tag, message) }
    override fun logVerbose(tag: String, message: String) { Log.v(tag, message) }
    override fun logStackTraceWithMessage(tag: String, message: String, e: Exception) { Log.e(tag, message, e) }
    override fun logStackTrace(tag: String, e: Exception) { Log.e(tag, "error", e) }
}

/**
 * Keeps the keyboard down as [view] opens. A terminal never raises it by
 * itself, but Android brings back one that was up (the list's search, the
 * terminal beside it) when a sheet over the window closes, which is as the
 * window gets its focus back: so it is hidden right after that.
 */
fun keepKeyboardDown(view: TerminalView) {
    val hide = Runnable {
        view.context.getSystemService(InputMethodManager::class.java).hideSoftInputFromWindow(view.windowToken, 0)
    }
    if (view.hasWindowFocus()) {
        view.post(hide)
        return
    }
    val observer = view.viewTreeObserver
    observer.addOnWindowFocusChangeListener(object : ViewTreeObserver.OnWindowFocusChangeListener {
        override fun onWindowFocusChanged(hasFocus: Boolean) {
            if (!hasFocus) return
            view.viewTreeObserver.removeOnWindowFocusChangeListener(this)
            view.post(hide)
        }
    })
}

/** Shows the soft keyboard for [view], or hides it when [shown]. */
fun toggleKeyboard(view: TerminalView, shown: Boolean) {
    val imm = view.context.getSystemService(InputMethodManager::class.java)
    if (shown) {
        imm.hideSoftInputFromWindow(view.windowToken, 0)
    } else {
        view.requestFocus()
        imm.showSoftInput(view, 0)
    }
}

/**
 * The view-side callbacks. Ctrl and Alt come from the extra-keys row (latched
 * for one key, as Termux's own extra keys do); Back stays Back, so a hardware
 * Esc key is what sends Esc.
 */
class ViewCallbacks(
    private val context: Context,
    private val view: () -> TerminalView?,
    private val latches: KeyLatches,
    /** Pinch: one size step per 10 % of spread, as Termux does. */
    private val stepSize: (Int) -> Unit,
    /** Whether the keyboard's images are taken: the server has `--upload`. */
    private val takesImages: () -> Boolean = { false },
    /** An image the keyboard inserted; `release` once it has been read. */
    private val onImage: (Uri, () -> Unit) -> Unit = { _, release -> release() },
    /** A key or a click is about to reach the agent: [Dictation] must not correct across it. */
    private val onInput: () -> Unit = {},
) : TerminalViewClient {
    override fun acceptsKeyboardImages() = takesImages()

    override fun onKeyboardImage(uri: Uri, release: Runnable) = onImage(uri) { release.run() }

    override fun onScale(scale: Float): Float {
        if (scale in 0.9f..1.1f) return scale
        stepSize(if (scale > 1f) 1 else -1)
        return 1f
    }
    /**
     * A tap is a click and nothing more: agents run in tmux with the mouse
     * on, so the view has already sent it (Claude Code picks an option by
     * it), and a keyboard opening over half the screen as well got in the
     * way. The key row's ⌨ ([toggleKeyboard]) opens it.
     */
    override fun onSingleTapUp(e: MotionEvent) {
        onInput()
        view()?.apply {
            requestFocus()
            // The click may have moved the agent's cursor.
            resetKeyboardInput()
        }
    }
    override fun shouldBackButtonBeMappedToEscape() = false
    override fun shouldEnforceCharBasedInput() = true

    /** The keyboard types live (vendored patch 2), so its microphone and swipe work. */
    override fun shouldSendComposingLive() = true
    override fun shouldUseCtrlSpaceWorkaround() = false
    override fun isTerminalViewSelected() = true
    override fun copyModeChanged(copyMode: Boolean) {}
    override fun onKeyDown(keyCode: Int, e: KeyEvent, session: TerminalSession): Boolean {
        if (!e.isSystem) onInput()
        return false
    }
    override fun onKeyUp(keyCode: Int, e: KeyEvent) = false
    override fun onLongPress(event: MotionEvent) = false
    override fun readControlKey(): Boolean = latches.takeCtrl()
    override fun readAltKey(): Boolean = latches.takeAlt()
    override fun readShiftKey() = false
    override fun readFnKey() = false
    override fun onCodePoint(codePoint: Int, ctrlDown: Boolean, session: TerminalSession): Boolean {
        onInput()
        return false
    }
    override fun onEmulatorSet() {}
    override fun logError(tag: String, message: String) { Log.e(tag, message) }
    override fun logWarn(tag: String, message: String) { Log.w(tag, message) }
    override fun logInfo(tag: String, message: String) { Log.i(tag, message) }
    override fun logDebug(tag: String, message: String) { Log.d(tag, message) }
    override fun logVerbose(tag: String, message: String) { Log.v(tag, message) }
    override fun logStackTraceWithMessage(tag: String, message: String, e: Exception) { Log.e(tag, message, e) }
    override fun logStackTrace(tag: String, e: Exception) { Log.e(tag, "error", e) }
}

/**
 * Font, size and colours, applied only when they changed: a font or size
 * change re-measures the cells and resizes the remote pty. setTextSize makes
 * the renderer, so it goes first. The colours were made global by
 * [applyTheme]; an open terminal copies them in again.
 */
fun TerminalView.applyLook(look: TerminalLook, sizePx: Int) {
    val shown = getTag(R.id.terminal_look) as TerminalLook?
    if (shown == look) return
    setTag(R.id.terminal_look, look)
    if (shown?.font != look.font || shown.size != look.size) {
        setTextSize(sizePx)
        setTypeface(look.font.typeface(context))
    }
    if (shown?.theme != look.theme) {
        mEmulator?.mColors?.reset()
        invalidate()
    }
}

/**
 * The keys the extra-keys row can offer. A named key is sent the way the
 * terminal's current modes encode it, with a latched Ctrl or Alt applied.
 */
enum class ExtraKey(val label: String, val hint: String, private val keyCode: Int = 0, private val text: String? = null) {
    Esc("Esc", "Interrupts an agent", KeyEvent.KEYCODE_ESCAPE),
    Ctrl("Ctrl", "Holds Ctrl for the next key"),
    Alt("Alt", "Holds Alt for the next key"),
    Tab("Tab", "Completes", KeyEvent.KEYCODE_TAB),
    BackTab("⇧Tab", "Shift+Tab: mode switch", KeyEvent.KEYCODE_TAB),
    Up("↑", "Up: history", KeyEvent.KEYCODE_DPAD_UP),
    Down("↓", "Down", KeyEvent.KEYCODE_DPAD_DOWN),
    Left("←", "Left", KeyEvent.KEYCODE_DPAD_LEFT),
    Right("→", "Right", KeyEvent.KEYCODE_DPAD_RIGHT),
    Enter("⏎", "Enter, keyboard hidden", KeyEvent.KEYCODE_ENTER),
    Home("Home", "Start of the line", KeyEvent.KEYCODE_MOVE_HOME),
    End("End", "End of the line", KeyEvent.KEYCODE_MOVE_END),
    PageUp("PgUp", "Page up", KeyEvent.KEYCODE_PAGE_UP),
    PageDown("PgDn", "Page down", KeyEvent.KEYCODE_PAGE_DOWN),
    CtrlC("^C", "Ctrl+C: stop", text = "\u0003"),
    CtrlD("^D", "Ctrl+D: end input", text = "\u0004"),
    Slash("/", "Slash: agents' commands", text = "/"),
    Pipe("|", "Pipe", text = "|"),
    Tilde("~", "Tilde", text = "~"),
    Dash("-", "Dash", text = "-"),
    Mic("Mic", "Talk: types what you say"),
    ;

    val isModifier: Boolean get() = this == Ctrl || this == Alt

    /** A key that types a character (`/`, `|`), as the keyboard would. */
    val types: Boolean get() = text?.all { it >= ' ' } == true

    /** Sends the key, consuming the latches; a modifier only toggles its latch. */
    fun press(session: TerminalSession, latches: KeyLatches) {
        when (this) {
            Ctrl -> latches.ctrl = !latches.ctrl
            Alt -> latches.alt = !latches.alt
            Mic -> Unit // the terminal screen's: Dictation
            else -> {
                val ctrl = latches.takeCtrl()
                val alt = latches.takeAlt()
                val out = text?.let { if (alt) "\u001b$it" else it } ?: session.emulator?.let { emu ->
                    var mod = if (this == BackTab) KeyHandler.KEYMOD_SHIFT else 0
                    if (ctrl) mod = mod or KeyHandler.KEYMOD_CTRL
                    if (alt) mod = mod or KeyHandler.KEYMOD_ALT
                    KeyHandler.getCode(keyCode, mod, emu.isCursorKeysApplicationMode, emu.isKeypadApplicationMode)
                } ?: return
                val bytes = out.toByteArray()
                session.write(bytes, 0, bytes.size)
            }
        }
    }

    companion object {
        /**
         * What the row shows until the user picks: what a coding agent asks
         * for most, `/` first for its commands.
         */
        val DEFAULT = listOf(Slash, Esc, Ctrl, Mic, Alt, Up, Down, Left, Right, Enter)

        /** Earlier defaults: with ⇧Tab where Alt is now, then without `/` (both until 2026-12-18), then with Tab where the microphone is (until 2026-12-24). */
        private val OLD_DEFAULTS = listOf(
            listOf(Esc, Ctrl, Tab, BackTab, Up, Down, Left, Right, Enter),
            listOf(Esc, Ctrl, Tab, Alt, Up, Down, Left, Right, Enter),
            listOf(Slash, Esc, Ctrl, Tab, Alt, Up, Down, Left, Right, Enter),
        )

        /**
         * A saved list: names another version knew and this one doesn't are
         * dropped. Settings saves the row with every look change, so the old
         * default sits in prefs the user never chose; it reads as today's.
         */
        fun parse(saved: String): List<ExtraKey> =
            saved.split(',').mapNotNull { name -> entries.firstOrNull { it.name == name } }.distinct()
                .let { if (it in OLD_DEFAULTS) DEFAULT else it }
    }
}

fun TerminalView.setUp(client: ViewCallbacks) {
    setTerminalViewClient(client)
    isFocusable = true
    isFocusableInTouchMode = true
    keepScreenOn = true
}
