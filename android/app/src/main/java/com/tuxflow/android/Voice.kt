package com.tuxflow.android

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.text.Normalizer

/** What was said, on one line: the utterances heard in full, then the one still being heard. */
internal class Transcript {
    private val done = mutableListOf<String>()
    private var partial = ""

    val text: String get() = (done + partial).filter { it.isNotEmpty() }.joinToString(" ")

    /** The current utterance as heard so far; each guess replaces the last. */
    fun hear(guess: String?) {
        oneLine(guess).let { if (it.isNotEmpty()) partial = it }
    }

    /** The utterance is over. Without a [final] reading the last guess stands. Whether it held any words. */
    fun end(final: String? = null): Boolean {
        hear(final)
        val words = partial
        partial = ""
        return words.isNotEmpty().also { if (it) done += words }
    }

    /** A line break would press Enter; an accent of its own would take a backspace of its own. */
    private fun oneLine(s: String?) = Normalizer.normalize(s.orEmpty(), Normalizer.Form.NFC).trim().replace(Regex("\\s+"), " ")
}

/**
 * Text typed while it still changes: the keys that turn what was typed so
 * far into [to]'s text, backspaces for what changed and then the new part,
 * as the terminal's LiveInput does for a keyboard.
 */
internal class LiveText {
    private var typed = ""

    fun to(text: String): String {
        var same = typed.commonPrefixWith(text).length
        if (same > 0 && typed[same - 1].isHighSurrogate()) same--
        val gone = typed.codePointCount(same, typed.length)
        typed = text
        return "\u007f".repeat(gone) + text.substring(same)
    }
}

/**
 * What one says to a coding agent, which the speech service does not expect:
 * it hears "rebates the branch" and offers "rebase the branch" second. So it
 * is asked for its other guesses too, and the one with the most of these
 * words wins. (Telling it the words, EXTRA_BIASING_STRINGS, changed nothing
 * with Google's service, 2027-01-01.) Names of [projects] are in no speech
 * model at all and are found by their sound: "tux flow", "tucks flow".
 */
internal class Vocabulary(projects: List<String>) {
    private val names = (projects + "TuxFlow").distinct().map { Name(it) }.filter { it.key.length >= MIN_NAME }

    private class Name(val text: String) {
        val key = key(text)
        val sound = sound(key)
        val bones = bones(sound)
    }

    /** The best of [guesses], the service's own order deciding between equals; null without any. */
    fun pick(guesses: List<String>): String? {
        val all = guesses.map { named(it.trim()) }.filter { it.isNotEmpty() }
        return all.maxByOrNull { g ->
            // "commit it" sounds as "committed" does, which comes first even where it makes no sense.
            val order = all.any { it != g && it.replace("committed", "commit it") == g }
            hits(g) + if (order) 1 else 0
        }
    }

    private fun hits(text: String): Int {
        val words = text.split(SPACES).map(::key)
        return WORDS.count { it in words } + STEMS.count { s -> words.any { it.startsWith(s) } } + names.count { it.key in words }
    }

    /** [text] with the names it holds spelled as they are. */
    private fun named(text: String): String {
        var t = text
        for ((heard, meant) in CLAUDE) t = heard.replace(t, meant)
        val words = t.split(SPACES)
        val out = mutableListOf<String>()
        var i = 0
        while (i < words.size) {
            val (n, name) = (minOf(MAX_WORDS, words.size - i) downTo 1)
                .firstNotNullOfOrNull { n -> nameIn(words.subList(i, i + n))?.let { n to it } } ?: (1 to null)
            out += if (name == null) words[i] else name + words[i + n - 1].takeLastWhile { !it.isLetterOrDigit() }
            i += n
        }
        return out.joinToString(" ")
    }

    private fun nameIn(words: List<String>): String? {
        // A comma between words is no name.
        if (words.dropLast(1).any { !it.last().isLetterOrDigit() }) return null
        val key = key(words.joinToString(""))
        val sound = sound(key)
        return names.firstOrNull { n ->
            // The word as it is was heard right; its capitals are the service's.
            if (key == n.key) return@firstOrNull words.size > 1
            n.bones.length >= MIN_BONES && bones(sound) == n.bones && sound.first() == n.sound.first() && distance(sound, n.sound) <= 1
        }?.text
    }

