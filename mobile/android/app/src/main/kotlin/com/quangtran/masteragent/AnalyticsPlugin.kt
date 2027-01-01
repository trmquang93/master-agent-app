package com.quangtran.masteragent

import android.content.pm.ApplicationInfo
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import com.google.firebase.FirebaseApp
import com.google.firebase.analytics.FirebaseAnalytics
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import org.json.JSONObject

/**
 * Kotlin half of the app's `analytics` plugin (src/analytics.rs): Firebase Analytics, coarse product events only.
 *
 * No advertising identifier (removed from the manifest, collection off there), no ad personalisation and no tracking.
 * Collection is off in debug builds unless started with `--ez analytics true`, and in Firebase Test Lab (pre-launch report).
 */
class AnalyticsPlugin : RustCanvasPlugin {
    override val ns = "analytics"
    override val api = 1
    private var firebase: FirebaseAnalytics? = null

    override fun start(env: RustCanvasEnv) {
        val activity = env.activity
        val context = activity.applicationContext
        if (FirebaseApp.initializeApp(context) == null) return // no google-services.json
        val debuggable = activity.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0
        val out = (debuggable && !activity.intent.getBooleanExtra("analytics", false)) ||
            Settings.System.getString(activity.contentResolver, "firebase.test.lab") == "true"
        val analytics = FirebaseAnalytics.getInstance(context)
        // an earlier opted-in run leaves collection on: turn it off too
        if (out) analytics.setAnalyticsCollectionEnabled(false) else firebase = analytics
    }

    override fun call(call: RustCanvasCall) {
        val analytics = firebase ?: return
        if (call.op != "log") return
        val name = call.args.optString("name")
        val clean = clean(name, call.args.optJSONObject("params") ?: JSONObject()) ?: return
        if (Log.isLoggable(TAG, Log.DEBUG)) Log.d(TAG, "$name $clean")
        analytics.logEvent(name, clean)
    }

    /** The fixed parameters of one event, or null for an event or value not in the coarse list. */
    private fun clean(name: String, raw: JSONObject): Bundle? {
        if (name in BARE) return Bundle()
        val rule = EVENTS[name] ?: return null
        val value = raw.optString(rule.first)
        if (raw.length() != 1 || value !in rule.second) return null
        return Bundle().apply { putString(rule.first, value) }
    }

    private companion object {
        const val TAG = "MasterAgentAnalytics"
        val BARE = setOf("app_open", "paywall_view", "paywall_start")
        val EVENTS: Map<String, Pair<String, Set<String>>> = mapOf(
            "pairing_done" to ("mode" to setOf("control", "view")),
            "screen_view" to ("screen" to setOf("home", "items", "settings", "workers", "chat", "item", "done", "mac", "pairing", "paired", "pair_fail", "consent", "update")),
            "feature_used" to ("feature" to setOf("dictation", "unlock_mac", "model_picker", "account_switch", "usage", "attach", "photo", "file", "stop_turn", "open_link", "send_message", "answer_question", "notifications", "review_store", "diagnostics")),
            "paywall_result" to ("result" to setOf("purchased", "restored", "redeemed", "pending", "cancelled", "failed")),
        )
    }
}
