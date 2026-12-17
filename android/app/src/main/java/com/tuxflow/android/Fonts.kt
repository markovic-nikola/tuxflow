package com.tuxflow.android

import android.content.Context
import android.graphics.Typeface
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily

/**
 * The terminal's fonts, bundled (assets/fonts, README there) because phones'
 * own monospace differs by maker: OnePlus's draws l, i and j as heavy slabs.
 */
enum class TerminalFont(val label: String, private val file: String) {
    JetBrainsMono("JetBrains Mono", "JetBrainsMono-Regular.ttf"),
    FiraCode("Fira Code", "FiraCode-Regular.ttf"),
    CascadiaMono("Cascadia Mono", "CascadiaMono-Regular.ttf"),
    SourceCodePro("Source Code Pro", "SourceCodePro-Regular.ttf"),
    IbmPlexMono("IBM Plex Mono", "IBMPlexMono-Regular.ttf"),
    ;

    private val path get() = "fonts/$file"

    fun typeface(context: Context): Typeface =
        cache.getOrPut(this) { Typeface.createFromAsset(context.assets, path) }

    fun family(context: Context): FontFamily = FontFamily(Font(path, context.assets))

    companion object {
        val DEFAULT = JetBrainsMono
        private val cache = mutableMapOf<TerminalFont, Typeface>()

        fun named(name: String?): TerminalFont = entries.firstOrNull { it.name == name } ?: DEFAULT
    }
}

/** The terminal's look, remembered across launches. */
data class TerminalLook(val font: TerminalFont = TerminalFont.DEFAULT, val size: Int = DEFAULT_SIZE) {
    companion object {
        const val DEFAULT_SIZE = 13
        val SIZES = 9..24
        private const val FILE = "terminal"

        fun load(context: Context): TerminalLook {
            val p = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            return TerminalLook(
                TerminalFont.named(p.getString("font", null)),
                p.getInt("size", DEFAULT_SIZE).coerceIn(SIZES),
            )
        }
    }

    fun save(context: Context) {
        context.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putString("font", font.name)
            .putInt("size", size)
            .apply()
    }
}
