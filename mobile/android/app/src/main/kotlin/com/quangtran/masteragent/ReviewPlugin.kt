package com.quangtran.masteragent

import android.util.Log
import com.google.android.play.core.review.ReviewManagerFactory
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin

/**
 * Kotlin half of the app's `review` plugin (src/review.rs): Play's In-App Review. When to ask is the Rust app's to say; Play decides
 * whether anything is shown, and does not say which it did.
 */
class ReviewPlugin : RustCanvasPlugin {
    override val ns = "review"
    override val api = 1
    private var env: RustCanvasEnv? = null

    override fun start(env: RustCanvasEnv) {
        this.env = env
    }

    override fun call(call: RustCanvasCall) {
        val env = env ?: return
        if (call.op != "ask") return env.ctx.fail(call.token, "unknown op '${call.op}'")
        val manager = ReviewManagerFactory.create(env.activity)
        manager.requestReviewFlow().addOnCompleteListener { asked ->
            if (asked.isSuccessful) manager.launchReviewFlow(env.activity, asked.result)
            else Log.i("ReviewPlugin", "no review flow: ${asked.exception?.message}")
        }
    }
}
