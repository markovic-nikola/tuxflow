package com.tuxflow.android

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LayoutTest {
    @Test
    fun aTabletInLandscapeGetsTheSidebar() {
        assertTrue(Layout.wide(1333f, 840f))
        assertTrue(Layout.wide(1280f, 752f))
    }

    @Test
    fun aTabletInPortraitKeepsOneScreen() {
        assertFalse(Layout.wide(889f, 1290f))
        assertFalse(Layout.wide(800f, 1232f))
    }

    @Test
    fun aPhoneKeepsOneScreenEitherWay() {
        assertFalse(Layout.wide(411f, 891f))
        // Wider than "expanded" on its side, but compact height.
        assertFalse(Layout.wide(915f, 380f))
    }

    @Test
    fun aSmallTabletInLandscapeIsUnderTheWidth() {
        assertFalse(Layout.wide(800f, 600f))
    }
}
