package com.tuxflow.android

import androidx.compose.ui.graphics.Color

/**
 * The desktop app's colours (core `config/palette.rs` and the iced shell's
 * `theme.rs`, dark scheme), so a phone and the desktop read alike: gold for
 * the server, the same status lights.
 */
object Tf {
    val Ground = Color(0xFF121217)
    val Card = Color(0xFF17171D)
    val Chrome = Color(0xFF17171C)
    val Raised = Color(0xFF1D1D24)
    val Chip = Color(0xFF26262E)
    val Pane = Color(0xFF1E1E2E)
    val Hairline = Color(0x0FFFFFFF)
    val Text = Color(0xFFECECF1)
    val Secondary = Color(0xFFA6A6B0)
    val Dim = Color(0xFF8F8F9A)
    val Remote = Color(0xFFFFCE5C)
    val OnRemote = Color(0xFF201A08)
    val Idle = Color(0xFF73C991)
    val OnIdle = Color(0xFF10241A)
    val Working = Color(0xFFE0A030)
    val Attention = Color(0xFFF58FC7)
    val AttentionGround = Color(0xFF24161F)
    val Crashed = Color(0xFFF14C4C)
    val Stopped = Color(0xFF6B6B75)
}

/**
 * Catppuccin Mocha, the desktop's default terminal theme (core
 * `palette.rs` TERMINAL_THEMES[0]), in the property names Termux's
 * `TerminalColorScheme.updateWith` reads.
 */
val TERMINAL_THEME: Map<String, String> = buildMap {
    put("foreground", "#CDD6F4")
    put("background", "#1E1E2E")
    put("cursor", "#F5E0DC")
    listOf(
        "#45475A", "#F38BA8", "#A6E3A1", "#F9E2AF", "#89B4FA", "#F5C2E7", "#94E2D5", "#BAC2DE",
        "#585B70", "#F38BA8", "#A6E3A1", "#F9E2AF", "#89B4FA", "#F5C2E7", "#94E2D5", "#A6ADC8",
    ).forEachIndexed { i, c -> put("color$i", c) }
}
