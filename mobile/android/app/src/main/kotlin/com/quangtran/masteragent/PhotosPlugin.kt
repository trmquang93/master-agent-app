package com.quangtran.masteragent

import android.Manifest
import android.content.ContentValues
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.util.Base64
import androidx.activity.ComponentActivity
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.UUID
import kotlin.math.max

/**
 * Kotlin half of the app's `photos` plugin (src/photos.rs): the system's pickers, the viewer (ViewerActivity) and saving a picture
 * to the gallery (MediaStore; storage permission only on Android 9). Each picture goes to Rust as a small JPEG in base64; a video or
 * another file goes as a copy in the app's cache.
 */
class PhotosPlugin : RustCanvasPlugin {
    override val ns = "photos"
    override val api = 1
    private lateinit var env: RustCanvasEnv

    override fun start(env: RustCanvasEnv) { this.env = env }

    override fun call(call: RustCanvasCall) {
        when (call.op) {
            "pick", "files" -> {
                PhotosActivity.done = { event, data -> env.ctx.emit(event, data) }
                env.activity.startActivity(
                    Intent(env.activity, PhotosActivity::class.java)
                        .putExtra("max", max(1, call.args.optInt("max", 1)))
                        .putExtra("files", call.op == "files")
                        .putExtra("videos", call.args.optBoolean("videos"))
                )
            }
            "open" -> env.activity.startActivity(
                Intent(env.activity, ViewerActivity::class.java)
                    .putExtra("path", call.args.optString("path"))
                    .putExtra("name", call.args.optString("name"))
                    .putExtra("kind", call.args.optString("kind"))
            )
            "save" -> {
                val bytes = try { Base64.decode(call.args.optString("d"), Base64.DEFAULT) } catch (e: Exception) { null }
                if (bytes == null || bytes.isEmpty()) {
                    env.ctx.emit("save_failed", mapOf("error" to "it is not a picture"))
                    return
                }
                // Android 10 and later add the app's own pictures without a permission
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q &&
                    ContextCompat.checkSelfPermission(env.activity, Manifest.permission.WRITE_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED) {
                    pendingSave = bytes to env
                    env.activity.requestPermissions(arrayOf(Manifest.permission.WRITE_EXTERNAL_STORAGE), SAVE_PERMISSION)
                    return
                }
                save(bytes, env)
            }
            else -> env.ctx.fail(call.token, "unknown op '${call.op}'")
        }
    }

    companion object {
        private fun save(bytes: ByteArray, env: RustCanvasEnv) {
            Thread {
                val png = bytes.size > 8 && bytes[0] == 0x89.toByte() && bytes[1] == 0x50.toByte()
                val name = "master-agent-${System.currentTimeMillis()}." + if (png) "png" else "jpg"
                val values = ContentValues().apply {
                    put(MediaStore.Images.Media.DISPLAY_NAME, name)
                    put(MediaStore.Images.Media.MIME_TYPE, if (png) "image/png" else "image/jpeg")
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        put(MediaStore.Images.Media.RELATIVE_PATH, Environment.DIRECTORY_PICTURES + "/Master Agent")
                        put(MediaStore.Images.Media.IS_PENDING, 1)
                    }
                }
                val resolver = env.activity.contentResolver
                var uri: Uri? = null
                val result: Pair<String, Map<String, Any>> = try {
                    uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values) ?: throw java.io.IOException("no place in the gallery")
                    val out = resolver.openOutputStream(uri) ?: throw java.io.IOException("the gallery would not open")
                    out.use { it.write(bytes) }
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        val done = ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }
                        resolver.update(uri, done, null, null)
                    }
                    "saved" to emptyMap<String, Any>()
                } catch (e: SecurityException) {
                    "save_denied" to emptyMap<String, Any>()
                } catch (e: Exception) {
                    uri?.let { runCatching { resolver.delete(it, null, null) } }
                    "save_failed" to mapOf<String, Any>("error" to (e.message ?: ""))
                }
                val (event, data) = result
                env.activity.runOnUiThread { env.ctx.emit(event, data) }
            }.start()
        }

        private const val SAVE_PERMISSION = 4107
        private var pendingSave: Pair<ByteArray, RustCanvasEnv>? = null

        /// The answer to the storage permission a save on Android 9 asked for.
        fun onPermissionResult(code: Int, results: IntArray) {
            if (code != SAVE_PERMISSION) return
            val pending = pendingSave ?: return
            pendingSave = null
            val granted = results.isNotEmpty() && results[0] == PackageManager.PERMISSION_GRANTED
            if (granted) {
                save(pending.first, pending.second)
            } else {
                pending.second.ctx.emit("save_denied", emptyMap<String, Any>())
            }
        }
    }
}

