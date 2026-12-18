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
            val lines = screen.lines()
            // An input box at the bottom: the agent wants words, whatever is above.
            if (AgentScreen.inputAt(lines) < lines.size) return emptyList()
            for (line in lines) {
                val m = option.find(AgentScreen.spaced(line)) ?: continue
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
            return menu.map { (n, label) -> QuickReply("$n · ${if (label.length > 24) label.take(23).trimEnd() + "…" else label}", keys = n) }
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

/**
 * An agent's screen as an alert shows it: what the agent said, without the
 * furniture its TUI draws around that — the input box and the hints under
 * it, divider rules, box borders, the bullet before a message and the "✻
 * Baked for 7s" timer under it. Claude Code and Codex both end the screen
 * with their input prompt (❯ / ›) when they wait for words.
 */
object AgentScreen {
    /** How many lines of what the agent said an alert shows. */
    const val SHOWN = 6

    private val PROMPT = Regex("""^[❯›>](\s.*)?$""")
    private val OPTION = Regex("""^[❯›>▶]?\s*[1-9][.)]\s""")
    private val RULE = Regex("""^[\s─━═╌╍┄┅┈┉╭╮╰╯┌┐└┘├┤┬┴┼▔▁▀▄-]*$""")
    private val TIMER = Regex("""^[✻✶✳✢✽✺*·]\s+\S+ for \d""")

    /** Claude Code's session survey, drawn over the input box now and then. */
    private val SURVEY = Regex("""^(How is Claude doing this session\?|1: Bad\b)""")

    /** How far up the input box can start: a long draft grows it. */
    private const val BOX_REACH = 15

    /** Right-aligned hints over the input box ("new task? /clear to save…") sit this far in. */
    private const val HINT_INDENT = 20

    /** [line] with plain spaces: Claude Code puts a no-break space after ❯, which `\\s` misses. */
    fun spaced(line: String) = line.replace('\u00a0', ' ')

    /** [line] without the box drawn around it, and without indentation. */
    private fun bare(line: String) = spaced(line).trim().trim('│', '┃', '▌').trim()

    private fun rule(line: String) = line.isNotBlank() && RULE.matches(bare(line))

    /**
     * Where the input box starts in [lines], or `lines.size` when there is
     * none (an agent asking with a menu replaces it). Claude Code draws it
     * between two rules, the ❯ line first — a draft the user left there
     * included, which may itself read "1. … 2. …", so the closing rule is what
     * tells it from a menu. Codex has no rules: its › prompt is the last line
     * but the hints under it.
     */
    fun inputAt(lines: List<String>): Int {
        val from = maxOf(1, lines.size - BOX_REACH)
        for (i in lines.lastIndex downTo from) {
            val l = bare(lines[i])
            if (PROMPT.matches(l) && rule(lines[i - 1]) && lines.drop(i + 1).any(::rule)) return i - 1
        }
        for (i in lines.lastIndex downTo maxOf(0, lines.size - 4)) {
            val l = bare(lines[i])
            if (PROMPT.matches(l) && !OPTION.containsMatchIn(l)) return i
        }
        return lines.size
    }

    fun tidy(screen: String, shown: Int = SHOWN): String {
        val all = screen.lines()
        var lines = all.subList(0, inputAt(all))
        while (lines.isNotEmpty() && (lines.last().isBlank() || lines.last().takeWhile { it == ' ' }.length >= HINT_INDENT)) {
            lines = lines.dropLast(1)
        }
        return lines.asSequence()
            .map(::bare)
            .filterNot { RULE.matches(it) || TIMER.containsMatchIn(it) }
            .map { it.removePrefix("⏺").removePrefix("●").removePrefix("•").trim() }
            .filterNot { SURVEY.containsMatchIn(it) }
            .filter { it.isNotEmpty() }
            .toList()
            .takeLast(shown)
            .joinToString("\n")
    }
}
