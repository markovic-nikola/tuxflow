package com.tuxflow.android

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

/**
 * The key row's line icons, drawn here on a 24-unit grid with round
 * 2-unit strokes, the back chevron's style: the text glyphs they replace
 * (⌨, 📎, ↑, ⏎) came out of whatever font the phone had, emoji included.
 * Keys that are words (Esc, Ctrl, Home) keep their words.
 */
object KeyIcons {
    val Keyboard = icon("Keyboard", "M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2zM6.5 10h.01M10 10h.01M14 10h.01M17.5 10h.01M8 14h8")

    /** A paper clip, drawn upright and turned 45°. */
    val Attach = icon("Attach", "M15 8v8a3 3 0 0 1-6 0V6.5a1.5 1.5 0 0 1 3 0V14", rotate = 45f)

    /** A microphone on its stand: talk ([Dictation]). */
    val Mic = icon("Mic", "M12 3a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3")

    val Up = icon("Up", "M12 19V5M6 11l6-6 6 6")
    val Down = icon("Down", "M12 5v14M6 13l6 6 6-6")
    val Left = icon("Left", "M19 12H5M11 6l-6 6 6 6")
    val Right = icon("Right", "M5 12h14M13 6l6 6-6 6")

    /** A window with its left column ruled off: the list beside the terminal, shown or hidden. */
    val Sidebar = icon("Sidebar", "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM9 4v16")

    /** Four ways out from the middle: the arrow keys as one [CursorPad]. */
    val Pad = icon("Pad", "M12 3v18M3 12h18M9 6l3-3 3 3M9 18l3 3 3-3M6 9l-3 3 3 3M18 9l3 3-3 3")

    /** Return: down from the top right, then back to the left. */
    val Enter = icon("Enter", "M19 5v6a3 3 0 0 1-3 3H6M10 10l-4 4 4 4")

    /** An arrow to a stop, as on a keyboard's Tab key. */
    val Tab = icon("Tab", "M3 12h13M12 8l4 4-4 4M20 6v12")
    val BackTab = icon("BackTab", "M21 12H8M12 8l-4 4 4 4M4 6v12")

    private fun icon(name: String, path: String, rotate: Float = 0f): ImageVector =
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
            .addGroup(rotate = rotate, pivotX = 12f, pivotY = 12f)
            .addPath(
                pathData = addPathNodes(path),
                fill = null,
                stroke = SolidColor(Color.White),
                strokeLineWidth = 2f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            )
            .clearGroup()
            .build()
}

/** The icon a key shows instead of its label, if it has one. */
val ExtraKey.icon: ImageVector?
    get() = when (this) {
        ExtraKey.Mic -> KeyIcons.Mic
        ExtraKey.Up -> KeyIcons.Up
        ExtraKey.Down -> KeyIcons.Down
        ExtraKey.Left -> KeyIcons.Left
        ExtraKey.Right -> KeyIcons.Right
        ExtraKey.Enter -> KeyIcons.Enter
        ExtraKey.Tab -> KeyIcons.Tab
        ExtraKey.BackTab -> KeyIcons.BackTab
        else -> null
    }
