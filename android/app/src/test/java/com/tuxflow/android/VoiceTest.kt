package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The guesses are what Google's speech service gave for the sentence expected. */
class VoiceTest {
    private val v = Vocabulary(listOf("djson", "web-shop", "api"))

    private fun heard(expected: String, vararg guesses: String) = assertEquals(expected, v.pick(guesses.toList()))

    @Test
    fun the_guess_that_talks_of_code_wins() {
        heard("rebase the branch and run the linter", "rebates the branch and run the linter", "rebase the branch and run the linter")
        heard("committed and pushed to main", "committed and pushed to Maine", "committed and pushed to main", "committed and push to main")
        heard("merge the diff into the repo", "merge the diff into the repo", "merge The Dip into the repo")
        heard("open a pull request on github", "open a poll request on github", "open a pull request on github")
    }

    @Test
    fun between_equals_the_services_order_stands() {
        heard("refactor the schedule view", "refactor the schedule view", "refactor the view", "refactor the schedule")
        heard("I committed it yesterday", "I committed it yesterday", "I committed yesterday", "committed it yesterday")
        heard("what is the main reason", "what is the main reason")
    }

    @Test
    fun commit_it_is_taken_where_the_service_offers_it_for_committed() {
        heard("commit it", "committed", "commit it")
        heard("commit it then push it", "committed then push it", "commit it then push it")
    }

    @Test
    fun project_names_are_found_by_their_sound() {
        heard("then deploy TuxFlow to localhost", "then deploy tucks flow to localhost", "then deploy touch flow to localhost")
        heard("restart TuxFlow and check the logs", "restart tux flow and check the logs", "restart txflow and check the logs")
        heard("deploy TuxFlow, please", "deploy tax flow, please")
        heard("open djson in the browser", "open DJ son in the browser", "open DJ sun in the browser")
        heard("the web-shop is down", "the web shop is down")
    }

    @Test
    fun ordinary_words_are_no_names() {
        heard("the tax, flow and all", "the tax, flow and all")
        heard("check the text flow on the web", "check the text flow on the web")
        heard("a cloud server", "a cloud server")
    }

    @Test
    fun claude_is_claude() {
        heard("ask Claude to rebase the branch", "ask God to rebase the branch")
        heard("Claude Code is waiting", "cloud code is waiting", "cloudcode is waiting")
    }

    @Test
    fun silence_is_nothing() {
        assertNull(v.pick(emptyList()))
        assertNull(v.pick(listOf("", " ")))
    }
}
