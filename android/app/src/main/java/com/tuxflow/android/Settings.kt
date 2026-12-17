package com.tuxflow.android

import android.content.Context
import androidx.compose.ui.graphics.Color
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.util.Properties

/**
 * A terminal colour theme: the desktop's own table (core `palette.rs`
 * TERMINAL_THEMES), which the build turns into assets/terminal_themes.json
 * (tuxflowThemes in app/build.gradle.kts). The first one is the default.
 */
@Serializable
data class TerminalTheme(
    val name: String,
    val label: String,
    val foreground: String,
    val background: String,
    val cursor: String,
    /** The desktop's bold colour; Termux's renderer has no slot for one, so it goes unused. */
    val bold: String? = null,
    val palette: List<String>,
) {
    val fg: Color get() = color(foreground)
    val bg: Color get() = color(background)
    fun ansi(index: Int): Color = color(palette[index])

    /** Light background: listed apart, after the dark ones, as on the desktop. */
    val isLight: Boolean get() = bg.run { 0.2126 * red + 0.7152 * green + 0.0722 * blue } > 0.5

    /** In the property names Termux's TerminalColorScheme.updateWith reads. */
    fun properties(): Properties = Properties().apply {
        put("foreground", foreground)
        put("background", background)
        put("cursor", cursor)
        palette.forEachIndexed { i, c -> put("color$i", c) }
    }

    companion object {
        private var loaded: List<TerminalTheme>? = null

        fun all(context: Context): List<TerminalTheme> = loaded ?: Json.decodeFromString<List<TerminalTheme>>(
            context.assets.open("terminal_themes.json").bufferedReader().use { it.readText() },
        ).also { loaded = it }

        /** The named theme, else the default: a name another version saved may be gone. */
        fun named(context: Context, name: String?): TerminalTheme = all(context).let { list ->
            list.firstOrNull { it.name == name } ?: list.first()
        }

        private fun color(hex: String) = Color(0xFF000000 or hex.removePrefix("#").toLong(16))
    }
}

/** How the terminal looks and which extra keys it offers, remembered across launches. */
data class TerminalLook(
    val font: TerminalFont = TerminalFont.DEFAULT,
    val size: Int = DEFAULT_SIZE,
    /** A [TerminalTheme] name; null is the default. */
    val theme: String? = null,
    val keys: List<ExtraKey> = ExtraKey.DEFAULT,
) {
    companion object {
        const val DEFAULT_SIZE = 13
        val SIZES = 9..24
        private const val FILE = "terminal"

        fun load(context: Context): TerminalLook {
            val p = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            return TerminalLook(
                font = TerminalFont.named(p.getString("font", null)),
                size = p.getInt("size", DEFAULT_SIZE).coerceIn(SIZES),
                theme = p.getString("theme", null),
                keys = p.getString("keys", null)?.let(ExtraKey::parse) ?: ExtraKey.DEFAULT,
            )
        }
    }

    fun save(context: Context) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putString("font", font.name)
            .putInt("size", size)
            .putString("theme", theme)
            .putString("keys", keys.joinToString(",") { it.name })
            .apply()
    }
}