    private companion object {
        /** Shorter names sound like too much else. */
        const val MIN_NAME = 5
        const val MIN_BONES = 5
        const val MAX_WORDS = 3
        val SPACES = Regex("\\s+")

        val STEMS = listOf("commit", "push", "merg", "rebas", "deploy", "refactor", "lint")
        val WORDS = listOf(
            "claude", "codex", "git", "github", "main", "pull", "branch", "diff", "repo", "api", "json", "sql", "css",
            "typescript", "rust", "kotlin", "npm", "docker", "localhost", "ssh", "tmux", "config",
        )

        /** Claude, as it is heard where nothing else can be meant. */
        val CLAUDE = listOf(
            Regex("\\bcloud ?code\\b", RegexOption.IGNORE_CASE) to "Claude Code",
            Regex("\\b(ask|tell) (?:god|cloud|cla)\\b", RegexOption.IGNORE_CASE) to "$1 Claude",
        )

        fun key(s: String) = s.lowercase().filter { it.isLetterOrDigit() }

        /** Spelled by ear: "tux" and "tucks" are one. */
        fun sound(key: String) = key.replace("x", "ks").replace("ck", "k").replace("ph", "f").replace('c', 'k').replace('q', 'k')
            .replace('z', 's').replace(Regex("(.)\\1+"), "$1")

        /** Consonants only: an accent moves the vowels first. */
        fun bones(sound: String) = sound.filter { it !in "aeiouy" }

        fun distance(a: String, b: String): Int {
            var row = IntArray(b.length + 1) { it }
            for (i in 1..a.length) {
                val next = IntArray(b.length + 1)
                next[0] = i
                for (j in 1..b.length) {
                    next[j] = minOf(row[j] + 1, next[j - 1] + 1, row[j - 1] + if (a[i - 1] == b[j - 1]) 0 else 1)
                }
                row = next
            }
            return row[b.length]
        }
    }
}

/**
 * The key row's microphone: the device's own speech service, listening from
 * [start] until [finish]. Where the service can (Android 13 on, and only if
 * it chooses to) it listens on through pauses and hands over a segment at
 * each. Otherwise it ends at every pause, so it is started again, at the cost
 * of what is said in between. The pieces are joined either way, and after
 * [SILENCES] rounds without a word it stops by itself. The words are typed as
 * they are heard ([type] gets the keys) and corrected in place, so nothing
 * else may type meanwhile: whoever does calls [cancel] first.
 * Main thread only, as SpeechRecognizer demands.
 */
