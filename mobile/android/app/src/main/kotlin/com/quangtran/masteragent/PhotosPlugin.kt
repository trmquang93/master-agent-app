package com.quangtran.masteragent

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Bundle
import android.util.Base64
import androidx.activity.ComponentActivity
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import java.io.ByteArrayOutputStream
import kotlin.math.max

/**
 * Kotlin half of the app's `photos` plugin (src/photos.rs): the system picker, which needs no permission; each picture goes to Rust as a
 * small JPEG in base64.
 */
class PhotosPlugin : RustCanvasPlugin {
    override val ns = "photos"
    override val api = 1
    private lateinit var env: RustCanvasEnv

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        if (call.op != "pick") return env.ctx.fail(call.token, "unknown op '${call.op}'")
        PhotosActivity.done = { images -> env.ctx.emit("picked", mapOf("images" to images)) }
        env.activity.startActivity(Intent(env.activity, PhotosActivity::class.java).putExtra("max", max(1, call.args.optInt("max", 1))))
    }
}

/** Its own activity, so it can ask for a result. */
class PhotosActivity : ComponentActivity() {
    private val one = registerForActivityResult(ActivityResultContracts.PickVisualMedia()) { read(listOfNotNull(it)) }
    private var several: androidx.activity.result.ActivityResultLauncher<PickVisualMediaRequest>? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val most = intent.getIntExtra("max", 1)
        if (most > 1) several = registerForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(most)) { read(it.take(most)) }
        if (state == null) {
            val images = PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)
            several?.launch(images) ?: one.launch(images)
        }
    }

    private fun read(picked: List<Uri>) {
        Thread {
            val images = picked.mapNotNull { jpeg(it) }
            runOnUiThread {
                if (images.isNotEmpty()) done?.invoke(images)
                done = null
                finish()
            }
        }.start()
    }

    /** At most 2048 pixels on a side: far under the hub's 5 MB a picture. */
    private fun jpeg(uri: Uri): String? = try {
        val bitmap = ImageDecoder.decodeBitmap(ImageDecoder.createSource(contentResolver, uri)) { decoder, info, _ ->
            val scale = minOf(1f, 2048f / max(info.size.width, info.size.height))
            decoder.setTargetSize(max(1, (info.size.width * scale).toInt()), max(1, (info.size.height * scale).toInt()))
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        }
        val out = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.JPEG, 80, out)
        Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
    } catch (e: Exception) {
        null
    }

    companion object { var done: ((List<String>) -> Unit)? = null }
}
