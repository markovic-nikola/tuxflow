package com.tuxflow.android

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlin.math.abs

/**
 * What the key row draws: a key, or the four arrows as one [CursorPad].
 * The pad stands where the first arrow stood, and only when all four are
 * in the row; a row with some of them keeps them as keys.
 */
internal sealed interface KeySlot {
    data class One(val key: ExtraKey) : KeySlot
    data object Pad : KeySlot

    companion object {
        private val ARROWS = setOf(ExtraKey.Up, ExtraKey.Down, ExtraKey.Left, ExtraKey.Right)

        fun of(keys: List<ExtraKey>): List<KeySlot> {
            if (!keys.containsAll(ARROWS)) return keys.map(::One)
            val first = keys.indexOfFirst { it in ARROWS }
            return keys.withIndex().mapNotNull { (i, key) ->
                when {
                    i == first -> Pad
                    key in ARROWS -> null
                    else -> One(key)
                }
            }
        }
    }
}

/**
 * The four arrow keys as one key, armed by a short hold: keep it still for
 * [ARM_MS] (it turns the accent colour and buzzes), then drag to choose a
 * direction — the key shows that arrow and ticks when it changes — and lift
 * to send it, once. Lifting back where it armed sends nothing, and a finger
 * that moves before the pad arms sends nothing either, so a thumb brushing
 * past on its way to the screen never moves the cursor. A tap is ↑, the
 * arrow an agent's prompt wants most (history, a menu's previous choice).
 */
@Composable
internal fun CursorPad(modifier: Modifier, onPress: (ExtraKey) -> Unit) {
    var held by remember { mutableStateOf<ExtraKey?>(null) }
    var armed by remember { mutableStateOf(false) }
    val press by rememberUpdatedState(onPress)
    val haptics = LocalHapticFeedback.current
    fun send(key: ExtraKey) {
        haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        press(key)
    }
    Box(
        modifier.heightIn(min = 40.dp).clip(RoundedCornerShape(8.dp))
            .background(if (armed) Tf.Remote else Tf.Chip)
            .semantics {
                role = Role.Button
                contentDescription = "Arrow keys: hold, drag toward an arrow and lift to send it; tap for up"
                onClick { press(ExtraKey.Up); true }
            }
            .pointerInput(Unit) {
                val start = 14.dp.toPx()
                awaitEachGesture {
                    val down = awaitFirstDown()
                    down.consume()
                    var origin = down.position
                    // Held still for ARM_MS: armed. Released first: a tap.
                    // Moved first: nothing, until the finger lifts.
                    var early: Early? = null
                    withTimeoutOrNull(ARM_MS) {
                        while (early == null) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                            if (change == null || !change.pressed) {
                                early = Early.Released
                            } else {
                                change.consume()
                                if ((change.position - down.position).getDistance() > viewConfiguration.touchSlop) {
                                    early = Early.Moved
                                }
                                origin = change.position
                            }
                        }
                    }
                    when (early) {
                        Early.Released -> {
                            send(ExtraKey.Up)
                            return@awaitEachGesture
                        }
                        Early.Moved -> {
                            do {
                                val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                                change?.consume()
                            } while (change != null && change.pressed)
                            return@awaitEachGesture
                        }
                        null -> {}
                    }
                    armed = true
                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                    var dir: ExtraKey? = null
                    while (true) {
                        val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) break
                        change.consume()
                        val d = change.position - origin
                        val now = when {
                            d.getDistance() < start -> null
                            abs(d.x) > abs(d.y) -> if (d.x > 0) ExtraKey.Right else ExtraKey.Left
                            else -> if (d.y > 0) ExtraKey.Down else ExtraKey.Up
                        }
                        if (now == dir) continue
                        dir = now
                        held = now
                        if (now != null) haptics.performHapticFeedback(HapticFeedbackType.SegmentTick)
                    }
                    // Sent on release, once; back in the middle sends nothing.
                    dir?.let(::send)
                    held = null
                    armed = false
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        val ink = if (armed) Tf.OnRemote else Tf.Text
        Icon(held?.icon ?: KeyIcons.Pad, contentDescription = null, tint = ink, modifier = Modifier.size(19.dp))
    }
}

/** What ended the wait before the pad armed. */
private enum class Early { Released, Moved }

/** How long the pad is held still before a drag counts. */
private const val ARM_MS = 220L

