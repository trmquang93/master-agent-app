package com.quangtran.masteragent

import org.json.JSONObject

/** Which delivered notifications are over: ios/Shared/NoteRules.swift, the same rules. No Android here: unit tests run it. */

private fun JSONObject.text(key: String): String? = opt(key) as? String
private fun JSONObject.number(key: String): Long? = (opt(key) as? Number)?.toLong()
/** The sealed note has {"mac":{"id"}}, the data kept with a notification has "mac": id. */
private fun JSONObject.id(key: String): String? = text(key) ?: optJSONObject(key)?.text("id")
private fun JSONObject.strings(key: String): Set<String>? = optJSONArray(key)?.let { a -> (0 until a.length()).mapNotNull { a.opt(it) as? String }.toSet() }

/** What a notification told of, from its opened note. `ask` and `at` are missing in one an older hub worded. */
data class Told(val mac: String, val master: String, val pane: Long, val ask: String?, val at: Long?) {
    companion object {
        fun of(note: JSONObject): Told? {
            return Told(note.id("mac") ?: return null, note.id("master") ?: return null, note.number("pane") ?: return null, note.text("ask"), note.number("at"))
        }
    }
}

/**
 * Remove what was told of this Mac (window, pane) no later than `at`, unless `keep` names it: "pane:ask" for a rule of one window,
 * "master:pane:ask" for a rule of the whole Mac.
 */
data class NoteRule(val mac: String, val master: String? = null, val pane: Long? = null, val keep: Set<String> = emptySet(), val at: Long? = null) {
    fun removes(t: Told): Boolean {
        if (t.mac != mac || (master != null && t.master != master) || (pane != null && t.pane != pane)) return false
        if (at != null && t.at != null && t.at > at) return false
        val prefix = if (master == null) "${t.master}:${t.pane}:" else "${t.pane}:"
        val ask = t.ask ?: return keep.none { it.startsWith(prefix) }
        return (prefix + ask) !in keep
    }

    companion object {
        /** A rule as the app words it: {"mac", "keep": [..]}. */
        fun app(json: JSONObject): NoteRule? {
            return NoteRule(json.text("mac") ?: return null, keep = json.strings("keep") ?: return null)
        }

        /** The silent push of a Mac: {"mac":{"id"},"master":{"id"}?,"open":[..],"at"}. */
        fun clear(note: JSONObject): NoteRule? {
            // a question's note names its pane: it is not one
            if (note.has("pane")) return null
            val mac = note.id("mac") ?: return null
            return NoteRule(mac, note.id("master"), keep = note.strings("open") ?: return null, at = note.number("at"))
        }

        /** What a new note ends: the older one of its pane and, when it says what still waits in its window, everything else there. */
        fun by(note: JSONObject): List<NoteRule> {
            val new = Told.of(note) ?: return emptyList()
            val rules = mutableListOf(NoteRule(new.mac, new.master, new.pane, at = new.at))
            note.strings("open")?.let { rules.add(NoteRule(new.mac, new.master, keep = it, at = new.at)) }
            return rules
        }
    }
}

/** What a notification says (ios/NotificationService). */
data class Wording(val title: String, val body: String, val master: Boolean) {
    companion object {
        fun of(note: JSONObject): Wording {
            val mac = note.optJSONObject("mac")?.text("name") ?: "your Mac"
            val window = note.optJSONObject("master")?.text("name") ?: "A master"
            val worker = note.text("worker") ?: ""
            // a password or code is waited for: a tap opens the app, which the Mac then tells of it
            if (note.text("role") == "secret") {
                return Wording("A password or code is needed", if (worker.isEmpty()) "On $mac" else "Asked by $worker · $mac", false)
            }
            val isMaster = note.text("role") == "master"
            return when {
                // `said`: the Mac put what the master reported where its name goes
                note.opt("stop") == true -> Wording("$window finished", if (note.opt("said") == true) mac else "The master stopped: read its reply · $mac", isMaster)
                worker.isNotEmpty() && !isMaster -> Wording("$window needs you", "$worker is waiting for an answer · $mac", isMaster)
                else -> Wording("$window needs you", "The master has a question for you · $mac", isMaster)
            }
        }
    }
}
