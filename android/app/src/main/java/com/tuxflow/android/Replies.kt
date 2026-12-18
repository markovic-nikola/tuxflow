package com.tuxflow.android

import android.content.Context
import org.json.JSONArray

/**
 * One quick reply, as the picker's `--send` takes it: [keys] are tmux key
 * names pressed as they are (a menu choice, Escape), [text] is typed as one
 * paste and then Enter.
 */
data class QuickReply(val label: String, val keys: String? = null, val text: String? = null) {
    val mode: String get() = if (keys != null) "keys" else "text"
    val payload: String get() = keys ?: text.orEmpty()

    companion object {
        /** What an agent asks most: a numbered choice (Claude Code and Codex take the digit), leave, go on. */
        val BUILT_IN = listOf(
            QuickReply("1", keys = "1"),
            QuickReply("2", keys = "2"),
            QuickReply("3", keys = "3"),
            QuickReply("Esc", keys = "Escape"),
            QuickReply("continue", text = "continue"),
        )

        fun typed(text: String) = QuickReply(text, text = text)

        /** The built-in replies, then the user's own, in their order. */
        fun all(saved: List<String>): List<QuickReply> = BUILT_IN + saved.map(::typed)
    }
}

/** The user's own replies (Settings → Quick replies), texts in their order. */
object SavedReplies {
    private const val FILE = "replies"
    const val MAX_LENGTH = 500

    fun load(context: Context): List<String> {
        val raw = context.getSharedPreferences(FILE, Context.MODE_PRIVATE).getString("texts", null) ?: return emptyList()
        return runCatching { JSONArray(raw).let { a -> List(a.length()) { a.getString(it) } } }.getOrDefault(emptyList())
    }

    fun save(context: Context, texts: List<String>) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putString("texts", JSONArray(texts).toString())
            .apply()
    }
}
