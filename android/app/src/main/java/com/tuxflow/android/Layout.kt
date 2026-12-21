package com.tuxflow.android

/**
 * Where the list goes. On a wide window (a tablet in landscape) it stays
 * beside the open terminal as the desktop's sidebar does, so switching
 * agents is one tap; everywhere else one screen shows at a time.
 */
object Layout {
    /** Material's "expanded" width. */
    const val WIDE_MIN_WIDTH_DP = 840f

    /** Under this a window is "compact height": a phone on its side, wide but too short for a sidebar. */
    const val WIDE_MIN_HEIGHT_DP = 480f

    /** The list's width beside a terminal: the list screen as it is, its header on one line. */
    const val SIDEBAR_DP = 340

    /**
     * Wide, landscape and tall enough. A tablet in portrait (~890 dp) is
     * expanded by width alone, but a sidebar there would leave the terminal
     * a phone's columns, so it keeps the one-screen flow.
     */
    fun wide(widthDp: Float, heightDp: Float): Boolean =
        widthDp >= WIDE_MIN_WIDTH_DP && widthDp > heightDp && heightDp >= WIDE_MIN_HEIGHT_DP
}
