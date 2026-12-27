package com.quangtran.masteragent

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The cases of tests/notes/main.swift, on the Kotlin rules. */
class NoteRulesTest {
    private fun json(text: String) = JSONObject(text)
    private fun told(pane: Long, ask: String?, at: Long = 10, master: String = "w1", mac: String = "m1") = Told(mac, master, pane, ask, at)
    private fun List<NoteRule>.removed(t: Told) = any { it.removes(t) }
    private val new = json("""{"v":1,"at":20,"mac":{"id":"m1","name":"Mac"},"master":{"id":"w1","name":"shop"},"pane":2,"ask":"b","open":["2:b","3:c"]}""")

    @Test
    fun aNewNoteEndsWhatNoLongerWaits() {
        val rules = NoteRule.by(new)
        assertTrue("the pane's older question is replaced", rules.removed(told(2, "a")))
        assertTrue("the same question told again is one notification", rules.removed(told(2, "b")))
        assertTrue("answered in the meantime", rules.removed(told(5, "d")))
        assertFalse("still waits", rules.removed(told(3, "c")))
        assertFalse("another window's", rules.removed(told(5, "d", master = "w2")))
        assertFalse("another Mac", rules.removed(told(2, "a", mac = "m2")))
        assertFalse("told after this note", rules.removed(told(5, "d", at = 30)))
    }

    @Test
    fun aNoteOfAnOlderHubEndsOnlyThePanesOlderOne() {
        val older = NoteRule.by(json("""{"at":20,"mac":{"id":"m1"},"master":{"id":"w1"},"pane":2,"ask":"b"}"""))
        assertTrue(older.removed(told(2, "a")))
        assertFalse(older.removed(told(5, "d")))
    }

    @Test
    fun theSilentPushOfAWindowAndOfAMac() {
        val window = listOf(NoteRule.clear(json("""{"at":20,"mac":{"id":"m1"},"master":{"id":"w1"},"open":["3:c"]}"""))!!)
        assertTrue(window.removed(told(2, "a")))
        assertFalse(window.removed(told(3, "c")))
        assertFalse(window.removed(told(2, "a", master = "w2")))
        assertFalse(window.removed(told(2, "a", at = 30)))
        val all = listOf(NoteRule.clear(json("""{"at":20,"mac":{"id":"m1"},"open":[]}"""))!!)
        assertTrue(all.removed(told(2, "a", master = "w2")))
        assertFalse(all.removed(told(2, "a", mac = "m2")))
        assertNull("a question is not a clear", NoteRule.clear(new))
    }

    @Test
    fun theAppsOwnRule() {
        val app = listOf(NoteRule.app(json("""{"mac":"m1","keep":["w1:3:c"]}"""))!!)
        assertTrue(app.removed(told(2, "a")))
        assertTrue(app.removed(told(3, "old")))
        assertFalse(app.removed(told(3, "c")))
        assertTrue("without an id the pane decides", app.removed(told(2, null)))
        assertFalse(app.removed(told(3, null)))
    }

    @Test
    fun theWordsOfANotification() {
        assertEquals(Wording("shop needs you", "api is waiting for an answer · Mac", false), Wording.of(JSONObject(new.toString()).put("worker", "api")))
        assertEquals("shop finished", Wording.of(JSONObject(new.toString()).put("stop", true)).title)
        assertEquals("The master stopped: read its reply · Mac", Wording.of(JSONObject(new.toString()).put("stop", true)).body)
        // what the master reported comes where the Mac's name goes, and stands alone
        assertEquals("Done. Need: approve", Wording.of(json("""{"stop":true,"said":true,"mac":{"name":"Done. Need: approve"}}""")).body)
        assertEquals("A password or code is needed", Wording.of(json("""{"role":"secret"}""")).title)
    }
}