/** A file over this is not copied: no Mac takes it, and Rust says so from its size. */
private const val MOST_BYTES = 100L shl 20

/** Its own activity, so it can ask for a result. */
class PhotosActivity : ComponentActivity() {
    private val one = registerForActivityResult(ActivityResultContracts.PickVisualMedia()) { read(listOfNotNull(it)) }
    private val documents = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { read(it) }
    private var several: androidx.activity.result.ActivityResultLauncher<PickVisualMediaRequest>? = null
    private var most = 1
    private var anyFile = false

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        most = intent.getIntExtra("max", 1)
        anyFile = intent.getBooleanExtra("files", false)
        if (most > 1 && !anyFile) several = registerForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(most)) { read(it) }
        if (state != null) return
        if (anyFile) return documents.launch(arrayOf("*/*"))
        val kinds = PickVisualMediaRequest(
            if (intent.getBooleanExtra("videos", false)) ActivityResultContracts.PickVisualMedia.ImageAndVideo
            else ActivityResultContracts.PickVisualMedia.ImageOnly
        )
        several?.launch(kinds) ?: one.launch(kinds)
    }

    private fun read(picked: List<Uri>) {
        Thread {
            val images = ArrayList<String>()
            val files = JSONArray()
            val failed = JSONArray()
            for (uri in picked.take(most)) {
                if (!anyFile && contentResolver.getType(uri)?.startsWith("video/") != true) {
                    jpeg(uri)?.let { images.add(it) }
                } else {
                    val (name, size) = named(uri)
                    val file = copy(uri, name, size)
                    if (file != null) files.put(file) else failed.put(name)
                }
            }
            runOnUiThread {
                if (images.isNotEmpty()) done?.invoke("picked", mapOf("images" to images))
                if (files.length() > 0 || failed.length() > 0) done?.invoke("files", mapOf("files" to files, "failed" to failed))
                done = null
                finish()
            }
        }.start()
    }

    private fun named(uri: Uri): Pair<String, Long> {
        var name = uri.lastPathSegment ?: "file"
        var size = -1L
        try {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use {
                if (it.moveToFirst()) {
                    it.getString(0)?.let { said -> name = said }
                    if (!it.isNull(1)) size = it.getLong(1)
                }
            }
        } catch (e: Exception) {
            // the name in the address will do
        }
        return name.substringAfterLast('/').ifBlank { "file" } to size
    }

    private fun copy(uri: Uri, name: String, size: Long): JSONObject? = try {
        if (size > MOST_BYTES) {
            JSONObject().put("path", "").put("name", name).put("size", size)
        } else {
            val folder = File(cacheDir, "attach/${UUID.randomUUID()}").apply { mkdirs() }
            val file = File(folder, name)
            contentResolver.openInputStream(uri)!!.use { input -> file.outputStream().use { input.copyTo(it, 1 shl 16) } }
            JSONObject().put("path", file.absolutePath).put("name", name).put("size", file.length())
        }
    } catch (e: Exception) {
        null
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

    companion object { var done: ((String, Map<String, Any>) -> Unit)? = null }
}
