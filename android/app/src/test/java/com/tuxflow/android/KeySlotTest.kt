package com.tuxflow.android

import com.tuxflow.android.ExtraKey.Alt
import com.tuxflow.android.ExtraKey.Ctrl
import com.tuxflow.android.ExtraKey.Down
import com.tuxflow.android.ExtraKey.Enter
import com.tuxflow.android.ExtraKey.Esc
import com.tuxflow.android.ExtraKey.Left
import com.tuxflow.android.ExtraKey.Mic
import com.tuxflow.android.ExtraKey.Right
import com.tuxflow.android.ExtraKey.Slash
import com.tuxflow.android.ExtraKey.Up
import org.junit.Assert.assertEquals
import org.junit.Test

class KeySlotTest {
    @Test
    fun the_four_arrows_become_one_pad_where_the_first_one_stood() {
        assertEquals(
            listOf(KeySlot.One(Slash), KeySlot.One(Esc), KeySlot.One(Ctrl), KeySlot.One(Mic), KeySlot.One(Alt), KeySlot.Pad, KeySlot.One(Enter)),
            KeySlot.of(ExtraKey.DEFAULT),
        )
        // Spread out and reordered, still one pad, at the first arrow.
        assertEquals(
            listOf(KeySlot.One(Esc), KeySlot.Pad, KeySlot.One(Enter)),
            KeySlot.of(listOf(Esc, Left, Enter, Up, Right, Down)),
        )
    }

    @Test
    fun a_row_without_all_four_keeps_its_arrows_as_keys() {
        assertEquals(listOf(KeySlot.One(Esc), KeySlot.One(Up), KeySlot.One(Down)), KeySlot.of(listOf(Esc, Up, Down)))
        assertEquals(emptyList<KeySlot>(), KeySlot.of(emptyList()))
    }

    @Test
    fun an_earlier_default_saved_in_prefs_reads_as_todays_and_a_chosen_row_stays() {
        assertEquals(ExtraKey.DEFAULT, ExtraKey.parse("Esc,Ctrl,Tab,Alt,Up,Down,Left,Right,Enter"))
        assertEquals(ExtraKey.DEFAULT, ExtraKey.parse("Esc,Ctrl,Tab,BackTab,Up,Down,Left,Right,Enter"))
        assertEquals(ExtraKey.DEFAULT, ExtraKey.parse("Slash,Esc,Ctrl,Tab,Alt,Up,Down,Left,Right,Enter"))
        assertEquals(listOf(Esc, Enter), ExtraKey.parse("Esc,Enter,Gone"))
    }

    @Test
    fun only_printable_keys_count_as_typing() {
        assertEquals(listOf(Slash, ExtraKey.Pipe, ExtraKey.Tilde, ExtraKey.Dash), ExtraKey.entries.filter { it.types })
    }
}
