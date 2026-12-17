package com.tuxflow.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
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
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import net.schmizz.sshj.connection.channel.direct.Session
import net.schmizz.sshj.connection.channel.direct.SessionChannel
import java.io.IOException
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean

private const val TAG = "TuxFlowTerminal"

/**
 * One terminal on the server: `command` (an attach or a start) run with a pty
 * over the shared connection. The channel opens when the terminal first
 * learns its size, so tmux draws for the right width from the first frame.
 */
class SshTransport(
    private val remote: Remote,
    private val command: String,
    private val scope: CoroutineScope,
) : TerminalSession.Transport {
    lateinit var session: TerminalSession
    private val opened = AtomicBoolean()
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
        try {
            val first = size
            val ch = remote.client().startSession()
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
            session.transportClosed(cmd.exitStatus ?: -1)
        } catch (e: Exception) {
            Log.w(TAG, "terminal channel failed", e)
            val msg = "\r\n\u001b[31m${e.message ?: e.javaClass.simpleName}\u001b[0m\r\n".toByteArray()
            session.feed(msg, 0, msg.size)
            session.transportClosed(-1)
        }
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
) : TerminalViewClient {
    override fun onScale(scale: Float): Float {
        if (scale in 0.9f..1.1f) return scale
        stepSize(if (scale > 1f) 1 else -1)
        return 1f
    }
    override fun onSingleTapUp(e: MotionEvent) {
        val v = view() ?: return
        v.requestFocus()
        context.getSystemService(InputMethodManager::class.java).showSoftInput(v, 0)
    }
    override fun shouldBackButtonBeMappedToEscape() = false
    override fun shouldEnforceCharBasedInput() = true
    override fun shouldUseCtrlSpaceWorkaround() = false
    override fun isTerminalViewSelected() = true
    override fun copyModeChanged(copyMode: Boolean) {}
    override fun onKeyDown(keyCode: Int, e: KeyEvent, session: TerminalSession) = false
    override fun onKeyUp(keyCode: Int, e: KeyEvent) = false
    override fun onLongPress(event: MotionEvent) = false
    override fun readControlKey(): Boolean = latches.takeCtrl()
    override fun readAltKey(): Boolean = latches.takeAlt()
    override fun readShiftKey() = false
    override fun readFnKey() = false
    override fun onCodePoint(codePoint: Int, ctrlDown: Boolean, session: TerminalSession) = false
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
    ;

    val isModifier: Boolean get() = this == Ctrl || this == Alt

    /** Sends the key, consuming the latches; a modifier only toggles its latch. */
    fun press(session: TerminalSession, latches: KeyLatches) {
        when (this) {
            Ctrl -> latches.ctrl = !latches.ctrl
            Alt -> latches.alt = !latches.alt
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
        /** What the row shows until the user picks: what a coding agent asks for most. */
        val DEFAULT = listOf(Esc, Ctrl, Tab, BackTab, Up, Down, Left, Right, Enter)

        /** A saved list: names another version knew and this one doesn't are dropped. */
        fun parse(saved: String): List<ExtraKey> =
            saved.split(',').mapNotNull { name -> entries.firstOrNull { it.name == name } }.distinct()
    }
}

fun TerminalView.setUp(client: ViewCallbacks) {
    setTerminalViewClient(client)
    isFocusable = true
    isFocusableInTouchMode = true
    keepScreenOn = true
}
