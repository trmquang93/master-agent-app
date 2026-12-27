package com.quangtran.masteragent

import android.app.AlarmManager
import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.text.format.DateFormat
import android.view.View
import android.widget.RemoteViews
import org.json.JSONArray
import org.json.JSONObject
import uniffi.ma_mobile.WidgetButton
import uniffi.ma_mobile.WidgetView
import uniffi.ma_mobile.widgetAsk
import uniffi.ma_mobile.widgetView
import java.util.Date
import java.util.concurrent.Executors

/** A paired Mac as the app left it for the widget (`WidgetMac` in src/widget.rs). */
data class PairedMac(val id: String, val name: String, val json: String)

/**
 * The home-screen widget: what the Mac's screen is, and one button. "Unlock Mac" opens the app, which asks for the fingerprint;
 * "Lock Mac" and "Check" ask the Mac from here. Every rule about what it may say is Rust's (`widgetView`, `widgetAsk`).
 */
class MacWidget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) = work(context, null, false)

    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            LOCK, CHECK -> work(context, intent.getStringExtra(MAC), intent.action == LOCK)
            REDRAW -> work(context, null, false)
            else -> super.onReceive(context, intent)
        }
    }

    override fun onDeleted(context: Context, ids: IntArray) {
        choices(context).edit().apply { ids.forEach { remove(it.toString()) } }.apply()
    }

    /** Draw what is known at once; then ask the Mac that was tapped, or every shown one not heard in the last minute, and draw again. */
    private fun work(context: Context, tapped: String?, lock: Boolean) {
        val manager = AppWidgetManager.getInstance(context)
        val ids = manager.getAppWidgetIds(ComponentName(context, MacWidget::class.java))
        if (ids.isEmpty()) return
        val pending = goAsync()
        // one at a time: two taps must not ask the Mac side by side
        worker.execute {
            try {
                draw(context, manager, ids, tapped, lock)
                val macs = macs(context) ?: return@execute
                val shown = ids.toList().mapNotNull { pick(context, it, macs) }.distinctBy { it.id }
                for (mac in shown) {
                    val asked = tapped == mac.id
                    if (tapped != null && !asked || !asked && heard(context, mac.id)) continue
                    ask(context, mac, lock && asked)
                }
                draw(context, manager, ids, null, false)
            } finally {
                pending?.finish()
            }
        }
    }

    private fun heard(context: Context, mac: String): Boolean {
        val at = runCatching { JSONObject(record(context, mac)).getLong("at") }.getOrDefault(0)
        return System.currentTimeMillis() - at in 0..60_000
    }

    private fun ask(context: Context, mac: PairedMac, lock: Boolean) {
        val key = SecureStore.get(context, "device.${mac.id}", app = true) ?: return
        // a broadcast may run for 10 s
        SecureStore.set(context, "widget.${mac.id}", widgetAsk(mac.json, key, lock, 8000u))
    }

    /** `busy`: the Mac being asked, whose button says so. */
    private fun draw(context: Context, manager: AppWidgetManager, ids: IntArray, busy: String?, lock: Boolean) {
        val macs = macs(context)
        val now = System.currentTimeMillis()
        var stale = 0L
        for (id in ids) {
            val mac = macs?.let { pick(context, id, it) }
            val view = widgetView(mac != null || macs == null, mac?.let { record(context, it.id) } ?: "", now.toULong())
            val asking = mac != null && mac.id == busy
            manager.updateAppWidget(id, views(context, id, mac, view, if (!asking) null else if (lock) "Locking…" else "Checking…"))
            val at = view.staleAtMs.toLong()
            if (at > 0 && (stale == 0L || at < stale)) stale = at
        }
        // what is shown ages by itself: draw it again then (it does not wake the phone)
        val redraw = PendingIntent.getBroadcast(context, 0, Intent(context, MacWidget::class.java).setAction(REDRAW), FLAGS)
        val alarms = context.getSystemService(AlarmManager::class.java)
        if (stale > 0) alarms.set(AlarmManager.RTC, stale, redraw) else alarms.cancel(redraw)
    }

    private fun views(context: Context, id: Int, mac: PairedMac?, view: WidgetView, busy: String?): RemoteViews {
        val out = RemoteViews(context.packageName, R.layout.mac_widget)
        out.setTextViewText(R.id.widget_name, mac?.name ?: "Master Agent")
        out.setTextViewText(R.id.widget_headline, view.headline)
        val at = view.atMs.toLong()
        val detail = view.hint.ifEmpty { if (at > 0) "as of " + DateFormat.getTimeFormat(context).format(Date(at)) else "" }
        out.setTextViewText(R.id.widget_detail, detail)
        out.setImageViewResource(
            R.id.widget_icon,
            when (view.button) {
                WidgetButton.UNLOCK -> R.drawable.ic_widget_locked
                WidgetButton.LOCK -> R.drawable.ic_widget_unlocked
                else -> R.drawable.ic_widget_unknown
            },
        )
        val known = view.button == WidgetButton.UNLOCK || view.button == WidgetButton.LOCK
        out.setViewVisibility(R.id.widget_check, if (mac != null && known) View.VISIBLE else View.GONE)
        if (mac != null) out.setOnClickPendingIntent(R.id.widget_check, broadcast(context, id, CHECK, mac.id))
        val app = PendingIntent.getActivity(context, 0, Intent(context, MainActivity::class.java), FLAGS)
        out.setOnClickPendingIntent(R.id.widget_root, app)
        out.setTextViewText(R.id.widget_button, busy ?: view.label)
        val tap = when {
            mac == null || view.button == WidgetButton.OPEN -> app
            view.button == WidgetButton.UNLOCK -> {
                // not exported, and started only by this intent of ours: no other app can ask for an unlock
                val unlock = Intent(context, WidgetActivity::class.java).setData(Uri.parse("masteragent://widget/unlock?mac=" + Uri.encode(mac.id)))
                PendingIntent.getActivity(context, id, unlock, FLAGS)
            }
            else -> broadcast(context, id, if (view.button == WidgetButton.LOCK) LOCK else CHECK, mac.id)
        }
        out.setOnClickPendingIntent(R.id.widget_button, tap)
        return out
    }

    private fun broadcast(context: Context, id: Int, action: String, mac: String): PendingIntent {
        val intent = Intent(context, MacWidget::class.java).setAction(action).setData(Uri.parse("widget://$id")).putExtra(MAC, mac)
        return PendingIntent.getBroadcast(context, id, intent, FLAGS)
    }

    companion object {
        private const val LOCK = "com.quangtran.masteragent.widget.LOCK"
        private const val CHECK = "com.quangtran.masteragent.widget.CHECK"
        private const val REDRAW = "com.quangtran.masteragent.widget.REDRAW"
        private const val MAC = "mac"
        private const val FLAGS = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        private val worker = Executors.newSingleThreadExecutor()

        fun redraw(context: Context) = context.sendBroadcast(Intent(context, MacWidget::class.java).setAction(REDRAW))

        fun choices(context: Context) = context.getSharedPreferences("masteragent.widget", Context.MODE_PRIVATE)

        /** null: the store could not be read, so who is paired is not known. */
        fun macs(context: Context): List<PairedMac>? {
            val stored = SecureStore.get(context, "widget.macs")
                ?: return if (SecureStore.has(context, "widget.macs")) null else emptyList()
            val list = runCatching { JSONArray(stored) }.getOrNull() ?: return null
            return (0 until list.length()).mapNotNull { list.optJSONObject(it) }.map { PairedMac(it.optString("id"), it.optString("name", "Mac"), it.toString()) }
        }

        /** The Mac a widget was set to, else the first paired one. */
        private fun pick(context: Context, id: Int, macs: List<PairedMac>): PairedMac? {
            val chosen = choices(context).getString(id.toString(), null)
            return macs.firstOrNull { it.id == chosen } ?: macs.firstOrNull()
        }

        private fun record(context: Context, mac: String) = SecureStore.get(context, "widget.$mac") ?: ""
    }
}
