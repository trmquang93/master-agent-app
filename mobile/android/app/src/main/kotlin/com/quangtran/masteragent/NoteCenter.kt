package com.quangtran.masteragent

import android.app.NotificationManager
import android.content.Context
import android.util.Base64
import io.github.trmquang93.push.Sealed
import org.json.JSONArray
import org.json.JSONObject

/** The app's delivered notifications, as the app and its messaging service read and remove them. */
object NoteCenter {
    /** The extra of a notification: the note's data, {mac, master, pane, ask, at}. */
    const val TOLD = "com.quangtran.masteragent.told"

    /** Each paired Mac has its own key: the one that opens the note is the sender. */
    fun open(context: Context, sealed: String): JSONObject? {
        val keys = SecureStore.get(context, "push.keys")?.let { runCatching { JSONArray(it) }.getOrNull() } ?: return null
        for (i in 0 until keys.length()) {
            val key = keys.optJSONObject(i)?.optString("key")?.let { runCatching { Base64.decode(it, Base64.DEFAULT) }.getOrNull() } ?: continue
            Sealed.open(sealed, key)?.let { return it }
        }
        return null
    }

    fun remove(context: Context, rules: List<NoteRule>) {
        val manager = context.getSystemService(NotificationManager::class.java)
        for (shown in manager.activeNotifications) {
            val told = shown.notification.extras.getString(TOLD)?.let { runCatching { Told.of(JSONObject(it)) }.getOrNull() } ?: continue
            if (rules.any { it.removes(told) }) manager.cancel(shown.tag, shown.id)
        }
    }
}
