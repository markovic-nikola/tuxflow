package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class UpdatesTest {
    private fun answer(tag: String, vararg assets: String) = """
        {"tag_name":"$tag","html_url":"https://github.com/o/r/releases/tag/$tag","draft":false,
         "assets":[${assets.joinToString(",")}]}
    """

    private fun asset(name: String, digest: String? = "sha256:ab12") =
        """{"name":"$name","size":1234,${digest?.let { "\"digest\":\"$it\"," } ?: ""}"browser_download_url":"https://x/$name","state":"uploaded"}"""

    @Test
    fun a_release_with_its_apk_is_read_and_its_other_assets_ignored() {
        val r = Updates.parse(answer("v0.2.59", asset("tuxflow_0.2.59-1_amd64.deb"), asset("tuxflow-0.2.59-android.apk")))!!
        assertEquals("0.2.59", r.version)
        assertEquals("https://x/tuxflow-0.2.59-android.apk", r.apkUrl)
        assertEquals(1234L, r.size)
        assertEquals("ab12", r.sha256)
    }

    @Test
    fun a_release_without_an_apk_or_an_unreadable_answer_offers_nothing() {
        assertNull(Updates.parse(answer("v0.2.57", asset("tuxflow_0.2.57-1_amd64.deb"))))
        assertNull(Updates.parse("""{"message":"API rate limit exceeded"}"""))
        assertNull(Updates.parse("not json"))
        assertNull(Updates.parse(answer("v0.2.59", asset("tuxflow-0.2.59-android.apk", digest = null)))?.sha256)
    }

    @Test
    fun a_release_that_left_the_app_alone_offers_the_apk_it_carries_under_its_own_version() {
        val r = Updates.parse(answer("v0.2.70", asset("tuxflow_0.2.70-1_amd64.deb"), asset("tuxflow-0.2.66-android.apk")))!!
        assertEquals("0.2.66", r.version)
        // No update for a device on it, one for a device that skipped it.
        assertFalse(Updates.newer(r.version, "0.2.66"))
        assertTrue(Updates.newer(r.version, "0.2.65"))
    }

    @Test
    fun of_several_apks_the_newest_counts() {
        val r = Updates.parse(answer("v0.2.70", asset("tuxflow-0.2.9-android.apk"), asset("tuxflow-0.2.66-android.apk")))!!
        assertEquals("0.2.66", r.version)
    }

    @Test
    fun versions_compare_by_number_not_by_text() {
        assertTrue(Updates.newer("0.2.10", "0.2.9"))
        assertTrue(Updates.newer("0.3.0", "0.2.58"))
        assertTrue(Updates.newer("1.0.0", "0.9.9"))
        assertFalse(Updates.newer("0.2.58", "0.2.58"))
        assertFalse(Updates.newer("0.2.57", "0.2.58"))
    }
}
