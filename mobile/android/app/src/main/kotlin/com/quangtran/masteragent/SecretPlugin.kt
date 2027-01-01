package com.quangtran.masteragent

import android.app.Dialog
import android.content.Context
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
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
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.CheckBox
import android.widget.Spinner
import android.widget.Toast
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import org.json.JSONArray
import org.json.JSONObject
import uniffi.ma_mobile.sealForm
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

    /** The theme's strongest text colour: a TextView's own default is the pale one. */
    private fun ink(context: Context) = context.obtainStyledAttributes(intArrayOf(android.R.attr.textColorPrimary)).run { getColor(0, Color.GRAY).also { recycle() } }

    private fun askerBox(context: Context, args: JSONObject, dp: Float): View {
        val box = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            val side = (14 * dp).toInt()
            setPadding(side, (12 * dp).toInt(), side, (12 * dp).toInt())
            // a tint of grey: seen on a light and on a dark sheet
            background = GradientDrawable().apply { setColor(0x22888888); cornerRadius = 12 * dp }
        }
        fun add(text: String, size: Float, color: Int? = null, above: Int = 0) = box.addView(TextView(context).apply {
            this.text = text
            textSize = size
            if (color == null) setTextColor(ink(context)) else setTextColor(color)
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = (above * dp).toInt() })
        val said = listOf(Triple("Which one", "note", 19f), Triple("It belongs to", "belongs_to", 16f), Triple("Afterwards", "after", 16f))
            .filter { args.optString(it.second).isNotEmpty() }
        if (said.isEmpty()) {
            add("The asker did not say what it is for.", 16f, Color.parseColor("#F76B15"))
            return box
        }
        add("THE ASKER SAYS · not checked by your Mac", 12f, Color.GRAY)
        for ((name, key, size) in said) {
            add(name, 12f, Color.GRAY, 10)
            add("“${args.optString(key)}”", size)
        }
        return box
    }

    private fun build(args: JSONObject): Dialog {
        val dp = env.activity.resources.displayMetrics.density
        val dialog = Dialog(env.activity, R.style.Sheet)
        // the sheet's own theme: with the activity's, the words and the field were pale on their background
        val context = dialog.context
        val stack = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            val side = (20 * dp).toInt()
            setPadding(side, side, side, side)
        }
        fun add(view: View, above: Int = 10) = stack.addView(view, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = (above * dp).toInt() })
        val ink = ink(context)
        fun label(text: String, size: Float, color: Int? = null, mono: Boolean = false) = TextView(context).apply {
            this.text = text
            textSize = size
            if (color == null) setTextColor(ink) else setTextColor(color)
            if (mono) typeface = Typeface.MONOSPACE
        }
        val grey = Color.GRAY
        val red = Color.parseColor("#E5484D")
        add(label(args.optString("title").ifEmpty { "A secret is asked for" }, 22f), 0)
        val from = args.optString("from")
        val mac = args.optString("mac").ifEmpty { "your Mac" }
        add(label(if (from.isEmpty()) "Asked by a process on $mac that is in no known pane" else "Asked by $from, on $mac", 15f, if (from.isEmpty()) red else grey))
        // what is asked and why, before anything else: the asker's words in a box of their own, never in the type of the Mac's facts
        add(askerBox(context, args, dp), 16)
        add(label("WHAT YOUR MAC WILL DO", 13f).apply { setTypeface(typeface, Typeface.BOLD) }, 20)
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

        val fields = args.optJSONArray("fields")
        /** A form: what each field's control holds now, in the fields' order. */
        val readers = mutableListOf<() -> String>()
        val controls = mutableListOf<View>()
        val kind = args.optString("kind").ifEmpty { "password" }
        val field = EditText(context)
        if (fields == null) {
            field.apply {
                hint = mapOf("otp" to "Code", "token" to "Token", "text" to "Value")[kind] ?: "Password"
                inputType = if (kind == "otp") InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
                    else InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                imeOptions = EditorInfo.IME_ACTION_SEND or EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
                contentDescription = "secret-field"
                setAutofillHints(if (kind == "otp") "smsOTPCode" else if (kind == "password") View.AUTOFILL_HINT_PASSWORD else null)
            }
            add(field, 20)
        } else {
            for (i in 0 until fields.length()) {
                val f = fields.optJSONObject(i) ?: JSONObject()
                val type = f.optString("type")
                val value = f.optString("value")
                add(label(f.optString("label") + if (f.optBoolean("required")) " *" else "", 15f), 18)
                if (f.optString("origin").isNotEmpty()) add(label("In a frame of " + f.optString("origin"), 12f, Color.parseColor("#F76B15")), 2)
                if (f.optBoolean("suggested")) add(label("Filled in by the asker: check it", 12f, grey), 2)
                val control: View = when (type) {
                    "select", "radio" -> Spinner(context).apply {
                        val options = f.optJSONArray("options")
                        val none = value.isEmpty()
                        val shown = (if (none) listOf("(leave as it is)") else emptyList()) + (0 until (options?.length() ?: 0)).map { options!!.optString(it) }
                        adapter = ArrayAdapter(context, android.R.layout.simple_spinner_dropdown_item, shown)
                        if (!none) setSelection(value.toIntOrNull() ?: 0)
                        readers.add { (selectedItemPosition - if (none) 1 else 0).let { if (it < 0) "" else it.toString() } }
                    }
                    "checkbox" -> CheckBox(context).apply {
                        isChecked = value == "1"
                        readers.add { if (isChecked) "1" else "0" }
                    }
                    else -> EditText(context).apply {
                        val variation = when {
                            f.optBoolean("secret") -> InputType.TYPE_TEXT_VARIATION_PASSWORD
                            type == "email" -> InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
                            type == "url" -> InputType.TYPE_TEXT_VARIATION_URI
                            else -> 0
                        }
                        inputType = when {
                            type == "tel" -> InputType.TYPE_CLASS_PHONE
                            type == "textarea" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                            else -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or variation
                        }
                        imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
                        setText(value)
                        readers.add { text.toString() }
                    }
                }
                control.contentDescription = "form-field-$i"
                controls.add(control)
                add(control, 4)
            }
        }
        /** What was typed goes with the sheet. */
        fun clear() {
            field.text.clear()
            controls.filterIsInstance<EditText>().forEach { it.text.clear() }
        }
        /** The answers of a form as the Mac reads them. */
        fun answers() = JSONObject().put("values", JSONArray(readers.map { it() })).toString()
        val until = SystemClock.elapsedRealtime() + args.optLong("left_ms")
        fun button(text: String) = Button(context).apply { this.text = text; isAllCaps = false }
        val send = button("Send to the Mac").apply { isEnabled = fields != null }
        add(send)
        val refuse = button("Refuse")
        add(refuse, 4)
        val block = button("Refuse, and ignore this pane").apply { setTextColor(red) }
        add(block, 4)
        val left = label("", 12f, grey).apply { gravity = android.view.Gravity.CENTER }
        add(left)

        fun finish(answer: Map<String, Any>) {
            clear()
            env.ctx.emit("answer", answer + ("id" to args.optString("id")))
            if (sheet === dialog) sheet = null
            dialog.dismiss()
        }
        fun submit() {
            if (!send.isEnabled || until <= SystemClock.elapsedRealtime()) return
            val sealed = if (fields == null) sealSecret(args.optString("key"), args.optString("device_key"), args.optString("id"), field.text.toString()) ?: return
                else answers().takeIf { it.toByteArray().size <= 32768 }?.let { sealForm(args.optString("key"), args.optString("device_key"), args.optString("id"), it) }
                    ?: return Toast.makeText(context, "Too long to send: shorten a field", Toast.LENGTH_LONG).show()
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
                    clear()
                    controls.forEach { it.isEnabled = false }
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
            clear()
        }
        dialog.window?.apply {
            addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
            setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
        return dialog
    }
}
