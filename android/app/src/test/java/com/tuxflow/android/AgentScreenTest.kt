package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Test

/** Screens as `--peek` returns them: blank lines dropped, trailing spaces trimmed, a no-break space after ❯ (NB). */
class AgentScreenTest {
    private val NB = "\u00a0"

    private val finished = """
        ⏺ Done. I left out the parts you would rather decide yourself:
          the decision question, and the per-shop billing and privacy points, since those
          aren't code fixes.
        ✻ Baked for 7s · done 2:20 PM
        ────────────────────────────────────────────────────────────
        ❯
        ────────────────────────────────────────────────────────────
          auto mode on (shift+tab to cycle) · ← for agents
    """.trimIndent()

    private val drafted = """
        ⏺ Want me to start on the withdraw page while we wait? Nothing blocks it.
        ✻ Churned for 57s · done 3:36 PM
                                                 new task? /clear to save 157.2k tokens
        ────────────────────────────────────────────────────────────
        ❯${NB}1. I think payouts happen a day after the funds arrive?
          2. Deposits mean funds can arrive upfront too
        ────────────────────────────────────────────────────────────
          ⏵⏵ auto mode on (shift+tab to cycle) · ← 1 agent
    """.trimIndent()

    private val asking = """
        ● Update(src/cart.ts)
        ╭──────────────────────────────────╮
        │ Do you want to make this edit?   │
        │ ❯${NB}1. Yes                         │
        │   2. Yes, and don't ask again    │
        │   3. No, tell Claude what to do  │
        ╰──────────────────────────────────╯
    """.trimIndent()

    @Test
    fun a_finished_agent_shows_what_it_said_and_no_furniture() {
        assertEquals(
            """
            Done. I left out the parts you would rather decide yourself:
            the decision question, and the per-shop billing and privacy points, since those
            aren't code fixes.
            """.trimIndent(),
            AgentScreen.tidy(finished),
        )
        assertEquals(emptyList<QuickReply>(), QuickReply.menu(finished))
    }

    @Test
    fun a_menu_keeps_its_question_and_options_and_gets_buttons() {
        assertEquals(
            """
            Update(src/cart.ts)
            Do you want to make this edit?
            ❯ 1. Yes
            2. Yes, and don't ask again
            3. No, tell Claude what to do
            """.trimIndent(),
            AgentScreen.tidy(asking),
        )
        assertEquals(listOf("1 · Yes", "2 · Yes, and don't ask again", "3 · No, tell Claude what to…"), QuickReply.menu(asking).map { it.label })
    }

    @Test
    fun a_menu_answered_above_the_prompt_gets_no_buttons() {
        assertEquals(emptyList<QuickReply>(), QuickReply.menu(asking + "\n" + finished))
    }

    @Test
    fun codex_prompt_and_hints_are_dropped() {
        val codex = """
            • Tests pass. The checkout total now includes shipping.
            › Ask Codex to do anything
              ⏎ send   ⇧⏎ newline   ⌃T transcript   ⌃C quit
        """.trimIndent()
        assertEquals("Tests pass. The checkout total now includes shipping.", AgentScreen.tidy(codex))
    }

    @Test
    fun only_the_last_lines_are_shown() {
        val long = (1..20).joinToString("\n") { "line $it" }
        assertEquals((15..20).joinToString("\n") { "line $it" }, AgentScreen.tidy(long))
    }

    @Test
    fun a_numbered_list_in_an_answer_is_not_a_menu() {
        assertEquals(emptyList<QuickReply>(), QuickReply.menu("Next steps:\n1. Run the tests\n2. Deploy\n❯"))
    }

    @Test
    fun a_draft_left_in_the_input_box_is_not_a_menu_and_hints_go() {
        assertEquals("Want me to start on the withdraw page while we wait? Nothing blocks it.", AgentScreen.tidy(drafted))
        assertEquals(emptyList<QuickReply>(), QuickReply.menu(drafted))
    }

    @Test
    fun a_menu_right_under_a_rule_is_still_a_menu() {
        val ruled = "● Bash(rm -rf build)\n────────────\n❯ 1. Yes\n  2. No\n  Esc to cancel"
        assertEquals(listOf("1 · Yes", "2 · No"), QuickReply.menu(ruled).map { it.label })
        assertEquals("Bash(rm -rf build)\n❯ 1. Yes\n2. No\nEsc to cancel", AgentScreen.tidy(ruled))
    }

    @Test
    fun claude_codes_session_survey_is_not_what_the_agent_said() {
        val surveyed = """
            ⏺ Should I deploy it now?
            ● How is Claude doing this session? (optional)
              1: Bad    2: Fine   3: Good   0: Dismiss
            ────────────────────────────────────────────
            ❯
            ────────────────────────────────────────────
        """.trimIndent()
        assertEquals("Should I deploy it now?", AgentScreen.tidy(surveyed))
        assertEquals(emptyList<QuickReply>(), QuickReply.menu(surveyed))
    }
}
