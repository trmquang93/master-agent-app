package com.quangtran.masteragent

import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Typeface
import android.graphics.pdf.PdfRenderer
import android.net.Uri
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.webkit.MimeTypeMap
import android.widget.ArrayAdapter
import android.widget.BaseAdapter
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.MediaController
import android.widget.ScrollView
import android.widget.TextView
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.core.content.FileProvider
import java.io.File
import java.util.zip.ZipFile

/** Most of a text file that is put on screen; the whole file is what "Share" gives. */
private const val MOST_TEXT = 512 * 1024

/** Shows one file of the app's own folder: video and sound play, pictures, PDF pages, text and the names in a zip are drawn. */
class ViewerActivity : ComponentActivity() {
    private var pdf: PdfRenderer? = null
    private var video: VideoView? = null

    override fun onCreate(state: Bundle?) {
        super.onCreate(state)
        val file = File(intent.getStringExtra("path") ?: "")
        val name = intent.getStringExtra("name") ?: file.name
        val kind = intent.getStringExtra("kind") ?: ""

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.parseColor("#0B0D12"))
            setOnApplyWindowInsetsListener { v, insets ->
                val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
                insets
            }
        }
        val bar = LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL }
        bar.addView(word("Close") { finish() })
        bar.addView(text(name, 16f, Color.WHITE).apply {
            gravity = Gravity.CENTER
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.MIDDLE
        }, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        bar.addView(word("Share") { send(Intent.ACTION_SEND, file, name) })
        root.addView(bar, LinearLayout.LayoutParams(MATCH_PARENT, dp(52)))
        val body = FrameLayout(this)
        root.addView(body, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        setContentView(root)

        val shown = try {
            when (kind) {
                "video", "audio" -> play(body, file, kind == "audio", name)
                "pdf" -> pages(body, file)
                "zip" -> zip(body, file)
                "text" -> words(body, file)
                else -> picture(body, file)
            }
        } catch (e: Exception) {
            false
        }
        if (!shown) other(body, file, name)
    }

    override fun onDestroy() {
        video?.stopPlayback()
        pdf?.close()
        super.onDestroy()
    }

    private fun dp(n: Int) = (n * resources.displayMetrics.density).toInt()

    private fun text(s: String, size: Float, color: Int) = TextView(this).apply {
        text = s
        textSize = size
        setTextColor(color)
    }

    private fun word(s: String, tap: () -> Unit) = text(s, 16f, Color.parseColor("#4FD8E8")).apply {
        gravity = Gravity.CENTER
        setPadding(dp(16), 0, dp(16), 0)
        layoutParams = LinearLayout.LayoutParams(WRAP_CONTENT, MATCH_PARENT)
        setOnClickListener { tap() }
    }

    private fun centred(body: FrameLayout, v: View, w: Int = MATCH_PARENT, h: Int = WRAP_CONTENT) =
        body.addView(v, FrameLayout.LayoutParams(w, h, Gravity.CENTER))

    private fun play(body: FrameLayout, file: File, sound: Boolean, name: String): Boolean {
        val view = VideoView(this)
        video = view
        val controls = MediaController(this)
        controls.setAnchorView(body)
        view.setMediaController(controls)
        view.setOnPreparedListener {
            view.start()
            controls.show(if (sound) 0 else 3000)
        }
        view.setOnErrorListener { _, _, _ ->
            body.removeAllViews()
            other(body, file, name)
            true
        }
        if (sound) {
            centred(body, text("♪  $name", 18f, Color.WHITE).apply { gravity = Gravity.CENTER })
            body.setOnClickListener { controls.show(0) } // brings the controls back after Back hid them
        }
        // sound has nothing to show: a 1 x 1 view in the corner, so its black surface crosses nothing
        if (sound) body.addView(view, FrameLayout.LayoutParams(1, 1)) else centred(body, view)
        view.setVideoPath(file.absolutePath)
        view.requestFocus()
        return true
    }

    private fun pages(body: FrameLayout, file: File): Boolean {
        val renderer = PdfRenderer(ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY))
        pdf = renderer
        val width = resources.displayMetrics.widthPixels
        val list = ListView(this).apply { dividerHeight = dp(8) }
        list.adapter = object : BaseAdapter() {
            override fun getCount() = renderer.pageCount
            override fun getItem(n: Int) = n
            override fun getItemId(n: Int) = n.toLong()
            override fun getView(n: Int, old: View?, parent: ViewGroup): View {
                val view = old as? ImageView ?: ImageView(this@ViewerActivity).apply { adjustViewBounds = true }
                renderer.openPage(n).use { page ->
                    val bitmap = Bitmap.createBitmap(width, maxOf(1, width * page.height / maxOf(1, page.width)), Bitmap.Config.ARGB_8888)
                    bitmap.eraseColor(Color.WHITE)
                    page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                    view.setImageBitmap(bitmap)
                }
                return view
            }
        }
        body.addView(list)
        return true
    }

    private fun zip(body: FrameLayout, file: File): Boolean {
        if (!file.name.endsWith(".zip", ignoreCase = true)) return false
        val rows = ZipFile(file).use { zip ->
            zip.entries().asSequence().take(500).map { "${it.name}   ${if (it.isDirectory) "" else android.text.format.Formatter.formatShortFileSize(this, it.size)}" }.toList()
        }
        val list = ListView(this)
        list.adapter = object : ArrayAdapter<String>(this, android.R.layout.simple_list_item_1, rows.ifEmpty { listOf("The zip is empty.") }) {
            override fun getView(n: Int, old: View?, parent: ViewGroup) = (super.getView(n, old, parent) as TextView).apply {
                setTextColor(Color.WHITE)
                textSize = 14f
            }
        }
        body.addView(list)
        return true
    }

    private fun words(body: FrameLayout, file: File): Boolean {
        val bytes = file.inputStream().use { it.readNBytes(MOST_TEXT) }
        val more = if (file.length() > MOST_TEXT) "\n\n… the rest is in the file: Share gives all of it." else ""
        val view = text(String(bytes, Charsets.UTF_8) + more, 13f, Color.parseColor("#D8DEE9")).apply {
            typeface = Typeface.MONOSPACE
            setTextIsSelectable(true)
            setPadding(dp(14), dp(10), dp(14), dp(24))
        }
        body.addView(ScrollView(this).apply { addView(view) })
        return true
    }

    private fun picture(body: FrameLayout, file: File): Boolean {
        val bitmap = ImageDecoder.decodeBitmap(ImageDecoder.createSource(file))
        body.addView(ImageView(this).apply { setImageBitmap(bitmap) }, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        return true
    }

    private fun other(body: FrameLayout, file: File, name: String) {
        val column = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        column.addView(text("$name\n\nThis app cannot show it.", 16f, Color.WHITE).apply { gravity = Gravity.CENTER })
        column.addView(word("Open with another app") { send(Intent.ACTION_VIEW, file, name) }.apply { gravity = Gravity.CENTER }, LinearLayout.LayoutParams(MATCH_PARENT, dp(56)))
        centred(body, column)
    }

    /** Hands the file to another app, which may read this one file only. */
    private fun send(action: String, file: File, name: String) {
        try {
            val uri: Uri = FileProvider.getUriForFile(this, "$packageName.files", file)
            val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"
            val intent = Intent(action).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            if (action == Intent.ACTION_SEND) {
                intent.setType(type).putExtra(Intent.EXTRA_STREAM, uri)
                intent.clipData = android.content.ClipData.newRawUri(name, uri)
            } else {
                intent.setDataAndType(uri, type)
            }
            startActivity(Intent.createChooser(intent, name))
        } catch (e: ActivityNotFoundException) {
            android.widget.Toast.makeText(this, "No app on this phone opens it.", android.widget.Toast.LENGTH_LONG).show()
        } catch (e: IllegalArgumentException) {
            android.widget.Toast.makeText(this, "That file cannot be shared.", android.widget.Toast.LENGTH_LONG).show()
        }
    }
}
