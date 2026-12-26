package com.quangtran.masteragent

import android.app.AlertDialog
import android.content.Context
import android.content.DialogInterface
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.text.InputType
import android.util.Base64
import android.view.WindowManager
import android.widget.EditText
import android.widget.FrameLayout
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.spec.MGF1ParameterSpec
import java.security.spec.X509EncodedKeySpec
import javax.crypto.Cipher
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

/**
 * Kotlin half of the app's `unlock` plugin (src/unlock.rs): a Mac's login password, kept on this phone only and readable only with a
 * fingerprint (or another strong biometric) as enrolled when it was saved. Saving seals to a Keystore public key and asks nothing; every
 * read asks for the finger, and the private key works for that one read.
 */
class UnlockPlugin : RustCanvasPlugin {
    override val ns = "unlock"
    override val api = 1
    private lateinit var env: RustCanvasEnv

    private val prefs get() = env.activity.getSharedPreferences("masteragent.unlock", Context.MODE_PRIVATE)
    private val oaep = OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)
    private fun keys() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        val mac = call.args.optString("mac")
        if (mac.isEmpty()) return env.ctx.fail(call.token, "no Mac")
        val name = call.args.optString("name").ifEmpty { "your Mac" }
        try {
            when (call.op) {
                "read" -> read(call.token, mac, name)
                "save" -> ask(call.token, mac, name)
                "forget" -> {
                    forget(mac)
                    env.ctx.reply(call.token)
                }
                else -> env.ctx.fail(call.token, "unknown op '${call.op}'")
            }
        } catch (e: Exception) {
            env.ctx.fail(call.token, "keystore: ${e.javaClass.simpleName}")
        }
    }

    private fun alias(mac: String) = "masteragent.unlock.$mac"

    private fun forget(mac: String) {
        prefs.edit().remove(mac).apply()
        keys().deleteEntry(alias(mac))
    }

    private fun nothing(token: Long) = env.ctx.reply(token, mapOf("password" to null))

    @Suppress("DEPRECATION")
    private fun read(token: Long, mac: String, name: String) {
        val stored = prefs.getString(mac, null) ?: return nothing(token)
        val key = keys().getKey(alias(mac), null) as? PrivateKey ?: return nothing(token)
        val cipher = Cipher.getInstance(TRANSFORM)
        try {
            cipher.init(Cipher.DECRYPT_MODE, key, oaep)
        } catch (e: KeyPermanentlyInvalidatedException) {
            // a finger was added or all were removed: what was saved is gone, as on the iPhone
            forget(mac)
            return nothing(token)
        }
        val main = env.activity.mainExecutor
        val prompt = BiometricPrompt.Builder(env.activity).setTitle("Unlock $name")
            .setNegativeButton("Cancel", main, DialogInterface.OnClickListener { _, _ -> env.ctx.fail(token, "cancelled") })
        if (Build.VERSION.SDK_INT >= 30) prompt.setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG)
        prompt.build().authenticate(BiometricPrompt.CryptoObject(cipher), CancellationSignal(), main, object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                try {
                    val opened = result.cryptoObject.cipher!!.doFinal(Base64.decode(stored, Base64.NO_WRAP))
                    env.ctx.reply(token, mapOf("password" to String(opened)))
                    opened.fill(0)
                } catch (e: Exception) {
                    env.ctx.fail(token, "keystore: ${e.javaClass.simpleName}")
                }
            }
            override fun onAuthenticationError(code: Int, message: CharSequence) {
                val cancelled = code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED || code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED
                env.ctx.fail(token, if (cancelled) "cancelled" else "The fingerprint check did not pass")
            }
        })
    }

    private fun ask(token: Long, mac: String, name: String) {
        val field = EditText(env.activity).apply {
            hint = "Mac password"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        }
        val room = (20 * env.activity.resources.displayMetrics.density).toInt()
        val dialog = AlertDialog.Builder(env.activity)
            .setTitle("Password of $name")
            .setMessage("The one that unlocks its screen. It is kept only on this phone, and your fingerprint is asked every time it is used.")
            .setView(FrameLayout(env.activity).apply { setPadding(room, 0, room, 0); addView(field) })
            .setNegativeButton("Cancel") { _, _ -> env.ctx.fail(token, "cancelled") }
            .setPositiveButton("Save") { _, _ ->
                val password = field.text.toString()
                field.text.clear()
                keep(token, mac, password)
            }
            .setOnCancelListener { env.ctx.fail(token, "cancelled") }
            .create()
        dialog.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        dialog.show()
    }

    private fun keep(token: Long, mac: String, password: String) {
        if (password.isEmpty()) return env.ctx.fail(token, "cancelled")
        try {
            forget(mac)
            val spec = KeyGenParameterSpec.Builder(alias(mac), KeyProperties.PURPOSE_DECRYPT)
                .setDigests(KeyProperties.DIGEST_SHA256, KeyProperties.DIGEST_SHA1)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_RSA_OAEP)
                .setKeySize(2048)
                .setUserAuthenticationRequired(true)
                .setInvalidatedByBiometricEnrollment(true)
            if (Build.VERSION.SDK_INT >= 30) spec.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
            // throws where no strong biometric is enrolled
            val pair = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_RSA, "AndroidKeyStore").run {
                initialize(spec.build())
                generateKeyPair()
            }
            // a copy of the public key outside the Keystore: sealing with it asks nothing
            val public = KeyFactory.getInstance("RSA").generatePublic(X509EncodedKeySpec(pair.public.encoded))
            val cipher = Cipher.getInstance(TRANSFORM).apply { init(Cipher.ENCRYPT_MODE, public, oaep) }
            val bytes = password.toByteArray()
            prefs.edit().putString(mac, Base64.encodeToString(cipher.doFinal(bytes), Base64.NO_WRAP)).apply()
            bytes.fill(0)
            env.ctx.reply(token, mapOf("saved" to true))
        } catch (e: Exception) {
            env.ctx.fail(token, "Set a screen lock and a fingerprint on this phone first")
        }
    }

    private companion object { const val TRANSFORM = "RSA/ECB/OAEPWithSHA-256AndMGF1Padding" }
}
