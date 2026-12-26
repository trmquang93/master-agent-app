package com.quangtran.masteragent

import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import uniffi.ma_mobile.WsOpened
import uniffi.ma_mobile.WsRead
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

/** The WebSocket through the relay, on the system's TLS. Rust reads it from its link thread: each socket is a queue the listener fills. */
class Sockets {
    private val client by lazy { OkHttpClient.Builder().connectTimeout(10, TimeUnit.SECONDS).readTimeout(0, TimeUnit.MILLISECONDS).build() }
    private val open = ConcurrentHashMap<ULong, Socket>()
    private val next = AtomicLong()

    private class Socket : WebSocketListener() {
        /** null: the end; it stays in the queue, so every later read says so too */
        val messages = LinkedBlockingQueue<Message>()
        val answered = CountDownLatch(1)
        @Volatile var opened = false
        @Volatile var over = false
        @Volatile var status = 0
        lateinit var ws: WebSocket

        override fun onOpen(webSocket: WebSocket, response: Response) {
            opened = true
            answered.countDown()
        }
        override fun onMessage(webSocket: WebSocket, text: String) {
            messages.put(Message(text))
        }
        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) = end()
        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = end()
        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            status = response?.code ?: 0
            end()
        }
        private fun end() {
            if (!over) {
                over = true
                messages.put(Message(null))
            }
            answered.countDown()
        }
    }

    private class Message(val text: String?)

    fun open(url: String, headers: Map<String, String>): WsOpened {
        val socket = Socket()
        val request = try {
            Request.Builder().url(url).apply { headers.forEach { (k, v) -> addHeader(k, v) } }.build()
        } catch (e: IllegalArgumentException) {
            return WsOpened(0u, 0u)
        }
        socket.ws = client.newWebSocket(request, socket)
        socket.answered.await(10, TimeUnit.SECONDS)
        if (!socket.opened || socket.over) {
            socket.ws.cancel()
            return WsOpened(0u, socket.status.toUShort())
        }
        val id = next.incrementAndGet().toULong()
        open[id] = socket
        return WsOpened(id, 101u)
    }

    fun send(id: ULong, text: String): Boolean = open[id]?.let { !it.over && it.ws.send(text) } ?: false

    /** The next message, waiting at most `ms`; what came before the end is read first. */
    fun read(id: ULong, ms: UInt): WsRead {
        val socket = open[id] ?: return WsRead.Closed
        val message = socket.messages.poll(ms.toLong(), TimeUnit.MILLISECONDS) ?: return WsRead.Idle
        val text = message.text ?: run {
            socket.messages.put(message)
            return WsRead.Closed
        }
        return WsRead.Text(text)
    }

    fun close(id: ULong) {
        open.remove(id)?.ws?.close(1000, null)
    }
}