class Dictation(
    context: Context,
    private val type: (String) -> Unit,
    private val onProblem: (String) -> Unit,
    private val projects: () -> List<String>,
) {
    enum class State { Off, Listening, Finishing }

    var state by mutableStateOf(State.Off)
        private set

    private val app = context.applicationContext
    private val main = Handler(Looper.getMainLooper())
    private var recognizer: SpeechRecognizer? = null
    private var transcript = Transcript()
    private var line = LiveText()
    private var vocabulary = Vocabulary(emptyList())
    private var silences = 0
    private var busy = 0

    /** A round is under way: started, and neither its result nor its error is in. */
    private var live = false

    /** This round handed over a segment already. */
    private var segmented = false

    fun start() {
        if (state != State.Off) return
        if (!SpeechRecognizer.isRecognitionAvailable(app)) {
            onProblem("This device has no speech service. Google's app or Speech Services by Google adds one.")
            return
        }
        transcript = Transcript()
        line = LiveText()
        vocabulary = Vocabulary(projects())
        silences = 0
        busy = 0
        state = State.Listening
        recognizer = SpeechRecognizer.createSpeechRecognizer(app).also { it.setRecognitionListener(Listener(it)) }
        listen()
    }

    /** Stops listening, once the last words are in. */
    fun finish() {
        if (state != State.Listening) return
        main.removeCallbacksAndMessages(null)
        if (!live) return deliver()
        state = State.Finishing
        recognizer?.stopListening()
        main.postDelayed(::deliver, LAST_WORDS_MS)
    }

    /** Ends at once with what was heard: the app is leaving the screen. */
    fun finishNow() {
        if (state != State.Off) deliver()
    }

    /** Ends at once: what was typed stays as it is, and no correction follows. */
    fun cancel() {
        main.removeCallbacksAndMessages(null)
        recognizer?.destroy()
        recognizer = null
        live = false
        state = State.Off
    }

    private fun listen() {
        live = true
        segmented = false
        recognizer?.startListening(
            Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                .putExtra(RecognizerIntent.EXTRA_MAX_RESULTS, GUESSES)
                .apply {
                    if (Build.VERSION.SDK_INT >= 33) {
                        // Segmented mode is switched on by naming the extra that ends it.
                        putExtra(RecognizerIntent.EXTRA_SEGMENTED_SESSION, RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS)
                        putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, SILENCE_MS)
                        putExtra(RecognizerIntent.EXTRA_ENABLE_FORMATTING, RecognizerIntent.FORMATTING_OPTIMIZE_QUALITY)
                    }
                },
        )
    }

    private fun show(text: String) {
        line.to(text).let { if (it.isNotEmpty()) type(it) }
    }

    /** The end: the last words, and a space to keep the next ones apart. */
    private fun deliver() {
        transcript.end()
        val text = transcript.text
        cancel()
        if (text.isNotEmpty()) show("$text ")
    }

    /** One round ended, with [final] or (null) with the last guess. */
    private fun roundOver(final: String?) {
        silences = if (transcript.end(final)) 0 else silences + 1
        show(transcript.text)
        when {
            state == State.Finishing -> deliver()
            silences < SILENCES -> main.postDelayed(::listen, AGAIN_MS)
            else -> {
                val nothing = transcript.text.isEmpty()
                deliver()
                if (nothing) onProblem("Nothing heard.")
            }
        }
    }

    private inner class Listener(private val of: SpeechRecognizer) : RecognitionListener {
        /** Events of a recognizer already let go, or of a round already over, are dropped. */
        private val current get() = live && recognizer === of

        override fun onPartialResults(results: Bundle?) {
            if (!current) return
            transcript.hear(best(results))
            show(transcript.text)
        }

        override fun onResults(results: Bundle?) {
            if (!current) return
            live = false
            busy = 0
            // After segments this could be the whole session again.
            roundOver(if (segmented) null else best(results))
        }

        override fun onSegmentResults(results: Bundle) {
            if (!current) return
            segmented = true
            busy = 0
            if (transcript.end(best(results))) silences = 0
            show(transcript.text)
        }

        override fun onEndOfSegmentedSession() {
            if (!current) return
            live = false
            roundOver(null)
        }

        override fun onError(error: Int) {
            if (!current) return
            live = false
            when {
                state == State.Finishing || error == SpeechRecognizer.ERROR_NO_MATCH || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT ->
                    roundOver(null)
                // The service has not let go of the last round yet.
                error == SpeechRecognizer.ERROR_RECOGNIZER_BUSY && busy++ < BUSY_TRIES -> main.postDelayed(::listen, BUSY_MS)
                else -> {
                    deliver()
                    onProblem(problem(error))
                }
            }
        }

        override fun onReadyForSpeech(params: Bundle?) {}
        override fun onBeginningOfSpeech() {}
        override fun onRmsChanged(rmsdB: Float) {}
        override fun onBufferReceived(buffer: ByteArray?) {}
        override fun onEndOfSpeech() {}
        override fun onEvent(eventType: Int, params: Bundle?) {}

        private fun best(results: Bundle?) = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.let(vocabulary::pick)
    }

    private companion object {
        const val SILENCES = 3

        /** More than the service has been seen to give. */
        const val GUESSES = 5

        /** An int, as the extra wants it. */
        const val SILENCE_MS = 5_000
        const val AGAIN_MS = 100L
        const val BUSY_TRIES = 3
        const val BUSY_MS = 400L
        const val LAST_WORDS_MS = 2_500L

        fun problem(error: Int) = when (error) {
            SpeechRecognizer.ERROR_NETWORK, SpeechRecognizer.ERROR_NETWORK_TIMEOUT, SpeechRecognizer.ERROR_SERVER ->
                "The speech service could not be reached."
            SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "The speech service may not use the microphone: allow it in Android's settings."
            SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED, SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE ->
                "The speech service does not have your language."
            else -> "The speech service stopped (error $error)."
        }
    }
}
