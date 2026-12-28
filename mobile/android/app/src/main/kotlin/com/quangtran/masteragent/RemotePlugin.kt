package com.quangtran.masteragent

import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin

/**
 * Kotlin half of the app's `remote` plugin (src/remote.rs): the news that the phone changed networks. The subscription is the App Store's
 * and is not sold here (the screens offer nothing on Android), so the store's calls answer nothing.
 */
class RemotePlugin : RustCanvasPlugin {
    override val ns = "remote"
    override val api = 1
    private var env: RustCanvasEnv? = null
    private var watcher: ConnectivityManager.NetworkCallback? = null
    private var network: Network? = null

    override fun start(env: RustCanvasEnv) {
        this.env = env
        val main = Handler(Looper.getMainLooper())
        watcher = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(now: Network) {
                main.post {
                    if (network != null && network != now) env.ctx.emit("path")
                    network = now
                }
            }
        }.also { env.activity.getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(it) }
    }

    override fun call(call: RustCanvasCall) {
        when (call.op) {
            "status" -> {}
            "buy", "restore", "manage", "redeem" -> env?.ctx?.emit("failed", mapOf("why" to "Not sold in the Android app."))
            else -> env?.ctx?.fail(call.token, "unknown op '${call.op}'")
        }
    }

    override fun stop() {
        val env = env ?: return
        watcher?.let { env.activity.getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(it) }
        watcher = null
    }
}
