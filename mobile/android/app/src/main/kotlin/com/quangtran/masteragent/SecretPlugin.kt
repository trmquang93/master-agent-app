package com.quangtran.masteragent

import android.app.Dialog
import android.graphics.Color
import android.graphics.Typeface
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import org.json.JSONObject
import uniffi.ma_mobile.sealSecret
import kotlin.math.ceil

/**
 * Kotlin half of the app's `secretinput` plugin (src/secret.rs). What is typed stays here: it is sealed to the Mac's one-time key and only
 * the sealed bytes go on. Nothing of it is stored, logged or copied, and the window cannot be captured.
 */
class SecretPlugin : RustCanvasPlugin {
    override val ns = "secretinput"
    override val api = 1
    private lateinit var env: RustCanvasEnv
    private var sheet: Dialog? = null

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        when (call.op) {
            "show" -> {
                close()
                sheet = build(call.args).also { it.show() }
            }
            "close" -> close()
            else -> env.ctx.fail(call.token, "unknown op '${call.op}'")
        }
    }

    override fun stop() = close()

    private fun close() {
        sheet?.dismiss()
        sheet = null
    }

    private fun build(args: JSONObject): Dialog {
        val context = env.activity
        val dp = context.resources.displayMetrics.density
        val dialog = Dialog(context, R.style.Sheet)
        val stack = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            val side = (20 * dp).toInt()
            setPadding(side, side, side, side)
        }
        fun add(view: View, above: Int = 10) = stack.addView(view, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = (above * dp).toInt() })
        fun label(text: String, size: Float, color: Int? = null, mono: Boolean = false) = TextView(context).apply {
            this.text = text
            textSize = size
            color?.let { setTextColor(it) }
            if (mono) typeface = Typeface.MONOSPACE
        }
        val grey = Color.GRAY
        val red = Color.parseColor("#E5484D")
        add(label(args.optString("title").ifEmpty { "A secret is asked for" }, 22f), 0)
        val from = args.optString("from")
        val mac = args.optString("mac").ifEmpty { "your Mac" }
        add(label(if (from.isEmpty()) "Asked by a process on $mac that is in no known pane" else "Asked by $from, on $mac", 15f, if (from.isEmpty()) red else grey))
        args.optJSONArray("rows")?.let { rows ->
            for (i in 0 until rows.length()) {
                val row = rows.optJSONArray(i)?.takeIf { it.length() == 2 } ?: continue
                add(label(row.optString(0).uppercase(), 12f, grey), 16)
                add(label(row.optString(1), 16f, mono = true), 2)
            }
        }
        args.optJSONArray("warnings")?.let { list ->
            for (i in 0 until list.length()) add(label("⚠︎ " + list.optString(i), 13f, Color.parseColor("#F76B15")))
        }
        args.optString("note").takeIf { it.isNotEmpty() }?.let { add(label("The asker says: “$it”", 13f, grey)) }

        val kind = args.optString("kind").ifEmpty { "password" }
        val field = EditText(context).apply {
            hint = mapOf("otp" to "Code", "token" to "Token", "text" to "Value")[kind] ?: "Password"
            inputType = if (kind == "otp") InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
                else InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            imeOptions = EditorInfo.IME_ACTION_SEND or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
            contentDescription = "secret-field"
            setAutofillHints(if (kind == "otp") "smsOTPCode" else if (kind == "password") View.AUTOFILL_HINT_PASSWORD else null)
        }
        add(field, 20)
        val until = SystemClock.elapsedRealtime() + args.optLong("left_ms")
        fun button(text: String) = Button(context).apply { this.text = text; isAllCaps = false }
        val send = button("Send to the Mac").apply { isEnabled = false }
        add(send)
        val refuse = button("Refuse")
        add(refuse, 4)
        val block = button("Refuse, and ignore this pane").apply { setTextColor(red) }
        add(block, 4)
        val left = label("", 12f, grey).apply { gravity = android.view.Gravity.CENTER }
        add(left)

        fun finish(answer: Map<String, Any>) {
            field.text.clear()
            env.ctx.emit("answer", answer + ("id" to args.optString("id")))
            if (sheet === dialog) sheet = null
            dialog.dismiss()
        }
        fun submit() {
            if (!send.isEnabled) return
            val sealed = sealSecret(args.optString("key"), args.optString("device_key"), args.optString("id"), field.text.toString()) ?: return
            finish(mapOf("epk" to sealed.epk, "sealed" to sealed.sealed))
        }
        fun waiting() = until - SystemClock.elapsedRealtime()
        fun check() {
            val bytes = field.text.toString().toByteArray().size
            send.isEnabled = bytes in 1..4096 && waiting() > 0
        }
        field.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
            override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) = Unit
            override fun afterTextChanged(s: Editable?) = check()
        })
        field.setOnEditorActionListener { _, _, _ -> submit(); true }
        send.setOnClickListener { submit() }
        refuse.setOnClickListener { finish(mapOf("cancel" to true)) }
        block.setOnClickListener { finish(mapOf("block" to true)) }

        val clock = Handler(Looper.getMainLooper())
        val tick = object : Runnable {
            override fun run() {
                val seconds = ceil(waiting() / 1000.0).toLong()
                left.text = if (seconds > 0) "Waits $seconds s more" else "Too late: the Mac stopped waiting"
                if (seconds > 0) clock.postDelayed(this, 1000) else {
                    field.text.clear()
                    field.isEnabled = false
                    send.isEnabled = false
                }
            }
        }
        tick.run()
        dialog.setContentView(ScrollView(context).apply { isFillViewport = true; fitsSystemWindows = true; addView(stack) })
        dialog.setCancelable(false) // a back gesture is not an answer
        dialog.setOnDismissListener {
            clock.removeCallbacks(tick)
            field.text.clear()
        }
        dialog.window?.apply {
            addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        return dialog
    }
}
