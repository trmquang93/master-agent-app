package com.quangtran.masteragent

import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin

/** Kotlin half of the app's `notes` plugin (src/notes.rs): removes the delivered notifications that are over. */
class NotesPlugin : RustCanvasPlugin {
    override val ns = "notes"
    override val api = 1
    private lateinit var env: RustCanvasEnv

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        if (call.op != "tidy") return env.ctx.fail(call.token, "unknown op '${call.op}'")
        val rules = call.args.optJSONArray("rules") ?: return
        NoteCenter.remove(env.activity, (0 until rules.length()).mapNotNull { rules.optJSONObject(it)?.let(NoteRule::app) })
    }
}
