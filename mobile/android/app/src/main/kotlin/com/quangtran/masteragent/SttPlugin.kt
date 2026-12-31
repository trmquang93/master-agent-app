package com.quangtran.masteragent

import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin

/**
 * Kotlin half of the app's `stt` plugin (src/stt.rs). Dictation is built for the iPhone so far: the model packs
 * are bundled there (assets/stt, iOS only) and not in the Android APK; a tap on the microphone says so.
 */
class SttPlugin : RustCanvasPlugin {
    override val ns = "stt"
    override val api = 1
    private lateinit var env: RustCanvasEnv

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        when (call.op) {
            "start" -> env.ctx.emit("failed", mapOf("error" to "dictation is not available on Android yet"))
            "stop", "cancel" -> {}
            else -> env.ctx.fail(call.token, "unknown op '${call.op}'")
        }
    }
}
