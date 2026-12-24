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
 * The key row's microphone: the device's own speech service, listening from
 * [start] until [finish]. The service ends at every pause, so it is started
 * again and the pieces are joined; after [SILENCES] rounds without a word it
 * stops by itself. The words are typed as they are heard ([type] gets the
 * keys) and corrected in place, so nothing else may type meanwhile: whoever
 * does calls [cancel] first.
 * Main thread only, as SpeechRecognizer demands.
 */
class Dictation(
    context: Context,
    private val type: (String) -> Unit,
    private val onProblem: (String) -> Unit,
) {
    enum class State { Off, Listening, Finishing }

    var state by mutableStateOf(State.Off)
        private set

    private val app = context.applicationContext
    private val main = Handler(Looper.getMainLooper())
    private var recognizer: SpeechRecognizer? = null
    private var transcript = Transcript()
    private var line = LiveText()
    private var silences = 0
    private var busy = 0

    /** A round is under way: started, and neither its result nor its error is in. */
    private var live = false

    fun start() {
        if (state != State.Off) return
        if (!SpeechRecognizer.isRecognitionAvailable(app)) {
            onProblem("This device has no speech service. Google's app or Speech Services by Google adds one.")
            return
        }
        transcript = Transcript()
        line = LiveText()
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
        recognizer?.startListening(
            Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                .apply {
                    if (Build.VERSION.SDK_INT >= 33) {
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
            roundOver(best(results))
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

        private fun best(results: Bundle?) = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
    }

    private companion object {
        const val SILENCES = 3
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
