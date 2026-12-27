package com.quangtran.masteragent

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle

/**
 * The widget's "Unlock Mac": hands the app the link and gets out of the way. Not exported, so that the only tap that reaches the app's
 * unlock is the widget's own (MainActivity, which is exported, drops such a link from an intent).
 */
class WidgetActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // a task brought back from Recents after its process ended must not ask for the unlock again
        if (savedInstanceState == null) intent.data?.let { WidgetTap.tap(it) }
        // NEW_TASK: to the app's own task and the one app already running in it, not a second one in this activity's task
        startActivity(Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP))
        finish()
    }
}

/** Held until the app's view is there to hear it. Main thread only. */
object WidgetTap {
    private var held: Uri? = null
    private var hear: ((Uri) -> Unit)? = null

    fun tap(uri: Uri) {
        hear?.invoke(uri) ?: run { held = uri }
    }

    fun listen(listener: (Uri) -> Unit) {
        hear = listener
        held?.let { held = null; listener(it) }
    }

    /** Only the view that is listening: one made again may be listening before the old one is gone. */
    fun stop(listener: (Uri) -> Unit) {
        if (hear === listener) hear = null
    }
}
