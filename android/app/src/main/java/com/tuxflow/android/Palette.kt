package com.tuxflow.android

import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp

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

    /** The open project's card: the desktop's corner-to-corner wash and its ring (`CARD_WASH`, `OPEN_RING`). */
    val OpenCard = Brush.linearGradient(
        0f to lerp(Card, Remote, 0.10f),
        0.55f to lerp(Card, Remote, 0.02f),
        1f to Card,
    )
    val OpenRing = Remote.copy(alpha = 0.70f)
}
