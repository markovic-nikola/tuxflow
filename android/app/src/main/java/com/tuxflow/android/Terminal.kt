package com.tuxflow.android

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.inputmethod.InputMethodManager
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
import java.util.Properties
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

/** The app's terminal colours, set once before any emulator exists. */
fun applyTerminalTheme() {
    TerminalColors.COLOR_SCHEME.updateWith(Properties().apply { putAll(TERMINAL_THEME) })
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
 * The view-side callbacks. Ctrl comes from the extra-keys row (latched for one
 * key, as Termux's own extra keys do); Back stays Back, so a hardware Esc key
 * is what sends Esc.
 */
class ViewCallbacks(
    private val context: Context,
    private val view: () -> TerminalView?,
    private val ctrlLatched: () -> Boolean,
    private val consumeCtrl: () -> Unit,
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
    override fun readControlKey(): Boolean = ctrlLatched().also { if (it) consumeCtrl() }
    override fun readAltKey() = false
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
 * Font and size, applied only when they changed: each change re-measures the
 * cells and resizes the remote pty. setTextSize makes the renderer, so it
 * goes first.
 */
fun TerminalView.applyLook(look: TerminalLook, sizePx: Int) {
    val shown = getTag(R.id.terminal_look)
    if (shown == look) return
    setTag(R.id.terminal_look, look)
    setTextSize(sizePx)
    setTypeface(look.font.typeface(context))
}

/** A key of the extra-keys row: a named key, sent as the terminal's current modes would encode it. */
enum class ExtraKey(val label: String, val keyCode: Int, val shift: Boolean = false) {
    Esc("Esc", KeyEvent.KEYCODE_ESCAPE),
    Tab("Tab", KeyEvent.KEYCODE_TAB),
    BackTab("⇧Tab", KeyEvent.KEYCODE_TAB, shift = true),
    Up("↑", KeyEvent.KEYCODE_DPAD_UP),
    Down("↓", KeyEvent.KEYCODE_DPAD_DOWN),
    Left("←", KeyEvent.KEYCODE_DPAD_LEFT),
    Right("→", KeyEvent.KEYCODE_DPAD_RIGHT),
    Enter("⏎", KeyEvent.KEYCODE_ENTER),
    ;

    fun send(session: TerminalSession) {
        val emu = session.emulator ?: return
        val mod = if (shift) KeyHandler.KEYMOD_SHIFT else 0
        val code = KeyHandler.getCode(keyCode, mod, emu.isCursorKeysApplicationMode, emu.isKeypadApplicationMode) ?: return
        val bytes = code.toByteArray()
        session.write(bytes, 0, bytes.size)
    }
}

fun TerminalView.setUp(client: ViewCallbacks) {
    setTerminalViewClient(client)
    isFocusable = true
    isFocusableInTouchMode = true
    keepScreenOn = true
}
