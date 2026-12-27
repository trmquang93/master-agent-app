package com.quangtran.masteragent

import android.content.Context
import android.content.res.Configuration
import android.content.res.Resources
import uniffi.ma_mobile.Fetched
import uniffi.ma_mobile.Host
import uniffi.ma_mobile.WsOpened
import uniffi.ma_mobile.WsRead
import java.net.HttpURLConnection
import java.net.URL
import java.util.TimeZone

/** What the Rust app asks of the phone as plain calls (`Host` in src/native/android.rs): the system's TLS and settings. */
class PhoneHost(private val context: Context) : Host {
    private val sockets = Sockets()

    /** https, or a relay on this machine (a test). */
    private fun allowed(url: String) = url.startsWith("https://") || url.startsWith("http://127.0.0.1:")

    private fun request(url: String, body: String): Fetched {
        if (!allowed(url)) return Fetched(0u, "")
        return try {
            val c = URL(url).openConnection() as HttpURLConnection
            try {
                c.connectTimeout = 15_000
                c.readTimeout = 15_000
                c.requestMethod = "POST"
                c.setRequestProperty("Content-Type", "application/json")
                c.doOutput = true
                c.outputStream.use { it.write(body.toByteArray()) }
                val status = c.responseCode
                val answer = (if (status < 400) c.inputStream else c.errorStream)?.use { it.readBytes().decodeToString() } ?: ""
                Fetched(status.toUShort(), answer)
            } finally {
                c.disconnect()
            }
        } catch (e: Exception) {
            Fetched(0u, "")
        }
    }

    override fun post(url: String, body: String): UShort = if (url.startsWith("https://")) request(url, body).status else 0u
    override fun fetch(url: String, body: String): Fetched = request(url, body)
    override fun wsOpen(url: String, headers: Map<String, String>): WsOpened =
        if (url.startsWith("wss://") || url.startsWith("ws://127.0.0.1:")) sockets.open(url, headers) else WsOpened(0u, 0u)
    override fun wsSend(id: ULong, text: String): Boolean = sockets.send(id, text)
    override fun wsRead(id: ULong, ms: UInt): WsRead = sockets.read(id, ms)
    override fun wsClose(id: ULong) = sockets.close(id)
    override fun systemDark(): Boolean =
        Resources.getSystem().configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK != Configuration.UI_MODE_NIGHT_NO
    override fun utcOffset(): Int = TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 1000
}
