package com.quangtran.masteragent

import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin

/** Kotlin half of the app's `widget` plugin (src/widget.rs): what the home-screen widget shows has changed. */
class WidgetPlugin : RustCanvasPlugin {
    override val ns = "widget"
    override val api = 1
    private lateinit var env: RustCanvasEnv

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        if (call.op != "reload") return env.ctx.fail(call.token, "unknown op '${call.op}'")
        MacWidget.redraw(env.activity)
    }
}
