package com.quangtran.masteragent

import android.Manifest
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import androidx.core.content.ContextCompat
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin
import okhttp3.Call
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.TimeUnit

/**
 * Kotlin half of the app's `stt` plugin (src/stt.rs): the microphone as 16 kHz mono float samples, and the model
 * downloads (resumed with a Range request, into `<dir>/<name>.part`; Rust checks the size and sha256). The
 * recognition itself runs in Rust.
 */
class SttPlugin : RustCanvasPlugin {
    override val ns = "stt"
    override val api = 1
    private var env: RustCanvasEnv? = null
    private val lock = Any()

    private var record: AudioRecord? = null
    private var recordThread: Thread? = null
    private var recorder: Recorder? = null

    private var downloadCall: Call? = null
    private var downloadCancelled = false

    override fun start(env: RustCanvasEnv) {
        this.env = env
        instance = this
    }

    override fun stop() {
        cancel()
        synchronized(lock) {
            downloadCancelled = true
            downloadCall?.cancel()
            downloadCall = null
        }
        if (instance === this) instance = null
    }

    override fun call(call: RustCanvasCall) {
        val e = env ?: return
        when (call.op) {
            "start" -> startRecording(e)
            "stop" -> finishRecording(e)
            "cancel" -> cancel()
            "download" -> {
                val a = call.args
                startDownload(e, a.optString("dir"), a.optString("name"), a.optString("url"), a.optLong("bytes"), a.optLong("gen"))
            }
            "download-cancel" -> cancelDownload()
            else -> e.ctx.fail(call.token, "unknown op '${call.op}'")
        }
    }

    // ---- microphone ------------------------------------------------------------------------------------

