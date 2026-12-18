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
        /** Offered under an alert's Reply before the user's own. */
        const val CONTINUE = "continue"

        fun typed(text: String) = QuickReply(text, text = text)

        /**
         * The numbered menu [screen] asks with, as replies pressing its digits
         * (Claude Code and Codex pick an option by its number), labelled with
         * the options; empty when the screen asks nothing of the kind. A menu
         * is options 1, 2, … in a row with one of them marked as the current
         * choice (❯ or ›), which is what tells an approval prompt from a
         * numbered list in an agent's answer. The last such menu wins.
         */
        fun menu(screen: String): List<QuickReply> {
            val option = Regex("""^[\s│┃|]*([❯›>▶])?\s*([1-9])[.)]\s+(.*?)[\s│┃|]*$""")
            var options = mutableListOf<Pair<String, String>>()
            var marked = false
            var menu = emptyList<Pair<String, String>>()
            for (line in screen.lines()) {
                val m = option.find(line) ?: continue
                val (mark, n, label) = m.destructured
                if (n == "1") {
                    options = mutableListOf()
                    marked = false
                }
                if (n.toInt() != options.size + 1) continue
                options += n to label
                marked = marked || mark.isNotEmpty()
                if (marked && options.size >= 2) menu = options.toList()
            }
            return menu.map { (n, label) -> QuickReply("$n · ${label.take(24)}", keys = n) }
        }
    }
}

/** The user's own replies (Settings → Quick replies): suggestions under an alert's Reply, in their order. */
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
