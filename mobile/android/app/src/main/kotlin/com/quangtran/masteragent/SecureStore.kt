package com.quangtran.masteragent

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The `secure` plugin's shared items, as it keeps them (rustcanvas plugins/secure): the messaging service has no Rust app to ask. */
object SecureStore {
    private const val ALIAS = "rustcanvas.secure"

    private fun prefs(context: Context) = context.getSharedPreferences("rustcanvas.secure", Context.MODE_PRIVATE)

    private fun secret(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(
                KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build(),
            )
            generateKey()
        }
    }

    fun get(context: Context, key: String): String? = try {
        val slot = "shared:$key"
        prefs(context).getString(slot, null)?.let { stored ->
            val bytes = Base64.decode(stored, Base64.NO_WRAP)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.DECRYPT_MODE, secret(), GCMParameterSpec(128, bytes, 0, 12)) }
            cipher.updateAAD(slot.toByteArray())
            String(cipher.doFinal(bytes, 12, bytes.size - 12))
        }
    } catch (e: Exception) {
        null
    }

    fun set(context: Context, key: String, value: String) {
        try {
            val slot = "shared:$key"
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, secret()) }
            cipher.updateAAD(slot.toByteArray())
            val sealed = cipher.iv + cipher.doFinal(value.toByteArray())
            prefs(context).edit().putString(slot, Base64.encodeToString(sealed, Base64.NO_WRAP)).apply()
        } catch (e: Exception) {
            // the ticket is asked for again at the next start
        }
    }
}