    private fun startRecording(e: RustCanvasEnv) {
        if (ContextCompat.checkSelfPermission(e.activity, Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            pending = this to e
            e.activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), RECORD_PERMISSION)
            return
        }
        beginRecording(e)
    }

    private fun onPermission(granted: Boolean) {
        val e = env ?: return
        if (granted) beginRecording(e) else e.ctx.emit("denied")
    }

    private fun beginRecording(e: RustCanvasEnv) {
        cancel()
        try {
            val min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
            if (min <= 0) throw IllegalStateException("no microphone input")
            val r = AudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, maxOf(min, RATE))
            if (r.state != AudioRecord.STATE_INITIALIZED) {
                r.release()
                throw IllegalStateException("the microphone could not be started")
            }
            val pcm = ByteArray(maxOf(min, RATE / 4))
            val out = ByteArrayOutputStream()
            val rec = Recorder(r, out, pcm)
            recorder = rec
            r.startRecording()
            val t = Thread {
                var total = 0
                val limit = MAX_SECONDS * RATE * 2
                while (!rec.stopped && total < limit) {
                    val n = try { r.read(pcm, 0, pcm.size) } catch (ex: Exception) { -1 }
                    if (n <= 0) {
                        if (n < 0) break
                        continue
                    }
                    val take = minOf(n, limit - total)
                    synchronized(lock) { if (!rec.stopped) out.write(pcm, 0, take) }
                    total += take
                }
                // stopped by itself at the limit
                if (!rec.stopped) {
                    rec.stopped = true
                    finishRecording(e)
                }
            }
            rec.thread = t
            recordThread = t
            t.start()
            e.ctx.emit("started")
        } catch (ex: Exception) {
            e.ctx.emit("failed", mapOf("error" to (ex.message ?: "the microphone could not be used")))
        }
    }

    private fun finishRecording(e: RustCanvasEnv) {
        val rec = recorder ?: return
        recorder = null
        val bytes: ByteArray
        synchronized(lock) {
            rec.stopped = true
            bytes = rec.out.toByteArray()
        }
        if (Thread.currentThread() !== rec.thread) rec.thread?.join(500)
        try { rec.record.stop() } catch (_: Exception) {}
        try { rec.record.release() } catch (_: Exception) {}
        record = null
        recordThread = null
        if (bytes.size < 4) {
            e.ctx.emit("failed", mapOf("error" to "nothing was recorded"))
            return
        }
        val shorts = bytes.size / 2
        val floats = ByteBuffer.allocate(shorts * 4).order(ByteOrder.LITTLE_ENDIAN)
        for (i in 0 until shorts) {
            val lo = bytes[i * 2].toInt() and 0xFF
            val hi = bytes[i * 2 + 1].toInt()
            val s = ((hi shl 8) or lo).toShort()
            floats.putFloat(s / 32768f)
        }
        val seconds = shorts.toDouble() / RATE
        e.ctx.emit("audio", mapOf("seconds" to seconds), floats.array())
    }

    private fun cancel() {
        val rec = recorder ?: return
        recorder = null
        synchronized(lock) { rec.stopped = true }
        try { rec.record.stop() } catch (_: Exception) {}
        if (Thread.currentThread() !== rec.thread) rec.thread?.join(500)
        try { rec.record.release() } catch (_: Exception) {}
        record = null
        recordThread = null
    }

    private class Recorder(val record: AudioRecord, val out: ByteArrayOutputStream, val pcm: ByteArray) {
        @Volatile var stopped = false
        var thread: Thread? = null
    }

    // ---- model downloads -------------------------------------------------------------------------------

    private fun startDownload(e: RustCanvasEnv, dir: String, name: String, url: String, bytes: Long, gen: Long) {
        if (dir.isEmpty() || name.isEmpty() || name.contains('/') || bytes <= 0) {
            e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to "bad download request"))
            return
        }
        if (!(url.startsWith("https://") || url.startsWith("http://127.0.0.1:") || url.startsWith("http://localhost:"))) {
            e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to "bad download request"))
            return
        }
        cancelDownload()
        val folder = File(dir)
        folder.mkdirs()
        val part = File(folder, "$name.part")
        var have = if (part.exists()) part.length() else 0
        if (have > bytes) {
            part.delete()
            have = 0
        }
        if (have == bytes) {
            // complete already: wait for Rust to check it
            part.delete()
            have = 0
        }
        val builder = Request.Builder().url(url).header("Accept", "application/octet-stream")
        if (have > 0) builder.header("Range", "bytes=$have-")
        val call = client.newCall(builder.build())
        synchronized(lock) {
            downloadCall = call
            downloadCancelled = false
        }
        call.enqueue(object : okhttp3.Callback {
            override fun onFailure(call: Call, ex: java.io.IOException) {
                val cancelled = synchronized(lock) { downloadCancelled || downloadCall !== call }
                synchronized(lock) { if (downloadCall === call) downloadCall = null }
                if (!cancelled) e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to (ex.message ?: "network")))
            }

            override fun onResponse(call: Call, response: okhttp3.Response) {
                response.use { rsp ->
                    val code = rsp.code
                    var done: Long
                    val file: RandomAccessFile
                    try {
                        if (code == 206) {
                            file = RandomAccessFile(part, "rw")
                            file.seek(have)
                            done = have
                        } else if (code == 200) {
                            file = RandomAccessFile(part, "rw")
                            file.setLength(0)
                            done = 0
                        } else {
                            e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to "HTTP $code"))
                            return
                        }
                    } catch (ex: Exception) {
                        e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to "the download could not be saved"))
                        return
                    }
                    var reportedAt = 0L
                    try {
                        file.use { out ->
                            val body = rsp.body
                            if (body == null) {
                                e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to "HTTP empty"))
                                return
                            }
                            val input = body.byteStream()
                            val buf = ByteArray(64 * 1024)
                            while (true) {
                                val cancelled = synchronized(lock) { downloadCancelled || downloadCall !== call }
                                if (cancelled) return
                                val n = input.read(buf)
                                if (n <= 0) break
                                out.write(buf, 0, n)
                                done += n
                                val now = System.nanoTime()
                                if (reportedAt == 0L || now - reportedAt >= 100_000_000L || done == bytes) {
                                    reportedAt = now
                                    e.ctx.emit("download", mapOf("gen" to gen, "file" to name, "done" to done))
                                }
                            }
                        }
                    } catch (ex: Exception) {
                        val cancelled = synchronized(lock) { downloadCancelled || downloadCall !== call }
                        if (!cancelled) e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to (ex.message ?: "network")))
                        return
                    } finally {
                        synchronized(lock) { if (downloadCall === call) downloadCall = null }
                    }
                    if (done != bytes) {
                        e.ctx.emit("download-failed", mapOf("gen" to gen, "file" to name, "error" to "HTTP incomplete"))
                    } else {
                        e.ctx.emit("download-done", mapOf("gen" to gen, "file" to name))
                    }
                }
            }
        })
    }

    private fun cancelDownload() {
        synchronized(lock) {
            downloadCancelled = true
            downloadCall?.cancel()
            downloadCall = null
        }
    }

    companion object {
        private const val RATE = 16000
        private const val MAX_SECONDS = 120
        const val RECORD_PERMISSION = 7101
        private val client = OkHttpClient.Builder().connectTimeout(30, TimeUnit.SECONDS).readTimeout(60, TimeUnit.SECONDS).build()
        @Volatile private var instance: SttPlugin? = null
        @Volatile private var pending: Pair<SttPlugin, RustCanvasEnv>? = null

        fun onPermissionResult(requestCode: Int, grantResults: IntArray) {
            if (requestCode != RECORD_PERMISSION) return
            val p = pending ?: return
            pending = null
            if (p.first.env !== p.second) return
            p.first.onPermission(grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED)
        }
    }
}
