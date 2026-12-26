package com.quangtran.masteragent

import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.os.Bundle
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import io.github.trmquang93.push.PushHub
import io.github.trmquang93.push.PushOpenActivity
import org.json.JSONObject

/**
 * Words a push on the phone, as ios/NotificationService does. The Mac seals who needs you with a key only this phone and that Mac hold;
 * the relay and Google see bytes they cannot read. The relay sends data only: `ma_ticket`, `ma_clear` or `ma`.
 */
class NotificationService : FirebaseMessagingService() {
    override fun onNewToken(token: String) = PushHub.emit("token", mapOf("device_token" to token, "environment" to "fcm", "platform" to "android"))

    override fun onMessageReceived(message: RemoteMessage) {
        val data = message.data
        val front = ActivityManager.RunningAppProcessInfo().also { ActivityManager.getMyMemoryState(it) }.importance ==
            ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND
        data["ma_ticket"]?.let { ticket ->
            // kept for when the app is next opened; told at once when it is open
            SecureStore.set(this, "push.ticket", ticket)
            if (front) PushHub.emit("received", mapOf("title" to "", "body" to "", "data" to JSONObject().put("ma_ticket", ticket)))
            return
        }
        data["ma_clear"]?.let { sealed ->
            val rule = NoteCenter.open(this, sealed)?.let { NoteRule.clear(it) }
            if (rule != null) NoteCenter.remove(this, listOf(rule))
            return
        }
        val sealed = data["ma"] ?: return
        val note = NoteCenter.open(this, sealed)
        if (note != null) NoteCenter.remove(this, NoteRule.by(note))
        // in front the app shows it itself
        if (front) return
        show(sealed, note)
    }

    private fun show(sealed: String, note: JSONObject?) {
        val words = note?.let { Wording.of(it) } ?: Wording("Master Agent", "A master needs you", true)
        // what the app opens on a tap; a note that did not open here goes as it is, for the app to open
        val told = JSONObject()
        if (note == null) told.put("ma", sealed) else {
            told.put("mac", note.optJSONObject("mac")?.opt("id"))
            told.put("master", note.optJSONObject("master")?.opt("id"))
            for (key in listOf("pane", "ask", "at")) told.put(key, note.opt(key))
        }
        val prefs = SecureStore.get(this, "push.prefs")?.let { runCatching { JSONObject(it) }.getOrNull() }
        // a kind turned off in the app still arrives, quietly
        val quiet = note != null && prefs?.opt(if (words.master) "master" else "workers") == false
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("needs-you", "A master needs you", NotificationManager.IMPORTANCE_HIGH))
        manager.createNotificationChannel(NotificationChannel("quiet", "Turned off in the app", NotificationManager.IMPORTANCE_LOW))
        val id = sealed.hashCode()
        val open = JSONObject().put("title", words.title).put("body", words.body).put("data", told)
        val tap = PendingIntent.getActivity(
            this, id, Intent(this, PushOpenActivity::class.java).putExtra("rustcanvas.push.note", open.toString()),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        manager.notify(
            id,
            Notification.Builder(this, if (quiet) "quiet" else "needs-you")
                .setSmallIcon(R.drawable.ic_note).setContentTitle(words.title).setContentText(words.body)
                .setStyle(Notification.BigTextStyle().bigText(words.body)).setContentIntent(tap).setAutoCancel(true)
                .setExtras(Bundle().apply { putString(NoteCenter.TOLD, told.toString()) })
                // names of projects: hidden on a secure lock screen unless the person shows all content
                .setVisibility(Notification.VISIBILITY_PRIVATE).build(),
        )
    }
}
